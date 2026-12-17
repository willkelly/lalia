//! A recovery is never public until the directory rename. On retry, discard
//! only the unpublished files described by this destination's durable intent.
use super::*;
use std::{fs::File, path::PathBuf};

const RESULT: &str = "network.recovery-result";

pub(super) fn saved_reply(dir: &Path) -> Result<Reply> {
    read_json(&private_file(&dir.join(RESULT), false)?)
}

const KEYS: &str = "network.history-keys";
const FILES: [&str; 9] = [
    "identity",
    DEVICE,
    RECIPIENT,
    ROOT,
    "network.archive",
    "network.stream",
    "network.general.stream",
    RESULT,
    PROFILE,
];

pub(super) struct Fresh {
    pub identity: SecretKey,
    pub signing: SigningKey,
    pub recipient: Secret,
    pub root: SigningKey,
}

pub(super) struct Replacement {
    pub profile: Vec<u8>,
    pub reply: Vec<u8>,
    pub generation: Id,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    destination: Id,
    nonce: Id,
    initial: Id,
    history: BTreeSet<Id>,
    files: Option<[Id; FILES.len()]>,
}

impl Intent {
    // No path from disk is ever joined to the parent. Even a copied intent
    // must not address a different destination's live stage.
    fn path(&self, parent: &Path) -> PathBuf {
        let id = blake3::keyed_hash(&self.destination, &self.nonce);
        parent.join(format!(".lalia-recover-{id}"))
    }
}

pub(super) struct Reservation<'a> {
    dir: PathBuf,
    parent: &'a Path,
    destination: Id,
    marker: PathBuf,
    _lock: File,
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn empty_destination(dir: &Path) -> Result<()> {
    if let Some(m) = metadata(dir)?
        && (!m.is_dir() || fs::read_dir(dir)?.next().is_some())
    {
        return Err("choose a new empty network profile".into());
    }
    Ok(())
}

fn private_file(path: &Path, lock: bool) -> Result<File> {
    let mut options = File::options();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits().try_into()?);
    }
    if metadata(path)?.is_some_and(|m| !m.is_file()) {
        return Err("invalid recovery file".into());
    }
    let file = options.open(path)?;
    private(file)
}

fn private(file: File) -> Result<File> {
    let m = file.metadata()?;
    if !m.is_file() {
        return Err("invalid recovery file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 || m.mode() & 0o077 != 0 {
            return Err("linked or nonprivate recovery file".into());
        }
    }
    Ok(file)
}

impl<'a> Reservation<'a> {
    pub(super) fn take(dir: &'a Path) -> Result<Self> {
        let name = dir.file_name().ok_or("missing recovery destination")?;
        let parent = crate::parent_dir(dir);
        // Inspect components before creating missing parents. In particular,
        // a symlink followed by a missing child must not redirect creation.
        let mut component = PathBuf::new();
        for part in parent.components() {
            component.push(part);
            if metadata(&component)?.is_some_and(|m| !m.is_dir()) {
                return Err("invalid recovery parent".into());
            }
        }
        fs::create_dir_all(parent)?;
        let dir = parent.join(name);
        let id = blake3::hash(name.as_encoded_bytes());
        // Never unlink the lock: another opener could already hold a handle
        // to the old inode when a new recovery creates its replacement.
        let lock = private_file(&parent.join(format!(".lalia-recovery-{id}.lock")), true)?;
        lock.try_lock()?;
        empty_destination(&dir)?;
        let reservation = Self {
            dir,
            parent,
            destination: *id.as_bytes(),
            marker: parent.join(format!(".lalia-recovery-{id}.pending")),
            _lock: lock,
        };
        reservation.discard()?;
        Ok(reservation)
    }

    fn discard(&self) -> Result<()> {
        if metadata(&self.marker)?.is_none() {
            return Ok(());
        }
        let intent: Intent = read_json(&private_file(&self.marker, false)?)?;
        if intent.destination != self.destination || !intent.history.contains(&intent.initial) {
            return Err("invalid recovery intent for this destination".into());
        }
        let path = intent.path(self.parent);
        if let Some(m) = metadata(&path)? {
            if !m.is_dir() {
                return Err("invalid recovery stage".into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if m.mode() & 0o077 != 0 {
                    return Err("recovery stage is not private".into());
                }
            }
            intent.discard_files(&path)?;
            fs::remove_dir(path)?;
        }
        // A crash during deletion can leave any subset of the original files.
        self.finish()
    }

    fn finish(&self) -> Result<()> {
        sync_dir(self.parent)?;
        fs::remove_file(&self.marker)?;
        sync_dir(self.parent)?;
        Ok(())
    }

    fn begin(&self, initial: Id, history: BTreeSet<Id>) -> Result<Intent> {
        let intent = Intent {
            destination: self.destination,
            nonce: rand::random(),
            initial,
            history,
            files: None,
        };
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(intent.path(self.parent))?;
        publish(
            &self.marker,
            stage(&self.marker, &serde_json::to_vec(&intent)?)?,
        )?;
        Ok(intent)
    }

    pub(super) fn install(
        self,
        initial: Id,
        history: BTreeSet<Id>,
        build: impl FnOnce(&Path, &Fresh) -> Result<Replacement>,
    ) -> Result<Vec<u8>> {
        let intent = self.begin(initial, history)?;
        let path = intent.path(self.parent);
        let result = self.prepare(intent, build).and_then(|reply| {
            empty_destination(&self.dir)?;
            #[cfg(windows)]
            if metadata(&self.dir)?.is_some() {
                fs::remove_dir(&self.dir)?;
            }
            fs::rename(&path, &self.dir)?;
            Ok(reply)
        });
        if result.is_err() {
            self.discard()?;
        } else {
            // Pin the installation (including the saved reply) before
            // forgetting the intent or writing stdout.
            self.finish()?;
        }
        result
    }

    fn prepare(
        &self,
        mut intent: Intent,
        build: impl FnOnce(&Path, &Fresh) -> Result<Replacement>,
    ) -> Result<Vec<u8>> {
        let path = intent.path(self.parent);
        // Unlike new_device, prepare all the bytes before publishing any
        // so that even a partially written profile can be recognized.
        let device = Fresh {
            identity: SecretKey::generate(),
            signing: SigningKey::from_bytes(&Zeroizing::new(rand::random())),
            recipient: Secret::generate()?,
            root: SigningKey::from_bytes(&Zeroizing::new(rand::random())),
        };
        let Replacement {
            profile,
            reply,
            generation,
        } = build(&path, &device)?;
        intent.history.insert(generation);
        let identity = Zeroizing::new(device.identity.to_bytes());
        let archive = Zeroizing::new(rand::random::<Id>());
        let stream = device.signing.verifying_key().to_bytes();
        let files: [&[u8]; FILES.len()] = [
            &*identity,
            device.signing.as_bytes(),
            device.recipient.as_bytes(),
            device.root.as_bytes(),
            &*archive,
            &stream,
            &stream,
            &reply,
            &profile,
        ];
        intent.files = Some(files.map(|bytes| *blake3::hash(bytes).as_bytes()));
        stage(&self.marker, &serde_json::to_vec(&intent)?)?.persist(&self.marker)?;
        sync_dir(self.parent)?;
        // The directory itself is staged. Avoid introducing additional
        // random temporary filenames that a retry could not recognize.
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        for (name, bytes) in FILES.into_iter().zip(files) {
            let mut file = options.open(path.join(name))?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        sync_dir(&path)?;
        Ok(reply)
    }
}

impl Intent {
    // Check the entire tree before removing anything. Never recurse into
    // unknown directories or infer ownership from a temporary file prefix.
    fn discard_files(&self, path: &Path) -> Result<()> {
        let dir = Folder::open(path)?;
        let names = dir.entries()?;
        let mut keys = None;
        for name in &names {
            match name.as_str() {
                KEYS => {
                    let history = dir.history()?;
                    let mut generations = history.entries()?;
                    let mut fresh = None;
                    for (index, key) in generations.iter().enumerate() {
                        let public = history_public(history.file(key)?)?;
                        if *key != hex::encode(public) || public == self.initial {
                            return Err("unexpected staged history key".into());
                        }
                        // reset writes exactly one newly generated key last.
                        // Its public ID isn't available until reset returns.
                        if !self.history.contains(&public) {
                            if self.files.is_some() || fresh.is_some() {
                                return Err("unrecognized recovery generation".into());
                            }
                            fresh = Some(index);
                        }
                    }
                    if let Some(index) = fresh {
                        // Before the new key can exist, all old keys must be
                        // present. Remove it first to preserve this invariant.
                        if !names.iter().any(|n| n == HISTORY)
                            || generations.len() != self.history.len()
                        {
                            return Err("incomplete staged history".into());
                        }
                        generations.swap(0, index);
                    }
                    keys = Some((history, generations));
                }
                HISTORY if history_public(dir.file(name)?)? == self.initial => {}
                _ => {
                    let expected = FILES
                        .iter()
                        .position(|f| *f == name)
                        .and_then(|i| self.files.as_ref().map(|files| &files[i]))
                        .ok_or("unexpected recovery file")?;
                    let mut hash = blake3::Hasher::new();
                    let limit = if name == PROFILE {
                        PROFILE_LIMIT
                    } else {
                        DIRECTORY_LIMIT
                    };
                    hash.update_reader(dir.file(name)?.take(limit + 1))?;
                    if hash.count() > limit || hash.finalize().as_bytes() != expected {
                        return Err("modified recovery file".into());
                    }
                }
            }
        }
        if let Some((history, generations)) = keys {
            for name in generations {
                history.unlink(&name)?;
            }
            #[cfg(unix)]
            rustix::fs::unlinkat(&dir.dir, KEYS, rustix::fs::AtFlags::REMOVEDIR)?;
            #[cfg(not(unix))]
            fs::remove_dir(path.join(KEYS))?;
        }
        for name in names {
            if name != KEYS {
                dir.unlink(&name)?;
            }
        }
        Ok(())
    }
}

// Pin both directories through verification and unlink on Unix. A replaced
// directory or a link must not redirect cleanup into another profile.
struct Folder {
    #[cfg(unix)]
    dir: File,
    #[cfg(not(unix))]
    path: PathBuf,
}

impl Folder {
    #[cfg(unix)]
    const FLAGS: rustix::fs::OFlags = {
        use rustix::fs::OFlags;
        OFlags::RDONLY
            .union(OFlags::DIRECTORY)
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC)
    };

    fn open(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, open};
            Ok(Self {
                dir: open(path, Self::FLAGS, Mode::empty())?.into(),
            })
        }
        #[cfg(not(unix))]
        {
            if !path.symlink_metadata()?.is_dir() {
                return Err("invalid recovery directory".into());
            }
            Ok(Self {
                path: path.to_owned(),
            })
        }
    }

    fn history(&self) -> Result<Self> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, openat};
            Ok(Self {
                dir: openat(&self.dir, KEYS, Self::FLAGS, Mode::empty())?.into(),
            })
        }
        #[cfg(not(unix))]
        Self::open(&self.path.join(KEYS))
    }

    fn entries(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        #[cfg(unix)]
        for entry in rustix::fs::Dir::read_from(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_str()?;
            if !matches!(name, "." | "..") {
                names.push(name.to_owned());
            }
        }
        #[cfg(not(unix))]
        for entry in fs::read_dir(&self.path)? {
            names.push(
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| "invalid recovery file name")?,
            );
        }
        Ok(names)
    }

    fn file(&self, name: &str) -> Result<File> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            private(openat(&self.dir, name, flags, Mode::empty())?.into())
        }
        #[cfg(not(unix))]
        private_file(&self.path.join(name), false)
    }

    fn unlink(&self, name: &str) -> Result<()> {
        #[cfg(unix)]
        rustix::fs::unlinkat(&self.dir, name, rustix::fs::AtFlags::empty())?;
        #[cfg(not(unix))]
        fs::remove_file(self.path.join(name))?;
        Ok(())
    }
}

fn history_public(mut file: File) -> Result<Id> {
    if file.metadata()?.len() != 32 {
        return Err("invalid staged history key".into());
    }
    let mut seed = Zeroizing::new([0; 32]);
    file.read_exact(&mut *seed)?;
    Ok(Secret::from_bytes(*seed).public())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replacement() -> Replacement {
        Replacement {
            profile: b"profile".to_vec(),
            reply: b"reply".to_vec(),
            generation: [9; 32],
        }
    }

    #[test]
    fn retry_reclaims_only_its_unpublished_history() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("new");
        let other = temp.path().join("other");
        let unrelated = temp.path().join(".lalia-recover-unrelated");
        fs::create_dir(&unrelated)?;
        fs::write(unrelated.join(ROOT), b"keep")?;
        let initial = Secret::generate()?;
        let generation = Secret::generate()?;
        let reservation = Reservation::take(&dir)?;
        let intent = reservation.begin(initial.public(), BTreeSet::from([initial.public()]))?;
        let path = intent.path(temp.path());
        rekey::install(&path, &initial, true)?;
        rekey::install(&path, &generation, false)?;
        assert!(Reservation::take(&dir).is_err());
        let independent = Reservation::take(&other)?;
        assert_eq!(fs::read(path.join(HISTORY))?, initial.as_bytes());
        drop(reservation); // interrupted before publishing the device
        let retry = Reservation::take(&dir)?;
        assert!(!path.exists());
        assert!(!dir.exists());
        assert_eq!(fs::read(unrelated.join(ROOT))?, b"keep");
        assert!(Reservation::take(&other).is_err());
        drop(independent);
        fs::create_dir(&dir)?;
        let reply = retry.install(
            initial.public(),
            BTreeSet::from([initial.public()]),
            |path, _| {
                rekey::install(path, &initial, true)?;
                Ok(replacement())
            },
        )?;
        assert_eq!(fs::read(dir.join(RESULT))?, reply);
        assert!(Reservation::take(&dir).is_err());
        assert_eq!(fs::read(dir.join(PROFILE))?, b"profile");
        assert_eq!(fs::read(dir.join(HISTORY))?, initial.as_bytes());
        Ok(())
    }

    #[test]
    fn unexpected_entries_or_replaced_keys_preserve_the_whole_stage() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("new");
        let first = Secret::generate()?;
        let next = Secret::generate()?;
        let reservation = Reservation::take(&dir)?;
        let intent = reservation.begin(first.public(), BTreeSet::from([first.public()]))?;
        let path = intent.path(temp.path());
        rekey::install(&path, &first, true)?;
        rekey::install(&path, &next, false)?;
        drop(reservation);
        for file in [path.join("journal"), path.join(KEYS).join(".tmp123456")] {
            fs::write(&file, b"keep")?;
            assert!(Reservation::take(&dir).is_err());
            assert_eq!(fs::read(&file)?, b"keep");
            assert_eq!(fs::read(path.join(HISTORY))?, first.as_bytes());
            fs::remove_file(file)?;
        }
        let key = path.join(KEYS).join(hex::encode(next.public()));
        fs::write(&key, [42; 32])?;
        assert!(Reservation::take(&dir).is_err());
        assert_eq!(fs::read(&key)?, [42; 32]);
        assert_eq!(fs::read(path.join(HISTORY))?, first.as_bytes());
        Ok(())
    }

    #[test]
    fn retry_recognizes_only_the_original_unpublished_device() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("new");
        let first = Secret::generate()?;
        let reservation = Reservation::take(&dir)?;
        let intent = reservation.begin(first.public(), BTreeSet::from([first.public()]))?;
        let path = intent.path(temp.path());
        reservation.prepare(intent, |path, _| {
            rekey::install(path, &first, true)?;
            Ok(replacement())
        })?;
        drop(reservation);
        let root = path.join(ROOT);
        let original = fs::read(&root)?;
        fs::write(&root, [42; 32])?;
        assert!(Reservation::take(&dir).is_err());
        assert_eq!(fs::read(&root)?, [42; 32]);
        assert_eq!(fs::read(path.join(RESULT))?, b"reply");
        fs::write(&root, original)?;
        let unrelated = Secret::generate()?;
        rekey::install(&path, &unrelated, false)?;
        assert!(Reservation::take(&dir).is_err());
        let extra = path.join(KEYS).join(hex::encode(unrelated.public()));
        assert_eq!(fs::read(&extra)?, unrelated.as_bytes());
        fs::remove_file(extra)?;
        fs::remove_file(path.join(PROFILE))?; // interrupted cleanup
        let _retry = Reservation::take(&dir)?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn crash_after_rename_keeps_the_only_copy_of_the_saved_reply() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("new");
        let reservation = Reservation::take(&dir)?;
        let intent = reservation.begin([1; 32], BTreeSet::from([[1; 32]]))?;
        let path = intent.path(temp.path());
        reservation.prepare(intent, |_, _| Ok(replacement()))?;
        fs::rename(&path, &dir)?;
        drop(reservation);
        assert!(Reservation::take(&dir).is_err());
        assert_eq!(fs::read(dir.join(RESULT))?, b"reply");
        assert_eq!(fs::read(dir.join(PROFILE))?, b"profile");
        Ok(())
    }

    #[test]
    fn failed_build_and_late_destination_conflict_do_not_install() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("new");
        let initial = Secret::generate()?;
        for conflict in [false, true] {
            let mut stage = PathBuf::new();
            let result = Reservation::take(&dir)?.install(
                initial.public(),
                BTreeSet::from([initial.public()]),
                |path, _| {
                    stage = path.to_owned();
                    rekey::install(path, &initial, true)?;
                    if !conflict {
                        return Err("failed reset".into());
                    }
                    fs::create_dir(&dir)?;
                    fs::write(dir.join(RESULT), b"installed")?;
                    Ok(replacement())
                },
            );
            assert!(result.is_err());
            assert!(!stage.exists());
            assert!(!dir.join(PROFILE).exists());
            if conflict {
                assert_eq!(fs::read(dir.join(RESULT))?, b"installed");
            } else {
                assert!(!dir.exists());
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn links_cannot_redirect_retry() -> Result<()> {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("new");
        let outside = temp.path().join("outside");
        let initial = Secret::generate()?;
        let reservation = Reservation::take(&dir)?;
        let intent = reservation.begin(initial.public(), BTreeSet::from([initial.public()]))?;
        let path = intent.path(temp.path());
        rekey::install(&path, &initial, true)?;
        drop(reservation);
        fs::rename(&path, &outside)?;
        symlink(&outside, &path)?;
        assert!(Reservation::take(&dir).is_err());
        fs::remove_file(&path)?;
        fs::rename(&outside, &path)?;
        fs::create_dir(&outside)?;
        rekey::install(&outside, &initial, false)?;
        symlink(outside.join(KEYS), path.join(KEYS))?;
        assert!(Reservation::take(&dir).is_err());
        assert_eq!(fs::read(path.join(HISTORY))?, initial.as_bytes());
        assert_eq!(
            fs::read(outside.join(KEYS).join(hex::encode(initial.public())))?,
            initial.as_bytes()
        );
        Ok(())
    }
}
