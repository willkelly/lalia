use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;
use minicbor::bytes::ByteArray;
use minicbor::{Decode, Encode};

use super::records::Proof;
use super::rights::member;
use super::{Change, Control, Dm, Source, Trust, TrustError};
use crate::dm::{derive_direct_dm_id, derive_group_dm_id};
use crate::ids::{
    AUDIENCE_TAG_DIRECT_DM, AUDIENCE_TAG_GROUP_DM, AudienceId, DeviceId, EntryHash, MemberId,
    NetworkId,
};
use crate::roster::{AudienceKind, MAX_MEMBERS, audience_kind_of};
use crate::seal::entry_envelope_hash;
use crate::wire::{self, SignedEnvelope};

pub const DOMAIN_ATTESTATION: &str = "lalia/dm-attest/v1";
pub const DOMAIN_LEFT: &str = "lalia/dm-left/v1";

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct BodyFields {
    #[n(0)]
    network: NetworkId,
    #[n(1)]
    kind: u8,
    #[n(2)]
    persons: Vec<MemberId>,
    #[n(3)]
    nonce: Option<ByteArray<32>>,
}

/// The unsigned body has exactly one encoding for each committed membership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmBody(BodyFields);

impl DmBody {
    pub fn direct(network: NetworkId, pair: [MemberId; 2]) -> Result<Self, TrustError> {
        Self::new(network, pair.into(), None)
    }

    pub fn group(
        network: NetworkId,
        persons: Vec<MemberId>,
        nonce: [u8; 32],
    ) -> Result<Self, TrustError> {
        Self::new(network, persons, Some(nonce))
    }

    fn new(
        network: NetworkId,
        mut persons: Vec<MemberId>,
        nonce: Option<[u8; 32]>,
    ) -> Result<Self, TrustError> {
        if !(2..=MAX_MEMBERS).contains(&persons.len()) || (nonce.is_none() && persons.len() != 2) {
            return Err(TrustError::InvalidBody);
        }
        persons.sort_unstable();
        if persons.windows(2).any(|w| w[0] == w[1]) {
            return Err(TrustError::InvalidBody);
        }
        let body = Self(BodyFields {
            network,
            kind: if nonce.is_some() {
                AUDIENCE_TAG_GROUP_DM
            } else {
                AUDIENCE_TAG_DIRECT_DM
            },
            persons,
            nonce: nonce.map(ByteArray::from),
        });
        SignedEnvelope::check_length(body.to_bytes()?.len())?;
        Ok(body)
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, TrustError> {
        SignedEnvelope::check_length(raw.len())?;
        let fields: BodyFields = wire::decode(raw)?;
        let body = Self::new(fields.network, fields.persons, fields.nonce.map(Into::into))?;
        // Reject extra fields, conflicting kind/nonce, unsorted persons,
        // noncanonical CBOR and trailing data. Signed controls stay additive.
        if body.to_bytes()? != raw {
            return Err(TrustError::InvalidBody);
        }
        Ok(body)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, TrustError> {
        Ok(wire::encode(&self.0)?)
    }

    pub fn id(&self) -> AudienceId {
        let persons = self.persons();
        match self.0.nonce {
            None => derive_direct_dm_id(self.0.network, persons[0], persons[1]),
            Some(nonce) => derive_group_dm_id(self.0.network, nonce.into(), persons),
        }
    }

    pub fn persons(&self) -> &[MemberId] {
        &self.0.persons
    }

    pub(super) fn contains(&self, person: MemberId) -> bool {
        self.persons().binary_search(&person).is_ok()
    }
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Attestation {
    #[n(0)]
    audience: AudienceId,
}

pub fn sign_attestation(
    key: &SigningKey,
    audience: AudienceId,
) -> Result<SignedEnvelope, TrustError> {
    if audience_kind_of(audience) != AudienceKind::Dm {
        return Err(TrustError::WrongAudience);
    }
    Ok(SignedEnvelope::sign(
        key,
        DOMAIN_ATTESTATION,
        &Attestation { audience },
    )?)
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Left {
    #[n(0)]
    pub audience: AudienceId,
    #[n(1)]
    pub person: MemberId,
}

impl Left {
    pub(super) fn check(&self, audience: AudienceId) -> Result<(), TrustError> {
        if self.audience != audience {
            return Err(TrustError::WrongAudience);
        }
        if !audience.is_group_dm_id() {
            return Err(TrustError::DirectLeave);
        }
        Ok(())
    }
}

impl Dm {
    fn new(body: DmBody) -> Self {
        Self {
            body,
            attesters: BTreeMap::new(),
            lefts: BTreeMap::new(),
        }
    }

    fn winner(&self, signer: DeviceId, person: Option<MemberId>) -> Option<EntryHash> {
        match person {
            None => self.attesters.get(&signer).copied(),
            Some(p) => *self.lefts.get(&p)?.get(&signer)?,
        }
    }

    fn mark_left(&mut self, signer: DeviceId, person: MemberId) -> bool {
        let slots = self.lefts.entry(person).or_default();
        slots.insert(signer, None).is_some()
    }

    /// Replace the entire slot. Return whether it already existed, including a mark.
    fn install(&mut self, signer: DeviceId, id: EntryHash, left: Option<&Left>) -> bool {
        let Some(left) = left else {
            return self.attesters.insert(signer, id).is_some();
        };
        let slots = self.lefts.entry(left.person).or_default();
        slots.insert(signer, Some(id)).is_some()
    }
}

impl Trust {
    /// A damaged left still prevents authoring but cannot settle a request.
    pub fn membership_winner(
        &self,
        audience: AudienceId,
        signer: DeviceId,
        person: Option<MemberId>,
    ) -> Option<EntryHash> {
        self.dms.get(&audience)?.winner(signer, person)
    }

    fn check_body(&self, audience: AudienceId, body: &DmBody) -> Result<(), TrustError> {
        if body.0.network != self.roster.network_id() {
            return Err(TrustError::WrongNetwork);
        }
        if body.id() != audience || self.body(audience).is_some_and(|known| known != body) {
            return Err(TrustError::WrongAudience);
        }
        Ok(())
    }

    /// Restore intact winners and damaged left slots atomically. No witness
    /// is required: losing the last attestation makes the DM unavailable.
    pub fn restore_dm(
        &mut self,
        audience: AudienceId,
        body: DmBody,
        controls: impl IntoIterator<Item = SignedEnvelope>,
        missing_lefts: impl IntoIterator<Item = (DeviceId, MemberId)>,
    ) -> Result<(), TrustError> {
        self.check_body(audience, &body)?;
        if self.dms.contains_key(&audience) {
            return Err(TrustError::InvalidSavedMembership);
        }
        let mut dm = Dm::new(body);
        for envelope in controls {
            let record = self.verify_control(audience, &envelope, Some(&dm.body))?;
            let left = match record.body() {
                Control::Attestation => None,
                Control::Left(left) => Some(left),
                Control::Seal(_) | Control::Wrap(_) => {
                    return Err(TrustError::InvalidSavedMembership);
                }
            };
            if dm.install(record.signer(), record.id(), left) {
                return Err(TrustError::InvalidSavedMembership);
            }
        }
        for (signer, person) in missing_lefts {
            if !audience.is_group_dm_id()
                || !dm.body.contains(person)
                || dm.mark_left(signer, person)
            {
                return Err(TrustError::InvalidSavedMembership);
            }
        }
        self.dms.insert(audience, dm);
        Ok(())
    }

    pub fn sign_left(
        &self,
        key: &SigningKey,
        audience: AudienceId,
    ) -> Result<SignedEnvelope, TrustError> {
        if !audience.is_group_dm_id() {
            return Err(TrustError::DirectLeave);
        }
        if key.verifying_key().to_bytes() != *self.local.as_bytes()
            || !self.rights(self.local, audience).writes
        {
            return Err(TrustError::Permission);
        }
        let person = member(&self.roster, self.local).ok_or(TrustError::Permission)?;
        let left = Left { audience, person };
        Ok(SignedEnvelope::sign(key, DOMAIN_LEFT, &left)?)
    }

    pub(crate) fn check_offer(
        &self,
        audience: AudienceId,
        body: &DmBody,
        peer: DeviceId,
    ) -> Result<(), TrustError> {
        self.check_body(audience, body)?;
        if !self.peer_source(body, peer) || !body.endpoint(&self.roster, self.local) {
            return Err(TrustError::Permission);
        }
        Ok(())
    }

    fn peer_source(&self, body: &DmBody, peer: DeviceId) -> bool {
        peer != self.local && body.endpoint(&self.roster, peer)
    }

    pub(super) fn check_attestation(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
        proof: Proof,
    ) -> Result<(), TrustError> {
        let body: Attestation = self.verified(envelope, DOMAIN_ATTESTATION, proof)?;
        if body.audience != audience {
            return Err(TrustError::WrongAudience);
        }
        Ok(())
    }

    pub(super) fn introduce(
        &mut self,
        audience: AudienceId,
        body: DmBody,
        attestation: &SignedEnvelope,
        source: Source,
    ) -> Result<Change, TrustError> {
        self.check_body(audience, &body)?;
        self.check_attestation(audience, attestation, Proof::Signature)?;
        let signer = attestation.signer;
        self.require_listed(signer)?;
        let valid_source = match source {
            Source::Local => {
                signer == self.local
                    && body
                        .persons()
                        .iter()
                        .all(|&p| self.roster.is_member_active(p))
            }
            Source::Peer(peer) => self.peer_source(&body, peer),
        };
        if !valid_source
            || !body.endpoint(&self.roster, self.local)
            || !body.member_device(&self.roster, signer)
        {
            return Err(TrustError::Permission);
        }
        self.dms.entry(audience).or_insert_with(|| Dm::new(body));
        self.update_dm(
            audience,
            signer,
            entry_envelope_hash(attestation),
            Update::Store(None),
        )
    }

    pub(super) fn apply_dm_control(
        &mut self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
    ) -> Result<Change, TrustError> {
        let control = self.control(audience, envelope)?;
        let left = match control.body() {
            Control::Attestation => None,
            Control::Left(left) => Some(left),
            Control::Seal(_) | Control::Wrap(_) => return Err(TrustError::WrongAudience),
        };
        self.update_dm(
            audience,
            control.signer(),
            control.id(),
            Update::Store(left),
        )
    }

    pub(super) fn update_dm(
        &mut self,
        audience: AudienceId,
        signer: DeviceId,
        id: EntryHash,
        update: Update<'_>,
    ) -> Result<Change, TrustError> {
        let dm = self
            .dms
            .get_mut(&audience)
            .ok_or(TrustError::WrongAudience)?;
        let person = match update {
            Update::Damage(person) => person,
            Update::Store(left) => left.map(|l| l.person),
        };
        let replaced = dm.winner(signer, person);
        match (&update, replaced) {
            (Update::Damage(_), current) if current != Some(id) => return Ok(Change::Unchanged),
            (Update::Store(_), Some(winner)) if winner == id => return Ok(Change::Unchanged),
            (Update::Store(_), Some(winner)) if winner < id => {
                return Ok(Change::Superseded { winner });
            }
            _ => {}
        }
        let effective = person.filter(|&p| member(&self.roster, signer) == Some(p));
        let available = person.is_none() && dm.available(&self.roster);
        let departure_changed = effective.is_some_and(|p| !dm.departed(&self.roster, p));
        let record = match update {
            Update::Store(left) => {
                dm.install(signer, id, left);
                Some(id)
            }
            Update::Damage(None) => {
                dm.attesters.remove(&signer);
                None
            }
            Update::Damage(Some(p)) => {
                dm.mark_left(signer, p);
                None
            }
        };
        let availability_changed = person.is_none() && dm.available(&self.roster) != available;
        Ok(Change::Dm {
            audience,
            record,
            replaced,
            availability_changed,
            departure_changed,
        })
    }
}

pub(super) enum Update<'a> {
    Store(Option<&'a Left>),
    Damage(Option<MemberId>),
}
