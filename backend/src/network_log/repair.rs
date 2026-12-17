use super::*;
use archive::{PARTIAL_HEAD, STAGED};

impl Salvage {
    /// Publish only the caller's recovered, verified records and all verified
    /// control IDs under the same lock. The caller must first complete replay
    /// and check signatures, permissions and record kinds. Retain the original
    /// bytes for a week from `now_ms` (local Unix time in milliseconds).
    ///
    /// Success transfers the lock to the writer and retires this handle. On
    /// failure this handle retains the lock; reopen after an uncertain write.
    pub fn repair(
        &mut self,
        records: impl IntoIterator<Item = io::Result<Vec<u8>>>,
        now_ms: i64,
    ) -> io::Result<Log> {
        let log = self.log()?;
        log.ready()?;
        // Even a crash while encoding the replacement must not strand a
        // plaintext copy in an anonymous temporary file in the profile.
        let dir = log.create_archive(now_ms)?;
        let prefix = match log.stage_repair(&dir, records) {
            Ok(prefix) => prefix,
            Err(error) => {
                archive::discard(&dir)?;
                return Err(error);
            }
        };
        log.retain_archive(now_ms);
        // The inactive slot might itself contain evidence from an interrupted
        // compaction. Neither slot can be reused until the archive is durable.
        fs::rename(dir.join(STAGED), log.journal(!log.alternate))?;
        log.cleanup = true;
        log.finish_rewrite(prefix)?;
        Ok(self.0.take().expect("held throughout repair"))
    }
}

impl Log {
    fn stage_repair(
        &self,
        dir: &Path,
        records: impl IntoIterator<Item = io::Result<Vec<u8>>>,
    ) -> io::Result<Prefix> {
        // The replacement will leave the private archive directory.
        let mut options = File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut staged = options
            .write(true)
            .create_new(true)
            .open(dir.join(STAGED))?;
        let mut prefix = self.write_controls(&mut staged)?;
        prefix.write_packets(&mut staged, records)?;
        staged.sync_all()?;
        let verified = self.empty.scan(
            &dir.join(STAGED),
            staged.metadata()?.len(),
            ReadMode::Strict,
            None,
            |_| Ok(()),
        )?;
        if verified != prefix {
            return Err(io::Error::other("damaged network replacement"));
        }

        for name in [JOURNAL, ALTERNATE] {
            let path = self.dir.join(name);
            let meta = match path.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            if !meta.is_file() {
                return Err(io::Error::other("unexpected network journal type"));
            }
            let mut copy = File::create_new(dir.join(name))?;
            if io::copy(&mut File::open(path)?, &mut copy)? != meta.len() {
                return Err(io::Error::other("network journal changed"));
            }
            copy.sync_all()?;
        }
        // Verify the archive against the inspection, not just the length of
        // the copy. In particular, never replace a newer control commitment.
        let active = dir.join(if self.alternate { ALTERNATE } else { JOURNAL });
        self.replay_from(&active, |_| Ok(()))?;
        let raw = self.read_head()?;
        if self.head.as_ref() != Some(&raw) {
            return Err(io::Error::other("network log changed before repair"));
        }
        let mut head = File::create_new(dir.join(PARTIAL_HEAD))?;
        head.write_all(&raw)?;
        head.sync_all()?;
        // The head's final name is the completion marker. Make every copy
        // durable first, then publish the marker before reusing either slot.
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        fs::rename(dir.join(PARTIAL_HEAD), dir.join(HEAD))?;
        #[cfg(unix)]
        {
            File::open(dir)?.sync_all()?;
            self.lock.sync_all()?;
        }
        Ok(prefix)
    }
}
