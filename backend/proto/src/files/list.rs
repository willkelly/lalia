//! What is in a shared folder, as the file that its entry names
//! (`doc/design/folders.md` 2.3).
use std::cmp::Ordering;
use std::collections::BTreeMap;

use minicbor::{Decode, Decoder, Encode};

use super::names::invisible;
use crate::ids::BlobHash;
use crate::wire::{decode, encode, understood};

/// Keep the walk and writer within the limit of older readers.
pub const MAX_FOLDER_FILES: usize = 10_000;
const MAX_FILES_TO_READ: usize = 20_000;
pub const MAX_LIST_BYTES: usize = 4_000_000;
const MAX_PIECE_BYTES: usize = 255;
const MAX_PATH_BYTES: usize = 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FolderFile {
    /// From the shared folder down, with `/`.
    #[n(0)]
    pub path: String,
    #[n(1)]
    pub size: u64,
    /// None while the file is not ready.
    #[n(2)]
    pub hash: Option<BlobHash>,
    /// When it was changed, in milliseconds. Only shown.
    #[n(32)]
    pub date_ms: Option<i64>,
}

#[derive(Encode)]
#[cbor(map)]
struct List<'a> {
    #[n(0)]
    files: Vec<&'a FolderFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedFile {
    pub file: FolderFile,
    /// It has a part that this version must understand and does not.
    pub newer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooMuch {
    Files,
    Names,
}

/// Whether a path may be shared, shown and saved. The walk and the reader of
/// a list both ask this.
pub fn is_shareable_path(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES
        && path.split('/').all(|piece| {
            !piece.is_empty()
                && piece.len() <= MAX_PIECE_BYTES
                // Hidden, and with it "." and "..".
                && !piece.starts_with('.')
                && !piece.contains(|c| c == '\\' || invisible(c))
        })
}

/// The same files give the same bytes, in whatever order they come.
pub fn write_list(files: &[FolderFile]) -> Result<Vec<u8>, TooMuch> {
    if files.len() > MAX_FOLDER_FILES {
        return Err(TooMuch::Files);
    }
    let mut files: Vec<_> = files.iter().collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    encode(&List { files })
        .ok()
        .filter(|bytes| bytes.len() <= MAX_LIST_BYTES)
        .ok_or(TooMuch::Names)
}

/// None if this is no list, or over a limit. A file with a bad path is left
/// out, and of a path that stands there twice the first counts.
pub fn read_list(bytes: &[u8]) -> Option<Vec<ListedFile>> {
    if bytes.len() > MAX_LIST_BYTES {
        return None;
    }
    // Each file is judged by its own bytes, so a later part of one file does
    // not touch the others.
    let mut d = Decoder::new(bytes);
    let mut raw = None;
    let mut newer = false;
    for _ in 0..d.map().ok()?? {
        match d.i64().ok()? {
            0 if raw.is_none() => {
                let count = usize::try_from(d.array().ok()??).ok()?;
                if count > MAX_FILES_TO_READ {
                    return None;
                }
                let mut files = Vec::with_capacity(count);
                for _ in 0..count {
                    let start = d.position();
                    d.skip().ok()?;
                    files.push(bytes.get(start..d.position())?);
                }
                raw = Some(files);
            }
            0 => return None,
            key => {
                newer |= key < crate::wire::FIRST_IGNORABLE_KEY;
                d.skip().ok()?;
            }
        }
    }
    if d.position() != bytes.len() {
        return None;
    }
    let mut files = BTreeMap::new();
    for raw in raw? {
        let file: FolderFile = decode(raw).ok()?;
        if is_shareable_path(&file.path) {
            let newer = newer || !understood(&file, raw);
            let path = file.path.clone();
            files.entry(path).or_insert(ListedFile { file, newer });
        }
    }
    Some(files.into_values().collect())
}

/// What has become of a file between two lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Changed,
    Gone,
}

/// What differs between two lists that `read_list` has read. A file that only
/// became ready, or is not ready now, has not changed.
pub fn compare_lists<'a>(
    before: &'a [ListedFile],
    now: &'a [ListedFile],
) -> Vec<(&'a ListedFile, Change)> {
    let (mut before, mut now) = (before.iter().peekable(), now.iter().peekable());
    let mut found = Vec::new();
    loop {
        let order = match (before.peek(), now.peek()) {
            (None, None) => return found,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(old), Some(new)) => old.file.path.cmp(&new.file.path),
        };
        let old = before.next_if(|_| order != Ordering::Greater);
        let new = now.next_if(|_| order != Ordering::Less);
        let change = match (old, new) {
            (Some(old), Some(new)) => {
                let contents = old.file.hash.zip(new.file.hash);
                contents
                    .is_some_and(|(old, new)| old != new)
                    .then_some((new, Change::Changed))
            }
            (Some(old), None) => Some((old, Change::Gone)),
            (None, new) => new.map(|new| (new, Change::Added)),
        };
        found.extend(change);
    }
}
