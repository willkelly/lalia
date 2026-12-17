//! Device-local composer recall. The legacy worker may reconcile damage;
//! migration must only inspect the authenticated input.
use crate::network_seal as seal;
use lalia_core::history::Id;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
};
use zeroize::Zeroizing;

#[cfg(target_os = "linux")]
pub(crate) mod migration;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub const FILE: &str = "network.commands";
const BACKUP: &str = "network.commands.unreadable";
pub(crate) const STAGING: &str = ".network.commands.staging";
pub const LIMIT: usize = 1000;
const TEXT: usize = 32 * 1024;
const TARGET: usize = 256;
// Leave room for field names, extensions and the AEAD envelope.
const MAX_BASE: usize = 34 * 1024 * 1024;
const COMPACT_AFTER: usize = 128;
pub(crate) const MAX_FILE: u64 = 39 * 1024 * 1024;
const LOG: &[u8] = b"\0lalia/command-log\0";
const RECOVERED: &str =
    "Could not read saved commands. Kept the original file and started a new history.";
const TORN: &str = "Recovered saved commands up to an incomplete final entry.";
pub const UNAVAILABLE: &str = "Saved command history is unavailable.";

pub type Entry<'a> = (&'a str, Option<&'a str>);

pub fn valid((text, target): Entry<'_>) -> bool {
    text.len() <= TEXT
        && text.starts_with('/')
        && !text.starts_with("//")
        && !text.contains(['\n', '\r', '\x0b', '\x0c', '\u{85}', '\u{2028}', '\u{2029}'])
        && target.is_none_or(|id| !id.is_empty() && id.len() <= TARGET)
}

// A zero-length legacy vector has no following bytes. All new fields
// (including future ones) are named, independently length-delimited bytes.
const TAG: &[u8] = b"\0lalia/commands\0";
type Fields = BTreeMap<String, Vec<u8>>;

fn fields((text, target): Entry<'_>) -> Fields {
    Fields::from([
        ("text".into(), text.as_bytes().to_vec()),
        (
            "target".into(),
            target.unwrap_or_default().as_bytes().to_vec(),
        ),
    ])
}

fn visible(row: &Fields) -> Option<Entry<'_>> {
    let text = str::from_utf8(row.get("text")?).ok()?;
    // Only an explicit empty binding means null. Never silently drop a
    // missing or unreadable binding from a recalled command.
    let target = str::from_utf8(row.get("target")?).ok()?;
    let entry = (text, (!target.is_empty()).then_some(target));
    valid(entry).then_some(entry)
}

#[derive(Default, Deserialize, Serialize)]
struct Journal {
    extensions: Fields,
    rows: Vec<Fields>,
    // Only visible rows can be appended or evicted.
    #[serde(skip)]
    hidden: usize,
}

impl Journal {
    fn decode(data: &[u8]) -> Result<Self> {
        let mut journal = if let Some(body) = data.strip_prefix(TAG) {
            let (journal, rest) = postcard::take_from_bytes::<Self>(body)?;
            // Reject duplicate keys, unrecognized framing or trailing data
            // rather than rewriting something we cannot round-trip.
            if !rest.is_empty() || Zeroizing::new(postcard::to_stdvec(&journal)?).as_slice() != body
            {
                return Err(UNAVAILABLE.into());
            }
            journal
        } else {
            let (old, rest) = postcard::take_from_bytes::<Vec<Entry<'_>>>(data)?;
            if !rest.is_empty() || !old.iter().copied().all(valid) {
                return Err(UNAVAILABLE.into());
            }
            Self {
                rows: old.into_iter().map(fields).collect(),
                ..Self::default()
            }
        };
        let count = journal.entries().count();
        if std::iter::once(&journal.extensions)
            .chain(&journal.rows)
            .any(|f| f.get("requires").is_some_and(|v| !v.is_empty()))
        {
            return Err(UNAVAILABLE.into());
        }
        journal.hidden = journal.rows.len() - count;
        let mut excess = count.saturating_sub(LIMIT);
        journal.rows.retain(|row| {
            if excess == 0 || visible(row).is_none() {
                return true;
            }
            excess -= 1;
            false
        });
        Ok(journal)
    }

    fn encode(&self) -> Result<Zeroizing<Vec<u8>>> {
        let mut bytes = Zeroizing::new(TAG.to_vec());
        postcard::to_io(self, &mut *bytes)?;
        Ok(bytes)
    }

    fn entries(&self) -> impl DoubleEndedIterator<Item = Entry<'_>> {
        self.rows.iter().filter_map(visible)
    }

    fn append(&mut self, entry: Entry<'_>) -> bool {
        if self.entries().next_back() == Some(entry) {
            return false;
        }
        self.push(fields(entry));
        true
    }

    fn push(&mut self, row: Fields) {
        if visible(&row).is_none() {
            self.hidden += 1;
        } else if self.rows.len() - self.hidden == LIMIT {
            let oldest = self
                .rows
                .iter()
                .position(|row| visible(row).is_some())
                .unwrap();
            self.rows.remove(oldest);
        }
        self.rows.push(row);
    }
}

// POSIX change time also catches in-place edits with restored mtimes.
// Where std lacks reliable file IDs, check the bounded ciphertext instead.
#[cfg(unix)]
#[derive(PartialEq)]
struct Stamp(u64, u64, i64, i64, u64, std::time::SystemTime);

#[cfg(unix)]
fn stamp(file: &File, _: &[u8]) -> Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok(Stamp(
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec(),
        m.len(),
        m.modified()?,
    ))
}

#[cfg(not(unix))]
type Stamp = blake3::Hash;

#[cfg(not(unix))]
fn stamp(_: &File, bytes: &[u8]) -> Result<Stamp> {
    Ok(blake3::hash(bytes))
}

fn read(file: &File) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(UNAVAILABLE.into());
    }
    Ok(bytes)
}

fn current(path: &Path) -> Result<Option<File>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_file() && meta.len() <= MAX_FILE => Ok(Some(File::open(path)?)),
        _ => Err(UNAVAILABLE.into()),
    }
}

fn file_stamp(file: &File) -> Result<Stamp> {
    #[cfg(unix)]
    let bytes = &[];
    #[cfg(not(unix))]
    let bytes = &read(file)?[..];
    stamp(file, bytes)
}

#[derive(Clone, Copy)]
struct Tail {
    previous: Id,
    appended: usize,
}

enum Failure {
    Damaged,
    Unsupported,
    Torn(Journal),
}

fn decode(
    key: &seal::Key,
    genesis: Id,
    bytes: &[u8],
) -> std::result::Result<(Journal, Option<Tail>), Failure> {
    use Failure::*;
    let payload = |clear: &[u8]| Journal::decode(clear).map_err(|_| Unsupported);
    let Some(mut rest) = bytes.strip_prefix(LOG) else {
        let clear = key.open_direct(genesis, bytes).map_err(|_| Damaged)?;
        return Ok((payload(&clear)?, None));
    };
    let mut previous = [0; 32];
    let mut frames = 0;
    let mut journal = Journal::default();
    while !rest.is_empty() {
        let Some((sealed, next)) = rest
            .split_first_chunk::<4>()
            .and_then(|(length, body)| body.split_at_checked(u32::from_be_bytes(*length) as usize))
        else {
            return Err(if frames == 0 { Damaged } else { Torn(journal) });
        };
        let Ok(clear) = key.open_local_frame(genesis, previous, sealed) else {
            return Err(
                if frames != 0 && (next.is_empty() || rest.iter().all(|&byte| byte == 0)) {
                    Torn(journal)
                } else {
                    Damaged
                },
            );
        };
        let frame = payload(&clear)?;
        if frames == 0 {
            journal = frame;
        } else {
            for (name, value) in frame.extensions {
                // Conflicting values cannot round-trip through compaction.
                if journal
                    .extensions
                    .get(&name)
                    .is_some_and(|old| old != &value)
                {
                    return Err(Unsupported);
                }
                journal.extensions.insert(name, value);
            }
            for row in frame.rows {
                journal.push(row);
            }
        }
        frames += 1;
        previous = *blake3::hash(sealed).as_bytes();
        rest = next;
    }
    if frames == 0 {
        return Err(Damaged);
    }
    Ok((
        journal,
        Some(Tail {
            previous,
            appended: frames - 1,
        }),
    ))
}

// The profile lock gives this journal an exclusive staging name. Never
// glob anonymous temporary files: they can belong to other stores.
fn stage(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix(STAGING)
        .rand_bytes(0)
        .tempfile_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn backup(dir: &Path, bytes: &[u8]) -> Result<()> {
    stage(dir, bytes)?.persist(dir.join(BACKUP))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

// Only quarantine a stable, readable regular file. Never move unrelated
// paths or reset on transient I/O errors. The driver holds the profile lock.
#[doc(hidden)]
pub fn open_legacy_repairing(
    dir: &Path,
    key: &seal::Key,
    genesis: Id,
) -> Result<(Cache, Option<&'static str>)> {
    match std::fs::remove_file(dir.join(STAGING)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let path = dir.join(FILE);
    let Some(file) = current(&path)? else {
        return Ok((Cache::default(), None));
    };
    #[cfg(unix)]
    let before = stamp(&file, &[])?;
    let bytes = read(&file)?;
    let identity = stamp(&file, &bytes)?;
    #[cfg(unix)]
    if identity != before {
        return Err(UNAVAILABLE.into());
    }
    let (journal, tail, warning) = match decode(key, genesis, &bytes) {
        Ok((journal, tail)) => (journal, tail, None),
        // Force a staged replacement on the next edit. Never append after
        // invalid bytes or alter the file just to read a verified prefix.
        Err(Failure::Torn(journal)) => (journal, None, Some(TORN)),
        Err(Failure::Unsupported) => return Err(UNAVAILABLE.into()),
        Err(Failure::Damaged) => {
            if identity != file_stamp(&current(&path)?.ok_or(UNAVAILABLE)?)? {
                return Err(UNAVAILABLE.into());
            }
            // One private backup per profile. Replace it only after the
            // new copy is durable, before unlinking the unreadable file.
            backup(dir, &bytes)?;
            std::fs::remove_file(path)?;
            #[cfg(unix)]
            File::open(dir)?.sync_all()?;
            return Ok((Cache::default(), Some(RECOVERED)));
        }
    };
    Ok((
        Cache {
            journal,
            identity: Some(identity),
            tail,
            torn: warning.is_some(),
        },
        warning,
    ))
}

pub enum State {
    Ready(Cache),
    Unavailable,
}

#[derive(Default)]
pub struct Cache {
    journal: Journal,
    identity: Option<Stamp>,
    tail: Option<Tail>,
    torn: bool,
}

impl Cache {
    pub fn entries(&self) -> impl DoubleEndedIterator<Item = Entry<'_>> {
        self.journal.entries()
    }

    fn save(&mut self, dir: &Path, key: &seal::Key, genesis: Id) -> Result<()> {
        let path = dir.join(FILE);
        let append = self.tail.filter(|t| t.appended < COMPACT_AFTER);
        let (data, previous, appended) = if let Some(tail) = append {
            let row = self.journal.rows.last().ok_or(UNAVAILABLE)?;
            let mut bytes = Zeroizing::new(TAG.to_vec());
            postcard::to_io(&(Fields::new(), [row].as_slice()), &mut *bytes)?;
            (bytes, tail.previous, tail.appended + 1)
        } else {
            (self.journal.encode()?, [0; 32], 0)
        };
        let sealed = key.seal_local_frame(genesis, previous, &data)?;
        if sealed.len() > MAX_BASE {
            return Err(UNAVAILABLE.into());
        }
        let mut bytes = if append.is_some() {
            Vec::new()
        } else {
            LOG.to_vec()
        };
        bytes.extend(u32::try_from(sealed.len())?.to_be_bytes());
        bytes.extend(&sealed);
        let identity = if append.is_some() {
            if !path.symlink_metadata()?.is_file() {
                return Err(UNAVAILABLE.into());
            }
            let mut file = File::options().read(true).append(true).open(&path)?;
            if Some(file_stamp(&file)?) != self.identity
                || file.metadata()?.len() + bytes.len() as u64 > MAX_FILE
            {
                return Err(UNAVAILABLE.into());
            }
            file.write_all(&bytes)?;
            file.sync_data()?;
            #[cfg(not(unix))]
            std::io::Seek::rewind(&mut file)?;
            file_stamp(&file)?
        } else {
            if self.torn {
                // An interior length damaged past EOF is indistinguishable
                // from a torn append. Preserve even an apparently short tail.
                let file = current(&path)?.ok_or(UNAVAILABLE)?;
                let original = read(&file)?;
                if Some(stamp(&file, &original)?) != self.identity {
                    return Err(UNAVAILABLE.into());
                }
                backup(dir, &original)?;
            }
            let staged = stage(dir, &bytes)?;
            let file = if let Some(previous) = &self.identity {
                if &file_stamp(&current(&path)?.ok_or(UNAVAILABLE)?)? != previous {
                    return Err(UNAVAILABLE.into());
                }
                staged.persist(path)?
            } else {
                staged.persist_noclobber(path)?
            };
            #[cfg(unix)]
            File::open(dir)?.sync_all()?;
            stamp(&file, &bytes)?
        };
        self.identity = Some(identity);
        self.torn = false;
        self.tail = Some(Tail {
            previous: *blake3::hash(&sealed).as_bytes(),
            appended,
        });
        Ok(())
    }
}

impl State {
    // On an uncertain save discard the cache. Never try to append again
    // until a new session has verified the actual file.
    fn append(&mut self, entry: Entry<'_>) -> Result<Option<Cache>> {
        let prior = std::mem::replace(self, Self::Unavailable);
        let Self::Ready(mut cache) = prior else {
            *self = prior;
            return Err(UNAVAILABLE.into());
        };
        if cache.journal.append(entry) {
            Ok(Some(cache))
        } else {
            *self = Self::Ready(cache);
            Ok(None)
        }
    }

    pub fn remember(
        &mut self,
        dir: &Path,
        key: &seal::Key,
        genesis: Id,
        entry: Entry<'_>,
    ) -> Result<()> {
        if !valid(entry) {
            return Err("Invalid command history entry.".into());
        }
        if let Some(mut cache) = self.append(entry)? {
            cache.save(dir, key, genesis).map_err(|_| UNAVAILABLE)?;
            *self = Self::Ready(cache);
        }
        Ok(())
    }
}
