//! Selected packet storage. The peer retains responsibility for signed
//! replay, policy, independent signing barriers and the final clean close.
use super::*;
use crate::network_log::{
    self, ALTERNATE, HEAD, JOURNAL,
    tag::{LOCAL_DOCUMENT_EDIT, LOCAL_EDIT},
};
use crate::network_seal::direct;
use input::Head;
use rustix::fs::{RenameFlags, renameat_with};
use std::os::unix::fs::PermissionsExt;

pub struct Live {
    store: Candidate,
    roster: Roster,
    #[cfg(feature = "storage-trial")]
    interrupt: Option<(writer::Boundary, fn() -> !)>,
}

fn empty(store: &Candidate) -> Head {
    Head::start(blake3::derive_key(
        "lalia selected packet history",
        &store.custody.binding,
    ))
}

// A public compaction may change packet ordinals, never the private
// ciphertext chain or local Notes receipts. Compare the ordered subsequence
// (including tags) inside the transaction, independent of public positions.
fn private_tip(db: &Connection, first: Head, head: Head) -> io::Result<Head> {
    let mut tip = first;
    head.walk(db, first, |control, wire| {
        if control {
            return Err(invalid());
        }
        if let [direct::PRIVATE | LOCAL_EDIT | LOCAL_DOCUMENT_EDIT, ..] = wire {
            tip.push(tip.next, false, wire)?;
        }
        Ok(())
    })?;
    Ok(tip)
}

const PREPARING: &str = "profile.preparing";
const INSTALL: &str = "profile.install-";

fn staging(id: Id) -> String {
    format!("{INSTALL}{}", hex::encode(id))
}

// Only this reserved, pre-selection directory is disposable. Never
// recursively delete an unknown file, a link or a named generation.
fn discard_preparation(lock: &ProfileLock) -> io::Result<()> {
    let path = lock.dir.join(PREPARING);
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_dir() && private(&meta) => (),
        _ => return Err(invalid()),
    }
    check_lock(lock)?;
    let stage = ProfileLock::acquire(&path)?;
    check_lock(&stage)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        let name = entry.file_name();
        if !closure::pending_name(name.as_encoded_bytes())
            && ![ENVELOPE, DATABASE, WAL, SHM, ROLLBACK, WITNESS]
                .iter()
                .any(|&file| name == file)
        {
            return Err(invalid());
        }
        regular(&entry.path().symlink_metadata()?)?;
        files.push(entry.path());
    }
    for path in files {
        fs::remove_file(path)?;
    }
    fs::remove_dir(path)?;
    lock.lock.sync_all()
}

fn present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) => regular(&meta).map(|()| true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

// Sign-in pins controls before publishing the profile. Accept every
// control exactly once, including later additions adopted on resume, in
// journal order. Never drop a packet, uncommitted tail or stale head.
fn initial_controls(
    lock: &ProfileLock,
    scope: &Scope<'_>,
    roster: &Roster,
    retiring: bool,
) -> io::Result<()> {
    use network_log::{Frame, Prefix, ReadMode, control_set};
    let [_, device, endpoint, _] = scope.identity;
    let head = lock.dir.join(HEAD);
    let journal = lock.dir.join(JOURNAL);
    let pinned = present(&head)?;
    let recorded = present(&journal)?;
    if !pinned && !retiring {
        let signed_in = roster.active(&endpoint).is_some_and(|grant| {
            roster
                .sign_in_notices(grant.account)
                .any(|n| n.device == device)
        });
        if signed_in || recorded {
            return Err(invalid());
        }
        return Ok(());
    }
    let (genesis, mut controls) = control_set(roster.controls())?;
    let len = if recorded {
        journal.metadata()?.len()
    } else {
        0
    };
    let prefix = Prefix::empty(genesis, endpoint).scan(
        &journal,
        len,
        ReadMode::Strict,
        Some(&mut controls),
        |frame| match frame {
            Frame::Control(_) => Ok(()),
            Frame::Packet(_) => Err(io::Error::other("existing history requires migration")),
        },
    )?;
    if !controls.is_empty() || (pinned && read_seal(&head)? != prefix.head(false)) {
        return Err(invalid());
    }
    Ok(())
}

fn unused(lock: &ProfileLock, scope: &Scope<'_>) -> io::Result<()> {
    use crate::{network_commands, network_seal};
    check_lock(lock)?;
    network_log::require_legacy(&lock.dir)?;
    note::reject_files(&lock.dir)?;
    for name in [
        ALTERNATE,
        "peer.json",
        network_seal::direct::HEAD,
        "network.direct-head.partial",
        network_commands::FILE,
        network_commands::STAGING,
        network_log::archive::STAGED,
        network_log::archive::PARTIAL_HEAD,
        network_log::LEGACY_CONTACTS,
        "network.inventory",
    ] {
        if present(&lock.dir.join(name))? {
            return Err(io::Error::other("existing history requires migration"));
        }
    }
    for entry in fs::read_dir(&lock.dir)? {
        if entry?
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"network.damaged-")
        {
            return Err(io::Error::other(
                "existing repair archives require migration",
            ));
        }
    }
    for name in [network_log::safe::STREAM, network_seal::frame::STREAM] {
        if read_seal(&lock.dir.join(name))? != scope.identity[3] {
            return Err(invalid());
        }
    }
    Ok(())
}

impl Live {
    /// Called only for an unselected member under the profile lock.
    pub fn pending(lock: &ProfileLock) -> io::Result<Option<Id>> {
        discard_preparation(lock)?;
        let mut pending = None;
        for entry in fs::read_dir(&lock.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(encoded) = name.as_encoded_bytes().strip_prefix(INSTALL.as_bytes()) else {
                continue;
            };
            let mut id = [0; 32];
            if hex::decode_to_slice(encoded, &mut id).is_err()
                || name != staging(id).as_str()
                || !entry.file_type()?.is_dir()
                || pending.replace(id).is_some()
            {
                return Err(io::Error::other(
                    "Ambiguous SQLite staging. Keep this profile for inspection.",
                ));
            }
        }
        Ok(pending)
    }

    /// Prepare only an unused writer. Publish the returned ID in network.json
    /// under this same lock before calling open. Never touch a legacy journal.
    pub fn prepare(lock: &ProfileLock, scope: &Scope<'_>, roster: &Roster) -> io::Result<Id> {
        unused(lock, scope)?;
        initial_controls(lock, scope, roster, false)?;
        if let Some(id) = Self::pending(lock)? {
            let path = lock.dir.join(staging(id));
            let stage = ProfileLock::acquire(&path)?;
            let db = Candidate::open(stage, scope, id)?;
            db.verify_controls(roster)?;
            if Head::read(&db.db)? != Some(empty(&db)) {
                return Err(invalid());
            }
            db.close()?;
            installation_files(&path)?;
            unused(lock, scope)?;
            initial_controls(lock, scope, roster, false)?;
            return Ok(id);
        }
        let staging_dir = tempfile::Builder::new()
            .prefix(PREPARING)
            .rand_bytes(0)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&lock.dir)?;
        let acquire = || ProfileLock::acquire(staging_dir.path());
        let id = Candidate::create(acquire()?, scope)?;
        let mut db = Candidate::open(acquire()?, scope, id)?;
        db.stage_controls(roster)?;
        let first = empty(&db);
        db.commit(
            db.ready()?,
            roster,
            Some(first),
            |_| Ok(()),
            |tx| first.save(tx),
        )?;
        db.verify_controls(roster)?;
        if Head::read(&db.db)? != Some(first) {
            return Err(invalid());
        }
        db.close()?;
        unused(lock, scope)?;
        initial_controls(lock, scope, roster, false)?;
        let path = lock.dir.join(staging(id));
        renameat_with(
            &lock.lock,
            staging_dir.path(),
            &lock.lock,
            &path,
            RenameFlags::NOREPLACE,
        )?;
        let _ = staging_dir.keep();
        lock.lock.sync_all()?;
        Ok(id)
    }

    pub fn open(lock: ProfileLock, scope: &Scope<'_>, roster: &Roster, id: Id) -> io::Result<Self> {
        check_lock(&lock)?;
        closure::Selector { id }.check(&lock.dir)?;
        install(&lock, scope, roster, id, |_| Ok(()))?;
        let (mut custody, key) = Custody::acquire(lock, scope, id)?;
        if custody.selector.is_none() {
            return Err(invalid());
        }
        let (db, selected) = custody.begin(key, |_| Ok(()))?;
        let store = Candidate {
            db,
            genesis: scope.genesis,
            member: scope.identity,
            custody,
            selected: Some(selected),
        };
        let head = Head::read(&store.db)?.ok_or_else(invalid)?;
        if head.source != empty(&store).source {
            return Err(invalid());
        }
        let mut live = Self {
            store,
            roster: roster.clone(),
            #[cfg(feature = "storage-trial")]
            interrupt: None,
        };
        live.adopt(roster)?;
        Ok(live)
    }

    pub fn checkpoint(&self) -> io::Result<()> {
        self.store.ready().map(|_| ())
    }

    pub fn copies(&self, key: &SigningKey) -> io::Result<copies::Copies> {
        self.checkpoint()?;
        let scope = Scope::member(&self.roster, self.store.member[2], key)?;
        copies::Copies::open(&self.store.custody.lock, &scope, &self.roster)
    }

    /// The caller has durably published the verified profile first. An
    /// interrupted adoption may add proofs on reopen, never drop any.
    pub fn adopt(&mut self, roster: &Roster) -> io::Result<()> {
        let old = self.store.ready()?;
        let [_, _, endpoint, signing] = self.store.member;
        if Scope::certified(roster, endpoint, signing)? != self.store.member {
            return Err(invalid());
        }
        let count = self.store.compare_proofs(roster)?;
        if count == 0 {
            return Err(invalid());
        }
        if count < roster.controls().len() {
            let head = Head::read(&self.store.db)?.ok_or_else(invalid)?;
            self.store
                .extend_controls(old, roster, Some(head), |_| Ok(()))?;
            self.roster = roster.clone();
        }
        Ok(())
    }

    /// As in the legacy reader, discard the whole projection on error.
    pub fn replay(&self, mut accept: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        self.checkpoint()?;
        let head = Head::read(&self.store.db)?.ok_or_else(invalid)?;
        head.walk(&self.store.db, empty(&self.store), |control, bytes| {
            if control {
                return Err(invalid());
            }
            accept(bytes)
        })
    }

    pub fn append_batch<W: AsRef<[u8]>>(&mut self, wires: &[W]) -> io::Result<()> {
        if wires.is_empty() {
            return self.checkpoint();
        }
        self.packets(false, wires.iter().map(Ok), None)
    }

    pub fn note_copy(&self, document: &str) -> io::Result<Option<Vec<u8>>> {
        self.checkpoint()?;
        note::read(&self.store.db, document)
    }

    /// Locate independent copies even if their local receipt cannot be decoded.
    pub fn note_documents(&self) -> io::Result<Vec<String>> {
        self.checkpoint()?;
        self.store
            .db
            .prepare("SELECT document FROM note_copy ORDER BY document")
            .map_err(sql)?
            .query_map([], |r| r.get(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)
    }

    /// A copy alone is never evidence that the caller published a change.
    pub fn append_note(&mut self, receipt: &[u8], document: &str, sealed: &[u8]) -> io::Result<()> {
        if !matches!(receipt, [LOCAL_EDIT | LOCAL_DOCUMENT_EDIT, _, ..]) {
            return Err(invalid());
        }
        self.packets(false, [Ok(receipt)], Some((document, sealed)))
    }

    /// Synchronize a synthetic peer process with its parent at a real
    /// transaction boundary. Never enabled in the installed peer.
    #[cfg(feature = "storage-trial")]
    pub fn interrupt_packet(&mut self, committed: bool, stop: fn() -> !) {
        use writer::Boundary::{Applied, Committed};
        self.interrupt = Some((if committed { Committed } else { Applied }, stop));
    }

    pub fn replace_checked(
        &mut self,
        wires: impl IntoIterator<Item = io::Result<impl AsRef<[u8]>>>,
    ) -> io::Result<()> {
        self.packets(true, wires, None)
    }

    fn packets(
        &mut self,
        replace: bool,
        wires: impl IntoIterator<Item = io::Result<impl AsRef<[u8]>>>,
        copy: Option<(&str, &[u8])>,
    ) -> io::Result<()> {
        let old = self.store.ready()?;
        let first = empty(&self.store);
        self.store.write(
            old,
            &self.roster,
            |_at| {
                #[cfg(feature = "storage-trial")]
                if let Some((boundary, stop)) = self.interrupt
                    && boundary == _at
                {
                    stop();
                }
                Ok(())
            },
            |tx| {
                if let Some((document, sealed)) = copy {
                    note::replace(tx, document, sealed)?;
                }
                let current = Head::read(tx)?.ok_or_else(invalid)?;
                let before = if replace {
                    let tip = private_tip(tx, first, current)?;
                    tx.execute("DELETE FROM input", []).map_err(sql)?;
                    Some(tip)
                } else {
                    None
                };
                let base = if replace { first } else { current };
                let mut head = base;
                let mut insert = tx
                    .prepare("INSERT INTO input(ordinal,control,wire) VALUES(?,0,?)")
                    .map_err(sql)?;
                for wire in wires {
                    let wire = wire?;
                    let ordinal = head.next;
                    head.push(ordinal, false, wire.as_ref())?;
                    insert.execute((ordinal, wire.as_ref())).map_err(sql)?;
                }
                if let Some(tip) = before {
                    if private_tip(tx, first, head)? != tip {
                        return Err(invalid());
                    }
                } else {
                    head.check_from(tx, base)?;
                }
                head.save(tx)?;
                Ok(Some(head))
            },
        )
    }

    pub fn close(self) -> io::Result<()> {
        self.store.close()
    }
}

// The selected ID is also the name of the private staging directory.
// A crash can split the files between the two directories, never justify
// replacing a destination or creating a missing piece.
fn install(
    lock: &ProfileLock,
    scope: &Scope<'_>,
    roster: &Roster,
    id: Id,
    mut moved: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let path = lock.dir.join(staging(id));
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_dir() && private(&meta) => (),
        _ => return Err(invalid()),
    }
    note::reject_files(&lock.dir)?;
    let source = ProfileLock::acquire(&path)?;
    check_lock(&source)?;
    let files = [ENVELOPE, DATABASE, WITNESS];
    installation_files(&path)?;
    for name in files {
        if present(&path.join(name))? == present(&lock.dir.join(name))? {
            return Err(invalid());
        }
    }
    for name in [WAL, SHM, ROLLBACK, ALTERNATE, "peer.json", "network.local"] {
        if present(&lock.dir.join(name))? {
            return Err(invalid());
        }
    }
    lock.lock.sync_all()?;
    if present(&lock.dir.join(HEAD))? || present(&lock.dir.join(JOURNAL))? {
        // The selector is now durable. A competing destination file
        // prevents retirement: no generation moves until both are gone.
        unused(lock, scope)?;
        initial_controls(lock, scope, roster, true)?;
        for name in [HEAD, JOURNAL] {
            let old = lock.dir.join(name);
            if present(&old)? {
                fs::remove_file(old)?;
                lock.lock.sync_all()?;
                moved(name)?;
            }
        }
    }
    for name in files {
        if present(&path.join(name))? {
            renameat_with(&source.lock, name, &lock.lock, name, RenameFlags::NOREPLACE)?;
            moved(name)?;
        }
    }
    lock.lock.sync_all()?;
    source.lock.sync_all()?;
    fs::remove_dir(path)?;
    lock.lock.sync_all()
}

fn installation_files(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if ![ENVELOPE, DATABASE, WITNESS]
            .iter()
            .any(|&expected| name == expected)
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_log::database::tests::{founder, key, private_dir};

    #[test]
    fn only_reserved_partial_files_are_disposable() -> io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, symlink};
        let dir = private_dir()?;
        let lock = ProfileLock::acquire(dir.path())?;
        let path = dir.path().join(PREPARING);
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let stage = ProfileLock::acquire(&path)?;
        publish(&stage, DATABASE, b"partial")?;
        publish(
            &stage,
            ".profile.witness.pending-0123456789abcdef",
            b"partial",
        )?;
        drop(stage);
        let other = dir.path().join(".tmpunknown");
        fs::write(&other, b"keep")?;
        symlink(&other, path.join(ENVELOPE))?;
        assert!(Live::pending(&lock).is_err());
        assert!(path.join(DATABASE).exists());
        fs::remove_file(path.join(ENVELOPE))?;
        assert_eq!(Live::pending(&lock)?, None);
        assert!(!path.exists());
        assert_eq!(fs::read(other)?, b"keep");
        Ok(())
    }

    #[test]
    fn interrupted_selection_and_compaction_never_reset_a_writer() -> io::Result<()> {
        let secret = key(4);
        let roster = crate::network_log::database::tests::writer::invite(&founder(&secret), 10);
        let scope = Scope::member(&roster, key(2).verifying_key().to_bytes(), &secret)?;
        for stop in [HEAD, JOURNAL, ENVELOPE, DATABASE, WITNESS] {
            let dir = private_dir()?;
            let acquire = || ProfileLock::acquire(dir.path());
            acquire()?
                .open(scope.identity[2], roster.controls())?
                .pin_initial()?;
            let lock = acquire()?;
            for name in [
                network_log::safe::STREAM,
                crate::network_seal::frame::STREAM,
            ] {
                publish(&lock, name, &scope.identity[3])?;
            }
            let id = Live::prepare(&lock, &scope, &roster)?;
            let profile = serde_json::json!({"local_history":"sqlite","database_id":id});
            publish(&lock, "network.json", profile.to_string().as_bytes())?;
            let interrupted = install(&lock, &scope, &roster, id, |name| {
                if name == stop {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(interrupted.unwrap_err().kind(), io::ErrorKind::Interrupted);
            drop(lock);
            let open = || Live::open(acquire()?, &scope, &roster, id);
            if stop == HEAD {
                let journal = dir.path().join(JOURNAL);
                let original = fs::read(&journal)?;
                File::options()
                    .append(true)
                    .open(&journal)?
                    .write_all(b"tail")?;
                assert!(open().is_err());
                assert!(fs::read(&journal)?.ends_with(b"tail"));
                fs::write(journal, original)?;
            }
            let mut db = open()?;
            db.append_batch(&[b"one", b"two"])?;
            let replacement = [Ok(b"only"), Err(io::ErrorKind::Interrupted.into())];
            assert!(db.replace_checked(replacement).is_err());
            assert!(db.append_batch(&[b"unsafe"]).is_err());
            drop(db);
            let mut db = open()?;
            let mut packets = Vec::new();
            db.replay(|wire| {
                packets.extend_from_slice(wire);
                Ok(())
            })?;
            assert_eq!(packets, b"onetwo");
            let a = [direct::PRIVATE, 1];
            let b = [direct::PRIVATE, 2];
            db.append_batch(&[a, b])?;
            // Even a well-formed replacement cannot drop or reorder
            // private frames under a fresh authenticated checkpoint.
            for wires in [&[a][..], &[b, a]] {
                assert!(db.replace_checked(wires.iter().map(Ok)).is_err());
                drop(db);
                db = open()?;
            }
            let receipt = [LOCAL_EDIT, 3];
            db.append_note(&receipt, "notes", b"private")?;
            assert!(db.replace_checked([Ok(&a), Ok(&b)]).is_err());
            drop(db);
            let mut db = open()?;
            db.replace_checked([Ok(b"only".as_slice()), Ok(&a), Ok(&b), Ok(&receipt)])?;
            db.close()?;
            let db = open()?;
            packets.clear();
            db.replay(|wire| {
                packets.extend_from_slice(wire);
                Ok(())
            })?;
            assert_eq!(packets, [b"only".as_slice(), &a, &b, &receipt].concat());
            assert_eq!(db.note_copy("notes")?.unwrap(), b"private");
            db.close()?;
        }
        Ok(())
    }
}
