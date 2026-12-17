//! Private download choices. A follow is a request, never an inventory or
//! a grant: each run needs a fresh listing from the original device.
use super::*;
use lalia_core::{folders::Entry, live::Topic};
use std::io::ErrorKind;

const FILE: &str = "network.folder-sync";
const TOPIC: Topic = Topic {
    name: "folders/preferences",
    payload_domain: "lalia/local/folder-sync",
};
const MAX_PREFERENCES: u64 = 32 << 20;
const MAX_FOLLOWS: usize = 32;

// The signed preferences use a fixed-width digest per path. Reserve zero
// for "removed here".
// It never authorizes a write, even if a file had that exact digest.
pub(super) const REMOVED: Id = [0; 32];

// A missing *file* is not evidence that its parent was deleted. Remember
// parents we actually created or observed, including ones left empty.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Directories {
    pub present: BTreeSet<String>,
    pub removed: BTreeSet<String>,
    // Individual exceptions to a removed subtree on a replacement volume.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub refill: BTreeSet<String>,
}

impl Directories {
    pub fn observe_parent(&mut self, path: &str) {
        if let Some((parent, _)) = path.rsplit_once('/') {
            self.present.insert(parent.to_owned());
        }
    }

    pub fn excludes(&self, path: &str) -> bool {
        path.match_indices('/')
            .any(|(end, _)| self.removed.contains(&path[..end]))
    }

    pub fn complete(&mut self, share: &Share, prefix: &str, hashes: &BTreeMap<String, Id>) {
        self.refill.clear();
        self.present.retain(|path| {
            if prefix.is_empty() {
                share.contains(path, false)
            } else {
                share.contains(&format!("{prefix}/{path}"), false)
            }
        });
        for path in hashes.keys() {
            self.removed.remove(path);
            self.observe_parent(path);
        }
    }
}

#[derive(Clone)]
pub(super) struct Restore {
    pub revision: Id,
    pub files: BTreeSet<String>,
    pub folder: Option<String>,
}

// A restore request and a replacement offer can never coexist. Each belongs
// to one listing only, and neither survives a restart.
#[derive(Clone, Default)]
pub(super) enum Review {
    #[default]
    Waiting,
    Restoring(Restore),
    Current(Id),
    Failed {
        revision: Id,
        replacement: Option<(Id, bool)>,
    },
}

impl Review {
    pub fn retain(&mut self, current: Option<Id>) {
        let revision = match self {
            Self::Waiting => return,
            Self::Restoring(request) => request.revision,
            Self::Current(id) | Self::Failed { revision: id, .. } => *id,
        };
        if current != Some(revision) {
            *self = Self::Waiting;
        }
    }

    pub fn checked(&self, id: Id) -> bool {
        matches!(self, Self::Current(revision) | Self::Failed { revision, .. } if *revision == id)
    }

    pub fn requeue(&mut self, id: Id, retry: bool) -> Result<()> {
        if !self.checked(id) || retry != matches!(self, Self::Failed { .. }) {
            return Err("stale_folder".into());
        }
        *self = Self::Waiting;
        Ok(())
    }

    pub fn can_save(&self, revision: Id) -> bool {
        match self {
            Self::Waiting => true,
            Self::Restoring(request) => request.revision == revision,
            Self::Current(_) | Self::Failed { .. } => false,
        }
    }

    pub fn interrupt(&mut self, revision: Id) {
        if self.can_save(revision) {
            *self = Self::Failed {
                revision,
                replacement: None,
            };
        }
    }

    pub fn withdraw_replacement(&mut self, id: Id) {
        if let Self::Failed {
            revision,
            replacement,
        } = self
            && *revision == id
        {
            *replacement = None;
        }
    }

    // Called only for the active save after checking sender and revision.
    // Replanning keeps outstanding consent; failure always spends it.
    pub fn on_save(
        &mut self,
        revision: Id,
        result: &io::Result<save::Publication>,
        replacement: impl FnOnce() -> Option<(Id, bool)>,
    ) -> Option<Restore> {
        if !self.can_save(revision) {
            return None;
        }
        match result {
            Ok(save::Publication::Replan { .. }) => None,
            Ok(save::Publication::Complete { .. }) => {
                match std::mem::replace(self, Self::Current(revision)) {
                    Self::Restoring(request) => Some(request),
                    _ => None,
                }
            }
            Err(error) => {
                let candidate = if error.kind() == ErrorKind::NotConnected {
                    replacement()
                } else {
                    None
                };
                *self = Self::Failed {
                    revision,
                    replacement: candidate,
                };
                None
            }
        }
    }

    pub fn replacement(&self) -> Option<(Id, bool)> {
        match self {
            Self::Failed { replacement, .. } => *replacement,
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Preferences {
    pub destination: Option<PathBuf>,
    pub reshare: bool,
    pub follows: Vec<Follow>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            destination: None,
            reshare: true,
            follows: vec![],
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Follow {
    pub sender: EndpointId,
    pub name: String,
    pub prefix: String,
    pub path: PathBuf,
    // Bind the directory we actually published, not just its pathname.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<Id>,
    // Last exported digest or REMOVED, including paths no longer listed.
    pub previous: Option<BTreeMap<String, Id>>,
    #[serde(default)]
    pub directories: Option<Directories>,
    #[serde(skip)]
    pub removed: BTreeSet<String>,
    #[serde(skip)]
    pub review: Review,
}

impl Follow {
    pub fn matches(&self, sender: EndpointId, name: &str, prefix: &str) -> bool {
        self.sender == sender && self.name == name && self.prefix == prefix
    }

    pub fn current(&self, share: &Share) -> bool {
        self.name == share.listing.name && share.contains(&self.prefix, false)
    }

    pub fn available(&self, share: &Share, path: &str) -> bool {
        if self.name != share.listing.name {
            return false;
        }
        if self.prefix.is_empty() {
            share.contains(path, true)
        } else {
            share.contains(&format!("{}/{path}", self.prefix), true)
        }
    }

    pub fn request_restore(
        &mut self,
        share: &Share,
        path: Option<&str>,
        folder: Option<String>,
    ) -> Result<()> {
        if !matches!(self.review, Review::Current(id) if id == share.revision)
            || !self.current(share)
        {
            return Err("stale_folder".into());
        }
        if let Some(prefix) = &folder
            && !self
                .directories
                .as_ref()
                .is_some_and(|d| d.removed.contains(prefix))
        {
            return Err("stale_folder".into());
        }
        let requested = self
            .removed
            .iter()
            .filter(|p| {
                folder
                    .as_ref()
                    .is_none_or(|prefix| relative(p, prefix).is_some())
            })
            .filter(|p| path.is_none_or(|wanted| wanted == *p) && self.available(share, p))
            .cloned()
            .collect::<BTreeSet<_>>();
        if requested.is_empty() && folder.is_none() {
            return Err("stale_folder".into());
        }
        self.review = Review::Restoring(Restore {
            revision: share.revision,
            files: requested,
            folder,
        });
        Ok(())
    }

    pub fn restoring(&self, revision: Id) -> BTreeSet<String> {
        if let Review::Restoring(request) = &self.review
            && request.revision == revision
        {
            return request.files.clone();
        }
        BTreeSet::new()
    }

    pub fn rebind(&mut self, candidate: Id) -> Result<()> {
        if self.review.replacement().map(|(id, _)| id) != Some(candidate) {
            return Err("stale_folder".into());
        }
        let dirs = self.directories.get_or_insert_default();
        // A previous digest cannot establish ownership of a file on a
        // different volume. Carry over only the user's removal choices.
        dirs.present.clear();
        if let Some(previous) = &mut self.previous {
            previous.retain(|path, digest| {
                if *digest == REMOVED {
                    return true;
                }
                if dirs.excludes(path) {
                    dirs.refill.insert(path.clone());
                }
                false
            });
        }
        self.root_id = Some(candidate);
        self.review = Review::Waiting;
        Ok(())
    }

    pub fn checkpoint(&mut self, published: BTreeMap<String, Option<Id>>) {
        let Some(previous) = &mut self.previous else {
            return;
        };
        for (path, change) in published {
            if let Review::Restoring(request) = &mut self.review {
                request.files.remove(&path);
            }
            self.removed.remove(&path);
            let dirs = self.directories.get_or_insert_default();
            dirs.refill.remove(&path);
            if let Some(digest) = change {
                dirs.observe_parent(&path);
                previous.insert(path, digest);
            } else {
                previous.remove(&path);
            }
        }
    }
}

#[cfg(test)]
use hegel::{TestCase, generators as gs};

#[cfg(test)]
#[hegel::test(test_cases = 100)]
fn restore_consent_never_crosses_a_cut(tc: TestCase) {
    let shares = [1, 2].map(|byte| {
        Share::new(
            Arc::new(Listing {
                name: "shared".into(),
                entries: vec![Entry {
                    path: "gone".into(),
                    file: FileObject {
                        size: 1,
                        ciphertext: [byte; 32],
                        key: [3; 32],
                    },
                    digest: [byte; 32],
                }],
            }),
            false,
        )
        .unwrap()
    });
    let mut follow = Follow {
        sender: iroh::SecretKey::from_bytes(&[4; 32]).public(),
        name: "shared".into(),
        prefix: String::new(),
        path: "/local".into(),
        root_id: Some([5; 32]),
        previous: Some(BTreeMap::from([("gone".into(), REMOVED)])),
        directories: None,
        removed: BTreeSet::from(["gone".into()]),
        review: Review::Waiting,
    };
    let mut index = 0;
    let mut candidate = None;
    let mut current = false;
    let mut failed = false;
    let mut restoring = false;
    for _ in 0..32 {
        let share = &shares[index];
        let revision = share.revision;
        let runnable = !current && !failed;
        assert_eq!(follow.review.can_save(revision), runnable);
        match tc.draw(gs::integers::<u8>().max_value(13)) {
            0 | 1 => {
                let result = Ok(save::Publication::Complete {
                    removed: BTreeMap::new(),
                    directories: Directories::default(),
                });
                assert_eq!(
                    follow
                        .review
                        .on_save(revision, &result, || unreachable!())
                        .is_some(),
                    restoring
                );
                if runnable {
                    current = true;
                    restoring = false;
                }
            }
            2 | 3 => {
                assert_eq!(
                    follow.request_restore(share, Some("gone"), None).is_ok(),
                    current
                );
                restoring |= current;
                current = false;
            }
            4 | 8 => {
                let id = [tc.draw(gs::integers::<u8>()); 32];
                let kind = if tc.draw(gs::booleans()) {
                    ErrorKind::NotConnected
                } else {
                    ErrorKind::StorageFull
                };
                assert!(
                    follow
                        .review
                        .on_save(revision, &Err(kind.into()), || Some((id, true)))
                        .is_none()
                );
                if runnable {
                    candidate = (kind == ErrorKind::NotConnected).then_some(id);
                    failed = true;
                    restoring = false;
                }
            }
            5 => {
                let old = follow.root_id;
                let id = candidate
                    .filter(|_| tc.draw(gs::booleans()))
                    .unwrap_or([0; 32]);
                let accepted = candidate == Some(id);
                assert_eq!(follow.rebind(id).is_ok(), accepted);
                if accepted {
                    candidate = None;
                    failed = false;
                }
                assert_eq!(follow.root_id, if accepted { Some(id) } else { old });
            }
            6 => follow.review.retain(Some(revision)),
            7 => {
                let retry = tc.draw(gs::booleans());
                let valid = if retry { failed } else { current };
                assert!(
                    follow
                        .review
                        .requeue(shares[index ^ 1].revision, retry)
                        .is_err()
                );
                assert_eq!(follow.review.requeue(revision, retry).is_ok(), valid);
                if valid {
                    current = false;
                    failed = false;
                    candidate = None;
                }
            }
            9 if restoring => {
                let result = Ok(save::Publication::Replan {
                    published: BTreeMap::new(),
                    directories: Directories::default(),
                });
                assert!(
                    follow
                        .review
                        .on_save(revision, &result, || unreachable!())
                        .is_none()
                );
            }
            10 => {
                let stale = tc.draw(gs::booleans());
                follow
                    .review
                    .withdraw_replacement(shares[index ^ usize::from(stale)].revision);
                if !stale {
                    candidate = None;
                }
            }
            11 => {
                follow.review.interrupt(revision);
                if runnable {
                    failed = true;
                    restoring = false;
                }
            }
            _ => {
                let disconnected = tc.draw(gs::booleans());
                index ^= 1;
                follow
                    .review
                    .retain((!disconnected).then_some(shares[index].revision));
                current = false;
                failed = false;
                candidate = None;
                restoring = false;
            }
        }
        for (i, share) in shares.iter().enumerate() {
            assert_eq!(
                follow.restoring(share.revision).contains("gone"),
                restoring && i == index
            );
        }
        assert_eq!(follow.previous.as_ref().unwrap()["gone"], REMOVED);
        assert_eq!(
            follow.review.checked(shares[index].revision),
            current || failed
        );
        assert_eq!(follow.review.replacement().map(|(id, _)| id), candidate);
        let reopened: Follow =
            serde_json::from_slice(&serde_json::to_vec(&follow).unwrap()).unwrap();
        assert!(reopened.restoring(shares[index].revision).is_empty());
        assert!(reopened.review.replacement().is_none());
        assert_eq!(reopened.previous, follow.previous);
    }
}

fn valid_destination(path: &Path) -> bool {
    path.is_absolute()
        && path.file_name().is_some()
        && path
            .to_str()
            .is_some_and(|s| !s.chars().any(char::is_control))
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

impl Preferences {
    // Networks without the live-folder grant can still relay General
    // files. Never assume opt-in if a saved choice cannot be loaded.
    pub(super) fn absent(dir: &Path) -> bool {
        fs::symlink_metadata(dir.join(FILE)).is_err_and(|e| e.kind() == ErrorKind::NotFound)
    }

    pub fn load(dir: &Path, genesis: Id, local: EndpointId, key: &SigningKey) -> io::Result<Self> {
        let path = dir.canonicalize()?.join(FILE);
        let file = match library::open_file(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err),
        };
        let mut bytes = vec![];
        io::Read::read_to_end(&mut io::Read::take(file, MAX_PREFERENCES + 1), &mut bytes)?;
        if bytes.len() as u64 > MAX_PREFERENCES {
            return Err(ErrorKind::InvalidData.into());
        }
        let payload = TOPIC
            .verify(
                key.verifying_key().to_bytes(),
                genesis,
                *local.as_bytes(),
                [0; 32],
                0,
                &bytes,
            )
            .map_err(|_| ErrorKind::InvalidData)?;
        let mut preferences: Self = serde_json::from_slice(payload)?;
        for follow in &mut preferences.follows {
            if let Some(previous) = &follow.previous {
                // Before directory tracking, even a missing file had once
                // been published. New skipped paths need not ever have existed.
                follow.directories.get_or_insert_with(|| {
                    let mut dirs = Directories::default();
                    for path in previous.keys() {
                        dirs.observe_parent(path);
                    }
                    dirs
                });
                follow.removed.extend(
                    previous
                        .iter()
                        .filter(|(_, digest)| **digest == REMOVED)
                        .map(|(path, _)| path.clone()),
                );
            }
        }
        Ok(preferences)
    }

    pub fn persist(
        &self,
        dir: &Path,
        genesis: Id,
        local: EndpointId,
        key: &SigningKey,
    ) -> io::Result<()> {
        let path = dir.join(FILE);
        let payload = serde_json::to_vec(self)?;
        if payload.len() as u64 + 64 > MAX_PREFERENCES {
            return Err(ErrorKind::InvalidData.into());
        }
        let bytes = TOPIC
            .sign(key, genesis, *local.as_bytes(), [0; 32], 0, payload)
            .map_err(|_| ErrorKind::InvalidData)?;
        stage(&path, &bytes)?.persist(&path)?;
        fs::File::open(dir)?.sync_all()
    }

    pub fn destination(&self) -> Option<PathBuf> {
        self.destination.clone().or_else(|| {
            let downloads = std::env::var_os("XDG_DOWNLOAD_DIR")
                .map(PathBuf::from)
                .filter(|p| valid_destination(p))
                .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join("Downloads")))?;
            let path = downloads.join("Lalia");
            valid_destination(&path).then_some(path)
        })
    }

    pub fn set_destination(&mut self, path: PathBuf) -> Result<()> {
        if !valid_destination(&path) || !path.is_dir() || save::free(&path).is_err() {
            return Err("invalid_path".into());
        }
        self.destination = Some(path);
        Ok(())
    }

    pub fn target(&self, share: &Share, prefix: &str, single: bool) -> Result<PathBuf> {
        if !share.contains(prefix, single) {
            return Err("stale_folder".into());
        }
        let name = if prefix.is_empty() {
            &share.listing.name
        } else {
            prefix.rsplit('/').next().unwrap()
        };
        let path = self.destination().ok_or("invalid_path")?.join(name);
        let path = save::vacant(&path)?;
        if self.follows.iter().any(|f| f.path == path) {
            return Err("destination_exists".into());
        }
        Ok(path)
    }

    pub fn follow(&mut self, sender: EndpointId, share: &Share, prefix: String) -> Result<()> {
        let name = share.listing.name.clone();
        if self
            .follows
            .iter()
            .any(|f| f.matches(sender, &name, &prefix))
        {
            return Err("stale_folder".into());
        }
        if self.follows.len() >= MAX_FOLLOWS {
            return Err("Too many synced folders. Stop syncing one first.".into());
        }
        let path = self.target(share, &prefix, false)?;
        self.follows.push(Follow {
            sender,
            name,
            prefix,
            path,
            root_id: None,
            previous: None,
            directories: None,
            removed: BTreeSet::new(),
            review: Review::Waiting,
        });
        Ok(())
    }
}

impl Share {
    fn contains(&self, prefix: &str, single: bool) -> bool {
        if prefix.is_empty() {
            return !single;
        }
        let key = if single {
            prefix.to_owned()
        } else {
            format!("{prefix}/")
        };
        let entries = &self.listing.entries;
        let i = entries.partition_point(|e| e.path < key);
        entries.get(i).is_some_and(|e| {
            if single {
                e.path == key
            } else {
                e.path.starts_with(&key)
            }
        })
    }

    pub(super) fn selection(&self, prefix: &str, single: bool) -> Vec<(usize, Entry)> {
        self.listing
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let relative = if single {
                    if e.path != prefix {
                        return None;
                    }
                    e.path.rsplit('/').next()?
                } else {
                    relative(&e.path, prefix)?
                };
                Some((
                    i,
                    Entry {
                        path: relative.to_owned(),
                        ..e.clone()
                    },
                ))
            })
            .collect()
    }
}

fn relative<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        Some(path)
    } else {
        path.strip_prefix(prefix)?.strip_prefix('/')
    }
}

// Compute the page once per navigation, not on every progress notification.
pub(super) struct Page {
    pub sender: EndpointId,
    pub revision: Id,
    pub indices: Vec<usize>,
    pub view: Value,
}

impl Page {
    pub fn new(
        share: &Share,
        sender: EndpointId,
        prefix: Option<String>,
        offset: usize,
    ) -> Result<Self> {
        let mut dirs = BTreeMap::<&str, (u64, usize)>::new();
        let mut files = vec![];
        for (i, entry) in share.listing.entries.iter().enumerate() {
            if let Some(prefix) = &prefix {
                let Some(rest) = relative(&entry.path, prefix) else {
                    continue;
                };
                if let Some((_, tail)) = rest.split_once('/') {
                    let path = &entry.path[..entry.path.len() - tail.len() - 1];
                    let (size, count) = dirs.entry(path).or_default();
                    *size += entry.file.size;
                    *count += 1;
                    continue;
                }
            }
            files.push(i);
        }
        let total = files.len() + dirs.len();
        if offset > total || total == 0 && prefix.as_ref().is_some_and(|p| !p.is_empty()) {
            return Err("invalid_page".into());
        }
        let skip = offset.saturating_sub(dirs.len());
        let mut entries: Vec<_> = dirs.into_iter().skip(offset).take(PAGE).map(|(path,(size,count))|
            json!({"directory":true,"path":path,"count":count,"size":size})
        ).collect();
        let indices: Vec<_> = files
            .into_iter()
            .skip(skip)
            .take(PAGE - entries.len())
            .collect();
        for &index in &indices {
            let entry = &share.listing.entries[index];
            entries.push(
                json!({"path":entry.path,"size":entry.file.size,"digest":hex::encode(entry.digest),
                "id":hex::encode(share.id(sender,index))}),
            );
        }
        let revision = share.revision;
        let view = json!({"sender":sender.to_string(),"revision":hex::encode(revision),"offset":offset,
            "prefix":prefix.unwrap_or_default(),"total":total,"entries":entries});
        Ok(Self {
            sender,
            revision,
            indices,
            view,
        })
    }
}
