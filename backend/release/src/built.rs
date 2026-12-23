use crate::keys::Keys;
use crate::manifest::{bytes, count, name};

const START: &str = "lalia release build ";
const END: &str = "end of release build\n";

/// What a build for friends knows of itself. It stands as text in the library, so that the
/// signing command finds it in the finished app and nobody types it a second time.
#[cfg(feature = "updates")]
const TEXT: Option<&str> = Some(concat!(
    "lalia release build ",
    env!(
        "LALIA_RELEASE",
        "a build with updates needs `<number> <version> <commit>`"
    ),
    "\n",
    include_str!("../keys.txt"),
    "end of release build\n"
));
#[cfg(not(feature = "updates"))]
const TEXT: Option<&str> = None;

#[derive(Clone, Debug)]
pub struct Built {
    pub number: u64,
    pub version: String,
    pub commit: [u8; 20],
    pub keys: Keys,
}

impl Built {
    /// This build. `None` in a build for developers, which has no updates.
    pub fn this() -> Option<Self> {
        TEXT.map(|text| {
            Self::read(text).expect("the signing command and the check of the app have read this")
        })
    }

    /// The one build that this library says it is.
    pub fn find(library: &[u8]) -> Option<Self> {
        let mut found = library
            .windows(START.len())
            .enumerate()
            .filter(|(_, bytes)| *bytes == START.as_bytes())
            .filter_map(|(at, _)| {
                let rest = &library[at..];
                let end = rest.windows(END.len()).position(|b| b == END.as_bytes())?;
                Self::read(std::str::from_utf8(&rest[..end + END.len()]).ok()?)
            });
        let one = found.next()?;
        found.next().is_none().then_some(one)
    }

    fn read(text: &str) -> Option<Self> {
        let (about, keys) = text
            .strip_prefix(START)?
            .strip_suffix(END)?
            .split_once('\n')?;
        let mut words = about.split(' ');
        let built = Self {
            number: count(words.next()?).ok()?,
            version: name(words.next()?).ok()?,
            commit: bytes(words.next()?).ok()?,
            keys: Keys::read(keys).ok()?,
        };
        words.next().is_none().then_some(built)
    }
}
