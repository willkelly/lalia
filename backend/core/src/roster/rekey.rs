//! A device cut and the new archive audience are one signed statement.
//! The roster authenticates the ciphertexts. Opening them and checking the
//! resulting public key belong to the recipient.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryRekey {
    /// Set commitment (`Roster::tip`) immediately before this rotation.
    pub parent: Id,
    /// The retired device, never a recipient of this generation.
    pub device: Id,
    pub public: Id,
    #[serde(with = "wraps")]
    pub wraps: BTreeMap<Id, [u8; 80]>,
}

// Use the same strictly ordered fixed-width sequence for the detached
// proof and the signed byte string. JSON map keys cannot express IDs.
pub(super) mod wraps {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error as _};

    pub const WIDTH: usize = size_of::<Id>() + 80;

    pub fn pack(wraps: &BTreeMap<Id, [u8; 80]>) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(wraps.len() * WIDTH);
        for (id, ciphertext) in wraps {
            bytes.extend(id);
            bytes.extend(ciphertext);
        }
        bytes
    }

    pub fn serialize<S: Serializer>(
        wraps: &BTreeMap<Id, [u8; 80]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&pack(wraps))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<Id, [u8; 80]>, D::Error> {
        unpack(&Vec::<u8>::deserialize(deserializer)?).map_err(D::Error::custom)
    }

    pub(in crate::roster) fn unpack(bytes: &[u8]) -> Result<BTreeMap<Id, [u8; 80]>, &'static str> {
        let (entries, remainder) = bytes.as_chunks::<WIDTH>();
        if bytes.len() > signed::MAX_BYTES || !remainder.is_empty() {
            return Err("invalid wrap length");
        }
        let mut result = BTreeMap::new();
        for entry in entries {
            let (device, ciphertext) = entry.split_at(size_of::<Id>());
            let id: Id = device.try_into().unwrap();
            if result.last_key_value().is_some_and(|(prev, _)| *prev >= id) {
                return Err("unordered or duplicate recipient");
            }
            result.insert(id, ciphertext.try_into().unwrap());
        }
        Ok(result)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Rotation {
    pub rekeys: Vec<HistoryRekey>,
    generations: Vec<Id>,
    pub revoked: BTreeMap<Id, BTreeSet<Id>>,
    pub forked: bool,
    // A reset can settle ordinary rekey forks, never an unseen sibling
    // authorized by the same old code.
    reset_heads: BTreeSet<Id>,
    // First rotation that omitted a pairing. Later rotations must never
    // retroactively witness one of that device's stale invitations.
    pub(super) suspended: BTreeMap<Id, Id>,
}

impl Rotation {
    pub(super) fn conflicting_resets(&self) -> bool {
        self.reset_heads.len() > 1
    }

    pub fn disabled(&self, device: &Id) -> bool {
        self.forked || self.revoked.contains_key(device) || self.suspended.contains_key(device)
    }

    pub fn advance(&mut self, id: Id, rekey: &HistoryRekey, paired: impl Iterator<Item = Id>) {
        self.revoked.entry(rekey.device).or_default().insert(id);
        if self.forked {
            return;
        }
        for device in paired {
            if !self.revoked.contains_key(&device) && !rekey.wraps.contains_key(&device) {
                self.suspended.entry(device).or_insert(id);
            }
        }
        self.rekeys.push(rekey.clone());
        self.generations.push(rekey.public);
    }

    // Evaluate in the cited graph, never in the receiver's arrival order.
    // A valid sequence is totally ordered by ancestry. Keep all device cuts
    // even on a fork, but never select either branch for provisioning.
    pub fn project(
        ordered: &[&Change],
        ancestry: &Ancestry,
        members: &BTreeMap<Id, Member>,
    ) -> BTreeMap<Id, Self> {
        if !ordered.iter().any(|c| {
            matches!(c.action, Action::Revoke { .. })
                || c.enrollment().is_some()
                || c.reset().is_some()
                || c.replacement().is_some()
        }) {
            return BTreeMap::new();
        }
        let mut pairs = BTreeMap::<Id, Vec<_>>::new();
        let mut claimed = BTreeSet::new();
        let mut enrolled = BTreeMap::new();
        let mut rotations = BTreeMap::<Id, Self>::new();
        for change in ordered {
            if change.enrollment().is_some() {
                let account = change.issuers[0];
                if enrolled.insert(account, change.id).is_some() {
                    rotations.entry(account).or_default().forked = true;
                }
            }
            if let Action::Device { device, request }
            | Action::DeviceAfter {
                device, request, ..
            }
            | Action::SignIn {
                device, request, ..
            } = &change.action
            {
                let account = change.issuers[0];
                pairs.entry(account).or_default().push((change.id, *device));
                claimed.extend(request.certificate().all_keys().map(|key| (account, key)));
            }
        }
        let mut latest = BTreeMap::new();
        for change in ordered {
            if change.replacement().is_some() || change.reset().is_some() {
                let rotation = rotations.entry(change.issuers[0]).or_default();
                rotation
                    .reset_heads
                    .retain(|id| !ancestry.includes(&change.id, id));
                rotation.reset_heads.insert(change.id);
            }
            if change.reset().is_some() {
                let account = change.issuers[0];
                let member = &members[&account];
                let reset = &member.resets[&change.id];
                let rotation = rotations.entry(account).or_default();
                // A reset adopts every verified prior generation, including
                // both sides of a fork, under a fresh offline authority.
                rotation.forked = rotation.conflicting_resets();
                rotation.suspended.clear();
                rotation.generations.clear();
                if !rotation.forked {
                    rotation.generations.extend(
                        reset
                            .recovery
                            .wraps
                            .keys()
                            .copied()
                            .filter(|key| Some(*key) != member.history_key && *key != reset.public)
                            .chain([reset.public]),
                    );
                }
                for (&device, cert) in &member.devices {
                    if !reset.wraps.contains_key(&device)
                        && cert.pairings.as_ref().is_none_or(|paths| {
                            paths
                                .iter()
                                .any(|(_, id)| ancestry.includes(&change.id, id))
                        })
                    {
                        // Keep every concurrent first cut, never extend
                        // one already observed by this recovery.
                        let cuts = rotation.revoked.entry(device).or_default();
                        if !cuts.iter().any(|id| ancestry.includes(&change.id, id)) {
                            cuts.insert(change.id);
                        }
                    }
                }
                latest.insert(account, change.id);
                continue;
            }
            let Action::Revoke { rekey, .. } = &change.action else {
                continue;
            };
            let account = change.issuers[0];
            let rotation = rotations.entry(account).or_default();
            // A concurrent pairing or sign-in for this same account can
            // claim the new public key. Do not assume which writer knew
            // its secret, or select that key for survivor traffic.
            if enrolled.get(&account).is_some_and(|id| {
                !ancestry.includes(&change.id, id) && !ancestry.includes(id, &change.id)
            }) || latest
                .insert(account, change.id)
                .is_some_and(|previous| !ancestry.includes(&change.id, &previous))
                || claimed.contains(&(account, rekey.public))
            {
                rotation.forked = true;
                rotation.rekeys.clear();
                rotation.generations.clear();
                rotation.suspended.clear();
            }
            // A sibling pairing cannot join an audience that never saw it.
            // A subsequent pairing must explicitly descend from the rekey.
            let paired = pairs
                .get(&account)
                .into_iter()
                .flatten()
                .filter_map(|(id, device)| (!ancestry.includes(id, &change.id)).then_some(*device));
            rotation.advance(change.id, rekey, paired);
        }
        // A concurrent device rotation sealed its generation to a different
        // code. Neither backup is complete. Preserve the cuts but do not
        // choose a usable generation or authorize either divergent branch.
        for (account, rotation) in &mut rotations {
            for &id in members[account].recovery.replacements.keys() {
                if !rotation
                    .reset_heads
                    .iter()
                    .any(|head| *head == id || ancestry.includes(head, &id))
                {
                    continue;
                }
                for cut in rotation.revoked.values().flatten() {
                    if !ancestry.includes(&id, cut) && !ancestry.includes(cut, &id) {
                        rotation.reset_heads.insert(id);
                        rotation.reset_heads.insert(*cut);
                    }
                }
            }
            if rotation.conflicting_resets() {
                rotation.forked = true;
                rotation.generations.clear();
            }
        }
        rotations
    }

    pub fn permits_invite(&self, device: &Id, invitation: &Id, ancestry: &Ancestry) -> bool {
        if self.forked {
            return self
                .revoked
                .values()
                .flatten()
                .chain(
                    self.reset_heads
                        .iter()
                        .filter(|_| self.conflicting_resets()),
                )
                .all(|id| ancestry.includes(id, invitation));
        }
        self.suspended
            .get(device)
            .is_none_or(|id| ancestry.includes(id, invitation))
            && self
                .revoked
                .get(device)
                .is_none_or(|cuts| cuts.iter().all(|id| ancestry.includes(id, invitation)))
    }
}

impl Member {
    pub(super) fn generations(&self) -> impl Iterator<Item = Id> + '_ {
        self.history_key
            .into_iter()
            .chain(self.rotation.generations.iter().copied())
    }

    pub(super) fn active_device(&self, id: &Id, disputed: &BTreeSet<PublicKey>) -> bool {
        self.devices.get(id).is_some_and(|cert| {
            !self.rotation.disabled(id)
                && cert.paths(self).next().is_some()
                && !cert.keys().any(|key| disputed.contains(&key))
        })
    }

    pub(super) fn survivors<'a>(
        &'a self,
        device: Id,
        disputed: &'a BTreeSet<PublicKey>,
    ) -> Result<impl Iterator<Item = &'a Id>, Error> {
        // An account certificate protects the signup installation from
        // ordinary revocation. Once a code-authorized reset has moved the
        // root, a retained installation is just another history recipient.
        // The verifier restricts resets to the signed parent snapshot.
        let retained = self.resets.values().any(|r| r.wraps.contains_key(&device));
        if !self.admitted()
            || self.history_key.is_none()
            || !self
                .devices
                .get(&device)
                .is_some_and(|cert| cert.pairings.is_some() || retained)
            || !self.active_device(&device, disputed)
        {
            return Err(Error::Unauthorized);
        }
        Ok(self
            .devices
            .keys()
            .filter(move |id| **id != device && self.active_device(id, disputed)))
    }

    pub(super) fn check_rekey(
        &self,
        rekey: &HistoryRekey,
        disputed: &BTreeSet<PublicKey>,
    ) -> Result<(), Error> {
        let survivors = self.survivors(rekey.device, disputed)?;
        if rekey.wraps.is_empty() || !survivors.eq(rekey.wraps.keys()) {
            return Err(Error::InvalidProof);
        }
        let mut keys = self
            .devices
            .values()
            .flat_map(Certificate::all_keys)
            .chain([self.root])
            .chain(self.recovery.enrollment.map(|e| e.service))
            .chain(self.successors.values().copied())
            .chain(self.reset_keys())
            .chain(self.generations())
            .collect();
        records::insert_recipient(&mut keys, rekey.public)
    }
}

impl Roster {
    /// Current recipient, absent for legacy, forked or frozen accounts.
    pub fn history_key(&self, account: &Id) -> Option<Id> {
        let member = self.members.get(account)?;
        if member.rotation.forked
            || self.account_requires_update(account)
            || member.authority(None, &self.ancestry).is_err()
        {
            return None;
        }
        member
            .rotation
            .generations
            .last()
            .copied()
            .or(member.history_key)
    }

    /// Certified recipients in authority order, initial generation first.
    pub fn history_generations(&self, account: &Id) -> Vec<Id> {
        self.members
            .get(account)
            .into_iter()
            .flat_map(Member::generations)
            .collect()
    }

    /// Recovery evidence in authority order, excluding the initial generation.
    pub fn history_rekeys(&self, account: &Id) -> &[HistoryRekey] {
        self.members
            .get(account)
            .map_or(&[], |m| &m.rotation.rekeys)
    }

    /// Retire one paired device and certify a fresh archive key for exactly
    /// the remaining active devices. Bind each wrap to this roster's tip.
    pub fn revoke_device(
        &self,
        root: &SigningKey,
        account: Id,
        device: Id,
        public: Id,
        wraps: BTreeMap<Id, [u8; 80]>,
        heads: &[Head],
    ) -> Result<Self, Error> {
        let member = self
            .members
            .get(&account)
            .filter(|_| self.account_root(&account) == Some(records::public(root)))
            .ok_or(Error::Unauthorized)?;
        let rekey = HistoryRekey {
            parent: self.tip(),
            device,
            public,
            wraps,
        };
        self.check_not_holder([public])?;
        member.check_rekey(&rekey, &self.disputed)?;
        if heads.iter().any(|head| head.device != device) {
            return Err(Error::InvalidProof);
        }
        heads::verify(
            &self.pin,
            self.general_conversation(),
            &self.members,
            member,
            heads,
            |id| self.has_control(id),
        )?;
        self.extend(
            &[root],
            vec![account],
            self.history_frontier(),
            member,
            Action::Revoke {
                rekey,
                heads: heads.to_vec(),
                sign_in: None,
            },
        )
    }
}
