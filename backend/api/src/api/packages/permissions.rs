//! The signed file is published first. Only the matching record can
//! authorize it; a temporary file is never a candidate for recovery.
use super::dialog::Details;
#[cfg(feature = "installed-extensions")]
use super::fs;
use super::{Library, NamedTempFile, Write, io, read_file};
use crate::api::extension_window::{
    ExtensionDatedAccessDto, ExtensionSourcesDto, ExtensionStopDto as Reason,
};
use lalia_node::sync::app_writer::{Limits, MB};
use lalia_node::{AudienceId, DeviceId, NetworkId, blake3_hash, decode_cbor, encode_cbor};
use lalia_release::package::{Interface, Sources};
use minicbor::{Decode, Encode, bytes::ByteVec};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Rights {
    #[n(0)]
    pub read: bool,
    #[n(1)]
    pub mark: bool,
    #[n(2)]
    pub pane: bool,
    #[n(3)]
    pub sources: Option<ExtensionSourcesDto>,
    #[n(4)]
    pub dated: Option<ExtensionDatedAccessDto>,
    // Absent for all older records, preserving their canonical bytes.
    #[n(5)]
    pub submit: Option<bool>,
    #[n(6)]
    #[cbor(default, skip_if = "std::ops::Not::not")]
    pub post_answer: bool,
}

impl From<Sources> for ExtensionSourcesDto {
    fn from(sources: Sources) -> Self {
        Self {
            people: sources.people().is_some(),
            presence: sources.people() == Some(true),
            channels: sources.channels().is_some(),
            unread: sources.channels() == Some(true),
        }
    }
}

impl ExtensionSourcesDto {
    fn permitted(self, request: Self) -> bool {
        (!self.people || request.people)
            && (!self.presence || self.people && request.presence)
            && (!self.channels || request.channels)
            && (!self.unread || self.channels && request.unread)
    }
}

impl Rights {
    pub(crate) fn enabled(self) -> bool {
        self.pane
            || self.submit == Some(true)
            || self.read && self.mark
            || self.sources.is_some_and(|s| s.people || s.channels)
            || self.dated.is_some_and(|d| d.read)
    }

    pub(crate) fn writes(self) -> bool {
        self.pane || self.dated.is_some_and(|d| d.save)
    }

    fn compatible(self, copy: &Details) -> bool {
        if self.post_answer
            && (self.submit != Some(true)
                || !matches!(copy.interface, Interface::Command(word) if word.random_post))
        {
            return false;
        }
        if self.submit.is_some() {
            return matches!(copy.interface, Interface::Command(_))
                && !self.pane
                && !self.read
                && !self.mark
                && self.sources.is_none()
                && self.dated.is_none();
        }
        if let Some(dated) = self.dated {
            return matches!(copy.interface, Interface::Dated { save } if !dated.save || save && dated.read)
                && !self.read
                && !self.mark
                && !self.pane
                && self.sources.is_none();
        }
        match copy.interface {
            Interface::Dated { .. } | Interface::Command(_) => false,
            Interface::Highlight => !self.pane && self.sources.is_none(),
            Interface::Directory(request) => {
                !self.pane
                    && !self.read
                    && !self.mark
                    && self.sources.is_some_and(|s| s.permitted(request.into()))
            }
            Interface::Drawing | Interface::Reducing | Interface::Named { .. } => {
                !self.read && !self.mark && self.sources.is_none()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Choices {
    #[n(0)]
    pub chat: Option<AudienceId>,
    #[n(1)]
    pub rights: Rights,
    // The old trial fields 2 and 3 must never grant space on upgrade.
    #[n(5)]
    pub space_bytes: u64,
    #[n(4)]
    pub on: bool,
}

impl Choices {
    pub fn limits(self) -> Limits {
        Limits {
            bytes: self.space_bytes,
        }
    }

    pub fn check(self, copy: &Details) -> io::Result<()> {
        let scoped = match self.chat {
            Some(chat) if self.rights.submit.is_some() => {
                chat.is_channel_id() && self.space_bytes == 0
            }
            Some(chat) => {
                chat.is_channel_id()
                    && self.rights.sources.is_none()
                    && self.limits().valid()
                    && self.space_bytes.is_multiple_of(MB)
                    && u32::try_from(self.space_bytes / MB).is_ok()
            }
            None => self.rights.sources.is_some() && self.space_bytes == 0,
        };
        if scoped && self.rights.compatible(copy) && (!self.on || self.rights.enabled()) {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }
}

#[derive(Encode, Decode, Clone, PartialEq, Eq)]
pub(crate) struct Saved {
    #[n(0)]
    network: NetworkId,
    #[n(1)]
    device: DeviceId,
    // Publisher key followed by the package name, exactly as in App.
    #[n(2)]
    package: ByteVec,
    #[n(3)]
    pin: [u8; 32],
    #[n(4)]
    pub(super) format: u32,
    #[n(5)]
    pub choices: Choices,
    #[n(6)]
    pub reason: Option<Reason>,
}

pub(crate) const FORMAT: u32 = 1;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Switch {
    Saved,
    AlreadyOff,
}

impl Saved {
    pub fn new(
        network: NetworkId,
        device: DeviceId,
        copy: &Details,
        choices: Choices,
    ) -> io::Result<Self> {
        choices.check(copy)?;
        Ok(Self {
            network,
            device,
            package: copy.package.clone().into(),
            pin: copy.pin,
            format: if choices.rights.dated.is_some() {
                lalia_node::sync::app_reader::dated::FORMAT
            } else {
                FORMAT
            },
            choices,
            reason: None,
        })
    }

    pub fn same_grant(&self, other: &Self) -> bool {
        self.package == other.package
            && self.pin == other.pin
            && self.format == other.format
            && self.choices
                == Choices {
                    on: self.choices.on,
                    ..other.choices
                }
    }

    /// A switch may change the running state, never restore a grant
    /// from a stale worker after a record disappeared or was replaced.
    pub fn switch(
        &self,
        library: &Library,
        copy: &Details,
        on: bool,
        reason: Option<Reason>,
    ) -> io::Result<Switch> {
        let mut current = library
            .saved(self.network, self.device, copy)
            .ok_or_else(|| io::Error::other("missing permissions"))?;
        if !self.same_grant(&current) {
            return Err(io::Error::other("permissions changed"));
        }
        // A failure belongs to the start that was admitted. An explicit
        // Off supersedes it, but access loss must still clear the grant.
        if !current.choices.on
            && current.reason.is_none()
            && reason.is_some_and(|why| why != Reason::AccessLost)
        {
            return Ok(Switch::AlreadyOff);
        }
        current.choices.on = on;
        current.reason = reason;
        if reason == Some(Reason::AccessLost) {
            current.choices.rights = Rights {
                sources: current.choices.rights.sources.map(|_| Default::default()),
                dated: current.choices.rights.dated.map(|_| Default::default()),
                submit: current.choices.rights.submit.map(|_| false),
                ..Rights::default()
            };
        }
        library.save(copy, &current)?;
        Ok(Switch::Saved)
    }

    #[cfg(feature = "installed-extensions")]
    pub(super) fn enabled(&self, library: &Library, copy: &Details) -> bool {
        library
            .saved(self.network, self.device, copy)
            .is_some_and(|s| s.choices.on && self.same_grant(&s))
    }
}

#[cfg(feature = "installed-extensions")]
pub(super) fn record_name(name: &str) -> Option<&str> {
    name.strip_prefix("filter-")?
        .strip_suffix(".permissions")
        .filter(|n| super::package::valid_name(n))
}

impl Library {
    fn record(&self, name: &str) -> Option<Vec<u8>> {
        read_file(&self.dir.join(format!("filter-{name}.permissions")), 4096).ok()
    }

    #[cfg(feature = "installed-extensions")]
    pub(crate) fn record_id(&self, name: &str) -> Option<[u8; 32]> {
        self.record(name).map(|raw| blake3_hash(&raw))
    }

    #[cfg(feature = "installed-extensions")]
    pub(crate) fn matches(&self, copy: &Details) -> bool {
        self.installed(&copy.name)
            .is_ok_and(|r| Details::from(&r) == *copy)
    }

    #[cfg(feature = "installed-extensions")]
    pub(crate) fn revoke_all(&self) -> io::Result<()> {
        let mut entries = fs::read_dir(&self.dir)?;
        for entry in entries.by_ref().take(super::recovery::LIMIT * 2 + 1) {
            if let Some(name) = entry?.file_name().to_str().and_then(record_name) {
                self.forget(name)?;
            }
        }
        if entries.next().is_some() {
            return Err(io::Error::other("library too large"));
        }
        Ok(())
    }

    pub(crate) fn saved(
        &self,
        network: NetworkId,
        device: DeviceId,
        copy: &Details,
    ) -> Option<Saved> {
        let raw = self.record(&copy.name)?;
        let file: (ByteVec, [u8; 32]) = decode_cbor(&raw).ok()?;
        if file.1 != blake3_hash(&file.0) || encode_cbor(&file).ok()? != raw {
            return None;
        }
        let record: Saved = decode_cbor(&file.0).ok()?;
        let mut expected = Saved::new(network, device, copy, record.choices).ok()?;
        if !record.choices.on {
            expected.reason = record.reason;
        }
        (record == expected && encode_cbor(&record).ok()? == file.0.as_slice()).then_some(record)
    }

    pub(crate) fn save(&self, copy: &Details, record: &Saved) -> io::Result<()> {
        let bytes = encode_cbor(record).map_err(io::Error::other)?;
        let checksum = blake3_hash(&bytes);
        let file = encode_cbor(&(ByteVec::from(bytes), checksum)).map_err(io::Error::other)?;
        let mut tmp = NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(&file)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.dir.join(format!("filter-{}.permissions", copy.name)))?;
        self.flush("permissions saved")
    }

    #[cfg(feature = "installed-extensions")]
    pub(crate) fn forget(&self, name: &str) -> io::Result<()> {
        match fs::remove_file(self.dir.join(format!("filter-{name}.permissions"))) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(()) => self.flush("permissions removed"),
        }
    }
}
