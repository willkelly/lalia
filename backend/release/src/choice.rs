//! The release key that a person chose. See `doc/design/release-key.md`.

use std::fs;
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use crate::update::Offer;
use crate::{Answer, Built, Keys, Versions};

/// Beside the marks, in the folder of the versions.
const FILE: &str = "release-choice.txt";
const FIRST_LINE: &str = "lalia release choice";
const MAX_LEN: u64 = 4 * 1024;
const LOCAL: &str = "http://127.0.0.1:";

/// What a person set in place of what came with the app. The default is nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub key: Option<Keys>,
    /// Where releases are, instead of the service at sign-in.
    pub address: Option<Address>,
}

/// A plain folder on a server. What is shown is what is asked: nothing in it is hidden,
/// left out or read in two ways.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address(String);

impl Address {
    /// A name that looks like another one needs letters beyond ASCII, or `name@host`. What
    /// the network library would rewrite is refused: `..`, `%2e`, and short forms of a number
    /// as in `127.1`.
    pub fn read(line: &str) -> Option<Self> {
        let line = line.trim();
        let line = line.strip_suffix('/').unwrap_or(line);
        let local = line.starts_with(LOCAL);
        let rest = line.strip_prefix(if local { "http://" } else { "https://" })?;
        let (place, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = place.split_once(':').unwrap_or((place, "443"));
        let in_host = |b: u8| b.is_ascii_alphanumeric() || b"-.".contains(&b);
        let in_path = |b: u8| b.is_ascii_alphanumeric() || b"-._~/+=@:,".contains(&b);
        let last = host.trim_end_matches('.').rsplit('.').next();
        let numeric = last.is_some_and(|l| l.starts_with(|c: char| c.is_ascii_digit()));
        let good = line.len() <= 200
            && host.starts_with(|c: char| c.is_ascii_alphanumeric())
            && host.bytes().all(in_host)
            && (!numeric || host.parse::<Ipv4Addr>().is_ok())
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<NonZeroU16>().is_ok()
            && path.bytes().all(in_path)
            && !path.split('/').any(|part| part == "." || part == "..");
        good.then(|| Self(line.to_owned()))
    }

    /// On this computer and without HTTPS: only for a trial, whose service is there too.
    pub fn is_local(&self) -> bool {
        self.0.starts_with(LOCAL)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The file is there and does not say what the person chose. So no key is in force:
/// they may have left the compiled-in keys for a reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damaged;

impl Choice {
    /// The keys in force.
    pub fn keys<'a>(&'a self, built: &'a Built) -> &'a Keys {
        self.key.as_ref().unwrap_or(&built.keys)
    }

    fn write(&self) -> String {
        let mut text = format!("{FIRST_LINE}\n");
        for line in self.key.iter().flat_map(Keys::public) {
            text += &format!("key {line}\n");
        }
        if let Some(Address(address)) = &self.address {
            text += &format!("address {address}\n");
        }
        text
    }

    /// There is one text for each choice, so anything that this version would not write
    /// back is damage. An older app never loses a line of a later one that way.
    fn read(bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut choice = Self::default();
        for line in text.lines() {
            if let Some(key) = line.strip_prefix("key ") {
                choice.key = Some(Keys::one(key)?);
            } else if let Some(address) = line.strip_prefix("address ") {
                choice.address = Some(Address::read(address)?);
            }
        }
        (choice.write() == text).then_some(choice)
    }
}

impl Versions {
    pub fn saved_choice(&self) -> Result<Choice, Damaged> {
        let mut bytes = Vec::new();
        let file = match fs::File::open(self.folder().join(FILE)) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(Choice::default()),
            file => file.map_err(|_| Damaged)?,
        };
        let len = file.take(MAX_LEN + 1).read_to_end(&mut bytes);
        if len.is_ok_and(|len| len as u64 <= MAX_LEN) {
            Choice::read(&bytes).ok_or(Damaged)
        } else {
            Err(Damaged)
        }
    }

    /// A stop or a fault leaves the old choice or the new one, each whole.
    pub fn save_choice(&self, choice: &Choice) -> io::Result<()> {
        let file = self.folder().join(FILE);
        if *choice == Choice::default() {
            match fs::remove_file(file) {
                Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
                _ => {}
            }
        } else {
            let new = self.folder().join(format!("{FILE}.{}", std::process::id()));
            let written = fs::File::create(&new)
                .and_then(|mut out| {
                    out.write_all(choice.write().as_bytes())?;
                    out.sync_all()
                })
                .and_then(|()| fs::rename(&new, file));
            if written.is_err() {
                // If this fails too, the next start does it.
                fs::remove_file(new).ok();
            }
            written?;
        }
        self.sync()
    }

    /// What a save that was stopped has left. It was never the choice.
    pub fn clear_stopped_saves(&self) -> io::Result<()> {
        for entry in fs::read_dir(self.folder())? {
            let entry = entry?;
            let name = entry.file_name();
            let rest = name.to_str().and_then(|name| name.strip_prefix(FILE));
            if rest.is_some_and(|rest| rest.starts_with('.')) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}

/// What one window believes: the keys in force as it last saw them in the file. Each step
/// that believes a signature begins with [`Trust::follow`], so a change in another window
/// counts here from the next step on.
#[derive(Debug)]
pub struct Trust {
    built: Built,
    versions: Versions,
    system: &'static str,
    saved: Result<Choice, Damaged>,
}

/// The choice is another one than before. It goes to [`crate::update::Update::forget`],
/// with the loaded version that may still be started, if there is one.
#[must_use]
#[derive(Debug)]
pub struct Forget {
    pub(crate) ready: Option<Offer>,
}

impl Trust {
    /// The start of a window, with the loaded version that waits for it.
    ///
    /// A version that has opened never goes back. If it carries the own key itself, its
    /// whole list counts from now on, or a friend would miss the next change of keys. This
    /// happens at each start, so a stop or a full disk only puts it off.
    pub fn start(
        built: Built,
        versions: Versions,
        system: &'static str,
    ) -> io::Result<(Self, Option<Offer>)> {
        // It is never read, so one that cannot be deleted does no harm.
        versions.clear_stopped_saves().ok();
        let mut saved = versions.saved_choice();
        if let Ok(choice) = &saved
            && let Some(key) = &choice.key
            && versions.has_opened()
            && built.keys.hold(key)
            && versions
                .save_choice(&Choice {
                    key: None,
                    address: choice.address.clone(),
                })
                .is_ok()
        {
            saved = versions.saved_choice();
        }
        let trust = Self {
            built,
            versions,
            system,
            saved,
        };
        let ready = trust.ready()?;
        Ok((trust, ready))
    }

    pub fn saved(&self) -> Result<&Choice, Damaged> {
        self.saved.as_ref().map_err(|damaged| *damaged)
    }

    fn ready(&self) -> io::Result<Option<Offer>> {
        let Ok(choice) = &self.saved else {
            self.versions.unchoose_unsigned(None).ok();
            return Ok(None);
        };
        // The marks went before this choice was saved, so a disk that refuses this leaves
        // folders that no start takes. The next start of Lalia deletes them.
        self.versions.drop_unsigned(choice.keys(&self.built)).ok();
        self.versions.waiting(&self.built, choice, self.system)
    }

    fn forget(&self) -> Forget {
        Forget {
            ready: self.ready().ok().flatten(),
        }
    }

    /// Reads the file again.
    pub fn follow(&mut self) -> Option<Forget> {
        let now = self.versions.saved_choice();
        if now == self.saved {
            return None;
        }
        self.saved = now;
        Some(self.forget())
    }

    /// The same before a loaded version is started. Another window may also have deleted it
    /// and come back to the keys from before.
    pub fn follow_ready(&mut self, ready: &Offer) -> Option<Forget> {
        self.follow()
            .or_else(|| (!self.versions.holds_offer(ready)).then(|| self.forget()))
    }

    /// Saves what the person chose. It counts only if [`Trust::saved`] says so afterwards.
    pub fn choose(&mut self, wanted: &Choice) -> (Option<Forget>, io::Result<()>) {
        let saved = if self.versions.saved_choice().as_ref() == Ok(wanted) {
            Ok(())
        } else {
            // First the marks: a stop after the save leaves no version to the starter that
            // the new keys did not sign.
            let keys = wanted.keys(&self.built);
            let unchosen = self.versions.unchoose_unsigned(Some(keys));
            unchosen.and_then(|()| self.versions.save_choice(wanted))
        };
        (self.follow(), saved)
    }

    /// Nothing if no key is in force: then no word of the release counts.
    pub fn check(&self, release: Vec<u8>) -> Option<Result<Offer, Box<Answer>>> {
        let choice = self.saved.as_ref().ok()?;
        let installed = self.versions.installed(&self.built, choice);
        Some(Offer::check(
            &self.built,
            choice,
            installed.as_ref(),
            self.system,
            release,
        ))
    }
}
