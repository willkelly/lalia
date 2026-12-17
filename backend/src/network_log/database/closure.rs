//! Verify the entire selection on every open. Closing drains the WAL;
//! only a new commitment requires an independent checkpoint write.
use super::writer::Boundary;
use super::*;
use crate::network_log::{ALTERNATE, HEAD, JOURNAL};
use rustix::fs::{AtFlags, Dir, openat, unlinkat};

const PENDING: &str = ".profile.witness.pending-";
const SUFFIX: usize = 16;

pub(super) fn pending_name(name: &[u8]) -> bool {
    name.strip_prefix(PENDING.as_bytes()).is_some_and(|suffix| {
        suffix.len() == SUFFIX && suffix.iter().all(u8::is_ascii_alphanumeric)
    })
}

pub(super) fn pending(lock: &ProfileLock) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(PENDING)
        .rand_bytes(SUFFIX)
        .tempfile_in(&lock.dir)
}

// Only after settlement. The reserved namespace includes torn writes;
// none of these files can select a database or repair a missing anchor.
fn reap_pending(lock: &ProfileLock) -> io::Result<bool> {
    let dir = &lock.lock;
    let mut retained = false;
    let mut removed = false;
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if !pending_name(name.to_bytes()) {
            continue;
        }
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = File::from(openat(dir, name, flags, Mode::empty())?);
        if regular(&file.metadata()?).is_err() {
            retained = true;
            continue;
        }
        unlinkat(dir, name, AtFlags::empty())?;
        removed = true;
    }
    if removed {
        dir.sync_all()?;
    }
    Ok(retained)
}

#[test]
fn report_ambiguous_staging_without_following_or_removing_it() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let lock = ProfileLock::acquire(dir)?;
    publish(&lock, "original", b"unrelated")?;
    let original = dir.join("original");
    let path = dir.join(".profile.witness.pending-0123456789abcdef");
    symlink(&original, &path)?;
    assert!(reap_pending(&lock)?);
    assert!(path.is_symlink());
    fs::remove_file(&path)?;
    fs::hard_link(&original, &path)?;
    assert!(reap_pending(&lock)?);
    assert_eq!(original.metadata()?.nlink(), 2);
    fs::remove_file(&path)?;
    fs::copy(&original, &path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
    assert!(reap_pending(&lock)?);
    assert_eq!(fs::read(&path)?, b"unrelated");
    fs::remove_file(path)?;
    assert!(!reap_pending(&lock)?);
    assert_eq!(fs::read(original)?, b"unrelated");
    Ok(())
}

// The peer validates the whole profile. Check the storage barrier here
// as well, including on witness replacement under the same directory lock.
#[derive(serde::Deserialize)]
struct Marker {
    local_history: String,
    database_id: Id,
}

#[derive(Clone, Copy)]
pub(super) struct Selector {
    pub(super) id: Id,
}

impl Selector {
    fn read(dir: &Path, id: Id) -> io::Result<Option<Self>> {
        match dir.join("network.json").symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
            Ok(_) => Ok(Some(Self { id })),
        }
    }

    pub(super) fn check(self, dir: &Path) -> io::Result<()> {
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = File::from(open(dir.join("network.json"), flags, Mode::empty())?);
        let meta = file.metadata()?;
        regular(&meta)?;
        if meta.len() > 128 << 20 {
            return Err(invalid());
        }
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(meta.len() + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != meta.len() || !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(invalid());
        }
        let marker: Marker = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if marker.local_history != "sqlite" || marker.database_id != self.id {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct Main(u64, u64);

fn main_file(meta: &Metadata) -> io::Result<Main> {
    regular(meta)?;
    if meta.len() == 0 {
        return Err(invalid());
    }
    Ok(Main(meta.dev(), meta.ino()))
}

// Even an empty sidecar must disappear on close. A rollback journal
// is never expected in this WAL store.
fn files(lock: &ProfileLock, selector: Option<Selector>) -> io::Result<(Main, bool)> {
    let dir = &lock.dir;
    crate::network_log::require_member_or_pair(dir)?;
    let main = main_file(&dir.join(DATABASE).symlink_metadata()?)?;
    let mut sidecars = false;
    for name in [
        WAL,
        SHM,
        ROLLBACK,
        "network.json",
        "peer.json",
        "network.local",
        HEAD,
        JOURNAL,
        ALTERNATE,
    ] {
        if let Some(marker) = selector.filter(|_| name == "network.json") {
            marker.check(dir)?;
            continue;
        }
        match dir.join(name).symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
            Ok(meta) if matches!(name, WAL | SHM) => {
                regular(&meta)?;
                sidecars = true;
            }
            Ok(_) => return Err(invalid()),
        }
    }
    Ok((main, sidecars))
}

impl Custody {
    pub(super) fn acquire(lock: ProfileLock, scope: &Scope<'_>, id: Id) -> io::Result<(Self, Key)> {
        check_lock(&lock)?;
        let selector = Selector::read(&lock.dir, id)?;
        // Pin the inode through final publication, even across unlink.
        // O_PATH avoids acquiring or releasing SQLite's POSIX locks.
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let main = File::from(openat(&lock.lock, DATABASE, flags, Mode::empty())?);
        let (path, _) = files(&lock, selector)?;
        if main_file(&main.metadata()?)? != path {
            return Err(invalid());
        }
        let sealed = read_seal(&lock.dir.join(WITNESS))?;
        let binding = scope.binding(id)?;
        let wrapped = read_seal(&lock.dir.join(ENVELOPE))?;
        let key = scope
            .key(WRAP_KEY)
            .unwrap(Aad::from(binding.clone()), &wrapped)?;
        Ok((
            Self {
                lock,
                selector,
                main,
                binding,
                witness: scope.key(WITNESS_KEY),
                sealed,
                envelope: blake3::hash(&wrapped),
            },
            key,
        ))
    }

    pub(super) fn check_files(&self) -> io::Result<bool> {
        check_lock(&self.lock)?;
        let (main, sidecars) = files(&self.lock, self.selector)?;
        if main != main_file(&self.main.metadata()?)? {
            return Err(invalid());
        }
        Ok(sidecars)
    }

    pub(super) fn begin(
        &mut self,
        key: Key,
        mut boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<(Connection, Id)> {
        let old = self.checkpoint()?;
        let had_sidecars = self.check(old)?;
        let db = connect(&self.lock.dir, &key, false)?;
        drop(key);
        self.check_files()?;
        // Identify a retired trial before looking for its legacy files.
        // SQLite can create empty sidecars just to read the schema. Only
        // release those created here, never checkpoint an existing WAL.
        let selected = verify(&db, &self.binding).and_then(|id| {
            if self.selector.is_some() {
                note::reject_files(&self.lock.dir)?;
            }
            Ok(id)
        });
        let selected = match selected {
            Err(error) if !had_sidecars && connection::wal_len(&self.lock.dir)? == 0 => {
                connection::close(&self.lock.dir, db)?;
                return Err(error);
            }
            result => result?,
        };
        input::verify_prefix(&db)?;
        note::verify(&db)?;
        if old == selected {
            self.lock.lock.sync_all()?;
        } else {
            // Only one FULL commit can precede the marker.
            let successor = "SELECT 1 FROM head WHERE previous=?";
            if !db
                .prepare(successor)
                .map_err(sql)?
                .exists([old])
                .map_err(sql)?
            {
                return Err(invalid());
            }
            connection::checkpoint(&self.lock.dir, &db)?;
            self.replace(old, selected, &mut boundary)?;
        }
        self.check(selected)?;
        if reap_pending(&self.lock)? {
            eprintln!("Local storage: unexpected witness staging entries kept");
        }
        Ok((db, selected))
    }

    // Private to the driver. A live caller must first complete mandatory
    // recovery and drain workers, independent barriers and body leases.
    pub(super) fn finish(self, db: Connection, selected: Id) -> io::Result<()> {
        self.check(selected)?;
        if verify(&db, &self.binding)? != selected {
            return Err(invalid());
        }
        connection::close(&self.lock.dir, db)?;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = File::from(openat(&self.lock.lock, DATABASE, flags, Mode::empty())?);
        if main_file(&file.metadata()?)? != main_file(&self.main.metadata()?)? {
            return Err(invalid());
        }
        file.sync_all()?;
        self.lock.lock.sync_all()?;
        if self.check(selected)? {
            return Err(invalid());
        }
        Ok(())
    }
}
