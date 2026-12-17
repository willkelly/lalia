//! The original JSON snapshot forms the immutable prefix of `.journal`.
//! Each later transaction appends one line of (index, complete row) pairs,
//! wrapped with any note updates in an object that row-only readers reject.
//! Only the prefix named by the atomically replaced state file is committed.
//! A crash can leave any amount of uncommitted data beyond it.
//! Older readers see a marker without `rows` and fail rather than rolling back.
//! Reject future marker fields: republishing a marker without understanding
//! them could silently drop recovery information.

use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

use lalia_core::{MAX_ENVELOPE, SAFE_CHAT, notes::NoteUpdate, safe::Wire};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{Envelope, Peer, Row, State};

const JOURNAL: &str = ".journal";
const PENDING: &str = ".safe-pending";
pub(super) const PENDING_LIMIT: usize = 64;
// One comma per frame (except the first), plus the array brackets.
const PENDING_BYTES: u64 = (PENDING_LIMIT * (MAX_ENVELOPE + 1) + 1) as u64;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Head {
    base: u64,
    bytes: u64,
    checksum: u64,
}

// FNV-1a over the exact base and committed journal bytes. This detects
// accidental damage and mismatched files, not deliberate tampering.
fn checksum(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    hash
}

impl Head {
    fn base(bytes: &[u8]) -> Self {
        Self {
            base: bytes.len() as u64,
            bytes: bytes.len() as u64,
            checksum: checksum(0xcbf29ce484222325, bytes),
        }
    }

    fn advance(&mut self, batch: &[u8]) {
        self.bytes += batch.len() as u64;
        self.checksum = checksum(self.checksum, batch);
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Batch<R> {
    rows: Vec<(usize, R)>,
    notes: Vec<NoteUpdate>,
}

impl<R: serde::de::DeserializeOwned> Batch<R> {
    fn decode(line: &[u8]) -> io::Result<Self> {
        let object = line.trim_ascii_start().starts_with(b"{");
        let batch: Self = if object {
            serde_json::from_slice(line)?
        } else {
            Self {
                rows: serde_json::from_slice(line)?,
                notes: Vec::new(),
            }
        };
        if (batch.notes.is_empty() && (object || batch.rows.is_empty()))
            || batch.rows.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        {
            return Err(io::Error::other("invalid journal batch"));
        }
        Ok(batch)
    }
}

// Keep even undecodable Safe projections in their original slots until
// replay finishes. Never reinterpret a malformed ordinary row as a gap.
#[derive(Deserialize)]
#[serde(untagged)]
enum Slot {
    Post(Box<Row>),
    #[serde(deserialize_with = "malformed_safe")]
    Quarantined,
}

fn malformed_safe<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    let message = &value["message"];
    if message["chat"] != SAFE_CHAT && message.get(Envelope::SAFE_RECORD).is_none() {
        return Err(serde::de::Error::custom("invalid stored row"));
    }
    Ok(())
}

impl Slot {
    fn safe(&self) -> bool {
        match self {
            Self::Post(row) => row.message().is_safe_post(),
            Self::Quarantined => true,
        }
    }

    fn update(&mut self, next: Self) -> io::Result<()> {
        let check = match (&self, &next) {
            (Self::Post(old), Self::Post(new)) => old.check_update(new),
            _ => Err("invalid stored row"),
        };
        match check {
            Ok(()) => *self = next,
            // A later version cannot repair a disputed identity.
            Err(_) if self.safe() && next.safe() => *self = Self::Quarantined,
            Err(reason) => return Err(io::Error::other(reason)),
        }
        Ok(())
    }
}

type Saved = State<Vec<Slot>>;

fn replay(journal: &Path, committed: Head) -> io::Result<(State, Vec<Slot>)> {
    let mut file = File::open(journal)?.take(committed.bytes);
    let mut base = Vec::new();
    file.by_ref().take(committed.base).read_to_end(&mut base)?;
    let (mut state, mut slots) = serde_json::from_slice::<Saved>(&base)?.split_saved();
    let mut head = Head::base(&base);
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? != 0 {
        if !line.ends_with(b"\n") {
            return Err(io::Error::other("invalid journal batch"));
        }
        let batch = Batch::<Slot>::decode(&line)?;
        for (index, row) in batch.rows {
            if index == slots.len() {
                slots.push(row);
            } else {
                slots
                    .get_mut(index)
                    .ok_or_else(|| io::Error::other("gap in stored rows"))?
                    .update(row)?;
            }
        }
        for note in batch.notes {
            state.restore_note(note).map_err(io::Error::other)?;
        }
        head.advance(&line);
        line.clear();
    }
    if head != committed || head.bytes == head.base {
        return Err(io::Error::other("damaged chat store"));
    }
    Ok((state, slots))
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub(super) struct Store {
    path: PathBuf,
    _lock: File,
    head: Option<Head>,
    uncertain: bool,
    // Number of live rows preceding each quarantined slot, in disk order.
    // Originals remain in the committed prefix and are rechecked on open.
    quarantine: Vec<usize>,
}

impl Store {
    pub(super) fn open(path: &Path, peer: Option<&Peer>) -> io::Result<(Self, State)> {
        let path = std::path::absolute(path)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(sibling(&path, ".lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let mut store = Self {
            path,
            _lock: lock,
            head: None,
            uncertain: false,
            quarantine: Vec::new(),
        };
        let journal = sibling(&store.path, JOURNAL);
        let bytes = match fs::read(&store.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if journal.try_exists()? {
                    return Err(io::Error::other("state file missing beside its journal"));
                }
                return Ok((store, State::default()));
            }
            Err(e) => return Err(e),
        };
        let (head, (mut state, slots)) = if let Ok(head) = serde_json::from_slice::<Head>(&bytes) {
            (head, replay(&journal, head)?)
        } else {
            let state = serde_json::from_slice::<Saved>(&bytes)?.split_saved();
            // A crash during migration can leave a prepared journal.
            if journal.try_exists()? {
                let mut prefix = vec![0; bytes.len()];
                File::open(&journal)?.read_exact(&mut prefix)?;
                if bytes != prefix {
                    return Err(io::Error::other("journal belongs to a different store"));
                }
            }
            (Head::base(&bytes), state)
        };
        let mut seen = BTreeSet::new();
        for slot in slots {
            let index = state.rows().len();
            if let Slot::Post(row) = slot
                && (!row.message().is_safe_post()
                    || (peer.is_some_and(|peer| row.verified_safe(peer))
                        && seen.insert(row.message().id.clone())))
            {
                state.restore_row(index, *row).map_err(io::Error::other)?;
            } else {
                store.quarantine.push(index);
            }
        }
        // A prior process may have exited between rename and directory sync.
        #[cfg(unix)]
        File::open(store.path.parent().unwrap())?.sync_all()?;
        store.head = Some(head);
        Ok((store, state))
    }

    pub(super) fn quarantined(&self) -> usize {
        self.quarantine.len()
    }

    fn publish(&mut self, suffix: &str, bytes: &[u8]) -> io::Result<()> {
        let parent = self.path.parent().unwrap();
        let mut file = NamedTempFile::new_in(parent)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        // No head means only the *chat* is new. The independent inbox
        // may already exist and must replace its own path, never the chat.
        if self.head.is_none() && suffix.is_empty() {
            file.persist_noclobber(&self.path)?;
        } else {
            file.persist(sibling(&self.path, suffix))?;
        }
        // An uncertain chat commit precludes even replay acknowledgments.
        // Inbox sync failures affect only the inbox, never chat delivery.
        #[cfg(unix)]
        {
            self.uncertain = suffix != PENDING;
            File::open(parent)?.sync_all()?;
            self.uncertain = false;
        }
        Ok(())
    }

    // The chat lock also protects this bounded, independent inbox. It is
    // never a chat commit or a reason to acknowledge a delivery.
    pub(super) fn pending_text(&self) -> io::Result<Option<Vec<u8>>> {
        let path = sibling(&self.path, PENDING);
        let metadata = match path.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !metadata.is_file() || metadata.len() > PENDING_BYTES {
            return Err(io::Error::other("invalid or oversized Safe mode inbox"));
        }
        let mut bytes = Vec::new();
        File::open(path)?
            .take(PENDING_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != metadata.len() {
            return Err(io::Error::other("Safe mode inbox changed while reading"));
        }
        Ok(Some(bytes))
    }

    pub(super) fn save_pending_text<'a>(
        &mut self,
        wires: impl Iterator<Item = &'a Wire>,
    ) -> io::Result<()> {
        if self.uncertain {
            return Err(io::Error::other("store sync failed; reopen the store"));
        }
        self.publish(PENDING, &serde_json::to_vec(&wires.collect::<Vec<_>>())?)
    }

    fn snapshot(&mut self, state: &State) -> io::Result<Head> {
        let base = serde_json::to_vec(state)?;
        let decoded: State = serde_json::from_slice(&base)?;
        if decoded.rows() != state.rows() || !decoded.notes_equal(state) {
            return Err(io::Error::other("lossy snapshot encoding"));
        }
        self.publish("", &base)?;
        let head = Head::base(&base);
        self.head = Some(head);
        Ok(head)
    }

    pub(super) fn save(&mut self, old: &State, next: &State) -> io::Result<bool> {
        if self.uncertain {
            return Err(io::Error::other("store sync failed; reopen the store"));
        }
        if next.rows().len() < old.rows().len() {
            return Err(io::Error::other("cannot remove stored rows"));
        }
        let rows = next
            .rows()
            .iter()
            .enumerate()
            .filter(|(i, row)| old.rows().get(*i) != Some(*row))
            .map(|(i, row)| (i + self.quarantine.partition_point(|&at| at <= i), row))
            .collect();
        let changes = Batch {
            rows,
            notes: next.note_updates(old),
        };
        if changes.rows.is_empty() && changes.notes.is_empty() {
            return Ok(false);
        }
        // A peer extension can fit the wire decoder's nesting limit but
        // exceed it inside a row. Never commit bytes we can't read back.
        if self.head.is_none() && changes.notes.is_empty() {
            self.snapshot(next)?;
            return Ok(true);
        }

        let mut batch = if changes.notes.is_empty() {
            serde_json::to_vec(&changes.rows)?
        } else {
            serde_json::to_vec(&changes)?
        };
        let decoded = Batch::<Row>::decode(&batch)?;
        let rows = decoded.rows.iter().map(|(i, row)| (*i, row));
        if decoded.notes != changes.notes || !rows.eq(changes.rows) {
            return Err(io::Error::other("lossy journal encoding"));
        }
        batch.push(b'\n');
        // Old readers accept unknown snapshot fields. Even the first note
        // must therefore be committed in a batch they cannot replay.
        let mut head = match self.head {
            Some(head) => head,
            None => self.snapshot(old)?,
        };
        if head.bytes == head.base {
            let mut bytes = fs::read(&self.path)?;
            if Head::base(&bytes) != head {
                return Err(io::Error::other("snapshot changed during migration"));
            }
            bytes.extend_from_slice(&batch);
            self.publish(JOURNAL, &bytes)?;
        } else {
            let mut file = OpenOptions::new()
                .append(true)
                .open(sibling(&self.path, JOURNAL))?;
            let length = file.metadata()?.len();
            if length < head.bytes {
                return Err(io::Error::other("truncated chat journal"));
            }
            if length > head.bytes {
                file.set_len(head.bytes)?;
            }
            file.write_all(&batch)?;
            file.sync_all()?;
        }
        head.advance(&batch);
        self.publish("", &serde_json::to_vec(&head)?)?;
        self.head = Some(head);
        Ok(true)
    }
}
