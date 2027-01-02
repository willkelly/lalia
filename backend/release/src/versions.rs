use std::fs::{self, DirEntry};
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::manifest::{File, MAX_LEN};
use crate::update::Offer;
use crate::{Built, Choice, Keys, Manifest};

const PROGRAM: &str = if cfg!(windows) {
    "lalia.exe"
} else {
    "start.sh"
};
const RECEIPT: &str = ".release";

/// The folder `versions` of the download: one folder for each version, and beside it its
/// marks. The rules of the starter are in `doc/design/releases.md`.
#[derive(Clone, Debug)]
pub struct Versions {
    folder: PathBuf,
    /// The running one.
    own: u64,
    #[cfg(windows)]
    in_app: bool,
    mac: Option<Mac>,
}

#[cfg(windows)]
fn windows_number(folder: &Path) -> Option<u64> {
    let text = fs::read_to_string(folder.join("lalia-release-number")).ok()?;
    let n = text.trim().parse::<u64>().ok()?;
    (text.trim() == n.to_string()).then_some(n)
}

#[derive(Clone, Debug)]
struct Mac {
    place: PathBuf,
    running: PathBuf,
}

fn bundle_number(bundle: &Path) -> Option<u64> {
    fs::read_to_string(bundle.join("Contents/Resources/lalia-release-number"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

impl Mac {
    /// The place may be read-only even when Application Support is writable.
    /// Use disposable siblings. Never move the installed program as a probe.
    fn probe(&self) -> io::Result<()> {
        let parent = self.place.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let a = parent.join(format!(".lalia-{}-a", std::process::id()));
        let b = parent.join(format!(".lalia-{}-b", std::process::id()));
        fs::create_dir(&a)?;
        let result = fs::create_dir(&b).and_then(|()| fs::remove_dir(&b));
        fs::remove_dir(a)?;
        result
    }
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
        #[cfg(target_os = "macos")]
        if program.ends_with("Contents/MacOS/Lalia") {
            let running = program.ancestors().nth(3)?.to_owned();
            let own = bundle_number(&running)?;
            let folder = PathBuf::from(std::env::var_os("LALIA_VERSIONS")?);
            let place = PathBuf::from(std::env::var_os("LALIA_PLACE")?);
            return Some(Self {
                folder,
                own,
                mac: Some(Mac { place, running }),
            });
        }
        let version = program.parent()?;
        let folder = version.parent()?;
        #[cfg(windows)]
        if version.file_name()? == "app" && folder.join("lalia.exe").is_file() {
            return Some(Self {
                folder: folder.join("versions"),
                own: windows_number(version)?,
                in_app: true,
                mac: None,
            });
        }
        let own = number(version)?;
        #[cfg(windows)]
        if windows_number(version) != Some(own) {
            return None;
        }
        (folder.file_name()? == "versions" && version.join(PROGRAM).is_file()).then(|| Self {
            folder: folder.to_owned(),
            own,
            #[cfg(windows)]
            in_app: false,
            mac: None,
        })
    }

    /// The program that every start goes through.
    pub fn starter(&self) -> PathBuf {
        if let Some(mac) = &self.mac {
            return mac.running.join("Contents/Helpers/lalia-mac-start");
        }
        self.folder
            .with_file_name(if cfg!(windows) { "lalia.exe" } else { "lalia" })
    }

    pub fn restart(&self) -> io::Result<()> {
        let mut command = std::process::Command::new(self.starter());
        #[cfg(windows)]
        command
            .current_dir(self.folder.parent().ok_or(io::ErrorKind::InvalidInput)?)
            .env("LALIA_RESTART", std::process::id().to_string());
        if let Some(mac) = &self.mac {
            command.arg(std::process::id().to_string()).arg(&mac.place);
        }
        command.spawn()?;
        Ok(())
    }

    fn program(&self) -> &'static str {
        if self.mac.is_some() {
            "Lalia.app/Contents/MacOS/Lalia"
        } else {
            PROGRAM
        }
    }

    pub fn is_ready(&self, version: u64) -> bool {
        let path = self.at(version, "");
        #[cfg(windows)]
        if windows_number(&path) != Some(version) {
            return false;
        }
        path.join(self.program()).is_file()
            && (self.mac.is_none() || bundle_number(&path.join("Lalia.app")) == Some(version))
    }

    pub fn number(&self) -> u64 {
        self.own
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn place_folder(&self) -> &Path {
        self.mac
            .as_ref()
            .and_then(|mac| mac.place.parent())
            .unwrap_or(&self.folder)
    }

    pub fn failed(&self, number: u64) -> bool {
        self.at(number, ".failed").exists() && !self.at(number, ".chosen").exists()
    }

    fn receipt(&self, number: u64) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(self.at(number, "").join(RECEIPT))
            .ok()?
            .take(MAX_LEN as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        Some(bytes)
    }

    /// The receipt only tells two releases of one number apart. This version may be one of
    /// the chosen key and not have that key in its own list.
    pub fn installed(&self, built: &Built, choice: &Choice) -> Option<Manifest> {
        let receipt = self.receipt(self.own)?;
        let release = crate::open(&receipt, choice.keys(built))
            .or_else(|_| crate::open(&receipt, &built.keys))
            .ok()?;
        (release.number == self.own && release.commit == built.commit).then_some(release)
    }

    /// A directory alone (for example a half-finished manual copy) is no
    /// evidence of a completed update. Recheck the signed receipt inside it.
    pub fn waiting(
        &self,
        built: &Built,
        choice: &Choice,
        system: &str,
    ) -> io::Result<Option<Offer>> {
        let installed = self.installed(built, choice);
        let mut ready: Option<Offer> = None;
        for n in self.newer()? {
            if self.failed(n) || !self.is_ready(n) {
                continue;
            }
            if let Some(bytes) = self.receipt(n)
                && let Ok(offer) = Offer::check(built, choice, installed.as_ref(), system, bytes)
                && offer.number() == n
                && ready.as_ref().is_none_or(|r| n > r.number())
            {
                ready = Some(offer);
            }
        }
        Ok(ready)
    }

    fn newer(&self) -> io::Result<Vec<u64>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.folder)? {
            found.extend(number(&entry?.path()).filter(|n| *n > self.own));
        }
        Ok(found)
    }

    /// Whether the folder of `version` needs no loading: it is complete, and came with
    /// this receipt or has opened already.
    fn holds(&self, version: u64, receipt: Option<&[u8]>) -> io::Result<bool> {
        Ok(self.is_ready(version)
            && (receipt.is_none()
                || self.receipt(version).as_deref() == receipt
                || self.at(version, ".opened").try_exists()?))
    }

    pub(crate) fn holds_offer(&self, offer: &Offer) -> bool {
        self.holds(offer.number(), Some(offer.object()))
            .is_ok_and(|holds| holds)
    }

    pub(crate) fn has_opened(&self) -> bool {
        self.at(self.own, ".opened").exists()
    }

    /// The loaded versions that none of `keys` signed, each with its lock. One that has
    /// opened never goes back, and another copy holds the lock of one that runs. What a hand
    /// has unpacked has no receipt, and is not among them either.
    fn unsigned(&self, keys: Option<&Keys>) -> io::Result<Vec<(u64, fs::File)>> {
        let unsigned = |n| {
            let signed = |receipt: Vec<u8>| keys.is_some_and(|k| crate::open(&receipt, k).is_ok());
            let unsigned = self.receipt(n).is_some_and(|receipt| !signed(receipt));
            Ok::<_, io::Error>(unsigned && !self.at(n, ".opened").try_exists()?)
        };
        let mut found = Vec::new();
        for n in self.newer()? {
            if !unsigned(n)? {
                continue;
            }
            let lock = match lock_file(&self.at(n, "")) {
                // Another copy has just deleted it.
                Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
                opened => opened?,
            };
            // Or it has replaced it just before.
            if lock.try_lock().is_ok() && unsigned(n)? {
                found.push((n, lock));
            }
        }
        Ok(found)
    }

    /// No start takes a loaded version any more that none of `keys` signed.
    pub(crate) fn unchoose_unsigned(&self, keys: Option<&Keys>) -> io::Result<()> {
        for (n, _lock) in self.unsigned(keys)? {
            self.unmark(n, ".chosen")?;
        }
        Ok(())
    }

    /// The same, and then it is deleted. All marks go first: one without its folder would
    /// put aside, or choose, the next version with this number. Then the receipts: what a
    /// stop leaves of a folder is no version, and loading replaces it.
    pub(crate) fn drop_unsigned(&self, keys: &Keys) -> io::Result<()> {
        let unsigned = self.unsigned(Some(keys))?;
        for mark in [".chosen", ".failed"] {
            for (n, _lock) in &unsigned {
                self.unmark(*n, mark)?;
            }
        }
        for (n, _lock) in &unsigned {
            let folder = self.at(*n, "");
            fs::remove_file(folder.join(RECEIPT))?;
            fs::remove_dir_all(folder)?;
        }
        Ok(())
    }

    fn unmark(&self, version: u64, mark: &str) -> io::Result<()> {
        match fs::remove_file(self.at(version, mark)) {
            Err(why) if why.kind() != io::ErrorKind::NotFound => Err(why),
            _ => Ok(()),
        }
    }

    fn choice(&self, number: u64) -> io::Result<PathBuf> {
        if number <= self.own || !self.is_ready(number) || self.failed(number) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(self.at(number, ".chosen"))
    }

    /// Discover a read-only or full folder while the window can stay open.
    /// The starter ignores this name, even if the process dies here.
    pub fn try_choice(&self, number: u64) -> io::Result<()> {
        let chosen = self.choice(number)?;
        if let Some(mac) = &self.mac {
            mac.probe()?;
        }
        if chosen.try_exists()? {
            fs::File::options().write(true).open(chosen)?;
        }
        let probe = self.at(number, &format!(".try-{}", std::process::id()));
        let written = fs::File::create_new(&probe)?.sync_all();
        fs::remove_file(probe)?;
        written?;
        self.sync()
    }

    pub fn choose(&self, number: u64) -> io::Result<()> {
        fs::File::create(self.choice(number)?)?.sync_all()?;
        self.sync()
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
        self.stage(version, file, source, progress, None, || true)
    }

    pub fn load_offer(
        &self,
        offer: &Offer,
        source: impl Read,
        progress: impl FnMut(u64),
        wanted: impl Fn() -> bool,
    ) -> Result<(), Failed> {
        self.stage(
            offer.number(),
            offer.file(),
            source,
            progress,
            Some(offer.object()),
            wanted,
        )
    }

    fn stage(
        &self,
        version: u64,
        file: &File,
        source: impl Read,
        progress: impl FnMut(u64),
        receipt: Option<&[u8]>,
        wanted: impl Fn() -> bool,
    ) -> Result<(), Failed> {
        if version <= self.own || self.failed(version) {
            return Err(Failed::Damaged);
        }
        let part = self.at(version, ".part");
        match fs::create_dir(&part) {
            Err(why)
                if why.kind() == io::ErrorKind::AlreadyExists
                    && !part.symlink_metadata()?.is_dir() =>
            {
                return Err(why.into());
            }
            Err(why) if why.kind() != io::ErrorKind::AlreadyExists => return Err(why.into()),
            _ => {}
        }
        // It ends with this process, however that ends.
        let lock = match lock_file(&part) {
            // Another copy has just finished with it.
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Err(Failed::Busy),
            opened => opened?,
        };
        lock.try_lock().map_err(busy)?;
        let done = (|| {
            // Another copy may have finished while this one was starting.
            if self.holds(version, receipt)? {
                return Ok(());
            }
            for old in fs::read_dir(&part)? {
                remove(&old?)?;
            }
            let archive = fetch(&part.join("archive"), file, source, progress)?;
            let app = part.join("app");
            fs::create_dir(&app)?;
            unpack(
                archive,
                version,
                &app,
                &wanted,
                self.program(),
                self.mac.is_some(),
            )?;
            #[cfg(windows)]
            if windows_number(&app) != Some(version) {
                return Err(Failed::Damaged);
            }
            #[cfg(target_os = "macos")]
            if self.mac.is_some() {
                let bundle = app.join("Lalia.app");
                if bundle_number(&bundle) != Some(version)
                    || !bundle.join("Contents/Helpers/lalia-mac-start").is_file()
                    || !std::process::Command::new("/usr/bin/codesign")
                        .args(["--verify", "--deep", "--strict", "--all-architectures"])
                        .arg(bundle)
                        .output()?
                        .status
                        .success()
                {
                    return Err(Failed::Damaged);
                }
            }
            if let Some(bytes) = receipt {
                fs::File::create_new(app.join(RECEIPT))?.write_all(bytes)?;
            }
            sync_all(&app)?;
            if !wanted() {
                return Err(Failed::Source(io::ErrorKind::Interrupted.into()));
            }
            // Repair a partial manual copy or a damaged receipt, but never
            // replace a running program or one the starter can already pick.
            let destination = self.at(version, "");
            if destination.try_exists()? {
                let existing = lock_file(&destination)?;
                existing.try_lock().map_err(busy)?;
                if self.at(version, ".opened").try_exists()?
                    || self.at(version, ".chosen").try_exists()?
                {
                    return Err(Failed::Busy);
                }
                fs::remove_dir_all(&destination)?;
            }
            fs::rename(&app, destination)?;
            self.sync()?;
            Ok(())
        })();
        // If this fails, the next start does it.
        let removed = fs::remove_dir_all(&part);
        done?;
        match removed {
            // Another copy finished and removed it, just before this one had the lock.
            Err(why) if why.kind() != io::ErrorKind::NotFound => Err(why.into()),
            _ => Ok(()),
        }
    }

    /// Removes what no start needs any more: the older versions, once this one has opened, and
    /// what an ended app had loaded in part. Whatever a running app holds stays.
    ///
    /// The answer holds this version for the running app. Keep it until the end.
    pub fn tidy(&self) -> io::Result<fs::File> {
        let own = match &self.mac {
            Some(mac) => lock_file(&mac.running)?,
            None => lock_file(&self.at(self.own, ""))?,
        };
        #[cfg(windows)]
        own.try_lock_shared()?;
        #[cfg(not(windows))]
        own.lock_shared()?;
        let opened = self.at(self.own, ".opened").exists();
        #[cfg(windows)]
        if opened && self.in_app {
            // A manual repair of this number displaced the old copy.
            let _ = fs::remove_dir_all(self.folder.join("app.parked"));
        }
        for entry in fs::read_dir(&self.folder)? {
            let entry = entry?;
            let path = entry.path();
            #[cfg(windows)]
            if path.extension().is_some_and(|e| e == "retired")
                && number(&path.with_extension("")).is_some()
                && entry.file_type()?.is_dir()
            {
                let _ = fs::remove_dir_all(&path);
                continue;
            }
            let part = path.extension().is_some_and(|e| e == "part");
            // Of a mark it is the number of its version.
            let version = if part {
                number(&path.with_extension(""))
            } else {
                number(&path)
            };
            let Some(version) = version else { continue };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let bundle = path.join("Lalia.app");
            let mac = !part && self.mac.is_some();
            let actual = if mac {
                bundle_number(&bundle)
            } else {
                Some(version)
            };
            // An interrupted cleanup can leave only the receipt or part
            // of a bundle without its number. Then go by the folder.
            let older = opened && actual.unwrap_or(version) < self.own;
            if !part && !older {
                continue;
            }
            // Held until it is gone.
            let lock = match lock_file(&path) {
                Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
                file => file?,
            };
            if lock.try_lock().is_err() {
                continue;
            }
            let _bundle = if mac {
                // The helper locks the numbered folder and the runner locks
                // its bundle. A swap can change which version lives here.
                match lock_file(&bundle) {
                    Ok(file) => {
                        if file.try_lock().is_err() || bundle_number(&bundle) != actual {
                            continue;
                        }
                        Some(file)
                    }
                    Err(why) if why.kind() == io::ErrorKind::NotFound => None,
                    Err(why) => return Err(why),
                }
            } else {
                None
            };
            if mac && version >= self.own {
                // Only the old bundle goes. Its folder holds our receipt.
                fs::remove_dir_all(&bundle)?;
                continue;
            }
            #[cfg(windows)]
            if !part {
                // Only the proved app can retire its way back. Rename
                // before removing any files: even a copy that has yet
                // to take its lock holds its working directory open.
                if !self.in_app {
                    continue;
                }
                let retired = path.with_extension("retired");
                if fs::rename(&path, &retired).is_err() {
                    continue;
                }
                let _ = fs::remove_dir_all(retired);
            }
            if !cfg!(windows) || part {
                fs::remove_dir_all(&path)?;
            }
            if !part && version < self.own {
                for mark in [".opened", ".chosen", ".failed", ".ended"] {
                    self.unmark(version, mark)?;
                }
            }
        }
        Ok(own)
    }

    fn at(&self, version: u64, rest: &str) -> PathBuf {
        #[cfg(windows)]
        if self.in_app && version == self.own && rest.is_empty() {
            return self.folder.with_file_name("app");
        }
        self.folder.join(format!("{version}{rest}"))
    }

    pub(crate) fn sync(&self) -> io::Result<()> {
        sync_folder(&self.folder)
    }
}

// On Windows a file handle on a directory cannot be locked or flushed.
// Keep one permanent lock file beside each folder: unlinking it after
// unlock would let two handles lock different files for the same name.
fn lock_file(folder: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    return fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.with_added_extension("lock"));
    #[cfg(not(windows))]
    fs::File::open(folder)
}

fn sync_folder(folder: &Path) -> io::Result<()> {
    if !cfg!(windows) {
        fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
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
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_all(&entry.path())?;
        } else if kind.is_file() {
            fs::File::options()
                .read(true)
                .write(cfg!(windows))
                .open(entry.path())?
                .sync_all()?;
        }
    }
    sync_folder(folder)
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
pub(super) fn unpack(
    archive: fs::File,
    version: u64,
    app: &Path,
    wanted: &impl Fn() -> bool,
    program: &str,
    bundle: bool,
) -> io::Result<()> {
    let inside = format!("lalia/versions/{version}");
    let mut found = false;
    #[cfg(unix)]
    let mut links = Vec::new();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in archive.entries()? {
        if !wanted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let kind = entry.header().entry_type();
        if !(kind.is_dir() || kind.is_file() || (cfg!(unix) && bundle && kind.is_symlink())) || path.components().any(|c| {
            !matches!(c, Component::Normal(name) if !cfg!(windows) || name.to_str().is_some_and(windows_name))
        }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Ok(path) = path.strip_prefix(&inside) else {
            continue;
        };
        if path == Path::new("") && kind.is_dir() {
            continue;
        }
        let out = app.join(path);
        if kind.is_dir() {
            fs::create_dir_all(out)?;
        } else {
            fs::create_dir_all(out.parent().ok_or(io::ErrorKind::InvalidData)?)?;
            #[cfg(unix)]
            if kind.is_symlink() {
                let target = entry.link_name()?.ok_or(io::ErrorKind::InvalidData)?;
                if target.is_absolute() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                links.push((out, target.into_owned()));
                continue;
            }
            found |= path == Path::new(program);
            let mut file = fs::File::create_new(out)?;
            io::copy(&mut entry, &mut file)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = entry.header().mode()? & 0o777;
                file.set_permissions(fs::Permissions::from_mode(mode))?;
            }
        }
    }
    // All parents are real directories at this point. Creating a link
    // cannot replace a file, a directory or an earlier link. Resolve the
    // whole chain before making the version visible to the starter.
    #[cfg(unix)]
    if !links.is_empty() {
        let root = app.canonicalize()?;
        for (path, target) in &links {
            std::os::unix::fs::symlink(target, path)?;
        }
        for (path, _) in links {
            if !path.canonicalize()?.starts_with(&root) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    found.then_some(()).ok_or(io::ErrorKind::InvalidData.into())
}

pub(super) fn windows_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !name.ends_with(['.', ' '])
        && !name.contains([':', '\\', '<', '>', '"', '|', '?', '*'])
        && !name.chars().any(char::is_control)
        && !matches!(
            stem.as_str(),
            "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
        })
}

#[cfg(windows)]
#[test]
fn windows_marks_and_receipt_follow_the_program_from_either_folder() {
    let root = tempfile::tempdir().unwrap();
    let starter = root.path().join("lalia.exe");
    let folder = root.path().join("versions");
    let app = root.path().join("app");
    fs::write(&starter, "").unwrap();
    for n in ["4", "5", "6"] {
        let dir = folder.join(n);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PROGRAM), "").unwrap();
        fs::write(dir.join("lalia-release-number"), n).unwrap();
        fs::write(dir.join(RECEIPT), n).unwrap();
    }
    let five = folder.join("5");
    let old = Versions::of(&folder.join("4/lalia.exe")).unwrap();
    old.mark_opened().unwrap();
    let running = old.tidy().unwrap();
    fs::write(five.join("lalia-release-number"), "4").unwrap();
    assert!(Versions::of(&five.join(PROGRAM)).is_none());
    fs::write(five.join("lalia-release-number"), "5").unwrap();
    let waiting = Versions::of(&five.join(PROGRAM)).unwrap();
    assert_eq!(waiting.starter(), starter);
    assert_eq!(waiting.number(), 5);
    fs::rename(five, &app).unwrap();
    fs::create_dir(folder.join("app.parked")).unwrap();
    let active = Versions::of(&app.join(PROGRAM)).unwrap();
    assert_eq!(active.number(), 5);
    assert_eq!(active.starter(), starter);
    assert_eq!(active.receipt(5).unwrap(), b"5");
    active.tidy().unwrap();
    assert!(folder.join("app.parked").exists());
    active.mark_opened().unwrap();
    active.tidy().unwrap();
    assert!(folder.join("4").exists());
    assert!(!folder.join("app.parked").exists());
    drop(running);
    active.tidy().unwrap();
    assert!(!folder.join("4").exists());
    assert!(!folder.join("4.opened").exists());
    assert!(folder.join("5.opened").exists());
    assert!(active.is_ready(5) && active.is_ready(6));
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exchange_leaves_the_older_bundle_under_the_new_number() {
        let root = tempfile::tempdir().unwrap();
        let place = root.path().join("Lalia.app");
        let folder = root.path().join("lalia-versions");
        let old = folder.join("5/Lalia.app");
        for (path, n) in [(&place, "5"), (&old, "4")] {
            fs::create_dir_all(path.join("Contents/Resources")).unwrap();
            fs::write(path.join("Contents/Resources/lalia-release-number"), n).unwrap();
        }
        let mac = Mac {
            place: place.clone(),
            running: place,
        };
        mac.probe().unwrap();
        let mut versions = Versions {
            folder,
            own: 5,
            mac: Some(mac),
        };
        let held = lock_file(&old).unwrap();
        held.lock_shared().unwrap();
        fs::write(versions.at(5, "").join(RECEIPT), b"release 5").unwrap();
        versions.mark_opened().unwrap();
        versions.tidy().unwrap();
        assert!(old.exists());
        drop(held);
        fs::create_dir(versions.at(4, "")).unwrap();
        fs::write(versions.at(4, "").join(RECEIPT), b"release 4").unwrap();
        versions.tidy().unwrap();
        assert!(!versions.at(4, "").exists());
        assert!(!old.exists());
        assert!(versions.at(5, ".opened").exists());
        assert_eq!(versions.receipt(5).unwrap(), b"release 5");
        // Or a stop partway through the removal, after the number went.
        fs::create_dir_all(old.join("Contents/Resources")).unwrap();
        fs::write(old.join("Contents/remaining"), b"part").unwrap();
        versions.tidy().unwrap();
        assert!(old.exists());
        versions.own = 6;
        versions.mark_opened().unwrap();
        let held = lock_file(&old).unwrap();
        held.lock_shared().unwrap();
        versions.tidy().unwrap();
        assert!(old.exists());
        drop(held);
        versions.tidy().unwrap();
        assert!(!versions.at(5, "").exists());
        assert!(!versions.at(5, ".opened").exists());
    }
}
