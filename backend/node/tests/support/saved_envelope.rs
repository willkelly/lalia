//! Synthetic signed entries for live delivery and bulk fixtures. An entry and
//! its projection input always come from the same payload and identity.
use ed25519_dalek::SigningKey;
use lalia_core::{AcceptedEntryWrite, TxPlan};
use lalia_node::AcceptedInput;
use lalia_proto::ids::{NetworkId, Nonce};
use lalia_proto::sender_keys::SenderKeyState;
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};
use std::cell::Cell;

pub struct Writer {
    network: NetworkId,
    pub stream: [u8; 16],
    pub signer: SigningKey,
    pub keys: SenderKeyState,
    copies: Cell<u64>,
}

impl Writer {
    pub fn new(
        network: NetworkId,
        stream: [u8; 16],
        signer: SigningKey,
        keys: SenderKeyState,
    ) -> Self {
        Self {
            network,
            stream,
            signer,
            keys,
            copies: Cell::new(0),
        }
    }

    // Each draw owns its writers. Fresh signed copies can tie on every
    // input, including sequence; redelivery reuses the saved envelope.
    // Include the content too: a different draw can reuse the same key
    // and copy number for a different plaintext.
    fn nonce(&self, feature: FeatureLabel, input: &AcceptedInput, seq: Option<u64>) -> Nonce {
        let key = self.keys.current_outbound_key_id(input.chat).unwrap();
        let copy = self.copies.get().checked_add(1).unwrap();
        self.copies.set(copy);
        let mut hash = blake3::Hasher::new_derive_key("lalia/test/saved-entry-nonce");
        hash.update(self.network.as_bytes());
        hash.update(input.device.as_bytes());
        hash.update(input.chat.as_bytes());
        hash.update(key.as_bytes());
        hash.update(&self.stream);
        hash.update(input.event_id.as_bytes());
        hash.update(&feature.to_tag().to_be_bytes());
        hash.update(&[
            u8::from(seq.is_some()),
            u8::from(input.signed_time_ms.is_some()),
        ]);
        hash.update(&seq.unwrap_or_default().to_be_bytes());
        hash.update(&input.signed_time_ms.unwrap_or_default().to_be_bytes());
        hash.update(&copy.to_be_bytes());
        hash.update(&input.payload);
        let mut bytes = [0; Nonce::LEN];
        hash.finalize_xof().fill(&mut bytes);
        Nonce::from_bytes(bytes)
    }

    pub fn stage(&self, plan: &mut TxPlan, feature: FeatureLabel, input: AcceptedInput, seq: u64) {
        let entry = self.entry(feature, &input, seq);
        plan.accepted.push((feature, input, entry));
    }

    pub fn entry(
        &self,
        feature: FeatureLabel,
        input: &AcceptedInput,
        seq: impl Into<Option<u64>>,
    ) -> AcceptedEntryWrite {
        assert_eq!(self.keys.device_id(), input.device);
        assert_eq!(
            self.signer.verifying_key().as_bytes(),
            input.device.as_bytes()
        );
        let seq = seq.into();
        let nonce = self.nonce(feature, input, seq);
        let (key_id, ciphertext) = self
            .keys
            .encrypt_payload(
                self.network,
                input.chat,
                input.event_id,
                nonce,
                &input.payload,
            )
            .unwrap();
        let body = EncryptedEntryBody {
            network_id: self.network,
            audience_id: input.chat,
            event_id: input.event_id,
            key_id,
            nonce,
            ciphertext: ciphertext.into(),
            blob_hash: None,
            feature: Some(feature),
            author_seq: seq,
            stream_id: Some(self.stream),
            hour: None,
            erase: Default::default(),
        };
        let envelope = sign_encrypted_entry(&self.signer, &body).unwrap();
        AcceptedEntryWrite { envelope }
    }
}
