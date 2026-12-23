//! Prepare a fresh synthetic history while the node is closed. Establish
//! the reader's key book through Trust and the sync sender-key operations.
#[path = "saved_envelope.rs"]
mod envelope;
use super::profile::{common::*, network, personal, roster};
use lalia_core::TxPlan;
use lalia_proto::chat::{AuthorId, author_of};
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::sender_keys::{SenderKeyEffect, SenderKeyState};
use lalia_proto::trust::{self, Event, Trust};
use std::collections::BTreeMap;

pub type Writers = BTreeMap<DeviceId, envelope::Writer>;

pub(super) fn listed(chats: &[AudienceId]) -> Vec<AudienceId> {
    chats
        .iter()
        .copied()
        .filter(|&chat| chat != personal())
        .collect()
}

pub fn prepare(chats: &[AudienceId], sender: u8) -> (Writers, AuthorId, TxPlan) {
    prepare_named(chats, sender, "current")
}

// The requested author selects the return value. Use an explicit label
// when a history needs an independent key book for the same devices.
pub(super) fn prepare_named(
    chats: &[AudienceId],
    sender: u8,
    label: &str,
) -> (Writers, AuthorId, TxPlan) {
    let signed = roster(chats, 1, |_| false);
    let authority = |local| {
        let mut trust = Trust::new(network(), seed_dev(250), seed_dev(local));
        trust::step_mut(&mut trust, Event::Roster(signed.clone())).unwrap();
        trust
    };
    let mut writers = Writers::new();
    let mut wraps = Vec::new();
    let allowed = |sender, chat| sender != seed_dev(2) || chat != personal();
    for sender in [1, 2, 3] {
        let trust = authority(sender);
        let mut keys = SenderKeyState::new_device(seed_sk(sender), seed_enc(sender));
        for &audience_id in chats {
            if !allowed(seed_dev(sender), audience_id) {
                continue;
            }
            let mut seed = blake3::Hasher::new_derive_key("lalia/test/saved-sender-key");
            seed.update(network().as_bytes());
            seed.update(keys.device_id().as_bytes());
            seed.update(audience_id.as_bytes());
            seed.update(label.as_bytes());
            let readers = trust
                .readers(
                    audience_id,
                    &Default::default(),
                    &Default::default(),
                    |_, _| Ok::<_, ()>(false),
                )
                .unwrap();
            let effects =
                keys.ensure_sync_key(&trust, audience_id, &readers, *seed.finalize().as_bytes());
            for effect in effects {
                if sender != 1
                    && let SenderKeyEffect::EmitWrap(wrap) = effect
                {
                    wraps.push((audience_id, wrap));
                }
            }
        }
        writers.insert(
            keys.device_id(),
            envelope::Writer::new(network(), [sender; 16], seed_sk(sender), keys),
        );
    }
    let mut reader = writers[&seed_dev(1)].keys.clone();
    let trust = authority(1);
    for (chat, wrap) in wraps {
        reader.open_sync_wrap(&trust, chat, &wrap);
    }
    for (&device, writer) in &writers {
        for &chat in chats {
            if !allowed(device, chat) {
                assert!(writer.keys.current_outbound_key_id(chat).is_none());
                continue;
            }
            assert!(reader.has_key(
                chat,
                device,
                writer.keys.current_outbound_key_id(chat).unwrap()
            ));
        }
    }
    let plan = TxPlan {
        personal: Some(personal()),
        listed: Some(listed(chats)),
        key_book: Some(reader.export_persisted_key_book()),
        ..Default::default()
    };
    (writers, author_of(trust.roster(), seed_dev(sender)), plan)
}
