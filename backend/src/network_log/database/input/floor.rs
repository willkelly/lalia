//! The legacy stream is written before journal append. It may contain
//! the only copy of a send. Inspection cannot repair it or infer a floor
//! from the candidate it is meant to check.
use super::*;
use crate::{
    network_commands,
    network_log::{MAX_WIRE, OPERATOR, safe},
    network_seal::{direct, frame::STREAM},
};
use rustix::fs::{AtFlags, openat, statat};

pub(super) struct Source {
    pub(super) proof: Id,
    checkpoint: Option<Zeroizing<Vec<u8>>>,
    pub(super) private: Option<Zeroizing<Vec<u8>>>,
    pub(super) safe: Option<Zeroizing<Vec<u8>>>,
    commands: Option<(u64, blake3::Hash)>,
}

impl Source {
    pub(super) fn checkpoint(&self) -> Option<&[u8]> {
        self.checkpoint.as_ref().map(|bytes| bytes.as_slice())
    }

    pub(super) fn recheck(&self, log: &Log) -> io::Result<()> {
        if Self::read(log)?.proof != self.proof {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn read(log: &Log) -> io::Result<Self> {
        let held = log.lock.metadata()?;
        let dir = log.dir.symlink_metadata()?;
        if !dir.is_dir() || (dir.dev(), dir.ino()) != (held.dev(), held.ino()) {
            return Err(invalid());
        }
        for name in OPERATOR.into_iter().chain([network_commands::STAGING]) {
            match statat(&log.lock, name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(rustix::io::Errno::NOENT) => (),
                Err(e) => return Err(e.into()),
                Ok(_) => return Err(invalid()),
            }
        }
        let checkpoint = Self::evidence(log, STREAM, MAX_WIRE as u64)?;
        let private = Self::evidence(log, direct::HEAD, MAX_WIRE as u64)?;
        let safe = Self::evidence(log, safe::STREAM, MAX_WIRE as u64)?;
        let mut hash = Zeroizing::new(blake3::Hasher::new_derive_key(
            "lalia profile member source",
        ));
        hash.update(&log.prefix.proof(log.alternate));
        for file in [&checkpoint, &private, &safe] {
            hash.update(&[u8::from(file.is_some())]);
            if let Some(bytes) = file {
                hash.update(&(bytes.len() as u64).to_be_bytes());
                hash.update(bytes);
            }
        }
        // All audits must bind recall, but only recall itself needs the
        // complete ciphertext. Stream the much larger file on other paths.
        let commands = Self::file(
            &log.lock,
            network_commands::FILE,
            network_commands::MAX_FILE,
        )?;
        hash.update(&[u8::from(commands.is_some())]);
        let commands = if let Some((file, len)) = commands {
            let mut digest = blake3::Hasher::new();
            if io::copy(&mut file.take(len + 1), &mut digest)? != len {
                return Err(invalid());
            }
            let digest = digest.finalize();
            hash.update(&len.to_be_bytes());
            hash.update(digest.as_bytes());
            Some((len, digest))
        } else {
            None
        };
        bind_choices(&log.lock, &mut hash)?;
        Ok(Self {
            proof: *hash.finalize().as_bytes(),
            checkpoint,
            private,
            safe,
            commands,
        })
    }

    pub(super) fn commands(&self, log: &Log) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let bytes = Self::evidence(log, network_commands::FILE, network_commands::MAX_FILE)?;
        if bytes.as_ref().map(|b| (b.len() as u64, blake3::hash(b))) != self.commands {
            return Err(invalid());
        }
        Ok(bytes)
    }

    fn evidence(log: &Log, name: &str, limit: u64) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let Some((file, len)) = Self::file(&log.lock, name, limit)? else {
            return Ok(None);
        };
        let mut bytes = Zeroizing::new(Vec::with_capacity(
            usize::try_from(len).map_err(|_| invalid())? + 1,
        ));
        file.take(len + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(invalid());
        }
        Ok(Some(bytes))
    }

    fn file(dir: &File, name: &str, limit: u64) -> io::Result<Option<(File, u64)>> {
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        match openat(dir, name, flags, Mode::empty()) {
            Ok(fd) => {
                let file = File::from(fd);
                let meta = file.metadata()?;
                regular(&meta)?;
                if meta.len() > limit {
                    return Err(invalid());
                }
                Ok(Some((file, meta.len())))
            }
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

// A legacy opt-out between staging passes must invalidate the candidate,
// even for an inactive holder. Third-party courier files are not choices.
fn bind_choices(root: &File, hash: &mut blake3::Hasher) -> io::Result<()> {
    use crate::network_log::LEGACY_CONTACTS;
    use rustix::fs::Dir;
    use std::collections::BTreeMap;

    fn check_path(parent: &File, name: &str, held: &File) -> io::Result<()> {
        let path = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let file = rustix::fs::fstat(held)?;
        if (path.st_dev, path.st_ino) != (file.st_dev, file.st_ino) {
            return Err(invalid());
        }
        Ok(())
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = match openat(root, LEGACY_CONTACTS, flags, Mode::empty()) {
        Err(rustix::io::Errno::NOENT) => {
            hash.update(&[0]);
            return Ok(());
        }
        result => File::from(result?),
    };
    let meta = dir.metadata()?;
    if !private(&root.metadata()?) || meta.uid() != geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    let mut entries = BTreeMap::new();
    let mut remaining = 128_u64 << 20;
    for item in Dir::read_from(&dir)? {
        let item = item?;
        let name = item.file_name().to_str().map_err(|_| invalid())?;
        if matches!(name, "." | "..") {
            continue;
        }
        let mut id = [0; 32];
        if entries.len() >= 1 << 18
            || hex::decode_to_slice(name, &mut id).is_err()
            || hex::encode(id) != name
            || entries.contains_key(&id)
        {
            return Err(invalid());
        }
        let (file, len) = Source::file(&dir, name, 64 * 1024)?.ok_or_else(invalid)?;
        remaining = remaining.checked_sub(len).ok_or_else(invalid)?;
        let mut digest = blake3::Hasher::new();
        if file.metadata()?.mode() & 0o400 == 0
            || io::copy(&mut (&file).take(len + 1), &mut digest)? != len
        {
            return Err(invalid());
        }
        check_path(&dir, name, &file)?;
        entries.insert(id, (len, digest.finalize()));
    }
    check_path(root, LEGACY_CONTACTS, &dir)?;
    hash.update(&[1]);
    hash.update(&(entries.len() as u64).to_be_bytes());
    for (id, (len, digest)) in entries {
        hash.update(&id);
        hash.update(&len.to_be_bytes());
        hash.update(digest.as_bytes());
    }
    Ok(())
}

impl Candidate {
    /// Run after stage_general_positions. This is an inspection gate,
    /// never permission to sign. A lagging checkpoint,
    /// an unjournaled send or an unresolved fork requires reconciliation
    /// under the legacy lock and a fresh snapshot before switching.
    pub fn verify_general_floor(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        let bytes = source.checkpoint().ok_or_else(invalid)?;
        let [_, device, _, signing] = self.member;
        self.with_audited_general(log, roster, archive, &source, |snapshot| {
            snapshot.resolved.compare(snapshot.db)?;
            let highest = snapshot.high_water()?;
            let selected = indexed_tip(snapshot.db, device)?;
            let anchor = snapshot
                .room
                .history()
                .signing_anchor(device)
                .map_err(|_| invalid())?;
            if selected != anchor.as_ref().map(|a| (a.sequence, a.id, a.received_ms))
                || selected.map(|(sequence, _, _)| sequence) != highest
            {
                return Err(invalid());
            }
            if bytes == signing {
                if highest.is_some() {
                    return Err(invalid());
                }
            } else {
                let frame = stored(bytes)?.verify(self.genesis, archive, snapshot.room)?;
                let post = frame.post();
                let anchor = anchor.ok_or_else(invalid)?;
                if post.grant.device != device
                    || post.grant.signing_key != signing
                    || post.sequence != anchor.sequence
                    || post.event != anchor.id
                {
                    return Err(invalid());
                }
                // A later wrapping with the same signed inner event is not
                // evidence that the checkpoint's own deposit was preserved.
                if !snapshot.checkpoint_found {
                    return Err(invalid());
                }
            }
            Ok(())
        })
    }
}

// A higher display depth need not be the writer's next predecessor.
// Include unsupported slots, break ties by the complete event ID and
// take the first receipt, regardless of the selected deposit locator.
fn indexed_tip(db: &Connection, device: Id) -> io::Result<Option<(u64, Id, i64)>> {
    db.query_row(
        "SELECT sequence,event,received FROM general_event INDEXED BY verified_sequence
         WHERE device=? AND slot IS NOT NULL ORDER BY sequence DESC,event DESC LIMIT 1",
        [device],
        |r| Ok((u64::from_be_bytes(r.get(0)?), r.get(1)?, r.get(2)?)),
    )
    .optional()
    .map_err(sql)
}

#[test]
fn changing_the_stream_during_inspection_invalidates_the_snapshot() -> io::Result<()> {
    use crate::network_log::general_fixture::{founder, key};
    use std::os::unix::fs::PermissionsExt;

    let roster = founder();
    let endpoint = key(21).verifying_key().to_bytes();
    let signer = key(41);
    let scope = Scope::member(&roster, endpoint, &signer)?;
    let dir = || {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
    };
    let src = dir()?;
    let mut log = Log::open(src.path(), endpoint, roster.controls())?;
    // Both Safe checkpoints are real, journaled siblings. Replacing one
    // with the other during the audit must invalidate the selection.
    use lalia_core::{Envelope, SAFE_CHAT, history::channel::Channel};
    let mut room = Channel::from_roster(&roster).unwrap();
    let author = roster.active(&endpoint).unwrap();
    let [first, second] = ["first", "second"].map(|name| {
        let wire = room
            .compose(
                &author,
                &signer,
                &Envelope {
                    id: name.into(),
                    text: name.into(),
                    chat: SAFE_CHAT.into(),
                    reply: None,
                    ts: Some(10),
                    extensions: Default::default(),
                },
            )
            .unwrap();
        let post = room.stage(wire, 10, |_, _, _| true).unwrap();
        let mut checkpoint = vec![safe::POST];
        checkpoint.extend(10i64.to_be_bytes());
        checkpoint.extend(post.anchor().unwrap().bytes().unwrap());
        checkpoint
    });
    log.replace([&first, &second])?;
    let safe = src.path().join(safe::STREAM);
    crate::publication::stage(&safe, &first)?.persist(&safe)?;
    let archive = Archive::fresh()?;
    let target = dir()?;
    let lock = || ProfileLock::acquire(target.path());
    let id = Candidate::create(lock()?, &scope)?;
    let mut db = Candidate::open(lock()?, &scope, id)?;
    db.stage_controls(&roster)?;
    db.stage_general(&log, &roster, &archive)?;
    let result = db.with_audited_general(&log, &roster, &archive, &Source::read(&log)?, |_| {
        crate::publication::stage(&safe, &second)?.persist(&safe)?;
        Ok(())
    });
    assert_eq!(fs::read(&safe)?, second);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    crate::publication::stage(&safe, &first)?.persist(&safe)?;
    db.audit_general(&log, &roster, &archive)?;
    let path = src.path().join(STREAM);
    let result = db.with_audited_general(&log, &roster, &archive, &Source::read(&log)?, |_| {
        crate::publication::stage(&path, signer.verifying_key().as_bytes())?.persist(&path)?;
        Ok(())
    });
    assert_eq!(fs::read(path)?, signer.verifying_key().as_bytes());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    Ok(())
}
