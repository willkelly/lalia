//! Repair owns only directories whose name binds the timestamp and nonce to
//! this log's scope. A prefix alone (including old, unmarked backups) is not
//! evidence of ownership. The name survives interrupted creation and deletion.
use super::*;

const PREFIX: &str = "network.damaged-";
const WEEK: i64 = 7 * 24 * 60 * 60 * 1000;
pub(super) const STAGED: &str = "network.replacement";
pub(super) const PARTIAL_HEAD: &str = "network.head.partial";

impl Log {
    fn archive_name(&self, time: i64, nonce: u128) -> String {
        let tag = digest(&[
            b"lalia/network/repair\0",
            &self.empty.scope,
            &time.to_le_bytes(),
            &nonce.to_le_bytes(),
        ]);
        format!("{PREFIX}{time}.{nonce:032x}.{}", hex::encode(tag))
    }

    fn archive_time(&self, name: &str) -> Option<i64> {
        let mut fields = name.strip_prefix(PREFIX)?.split('.');
        let time = fields.next()?.parse().ok()?;
        let nonce = u128::from_str_radix(fields.next()?, 16).ok()?;
        (self.archive_name(time, nonce) == name).then_some(time)
    }

    pub(super) fn create_archive(&self, now_ms: i64) -> io::Result<PathBuf> {
        let path = self.dir.join(self.archive_name(now_ms, rand::random()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(path)
    }

    pub(super) fn retain_archive(&mut self, time: i64) {
        self.schedule_expiry(time.saturating_add(WEEK));
    }

    fn schedule_expiry(&mut self, deadline: i64) {
        self.archive_expiry = Some(
            self.archive_expiry
                .map_or(deadline, |old| old.min(deadline)),
        );
    }

    /// Discard unfinished work and originals at least one week old. Call on
    /// startup, then at the next deadline. Inspection alone never removes data.
    /// Report the first error after sweeping all accessible entries.
    pub fn expire_archives(&mut self, now_ms: i64) -> io::Result<()> {
        let previous = self.archive_expiry.take();
        let result = self
            .dir
            .read_dir()
            .and_then(|entries| self.sweep_archives(now_ms, entries));
        // An incomplete listing may have missed a known archive. Never rearm
        // a due deadline: persistent failures would keep waking the peer.
        if result.is_err()
            && let Some(deadline) = previous.filter(|&ms| ms > now_ms)
        {
            self.schedule_expiry(deadline);
        }
        result
    }

    pub(super) fn sweep_archives(
        &mut self,
        now_ms: i64,
        entries: impl IntoIterator<Item = io::Result<fs::DirEntry>>,
    ) -> io::Result<()> {
        let mut result = Ok(());
        for entry in entries {
            let cleanup = entry.and_then(|entry| self.expire_entry(now_ms, entry));
            result = result.and(cleanup);
        }
        result
    }

    fn expire_entry(&mut self, now_ms: i64, entry: fs::DirEntry) -> io::Result<()> {
        let Some(time) = entry
            .file_name()
            .to_str()
            .and_then(|n| self.archive_time(n))
        else {
            return Ok(());
        };
        let deadline = time.saturating_add(WEEK);
        let future = deadline > now_ms;
        let cleanup = clean_archive(&entry, future);
        // If inspection or staging cleanup failed, the originals may
        // still be present. Keep their deadline as well.
        if future && !matches!(cleanup, Ok(false)) {
            self.schedule_expiry(deadline);
        }
        cleanup.map(|_| ())
    }

    /// Earliest local Unix millisecond deadline after cleanup or repair.
    pub fn next_archive_expiry(&self) -> Option<i64> {
        self.archive_expiry
    }
}

impl Salvage {
    /// As for [`Log::expire_archives`], without touching the live journal.
    pub fn expire_archives(&mut self, now_ms: i64) -> io::Result<()> {
        self.log()?.expire_archives(now_ms)
    }

    pub fn next_archive_expiry(&self) -> Option<i64> {
        self.0.as_ref()?.next_archive_expiry()
    }
}

pub(super) fn discard(path: &Path) -> io::Result<()> {
    Archive::open(path)?.discard()
}

/// Whether this entry holds a complete archive retained for later expiry.
fn clean_archive(entry: &fs::DirEntry, future: bool) -> io::Result<bool> {
    if !entry.file_type()?.is_dir() {
        return Ok(false);
    }
    let path = entry.path();
    let archive = Archive::open(&path)?;
    if future && archive.regular(HEAD)? {
        // A crash after saving the originals but before installing
        // the replacement can leave both in the same directory.
        archive.remove(STAGED)?;
        Ok(true)
    } else {
        archive.discard()?;
        Ok(false)
    }
}

// Pin the directory on Unix. Never walk subdirectories or follow links, and
// never recursively remove a directory, even on the repair failure path.
struct Archive<'a> {
    path: &'a Path,
    #[cfg(unix)]
    dir: File,
}

impl<'a> Archive<'a> {
    fn open(path: &'a Path) -> io::Result<Self> {
        #[cfg(unix)]
        let dir = {
            use rustix::fs::{Mode, OFlags, open};
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            File::from(open(path, flags, Mode::empty())?)
        };
        #[cfg(not(unix))]
        if !path.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("unexpected network archive type"));
        }
        Ok(Self {
            path,
            #[cfg(unix)]
            dir,
        })
    }

    fn regular(&self, name: &str) -> io::Result<bool> {
        #[cfg(unix)]
        let result = {
            use rustix::fs::{AtFlags, FileType, statat};
            statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW)
                .map(|s| FileType::from_raw_mode(s.st_mode).is_file())
                .map_err(io::Error::from)
        };
        #[cfg(not(unix))]
        let result = self.path.join(name).symlink_metadata().map(|m| m.is_file());
        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            other => other,
        }
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        if self.regular(name)? {
            #[cfg(unix)]
            rustix::fs::unlinkat(&self.dir, name, rustix::fs::AtFlags::empty())?;
            #[cfg(not(unix))]
            fs::remove_file(self.path.join(name))?;
        }
        Ok(())
    }

    fn discard(self) -> io::Result<()> {
        for name in [HEAD, PARTIAL_HEAD, STAGED, JOURNAL, ALTERNATE] {
            self.remove(name)?;
        }
        #[cfg(unix)]
        self.dir.sync_all()?;
        match fs::remove_dir(self.path) {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
            other => other,
        }
    }
}
