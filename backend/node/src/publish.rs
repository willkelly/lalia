//! Stage a signed entry and any new key wraps for one transaction.

use ed25519_dalek::SigningKey;
use lalia_core::{AcceptedEntryWrite, StagedEnvelopeWrite};
use lalia_proto::ids::{AudienceId, EventId, Nonce};
use lalia_proto::sender_keys::{CryptoError, SenderKeyEffect, SenderKeyState};
use lalia_proto::sync::Hour;
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};
use lalia_proto::trust::{Readers, Trust};
use minicbor::bytes::ByteVec;

use crate::StageError;

/// Parameters for the ONE shared encrypt/sign/wrap stager (`partb-structure.md` S2e).
pub(crate) struct StageEntryParams<'a> {
    pub(crate) trust: &'a Trust,
    pub(crate) readers: &'a Readers,
    pub(crate) hour: Hour,
    pub(crate) keys: Option<&'a SenderKeyState>,
    pub(crate) signing_key: &'a SigningKey,
    pub(crate) audience_id: AudienceId,
    pub(crate) event_id: EventId,
    pub(crate) feature: FeatureLabel,
    pub(crate) author_seq: u64,
    pub(crate) stream_id: [u8; 16],
    pub(crate) plaintext: &'a [u8],
    pub(crate) erase: lalia_proto::sync_gate::Erase,
    pub(crate) entropy: [u8; 32],
    pub(crate) nonce: Nonce,
}

pub(crate) fn stage(
    p: StageEntryParams<'_>,
) -> Result<StagedEnvelopeWrite<SenderKeyState>, StageError> {
    let net_id = p.trust.roster().network_id();
    let mut next_keys = p.keys.ok_or(StageError::BlindPeer)?.clone();
    let mut wraps = Vec::new();
    let mut changed = false;
    for effect in next_keys.ensure_sync_key(p.trust, p.audience_id, p.readers, p.entropy) {
        match effect {
            SenderKeyEffect::EmitWrap(w) => wraps.push((p.audience_id, w.as_bytes().to_vec())),
            SenderKeyEffect::RecipientKeySkipped { .. } => {
                return Err(CryptoError::EncryptFailed.into());
            }
            SenderKeyEffect::Rejected(error) => return Err(error.into()),
            SenderKeyEffect::KeyRolled { .. } | SenderKeyEffect::KeyInstalled { .. } => {
                changed = true;
            }
            SenderKeyEffect::Ignored(_) => {}
        }
    }
    let (key_id, ct) =
        next_keys.encrypt_payload(net_id, p.audience_id, p.event_id, p.nonce, p.plaintext)?;
    let body = EncryptedEntryBody {
        network_id: net_id,
        audience_id: p.audience_id,
        event_id: p.event_id,
        key_id,
        nonce: p.nonce,
        ciphertext: ByteVec::from(ct),
        blob_hash: None,
        feature: Some(p.feature),
        author_seq: Some(p.author_seq),
        stream_id: Some(p.stream_id),
        hour: Some(p.hour.value()),
        erase: p.erase,
    };
    let env = sign_encrypted_entry(p.signing_key, &body)?;
    let accepted = AcceptedEntryWrite { envelope: env };
    Ok(StagedEnvelopeWrite {
        key_book: changed.then(|| next_keys.export_persisted_key_book()),
        entry: accepted,
        extra: next_keys,
        wraps,
    })
}
