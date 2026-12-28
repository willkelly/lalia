//! The signed file is published first. Only the matching record can
//! authorize it; a temporary file is never a candidate for recovery.
use super::dialog::{
    Details,
    runner::{Reason, Rights},
};
use super::{Library, NamedTempFile, Write, fs, io, read_file};
use lalia_node::sync::app_writer::{Limits, MB};
use lalia_node::{AudienceId, DeviceId, NetworkId, blake3_hash, decode_cbor, encode_cbor};
use minicbor::{Decode, Encode, bytes::ByteVec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Choices {
    #[n(0)]
    pub chat: AudienceId,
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
        if self.chat.is_channel_id()
            && self.limits().valid()
            && self.space_bytes.is_multiple_of(MB)
            && u32::try_from(self.space_bytes / MB).is_ok()
            && self.rights.compatible(copy)
            && (!self.on || self.rights.enabled())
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
    format: u32,
    #[n(5)]
    pub choices: Choices,
    #[n(6)]
    pub reason: Option<Reason>,
}

pub(crate) const FORMAT: u32 = 1;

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
            format: FORMAT,
            choices,
            reason: None,
        })
    }

    pub fn same_grant(&self, other: &Self) -> bool {
        self.package == other.package
            && self.pin == other.pin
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
    ) -> io::Result<()> {
        let mut current = library
            .saved(self.network, self.device, copy)
            .ok_or_else(|| io::Error::other("missing permissions"))?;
        if !self.same_grant(&current) {
            return Err(io::Error::other("permissions changed"));
        }
        current.choices.on = on;
        current.reason = reason;
        if reason == Some(Reason::AccessLost) {
            current.choices.rights = Rights::default();
        }
        library.save(copy, &current)
    }
}

pub(super) fn record_name(name: &str) -> Option<&str> {
    name.strip_prefix("filter-")?
        .strip_suffix(".permissions")
        .filter(|n| super::package::valid_name(n))
}

impl Library {
    fn record(&self, name: &str) -> Option<Vec<u8>> {
        read_file(&self.dir.join(format!("filter-{name}.permissions")), 4096).ok()
    }

    pub(crate) fn record_id(&self, name: &str) -> Option<[u8; 32]> {
        self.record(name).map(|raw| blake3_hash(&raw))
    }

    pub(crate) fn matches(&self, copy: &Details) -> bool {
        self.installed(&copy.name)
            .is_ok_and(|r| Details::from(&r) == *copy)
    }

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

    pub(crate) fn forget(&self, name: &str) -> io::Result<()> {
        match fs::remove_file(self.dir.join(format!("filter-{name}.permissions"))) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(()) => self.flush("permissions removed"),
        }
    }
}
