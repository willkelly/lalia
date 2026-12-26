use std::fs::{self, DirEntry};
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::manifest::File;

/// The folder `versions` of the Linux download: one folder for each version, and beside it its
/// marks. The rules of the starter are in `doc/design/releases.md`.
#[derive(Clone, Debug)]
pub struct Versions {
    folder: PathBuf,
    /// The running one.
    own: u64,
}

/// Why a version was not loaded. Nothing of it is left, and loading again is safe.
#[derive(Debug)]
pub enum Failed {
    /// The source ended early or failed.
    Source(io::Error),
    /// Size or content are not those of the manifest.
    Damaged,
    /// Another copy of the app loads it right now.
    Busy,
    /// The disk, with its own reason: full, no right to write, or a fault.
    Disk(io::Error),
}

impl From<io::Error> for Failed {
    fn from(why: io::Error) -> Self {
        Self::Disk(why)
    }
}

impl Versions {
    /// Where the running `program` lies, if that is in a download with a starter.
    pub fn of(program: &Path) -> Option<Self> {
        let version = program.parent()?;
        let folder = version.parent()?;
        let own = number(version)?;
        (folder.file_name()? == "versions" && version.join("start.sh").exists()).then(|| Self {
            folder: folder.to_owned(),
            own,
        })
    }

    /// The program that every start goes through.
    pub fn starter(&self) -> PathBuf {
        self.folder.with_file_name("lalia")
    }

    pub fn is_ready(&self, version: u64) -> bool {
        self.at(version, "/start.sh").exists()
    }

    /// The running version works here. From now on the starter never goes back, so this comes
    /// before a change that the older versions cannot read, and that waits if this fails.
    pub fn mark_opened(&self) -> io::Result<()> {
        fs::File::create(self.at(self.own, ".opened"))?.sync_all()?;
        self.sync()
    }

    /// Reads the archive of `version` from `source`, checks it, and only then unpacks it.
    /// `progress` hears how many bytes are here.
    pub fn load(
        &self,
        version: u64,
        file: &File,
        source: impl Read,
        progress: impl FnMut(u64),
    ) -> Result<(), Failed> {
        let part = self.at(version, ".part");
        match fs::create_dir(&part) {
            Err(why) if why.kind() != io::ErrorKind::AlreadyExists => return Err(why.into()),
            _ => {}
        }
        // It ends with this process, however that ends.
        let lock = match fs::File::open(&part) {
            // Another copy has just finished with it.
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Err(Failed::Busy),
            opened => opened?,
        };
        lock.try_lock().map_err(busy)?;
        let done = self.load_in(&part, version, file, source, progress);
        // If this fails, the next start does it.
        let removed = fs::remove_dir_all(&part);
        done?;
        match removed {
            // Another copy finished and removed it, just before this one had the lock.
            Err(why) if why.kind() != io::ErrorKind::NotFound => Err(why.into()),
            _ => Ok(()),
        }
    }

    fn load_in(
        &self,
        part: &Path,
        version: u64,
        file: &File,
        source: impl Read,
        progress: impl FnMut(u64),
    ) -> Result<(), Failed> {
        // Asked only now, because another copy may have just finished.
        if self.is_ready(version) {
            return Ok(());
        }
        // Whoever was here before may have left something.
        for old in fs::read_dir(part)? {
            remove(&old?)?;
        }
        let archive = fetch(&part.join("archive"), file, source, progress)?;
        let app = part.join("app");
        fs::create_dir(&app)?;
        unpack(archive, version, &app)?;
        sync_all(&app)?;
        // One without start.sh, as after unpacking by hand that stopped half way.
        match fs::remove_dir_all(self.at(version, "")) {
            Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why.into()),
            _ => {}
        }
        fs::rename(&app, self.at(version, ""))?;
        self.sync()?;
        Ok(())
    }

    /// Removes what no start needs any more: the older versions, once this one has opened, and
    /// what an ended app had loaded in part. Whatever a running app holds stays.
    ///
    /// The answer holds this version for the running app. Keep it until the end.
    pub fn tidy(&self) -> io::Result<fs::File> {
        let own = fs::File::open(self.at(self.own, ""))?;
        own.lock_shared()?;
        let opened = self.at(self.own, ".opened").exists();
        for entry in fs::read_dir(&self.folder)? {
            let entry = entry?;
            let path = entry.path();
            let part = path.extension().is_some_and(|e| e == "part");
            // Of a mark it is the number of its version.
            let version = number(&path.with_extension(""));
            let older = opened && version.is_some_and(|version| version < self.own);
            if !part && !older || !path.is_dir() {
                continue;
            }
            // Held until it is gone.
            let lock = fs::File::open(&path)?;
            if lock.try_lock().is_err() {
                continue;
            }
            fs::remove_dir_all(&path)?;
            if let (false, Some(version)) = (part, version) {
                for mark in [".opened", ".chosen", ".failed"] {
                    match fs::remove_file(self.at(version, mark)) {
                        Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
                        _ => {}
                    }
                }
            }
        }
        Ok(own)
    }

    fn at(&self, version: u64, rest: &str) -> PathBuf {
        self.folder.join(format!("{version}{rest}"))
    }

    fn sync(&self) -> io::Result<()> {
        fs::File::open(&self.folder)?.sync_all()
    }
}

/// [`Versions::mark_opened`] for the running program, wherever it lies.
pub fn no_way_back() -> io::Result<()> {
    Versions::of(&std::env::current_exe()?).map_or(Ok(()), |versions| versions.mark_opened())
}

/// Only the one spelling that the starter makes itself.
fn number(folder: &Path) -> Option<u64> {
    let name = folder.file_name()?.to_str()?;
    let number: u64 = name.parse().ok()?;
    (number.to_string() == name).then_some(number)
}

fn busy(why: fs::TryLockError) -> Failed {
    match why {
        fs::TryLockError::WouldBlock => Failed::Busy,
        fs::TryLockError::Error(why) => Failed::Disk(why),
    }
}

fn remove(entry: &DirEntry) -> io::Result<()> {
    if entry.file_type()?.is_dir() {
        fs::remove_dir_all(entry.path())
    } else {
        fs::remove_file(entry.path())
    }
}

/// Makes sure that all of it stays after a power cut.
fn sync_all(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_all(&entry.path())?;
        } else {
            fs::File::open(entry.path())?.sync_all()?;
        }
    }
    fs::File::open(folder)?.sync_all()
}

/// Writes the archive and gives it back only if it is the one of the manifest.
fn fetch(
    path: &Path,
    file: &File,
    source: impl Read,
    mut progress: impl FnMut(u64),
) -> Result<fs::File, Failed> {
    let mut archive = fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    let mut hash = Sha256::new();
    // One byte more shows a source that is too long, and no more is ever written.
    let mut source = source.take(file.size.saturating_add(1));
    let (mut here, mut buffer) = (0, vec![0; 256 * 1024]);
    loop {
        let count = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
            Err(why) => return Err(Failed::Source(why)),
        };
        hash.update(&buffer[..count]);
        archive.write_all(&buffer[..count])?;
        here += count as u64;
        progress(here);
    }
    if here != file.size || hash.finalize()[..] != file.sha256 {
        return Err(Failed::Damaged);
    }
    archive.rewind()?;
    Ok(archive)
}

/// The content of `lalia/versions/N` in the archive. The starter and the marks stay as they are.
fn unpack(archive: fs::File, version: u64, app: &Path) -> io::Result<()> {
    let inside = format!("lalia/versions/{version}");
    let mut found = false;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Ok(path) = path.strip_prefix(&inside) else {
            continue;
        };
        if path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        found |= path == Path::new("start.sh");
        if path != Path::new("") {
            entry.unpack(app.join(path))?;
        }
    }
    found.then_some(()).ok_or(io::ErrorKind::InvalidData.into())
}
