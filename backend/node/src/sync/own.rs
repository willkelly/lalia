//! What the key of this device has signed, for a writer that must not run
//! twice, and not go on in an empty store (`bridge-import.md`, "A lost bridge").
use super::*;
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody};

impl Node {
    /// Whether everything that this device ever wrote is here again: each chat
    /// that it may write in was compared whole with a device, and no number is
    /// missing. That device can lack the last ones, or all: to wait for them
    /// would be for ever if there are none. They stop this one once when they
    /// come. From a yes on, a newer entry that arrives is another writer's.
    pub fn own_entries_back(&self) -> Result<bool> {
        let mut s = self.state.lock()?;
        let back = s.own_entries_back()?;
        s.elsewhere &= !back;
        Ok(back)
    }

    /// Whether an entry came that this device signed and this store did not
    /// write. Then a second copy of the profile is running.
    pub fn written_elsewhere(&self) -> Result<bool, Ended> {
        Ok(self.state.lock()?.elsewhere)
    }

    /// Announces every change of the jobs, of a pair and of its stream.
    pub fn watch_progress(&self) -> Result<watch::Receiver<()>, Ended> {
        Ok(self.state.lock()?.progress.subscribe())
    }
}

impl State {
    fn own_entries_back(&self) -> Result<bool> {
        let read = self.store.sync()?;
        let roster = read.trust().roster();
        let ids = roster.audience_ids().into_iter();
        let chats: Vec<_> = ids.filter(|&a| roster.can_author(self.local, a)).collect();
        if !roster.is_device_active(self.local) {
            return Ok(false);
        }
        let compared = |a| {
            let mut pairs = self.pairs.map.iter().filter(|((_, b), _)| *b == a);
            pairs.any(|(_, pair)| pair.in_sync(&self.devices.keeper, read.trust()))
        };
        // The numbers are counted last. That reads each of its entries.
        if !chats.iter().all(|&a| compared(a)) {
            return Ok(false);
        }
        for a in chats {
            if read.last_without_hole(a, self.local)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Ask before they are saved.
    pub(super) fn is_written_elsewhere(
        &self,
        a: AudienceId,
        batch: &[SignedEnvelope],
    ) -> Result<bool> {
        let read = self.store.sync()?;
        for entry in batch {
            if entry.signer == self.local && entry.domain == DOMAIN_ENTRY {
                let body: EncryptedEntryBody = lalia_proto::wire::decode(&entry.payload)?;
                let nr = body.author_seq.unwrap_or(0);
                if read.is_new(a, self.local, entry_envelope_hash(entry), nr)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
