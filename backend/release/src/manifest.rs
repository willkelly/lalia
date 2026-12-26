use std::collections::BTreeMap;
use std::fmt;

/// The most bytes that an app reads of a manifest with its signature.
pub const MAX_LEN: usize = 64 * 1024;

const FIRST_LINE: &str = "lalia release";

/// One release. From outside of this crate the only way to read one is [`crate::open`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// Generation of the release keys.
    pub keys: u64,
    /// [`crate::Keys::sha256`] of the list in the app. A new list needs a new generation.
    pub list: [u8; 32],
    /// Counts all releases, also over the generations: the starter takes the highest folder.
    pub number: u64,
    /// For people only; nothing is decided by it.
    pub version: String,
    pub commit: [u8; 20],
    /// By the name of the system.
    pub files: BTreeMap<String, File>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub size: u64,
    pub sha256: [u8; 32],
}

/// The text breaks a rule of the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the description of the release cannot be read")
    }
}

impl std::error::Error for Unreadable {}

impl Manifest {
    /// Lines with an unknown first word are skipped, so that later versions can add some.
    pub(crate) fn read(text: &[u8]) -> Result<Self, Unreadable> {
        if text.len() > MAX_LEN || !text.iter().all(|b| matches!(b, b'\n' | b' '..=b'~')) {
            return Err(Unreadable);
        }
        let text = std::str::from_utf8(text).map_err(|_| Unreadable)?;
        let mut lines = text.strip_suffix('\n').ok_or(Unreadable)?.split('\n');
        if lines.next() != Some(FIRST_LINE) {
            return Err(Unreadable);
        }
        let (mut keys, mut number, mut version, mut commit) = (None, None, None, None);
        let mut files = BTreeMap::new();
        for line in lines {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "keys" => {
                    let (generation, sum) = rest.split_once(" sha256:").ok_or(Unreadable)?;
                    once(&mut keys, (count(generation)?, bytes(sum)?))?;
                }
                "number" => once(&mut number, count(rest)?)?,
                "version" => once(&mut version, name(rest)?)?,
                "commit" => once(&mut commit, bytes(rest)?)?,
                "file" => {
                    let (system, file) = rest.split_once(' ').ok_or(Unreadable)?;
                    let (size, sum) = file.split_once(" sha256:").ok_or(Unreadable)?;
                    let file = File {
                        size: count(size)?,
                        sha256: bytes(sum)?,
                    };
                    if files.insert(name(system)?, file).is_some() {
                        return Err(Unreadable);
                    }
                }
                _ => {}
            }
        }
        let (keys, list) = keys.ok_or(Unreadable)?;
        Ok(Self {
            keys,
            list,
            number: number.ok_or(Unreadable)?,
            version: version.ok_or(Unreadable)?,
            commit: commit.ok_or(Unreadable)?,
            files,
        })
    }

    /// The text that gets signed. It is refused if an app could not read it back.
    pub fn write(&self) -> Result<String, Unreadable> {
        let mut text = format!(
            "{FIRST_LINE}\nkeys {} sha256:{}\nnumber {}\nversion {}\ncommit {}\n",
            self.keys,
            hex::encode(self.list),
            self.number,
            self.version,
            hex::encode(self.commit)
        );
        for (system, File { size, sha256 }) in &self.files {
            text += &format!("file {system} {size} sha256:{}\n", hex::encode(sha256));
        }
        match Self::read(text.as_bytes()) {
            Ok(back) if back == *self => Ok(text),
            _ => Err(Unreadable),
        }
    }
}

fn once<T>(place: &mut Option<T>, value: T) -> Result<(), Unreadable> {
    match place.replace(value) {
        None => Ok(()),
        Some(_) => Err(Unreadable),
    }
}

/// One spelling for each number: no sign, no leading zero, and never zero.
pub(crate) fn count(text: &str) -> Result<u64, Unreadable> {
    match text.as_bytes().first() {
        Some(b'1'..=b'9') => text.parse().map_err(|_| Unreadable),
        _ => Err(Unreadable),
    }
}

pub(crate) fn name(text: &str) -> Result<String, Unreadable> {
    let good = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+');
    if (1..=64).contains(&text.len()) && text.bytes().all(good) {
        Ok(text.to_owned())
    } else {
        Err(Unreadable)
    }
}

pub(crate) fn bytes<const N: usize>(text: &str) -> Result<[u8; N], Unreadable> {
    let mut out = [0; N];
    if text.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(Unreadable);
    }
    hex::decode_to_slice(text, &mut out).map_err(|_| Unreadable)?;
    Ok(out)
}
