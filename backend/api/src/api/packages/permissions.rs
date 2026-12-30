//! The signed file is published first. Only the matching record can
//! authorize it; a temporary file is never a candidate for recovery.
use super::dialog::Details;
#[cfg(feature = "installed-extensions")]
use super::fs;
use super::{Library, io, records};
use crate::api::extension_window::{
    ExtensionRecordAccessDto, ExtensionSourcesDto, ExtensionStopDto as Reason,
};
use lalia_node::sync::app_writer::{Limits, MB};
use lalia_node::{AudienceId, DeviceId, NetworkId, decode_cbor, encode_cbor};
use lalia_release::package::Rights as Requested;
use minicbor::{Decode, Encode, bytes::ByteVec};

#[cfg(test)]
mod tests;

/// Until the common questions are available, one worker can serve one
/// source. Do not silently omit a requested source or combine disclosures.
pub(super) fn supported(request: &lalia_release::package::Request) -> bool {
    let r = request.rights;
    let directory = r.people || r.channels;
    let sources = [directory, r.shown, r.read_own, r.argument];
    !request.card
        && !r.read_card
        && !r.share
        && sources.into_iter().filter(|s| *s).count() == 1
        && request.answer == r.argument
        && request.beside == r.shown
        && r.shown == r.mark
        && request.pane.as_deref() == (directory || r.read_own).then_some("home")
        && (!r.random || r.argument)
        // Until reduce returns free positions, the disposable planner
        // needs the complete set of kinds whose histories it interprets.
        && (!request.cleanup
            || request.formats.get(&1).is_some_and(|kinds| {
                kinds.iter().copied().eq([0, 1, 2, 3, 4, u32::MAX])
            }))
        && (!r.local_date
            || r.read_own
                && !request.cleanup
                && request
                    .formats
                    .get(&2)
                    .is_some_and(|kinds| [0, 1, 2].iter().all(|k| kinds.contains(k))))
        && request.formats.len() == usize::from(r.read_own)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Rights {
    #[n(0)]
    pub read: bool,
    #[n(1)]
    pub mark: bool,
    #[n(2)]
    pub random: bool,
    #[n(7)]
    pub local_date: bool,
    #[n(3)]
    pub sources: Option<ExtensionSourcesDto>,
    #[n(4)]
    pub records: Option<ExtensionRecordAccessDto>,
    #[n(5)]
    pub submit: Option<bool>,
    #[n(6)]
    #[cbor(default, skip_if = "std::ops::Not::not")]
    pub post_answer: bool,
}

impl From<Requested> for ExtensionSourcesDto {
    fn from(r: Requested) -> Self {
        Self {
            people: r.people,
            presence: r.presence,
            channels: r.channels,
            unread: r.unread,
        }
    }
}

impl Rights {
    pub(crate) fn reads_records(self) -> bool {
        self.records.is_some_and(|r| r.read)
    }

    pub(crate) fn enabled(self) -> bool {
        self.reads_records()
            || self.submit == Some(true)
            || self.read && self.mark
            || self.sources.is_some_and(|s| s.people || s.channels)
    }

    pub(crate) fn writes(self) -> bool {
        self.records.is_some_and(|r| r.save)
    }

    fn compatible(self, copy: &Details) -> bool {
        let r = copy.request.rights;
        let s = self.sources.unwrap_or_default();
        self.records.is_some() == r.read_own
            && self.sources.is_some() == (r.people || r.channels)
            && self.submit.is_some() == r.argument
            && (!self.read || r.shown)
            && (!self.mark || r.mark)
            && (!self.writes() || r.save && self.reads_records())
            && (!self.local_date || r.local_date)
            && (!self.random || r.random && (self.reads_records() || self.submit == Some(true)))
            && (!self.post_answer || r.post && self.submit == Some(true))
            && (!s.people || r.people)
            && (!s.presence || r.presence && s.people)
            && (!s.channels || r.channels)
            && (!s.unread || r.unread && s.channels)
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
        let r = copy.request.rights;
        let channel = r.shown || r.argument || r.read_own;
        let scoped =
            self.chat.is_some() == channel && self.chat.is_none_or(|chat| chat.is_channel_id());
        let space = if r.read_own || r.shown {
            self.limits().valid()
                && self.space_bytes.is_multiple_of(MB)
                && u32::try_from(self.space_bytes / MB).is_ok()
        } else {
            self.space_bytes == 0
        };
        if scoped
            && space
            && supported(&copy.request)
            && self.rights.compatible(copy)
            && (!self.on || self.rights.enabled() && (!r.local_date || self.rights.local_date))
        {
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
            format: copy
                .request
                .formats
                .keys()
                .next()
                .copied()
                .unwrap_or_default(),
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
                records: current.choices.rights.records.map(|_| Default::default()),
                submit: current.choices.rights.submit.map(|_| false),
                ..Rights::default()
            };
        }
        current.choices.check(copy)?;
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
        records::read(&self.dir.join(format!("filter-{name}.permissions"))).ok()
    }

    #[cfg(feature = "installed-extensions")]
    pub(crate) fn record_id(&self, name: &str) -> Option<[u8; 32]> {
        self.record(name).map(|raw| lalia_node::blake3_hash(&raw))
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
        let bytes = records::payload(&raw)?;
        let record: Saved = decode_cbor(&bytes).ok()?;
        let mut expected = Saved::new(network, device, copy, record.choices).ok()?;
        if !record.choices.on {
            expected.reason = record.reason;
        }
        (record == expected && encode_cbor(&record).ok()? == bytes).then_some(record)
    }

    pub(crate) fn save(&self, copy: &Details, record: &Saved) -> io::Result<()> {
        let bytes = encode_cbor(record).map_err(io::Error::other)?;
        let path = self.dir.join(format!("filter-{}.permissions", copy.name));
        records::save(&path, bytes, || self.flush("permissions saved"))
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
