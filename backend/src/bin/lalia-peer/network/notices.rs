//! Private delivery receipts. Only an exact match against a currently
//! eligible contact and its verified removal can close a passive route.
use super::{Directory, EndpointId, Id, Relay, SigningKey, invalid, stage};
use iroh::EndpointAddr;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::Path,
};

const FILE: &str = "network.notices";
// A contact can have receipts for several different effective removals.
// Use the roster's set budget, not the number of controls seen so far.
const MAX_TAGS: usize = lalia_core::roster::MAX_SET_IDS;

#[derive(Default)]
enum Storage {
    #[default]
    Ready,
    Unrecognized,
    Unsaved,
    Full,
}

#[derive(Default)]
pub(super) struct Notices {
    storage: Storage,
    tags: BTreeSet<Id>,
    pending: BTreeMap<EndpointId, (EndpointAddr, Id)>,
    // Only live handoffs need a reservation here. The passive listener
    // owns its own guard, which removing the target would cancel.
    pub(super) handoffs: BTreeSet<EndpointId>,
}

impl Notices {
    pub(super) fn load(
        dir: &Path,
        directory: &Directory,
        local: EndpointId,
        key: &SigningKey,
        relay: &Relay,
    ) -> Self {
        // Bound the read even if the file grows during startup.
        let read = || -> io::Result<BTreeSet<Id>> {
            let limit = MAX_TAGS * 32;
            let mut bytes = Vec::new();
            fs::File::open(dir.join(FILE))?
                .take(u64::try_from(limit + 1).map_err(invalid)?)
                .read_to_end(&mut bytes)?;
            let (tags, tail) = bytes.as_chunks::<32>();
            if tags.is_empty() || !tail.is_empty() || !tags.is_sorted_by(|a, b| a < b) {
                return Err(invalid("invalid removal receipts"));
            }
            Ok(tags.iter().copied().collect())
        };
        let mut notices = Self::default();
        match read() {
            Ok(tags) => notices.tags = tags,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!("Could not read removal receipts: {error}");
                notices.storage = Storage::Unrecognized;
            }
        }
        notices.reconcile(directory, local, key, relay);
        notices
    }

    pub(super) fn warning(&self) -> Option<&'static str> {
        match self.storage {
            Storage::Ready => None,
            Storage::Unrecognized => Some(
                "Could not read the list of people notified of their removal. \
                 Check access to your profile folder. Notices may repeat after restart.",
            ),
            Storage::Unsaved => Some(
                "Could not save the list of people notified of their removal. \
                 Check free space on this device. Notices may repeat after restart.",
            ),
            Storage::Full => Some(
                "The list of people notified of their removal is full. \
                 You can keep chatting, but some notices may be sent again.",
            ),
        }
    }

    // A relay outage changes neither a removal nor its receipt. Preserve
    // in-flight handoffs, which own their own delivery reservations.
    pub(super) fn switch_relays(&mut self, relay: &Relay) {
        for (target, _) in self.pending.values_mut() {
            let addr = target.ip_addrs().next().copied();
            *target = match addr {
                Some(addr) => relay.target(target.id, addr),
                None => relay.via_relay(target.id),
            };
        }
    }

    pub(super) fn reconcile(
        &mut self,
        directory: &Directory,
        local: EndpointId,
        key: &SigningKey,
        relay: &Relay,
    ) {
        self.pending.clear();
        self.handoffs.clear();
        for (target, removal) in directory.removed_targets(relay) {
            let tag = blake3::Hasher::new_keyed(key.as_bytes())
                .update(b"lalia/network/removal-receipt\0")
                .update(local.as_bytes())
                .update(&directory.genesis())
                .update(target.id.as_bytes())
                .update(&removal)
                .finalize()
                .into();
            // A later proof can change the effective removal again.
            if !self.tags.contains(&tag) {
                self.pending.insert(target.id, (target, tag));
            }
        }
    }

    pub(super) fn targets(&self) -> Vec<EndpointAddr> {
        self.pending
            .values()
            .filter(|(target, _)| !self.handoffs.contains(&target.id))
            .map(|(target, _)| target.clone())
            .collect()
    }

    pub(super) fn tag(&self, endpoint: EndpointId) -> Option<Id> {
        self.pending.get(&endpoint).map(|(_, tag)| *tag)
    }

    pub(super) fn finish(
        &mut self,
        dir: &Path,
        endpoint: EndpointId,
        tag: Id,
        delivered: bool,
    ) -> bool {
        if self.tag(endpoint) != Some(tag) {
            return false;
        }
        let handoff = self.handoffs.remove(&endpoint);
        if !delivered {
            return handoff;
        }
        self.pending.remove(&endpoint);
        if self.tags.len() == MAX_TAGS {
            self.storage = Storage::Full;
            return true;
        }
        self.tags.insert(tag);
        if !matches!(self.storage, Storage::Unrecognized) {
            self.storage = match self.save(dir) {
                Ok(()) => Storage::Ready,
                Err(error) => {
                    eprintln!("Could not save removal receipts: {error}");
                    Storage::Unsaved
                }
            };
        }
        true
    }

    fn save(&self, dir: &Path) -> io::Result<()> {
        let path = dir.join(FILE);
        let bytes: Vec<u8> = self.tags.iter().flatten().copied().collect();
        stage(&path, &bytes)?.persist(&path)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
}
