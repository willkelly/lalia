//! Emergency replacement is authorized by the offline code, not by the
//! installation being replaced. The owner explicitly lists survivors.
use super::*;
use crate::safe::Wire;
use signed::Value::{Array, Bytes, Map};

const FEATURE: &str = "recoverAccount";
const ACCEPT: &str = "netAcceptRecovery";
const PAST: &str = "survivorHistory";
const MAX_PAYLOAD: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountReset {
    pub parent: Id,
    pub public: Id,
    /// Device ID → fresh history key sealed for that survivor.
    pub wraps: BTreeMap<Id, [u8; 80]>,
    /// (Survivor device ID, prior history public key) → sealed secret.
    pub past: BTreeMap<(Id, Id), [u8; 80]>,
    pub recovery: Recovery,
    pub heads: Vec<Head>,
}

impl Change {
    pub(super) fn reset(&self) -> Option<&[u8]> {
        match &self.action {
            Action::Account {
                effect,
                critical: true,
                feature,
                payload,
            } if effect == "replace" && feature == FEATURE => Some(payload),
            _ => None,
        }
    }
}

fn id(bytes: &[u8]) -> Result<Id, Error> {
    bytes.try_into().map_err(|_| Error::InvalidProof)
}

fn pack_heads(heads: &[Head]) -> Result<Vec<u8>, Error> {
    heads::check_list(heads)?;
    let mut out = Vec::new();
    for head in heads {
        let data = head.header.bytes().map_err(|_| Error::InvalidProof)?;
        out.extend(head.device);
        out.extend(head.sequence.to_be_bytes());
        out.extend(head.event);
        out.extend(
            u16::try_from(data.len())
                .map_err(|_| signed::Error::Limit)?
                .to_be_bytes(),
        );
        out.extend(data);
        if out.len() > MAX_PAYLOAD {
            return Err(signed::Error::Limit.into());
        }
    }
    Ok(out)
}

fn take<'a, const N: usize>(bytes: &mut &'a [u8]) -> Result<&'a [u8; N], Error> {
    let (first, rest) = bytes.split_first_chunk().ok_or(Error::InvalidProof)?;
    *bytes = rest;
    Ok(first)
}

fn unpack_heads(mut bytes: &[u8]) -> Result<Vec<Head>, Error> {
    let mut heads = vec![];
    while !bytes.is_empty() {
        let device = *take(&mut bytes)?;
        let sequence = u64::from_be_bytes(*take(&mut bytes)?);
        let event = *take(&mut bytes)?;
        let len = u16::from_be_bytes(*take(&mut bytes)?);
        let (header, rest) = bytes
            .split_at_checked(usize::from(len))
            .ok_or(Error::InvalidProof)?;
        let header = Wire::wrap(header).ok_or(Error::InvalidProof)?;
        heads.push(Head {
            device,
            sequence,
            event,
            header,
        });
        bytes = rest;
    }
    Ok(heads)
}

impl AccountReset {
    /// Bound all three sets of wraps before doing per-slot HPKE work. The
    /// complete account payload, including witnesses, is checked separately.
    pub fn check_wrap_budget(survivors: usize, prior: usize) -> Result<(), Error> {
        let named = survivors
            .saturating_add(prior)
            .saturating_add(1)
            .saturating_mul(rekey::wraps::WIDTH);
        let past = survivors.saturating_mul(prior).saturating_mul(80);
        if named.saturating_add(past) > MAX_PAYLOAD {
            return Err(signed::Error::Limit.into());
        }
        Ok(())
    }

    // Both axes already appear in the signed proof. Encode only ciphertexts,
    // ordered by device, then by public key (not rotation arrival order).
    fn past_slots(&self) -> Result<impl Iterator<Item = (Id, Id)> + '_, Error> {
        if !self.recovery.wraps.contains_key(&self.public) {
            return Err(Error::InvalidProof);
        }
        Self::check_wrap_budget(self.wraps.len(), self.recovery.wraps.len() - 1)?;
        Ok(self.wraps.keys().flat_map(move |&device| {
            self.recovery
                .wraps
                .keys()
                .filter_map(move |&key| (key != self.public).then_some((device, key)))
        }))
    }

    fn payload(
        &self,
        genesis: Id,
        account: Id,
        old: Id,
        root: &SigningKey,
        code: &SigningKey,
    ) -> Result<Vec<u8>, Error> {
        if self.recovery.signing != public(code)
            || !self.past_slots()?.eq(self.past.keys().copied())
        {
            return Err(Error::InvalidProof);
        }
        let mut extensions = vec![];
        if !self.past.is_empty() {
            let mut bytes = Vec::with_capacity(self.past.len() * 80);
            for slot in self.past.values() {
                bytes.extend(slot);
            }
            extensions.push((PAST.into(), Bytes(bytes)));
        }
        let fields = [
            Bytes(genesis.to_vec()),
            Bytes(account.to_vec()),
            Bytes(self.parent.to_vec()),
            Bytes(old.to_vec()),
            Bytes(public(root).to_vec()),
            Bytes(public(code).to_vec()),
            Bytes(self.public.to_vec()),
            Bytes(rekey::wraps::pack(&self.wraps)),
            Bytes(self.recovery.recipient.to_vec()),
            Bytes(rekey::wraps::pack(&self.recovery.wraps)),
            Bytes(pack_heads(&self.heads)?),
            Array(vec![]),
            Map(extensions),
        ];
        let mut payload = public(root).to_vec();
        payload.extend(public(code));
        payload.extend(signed::sign(ACCEPT, &fields, &[root, code])?);
        Ok(payload)
    }

    pub(super) fn verify(
        change: &Change,
        pin: &Pin,
        old: Id,
        mut payload: &[u8],
        ancestry: &Ancestry,
    ) -> Result<(Id, Self), Error> {
        let root = *take(&mut payload)?;
        let signing = *take(&mut payload)?;
        let proof = signed::verify(payload, &[root, signing], &[])?;
        let Some(
            [
                Bytes(genesis),
                Bytes(account),
                Bytes(parent),
                Bytes(previous),
                Bytes(new_root),
                Bytes(new_code),
                Bytes(public),
                Bytes(wraps),
                Bytes(recipient),
                Bytes(backup),
                Bytes(heads),
                _,
                Map(extensions),
            ],
        ) = proof.fields()
        else {
            return Err(Error::InvalidProof);
        };
        let controls = ancestry.snapshot(&change.parents)?;
        let tip = records::set_root("network", &controls.into_iter().collect::<Vec<_>>())?;
        if proof.kind() != ACCEPT
            || id(genesis)? != pin.genesis
            || id(account)? != change.issuers[0]
            || id(parent)? != tip
            || id(previous)? != old
            || id(new_root)? != root
            || id(new_code)? != signing
        {
            return Err(Error::InvalidProof);
        }
        let mut reset = Self {
            parent: tip,
            public: id(public)?,
            wraps: rekey::wraps::unpack(wraps).map_err(|_| Error::InvalidProof)?,
            past: BTreeMap::new(),
            recovery: Recovery {
                signing,
                recipient: id(recipient)?,
                wraps: rekey::wraps::unpack(backup).map_err(|_| Error::InvalidProof)?,
            },
            heads: unpack_heads(heads)?,
        };
        let slots = reset.past_slots()?;
        let bytes = match extensions.iter().find(|(name, _)| name == PAST) {
            Some((_, Bytes(bytes))) if !bytes.is_empty() => bytes.as_slice(),
            None => &[],
            _ => return Err(Error::InvalidProof),
        };
        let (entries, remainder) = bytes.as_chunks::<80>();
        if !remainder.is_empty()
            || entries.len() != reset.wraps.len() * (reset.recovery.wraps.len() - 1)
        {
            return Err(Error::InvalidProof);
        }
        reset.past = slots.zip(entries.iter().copied()).collect();
        Ok((root, reset))
    }
}

impl Member {
    pub(super) fn latest_reset(
        &self,
        at: Option<&Id>,
        ancestry: &Ancestry,
    ) -> Result<Option<Id>, Error> {
        let mut latest = None;
        for &id in self.resets.keys() {
            if at.is_some_and(|at| !ancestry.includes(at, &id)) {
                continue;
            }
            if let Some(prior) = latest {
                if ancestry.includes(&prior, &id) {
                    continue;
                }
                if !ancestry.includes(&id, &prior) {
                    return Err(Error::IdentityConflict);
                }
            }
            latest = Some(id);
        }
        Ok(latest)
    }

    pub(super) fn recovery_candidates(&self, disputed: &BTreeSet<Id>) -> BTreeMap<Id, Id> {
        self.devices
            .iter()
            .filter_map(|(&id, d)| {
                (!self.rotation.revoked.contains_key(&id)
                    && !self.rotation.suspended.contains_key(&id)
                    && d.paths(self).next().is_some()
                    && d.recipient_key.is_some()
                    && !d.keys().any(|key| disputed.contains(&key)))
                .then_some((id, d.endpoint))
            })
            .collect()
    }

    pub(super) fn check_reset(
        &self,
        change: &Change,
        ancestry: &Ancestry,
        disputed: &BTreeSet<Id>,
    ) -> Result<(), Error> {
        // An offline code can settle a fork of ordinary root-authorized
        // rekeys, but cannot choose between conflicting code authorities.
        if self.rotation.conflicting_resets() {
            return Err(Error::IdentityConflict);
        }
        let reset = &self.resets[&change.id];
        let prior = self
            .recovery_at(Some(&change.id), ancestry)?
            .ok_or(Error::Unauthorized)?;
        let candidates = self.recovery_candidates(disputed);
        if reset.wraps.keys().any(|d| !candidates.contains_key(d)) {
            return Err(Error::Unauthorized);
        }
        for head in &reset.heads {
            if reset.wraps.contains_key(&head.device)
                || self.rotation.revoked.contains_key(&head.device)
                || !self.devices.contains_key(&head.device)
                || !self.admissions.contains(&head.admission()?)
            {
                return Err(Error::InvalidProof);
            }
        }
        let mut expected = prior.wraps.keys().copied().collect::<BTreeSet<_>>();
        expected.extend(
            self.recovery
                .later_slots(self, Some(&change.id), ancestry)?
                .map(|(key, _)| key),
        );
        let mut keys = expected.clone();
        keys.insert(self.root);
        keys.extend(self.devices.values().flat_map(Certificate::all_keys));
        keys.extend(
            self.successors
                .iter()
                .filter_map(|(id, k)| (*id != change.id).then_some(*k)),
        );
        keys.extend([prior.signing, prior.recipient]);
        for (id, earlier) in &self.resets {
            if ancestry.includes(&change.id, id) {
                keys.extend([earlier.recovery.signing, earlier.recovery.recipient]);
            }
        }
        for key in [self.successors[&change.id], reset.recovery.signing] {
            if !keys.insert(key) || self.recovery.reserved_at(key, &change.id, ancestry) {
                return Err(Error::IdentityConflict);
            }
        }
        for key in [reset.public, reset.recovery.recipient] {
            if self.recovery.reserved_at(key, &change.id, ancestry) {
                return Err(Error::IdentityConflict);
            }
            records::insert_recipient(&mut keys, key)?;
        }
        expected.insert(reset.public);
        if !expected.iter().eq(reset.recovery.wraps.keys()) {
            return Err(Error::InvalidProof);
        }
        Ok(())
    }
}

impl Roster {
    /// A conflict is independent of client version. Neither branch can
    /// authorize a new writer, even if one has more descendants.
    pub fn recovery_conflicts(&self) -> impl Iterator<Item = Id> + '_ {
        self.members
            .values()
            .filter(|member| member.admitted() && member.rotation.conflicting_resets())
            .map(|member| member.id)
    }

    /// A fresh device paired on one reset branch may have no surviving
    /// admission path after a merge. Its authenticated certificate can
    /// explain a refusal, but must never substitute for a grant.
    pub fn recovery_conflict_for_device(&self, endpoint: &Id, signing_key: &Id) -> bool {
        self.historical_account(endpoint)
            .and_then(|id| self.members.get(&id))
            .is_some_and(|member| {
                member.admitted()
                    && member.rotation.conflicting_resets()
                    && member
                        .devices
                        .values()
                        .any(|cert| cert.endpoint == *endpoint && cert.signing_key == *signing_key)
            })
    }

    /// A founder-only control may pause the whole network. It cannot
    /// revoke a member's independent, pinned recovery authority.
    /// Recovery leaves the observed restriction in force.
    pub fn permits_recovery(&self, account: &Id) -> bool {
        self.members.get(account).is_some_and(|member| {
            member.recovery.is_anchored() && member.admitted() && self.recovery(account).is_some()
        })
    }

    pub fn recovery_devices(&self, account: &Id) -> BTreeMap<Id, Id> {
        self.members
            .get(account)
            .filter(|m| {
                m.admitted() && m.recovery.is_anchored() && !m.rotation.conflicting_resets()
            })
            .map(|m| m.recovery_candidates(&self.disputed))
            .unwrap_or_default()
    }

    pub fn history_reset(&self, account: &Id, public: &Id) -> Option<&AccountReset> {
        let member = self.members.get(account)?;
        member.resets.values().find(|reset| reset.public == *public)
    }

    /// The last unambiguous reset, even if a later device cut rotated again.
    pub fn latest_history_reset(&self, account: &Id) -> Option<&AccountReset> {
        let member = self.members.get(account)?;
        // A concurrent code replacement can dispute the only reset.
        if member.rotation.conflicting_resets() {
            return None;
        }
        let id = member.latest_reset(None, &self.ancestry).ok()??;
        member.resets.get(&id)
    }

    /// Sign only after checking the previous code, opening every generation
    /// and verifying its replacement wrap. The new installation can then
    /// certify its device via the same pairing controls as any other.
    pub fn recover_account(
        &self,
        account: Id,
        previous_code: &SigningKey,
        next_root: &SigningKey,
        next_code: &SigningKey,
        reset: AccountReset,
    ) -> Result<Self, Error> {
        let member = self.members.get(&account).ok_or(Error::Unauthorized)?;
        let old = public(previous_code);
        if !self.permits_recovery(&account)
            || self.recovery(&account).is_none_or(|r| r.signing != old)
        {
            return Err(Error::Unauthorized);
        }
        if reset.parent != self.tip() {
            return Err(Error::Stale);
        }
        self.check_not_holder([
            public(next_root),
            public(next_code),
            reset.public,
            reset.recovery.recipient,
        ])?;
        let payload = reset.payload(self.pin.genesis, account, old, next_root, next_code)?;
        let action = Action::Account {
            effect: "replace".into(),
            critical: true,
            feature: FEATURE.into(),
            payload,
        };
        let parents = self.history_frontier();
        let issuers = vec![account];
        let statement = Statement::control(self.network(), &parents, &issuers, member, &action)?;
        let wire = statement.sign(&[previous_code])?;
        let id = statement.verify(&wire, &[old])?;
        let mut directory = self.directory.clone();
        directory.changes.push(Change {
            id,
            issuers,
            parents,
            wire,
            action,
        });
        let next = directory.verify_extending(&self.pin, &self.controls)?;
        if next.account_root(&account) != Some(public(next_root))
            || next.history_key(&account) != Some(reset.public)
        {
            return Err(Error::Unauthorized);
        }
        Ok(next)
    }
}
