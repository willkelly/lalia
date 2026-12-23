use crate::built::Built;
use crate::manifest::{File, Manifest};
use crate::signature::{Refused, open};

/// What an offered release means for the running app: the rows of the first table in
/// `doc/design/releases.md`, as far as the offered bytes decide them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Newer {
        release: Manifest,
        file: File,
    },
    SameOrOlder,
    /// Signed under the number of the running app, but not the manifest it came from.
    OtherContent,
    NotForThisSystem {
        version: String,
    },
    UnknownKey,
    BadSignature,
    Unreadable,
}

impl Built {
    /// `installed` is the manifest that this app came from. An app that was handed over by hand
    /// has none.
    pub fn answer(&self, object: &[u8], installed: Option<&Manifest>, system: &str) -> Answer {
        let release = match open(object, &self.keys) {
            Ok(release) => release,
            Err(why) => return why.into(),
        };
        let offered = (release.keys, release.number);
        let running = (self.keys.generation, self.number);
        if offered == running && installed.is_some_and(|installed| *installed != release) {
            return Answer::OtherContent;
        }
        if offered <= running {
            return Answer::SameOrOlder;
        }
        match release.files.get(system).cloned() {
            None => Answer::NotForThisSystem {
                version: release.version,
            },
            Some(file) if installed.and_then(|i| i.files.get(system)) == Some(&file) => {
                Answer::SameOrOlder
            }
            Some(file) => Answer::Newer { release, file },
        }
    }
}

impl From<Refused> for Answer {
    fn from(why: Refused) -> Self {
        match why {
            Refused::UnknownKey => Self::UnknownKey,
            Refused::Namespace | Refused::NoTouch | Refused::Signature => Self::BadSignature,
            Refused::TooLarge
            | Refused::NoSignature
            | Refused::Text
            | Refused::Magic
            | Refused::Version
            | Refused::Reserved
            | Refused::Hash
            | Refused::Kind
            | Refused::Length
            | Refused::Manifest => Self::Unreadable,
        }
    }
}
