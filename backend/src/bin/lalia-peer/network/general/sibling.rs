//! Each request names one public generation. Only wrapped history secrets
//! leave this driver, and only for the sibling's certified device key.
use super::*;
use crate::network::{Session, profile::device_recipient};
use lalia::hpke;
use lalia_core::history::PostGrant;

fn context(roster: &Roster, from: &PostGrant, to: &PostGrant, public: Id) -> Vec<u8> {
    // Both sides check current grants. An unrelated roster advance must
    // not invalidate a wrap for the same devices and certified key.
    [
        b"lalia/network/sibling-history\0".as_slice(),
        &roster.pin().genesis,
        &from.account,
        &from.device,
        &to.device,
        &public,
    ]
    .concat()
}

impl Session<'_> {
    fn history_pair(&self, source: EndpointId) -> Option<(&Reader, PostGrant, PostGrant)> {
        let local = self.directory.check_local(self.local, &self.key).ok()?;
        let remote = self.directory.local_grant(source)?;
        let reader = self.general.as_ref()?.proofs.reader.as_ref()?;
        (remote.account == local.account
            && remote.device != local.device
            && reader.device == local.device
            && reader.account == local.account
            && self.directory.roster.history_key(&local.account) == Some(reader.current))
        .then_some((reader, local, remote))
    }

    pub(in crate::network) fn missing_history_keys(&self, source: EndpointId) -> Vec<Id> {
        let Some((reader, _, _)) = self.history_pair(source) else {
            return vec![];
        };
        reader
            .generations
            .iter()
            .copied()
            .filter(|public| !reader.keys.contains_key(public))
            .collect()
    }

    pub(in crate::network) fn wrap_history_key(
        &self,
        source: EndpointId,
        public: Id,
    ) -> Option<String> {
        let (reader, local, remote) = self.history_pair(source)?;
        let roster = &self.directory.roster;
        let recipient = roster.recipient_key(&remote.device)?;
        let key = reader.keys.get(&public)?;
        let label = context(roster, &local, &remote, public);
        hpke::wrap(&recipient, &label, key.as_bytes())
            .ok()
            .map(hex::encode)
    }

    pub(in crate::network) fn receive_history_key(
        &mut self,
        source: EndpointId,
        public: Id,
        wrapped: &str,
    ) {
        let Some((reader, local, remote)) = self.history_pair(source) else {
            return;
        };
        let roster = &self.directory.roster;
        let generations = &reader.generations;
        let label = context(roster, &remote, &local, public);
        let mut bytes = [0; 80];
        if reader.keys.contains_key(&public)
            || !generations.contains(&public)
            || hex::decode_to_slice(wrapped, &mut bytes).is_err()
        {
            return;
        }
        let Ok(secret) = device_recipient(self.dir, roster, self.local)
            .and_then(|device| device.unwrap(&label, &bytes))
        else {
            return;
        };
        let key = Secret::from_bytes(*secret);
        if key.public() != public {
            return;
        }
        if rekey::install(self.dir, &key, generations.first() == Some(&public)).is_err() {
            eprintln!("Could not save a shared history key.");
            return;
        }
        let chat = self.general.as_mut().unwrap();
        let reader = chat.proofs.reader.as_mut().unwrap();
        reader.keys.insert(public, key);
        if public == reader.current {
            reader.current_absent = false;
        }
        chat.adopt(self.dir, &self.directory, &self.history);
        chat.feed.refresh();
    }
}
