//! Verify immutable facts once. Storage, current authority and local
//! admission are separate decisions, including for records held over a head change.

use std::collections::BTreeSet;

use minicbor::{Decode, Decoder};

use super::rights::member;
use super::{Charge, DOMAIN_ATTESTATION, DOMAIN_LEFT, DmBody, Left, Trust, TrustError};
use crate::ids::{AudienceId, DeviceId, EntryHash, EventId, KeyId, NetworkId, Nonce};
use crate::roster::{AudienceKind, audience_kind_of};
use crate::seal::{DOMAIN_HISTORY_SEAL, HistorySealBody, entry_envelope_hash};
use crate::sender_keys::{DOMAIN_KEY_WRAP, KeyWrapBody, wrap_roles};
use crate::sync::Hour;
use crate::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody, FeatureLabel};
use crate::wire::{SignedEnvelope, WireError};

struct Skip;

impl<'a> Decode<'a, ()> for Skip {
    fn decode(input: &mut Decoder<'a>, _: &mut ()) -> Result<Self, minicbor::decode::Error> {
        input.skip()?;
        Ok(Self)
    }
}

fn single_map(raw: &[u8]) -> Result<(), minicbor::decode::Error> {
    let mut input = Decoder::new(raw);
    let mut seen = BTreeSet::new();
    for pair in input.map_iter::<u64, Skip>()? {
        if !seen.insert(pair?.0) {
            return Err(minicbor::decode::Error::message("duplicate field"));
        }
    }
    if input.position() != raw.len() {
        return Err(minicbor::decode::Error::message("trailing bytes"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    Attestation,
    Left(Left),
    Seal(HistorySealBody),
    Wrap(KeyWrapBody),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedControl {
    network: NetworkId,
    audience: AudienceId,
    signer: DeviceId,
    id: EntryHash,
    body: Control,
}

impl VerifiedControl {
    pub fn signer(&self) -> DeviceId {
        self.signer
    }

    pub fn audience(&self) -> AudienceId {
        self.audience
    }

    pub fn id(&self) -> EntryHash {
        self.id
    }

    pub fn body(&self) -> &Control {
        &self.body
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedEntry {
    network: NetworkId,
    audience: AudienceId,
    signer: DeviceId,
    event: EventId,
    id: EntryHash,
    sequence: u64,
    hour: Hour,
    feature: FeatureLabel,
    key_id: KeyId,
    nonce: Nonce,
}

impl VerifiedEntry {
    pub fn signer(&self) -> DeviceId {
        self.signer
    }

    pub fn audience(&self) -> AudienceId {
        self.audience
    }

    pub fn event(&self) -> EventId {
        self.event
    }

    pub fn id(&self) -> EntryHash {
        self.id
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn hour(&self) -> Hour {
        self.hour
    }
    pub fn feature(&self) -> FeatureLabel {
        self.feature
    }
    pub fn key_id(&self) -> KeyId {
        self.key_id
    }
}

/// Local inputs for this exact entry hash at the instant of classification.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EntryFacts {
    pub admitted_here: bool,
    /// Exact seal match from at least one sealer satisfying `can_seal` now.
    pub covered: bool,
    pub key_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retain {
    Key,
    Blind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Seal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eligibility {
    Admitted,
    Retained(Retain),
    Held(Hold),
    UnknownSigner,
    NoAccess,
}

/// Why the signer of a record is believed.
#[derive(Debug, Clone, Copy)]
pub(super) enum Proof {
    /// The signature is checked here. Everything from outside needs this.
    Signature,
    /// The record is from the own store and matches the id it was saved under.
    SavedId,
}

impl Trust {
    pub(super) fn verified<T: for<'a> Decode<'a, ()>>(
        &self,
        envelope: &SignedEnvelope,
        domain: &str,
        proof: Proof,
    ) -> Result<T, TrustError> {
        envelope.check_size()?;
        let body = match proof {
            Proof::Signature => envelope.verify_once(&self.signatures, domain)?,
            Proof::SavedId => envelope.decode_saved(domain)?,
        };
        for raw in [envelope.as_bytes(), envelope.payload.as_slice()] {
            single_map(raw).map_err(|err| WireError::Decode(err.to_string()))?;
        }
        Ok(body)
    }

    pub(super) fn require_listed(&self, device: DeviceId) -> Result<(), TrustError> {
        if self.roster.is_known_device(device) {
            Ok(())
        } else {
            Err(TrustError::UnknownSigner)
        }
    }

    fn check_binding(
        &self,
        expected: AudienceId,
        network: NetworkId,
        audience: AudienceId,
    ) -> Result<(), TrustError> {
        if network != self.roster.network_id() {
            return Err(TrustError::WrongNetwork);
        }
        if audience != expected {
            return Err(TrustError::WrongAudience);
        }
        Ok(())
    }

    /// Verify immutable structure and binding only. `classify` checks
    /// listing and authority against the head current at admission.
    pub fn entry(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
    ) -> Result<VerifiedEntry, TrustError> {
        self.read_entry(audience, envelope, Proof::Signature)
    }

    /// The same for a record of the own store that matches its saved id. Its
    /// signature was checked before it was saved.
    pub fn saved_entry(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
    ) -> Result<VerifiedEntry, TrustError> {
        self.read_entry(audience, envelope, Proof::SavedId)
    }

    fn read_entry(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
        proof: Proof,
    ) -> Result<VerifiedEntry, TrustError> {
        let body: EncryptedEntryBody = self.verified(envelope, DOMAIN_ENTRY, proof)?;
        self.check_binding(audience, body.network_id, body.audience_id)?;
        let sequence = body
            .author_seq
            .filter(|&n| n != 0 && i64::try_from(n).is_ok())
            .ok_or(TrustError::InvalidSequence)?;
        let hour = body
            .hour
            .and_then(Hour::new)
            .ok_or_else(|| WireError::Decode("missing or out-of-domain hour".into()))?;
        let feature = body
            .feature
            .ok_or_else(|| WireError::Decode("missing feature".into()))?;
        Ok(VerifiedEntry {
            network: body.network_id,
            audience,
            signer: envelope.signer,
            event: body.event_id,
            id: entry_envelope_hash(envelope),
            sequence,
            hour,
            feature,
            key_id: body.key_id,
            nonce: body.nonce,
        })
    }

    /// Both Held and Retained keep the record in the compared set. Only
    /// UnknownSigner and NoAccess bar a structurally valid new entry.
    pub fn classify(&self, entry: &VerifiedEntry, facts: EntryFacts) -> Eligibility {
        let audience = entry.audience;
        let signer = entry.signer;
        let local = self.rights(self.local, audience);
        if entry.network != self.roster.network_id() || local.syncs != super::SyncScope::Full {
            return Eligibility::NoAccess;
        }
        if facts.admitted_here {
            return Eligibility::Admitted;
        }
        if !self.roster.is_known_device(signer) {
            return Eligibility::UnknownSigner;
        }
        if !self.author_kind(signer, audience)
            || (!facts.covered && self.needs_seal(audience, signer))
        {
            return Eligibility::Held(Hold::Seal);
        }
        if !local.reads {
            Eligibility::Retained(Retain::Blind)
        } else if !facts.key_available {
            Eligibility::Retained(Retain::Key)
        } else {
            Eligibility::Admitted
        }
    }

    /// Whether the signature alone no longer counts. Such an entry is
    /// Held(Seal) unless it was admitted before or an exact seal covers it,
    /// and such a wrap or seal is charged. In a DM only a revoked device
    /// needs a seal, never one whose person left.
    pub fn needs_seal(&self, audience: AudienceId, signer: DeviceId) -> bool {
        match self.body(audience) {
            Some(body) => {
                !self.roster.is_device_active(signer) || !body.member_device(&self.roster, signer)
            }
            None => !self.rights(signer, audience).writes,
        }
    }

    /// Verify for storage. A listed signer with the wrong role remains
    /// comparable; only Introduce requires an effective witness up front.
    pub fn control(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
    ) -> Result<VerifiedControl, TrustError> {
        let control = self.verify_control(audience, envelope, self.body(audience))?;
        self.require_listed(control.signer)?;
        Ok(control)
    }

    /// Independent of the directory: saved records may have been excluded.
    pub fn verify_control(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
        dm: Option<&DmBody>,
    ) -> Result<VerifiedControl, TrustError> {
        self.read_control(audience, envelope, dm, Proof::Signature)
    }

    /// The same for a record of the own store, as in `saved_entry`.
    pub fn saved_control(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
        dm: Option<&DmBody>,
    ) -> Result<VerifiedControl, TrustError> {
        self.read_control(audience, envelope, dm, Proof::SavedId)
    }

    fn read_control(
        &self,
        audience: AudienceId,
        envelope: &SignedEnvelope,
        dm: Option<&DmBody>,
        proof: Proof,
    ) -> Result<VerifiedControl, TrustError> {
        let body = match envelope.domain.as_str() {
            DOMAIN_ATTESTATION => {
                dm.ok_or(TrustError::WrongAudience)?;
                self.check_attestation(audience, envelope, proof)?;
                Control::Attestation
            }
            DOMAIN_LEFT => {
                let left: Left = self.verified(envelope, DOMAIN_LEFT, proof)?;
                left.check(audience)?;
                if !dm.is_some_and(|body| body.contains(left.person)) {
                    return Err(TrustError::WrongAudience);
                }
                Control::Left(left)
            }
            DOMAIN_HISTORY_SEAL => {
                let seal: HistorySealBody = self.verified(envelope, DOMAIN_HISTORY_SEAL, proof)?;
                self.check_binding(audience, seal.network_id, seal.audience_id)?;
                if seal.sealed_entries.is_empty() {
                    return Err(TrustError::EmptySeal);
                }
                Control::Seal(seal)
            }
            DOMAIN_KEY_WRAP => {
                let wrap: KeyWrapBody = self.verified(envelope, DOMAIN_KEY_WRAP, proof)?;
                self.check_binding(audience, wrap.network_id, wrap.audience_id)?;
                Control::Wrap(wrap)
            }
            _ => return Err(WireError::DomainMismatch.into()),
        };
        Ok(VerifiedControl {
            network: self.roster.network_id(),
            audience,
            signer: envelope.signer,
            id: entry_envelope_hash(envelope),
            body,
        })
    }

    /// Initial storage only. The store handles exact repeats and repairs
    /// before asking for a charge, including after a change of owner.
    pub fn charge(&self, record: &VerifiedControl) -> Result<Option<Charge>, TrustError> {
        if record.network != self.roster.network_id() {
            return Err(TrustError::WrongNetwork);
        }
        let signer = record.signer;
        self.require_listed(signer)?;
        Ok(match record.body() {
            Control::Attestation | Control::Left(_) => None,
            Control::Wrap(_) | Control::Seal(_) => {
                Some(if self.needs_seal(record.audience, signer) {
                    Charge::Held
                } else {
                    Charge::Exempt
                })
            }
        })
    }

    /// A false result withholds only the effect, never storage or comparison
    /// of a listed signer's record. For wraps this checks roles independently
    /// of key possession, local access and cryptographic opening.
    pub fn effective(&self, record: &VerifiedControl) -> bool {
        let signer = record.signer;
        let audience = record.audience;
        if record.network != self.roster.network_id() || !self.roster.is_known_device(signer) {
            return false;
        }
        match &record.body {
            Control::Attestation => self
                .body(audience)
                .is_some_and(|dm| dm.member_device(&self.roster, signer)),
            Control::Left(left) => {
                member(&self.roster, signer) == Some(left.person)
                    && self
                        .body(audience)
                        .is_some_and(|dm| dm.contains(left.person))
            }
            Control::Seal(seal) => self.can_seal(signer, audience, seal.revoked_device),
            Control::Wrap(wrap) => {
                self.wrap_roles(audience, signer, wrap.sender_device, wrap.recipient_device)
            }
        }
    }

    /// Whether a saved wrap spares others from sharing its key. A charged one
    /// does not: a peer whose room for this signer is full refuses it.
    pub fn covers(
        &self,
        audience: AudienceId,
        signer: DeviceId,
        sender: DeviceId,
        recipient: DeviceId,
    ) -> bool {
        self.wrap_roles(audience, signer, sender, recipient) && !self.needs_seal(audience, signer)
    }

    /// Same authority for received and prospective wraps. The sender's
    /// listing is an additional condition only when producing a wrap.
    pub fn wrap_roles(
        &self,
        audience: AudienceId,
        signer: DeviceId,
        sender: DeviceId,
        recipient: DeviceId,
    ) -> bool {
        let roster = &self.roster;
        if !self.author_kind(signer, audience) {
            return false;
        }
        match audience_kind_of(audience) {
            AudienceKind::Channel | AudienceKind::Personal => {
                roster.audience_kind(audience).is_some()
                    && wrap_roles(roster, signer, audience, sender, Some(recipient)).is_ok()
            }
            AudienceKind::Dm => {
                let Some(dm) = self.dms.get(&audience) else {
                    return false;
                };
                dm.available(roster)
                    && dm.body.member_device(roster, signer)
                    && dm.body.member_device(roster, sender)
                    && roster
                        .device_owner(recipient)
                        .is_some_and(|person| dm.body.contains(person))
            }
            AudienceKind::Unknown(_) => false,
        }
    }
}
