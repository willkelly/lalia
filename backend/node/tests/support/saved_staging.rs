//! Ordinary delivery schedules repeat the exact last copy or intentionally
//! replace it. Explicit signed-version schedules supply their own sequence.
use lalia_core::{AcceptedEntryWrite, CoreStore};
use lalia_node::AcceptedInput;
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel};
use lalia_proto::wire::{SignedEnvelope, decode};

pub fn stage(feature: FeatureLabel, input: &AcceptedInput, seq: u64) -> AcceptedEntryWrite {
    super::store::stage(
        input.chat,
        input.device,
        input.event_id,
        feature,
        &input.payload,
        seq,
    )
    .unwrap()
}

pub fn delivery(
    store: &CoreStore,
    feature: FeatureLabel,
    input: &AcceptedInput,
) -> AcceptedEntryWrite {
    let current = store
        .load_accepted_envelope(input.chat, input.device, input.event_id)
        .unwrap();
    let Some(bytes) = current else {
        return stage(feature, input, 1);
    };
    let envelope: SignedEnvelope = decode(&bytes).unwrap();
    let body: EncryptedEntryBody = decode(&envelope.payload).unwrap();
    let seq = body.author_seq.unwrap();
    let same = stage(feature, input, seq);
    if same.envelope == envelope {
        same
    } else {
        stage(feature, input, seq + 1)
    }
}
