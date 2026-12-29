//! Key 12 of an encrypted entry. Keep a malformed field as opaque as it
//! was to an earlier reader. In particular, CBOR null is not absence.
use crate::ids::{DeviceId, EventId};
use minicbor::{Decode, Decoder, Encode, Encoder, encode::Write};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Erase(Option<Vec<u8>>);

impl Erase {
    pub const LIMIT: usize = 256;

    /// Local publications group 16-byte event IDs into one byte string
    /// per device. The record size alone bounds a foreign publication.
    pub fn new(names: impl IntoIterator<Item = (DeviceId, EventId)>) -> Option<Self> {
        let mut groups = BTreeMap::<DeviceId, BTreeSet<EventId>>::new();
        for (i, (device, event)) in names.into_iter().enumerate() {
            if i == Self::LIMIT || !groups.entry(device).or_default().insert(event) {
                return None;
            }
        }
        if groups.is_empty() {
            return None;
        }
        let mut out = Encoder::new(Vec::new());
        out.map(groups.len().try_into().ok()?).ok()?;
        for (device, events) in groups {
            let bytes: Vec<_> = events.iter().flat_map(|e| *e.as_bytes()).collect();
            out.bytes(device.as_bytes()).ok()?.bytes(&bytes).ok()?;
        }
        Some(Self(Some(out.into_writer())))
    }

    pub fn present(&self) -> bool {
        self.0.is_some()
    }

    /// Validate the entire field before giving out even one name.
    pub fn names(&self) -> Option<Vec<(DeviceId, EventId)>> {
        let raw = self.0.as_deref()?;
        let mut d = Decoder::new(raw);
        let mut devices = BTreeSet::new();
        let mut names = BTreeSet::new();
        for _ in 0..d.map().ok()?? {
            let device = DeviceId::from_bytes(d.bytes().ok()?.try_into().ok()?);
            let ids = d.bytes().ok()?;
            if !devices.insert(device) || ids.is_empty() {
                return None;
            }
            let (events, tail) = ids.as_chunks::<{ EventId::LEN }>();
            if !tail.is_empty() {
                return None;
            }
            for &event in events {
                if !names.insert((device, EventId::from_bytes(event))) {
                    return None;
                }
            }
        }
        (d.position() == raw.len() && !names.is_empty()).then(|| names.into_iter().collect())
    }
}

impl<'a, C> Decode<'a, C> for Erase {
    fn decode(d: &mut Decoder<'a>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        let start = d.position();
        d.skip()?;
        Ok(Self(Some(d.input()[start..d.position()].to_vec())))
    }

    fn nil() -> Option<Self> {
        Some(Self::default())
    }
}

impl<C> Encode<C> for Erase {
    fn encode<W: Write>(
        &self,
        out: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        let raw = self
            .0
            .as_deref()
            .ok_or_else(|| minicbor::encode::Error::message("absent erase"))?;
        out.writer_mut()
            .write_all(raw)
            .map_err(minicbor::encode::Error::write)
    }

    fn is_nil(&self) -> bool {
        !self.present()
    }
}
