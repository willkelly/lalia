//! A store of device 1 that reads the given channels, and signed entries
//! put into it. For tests of the saved view, below the exchange.
use super::test_common::{TestRosterBuilder, seed_dev, seed_member, seed_sk};
use anyhow::{Result, ensure};
use lalia_contract::AcceptedInput;
use lalia_core::sync::{Action, Config, Incoming, Plaintext};
use lalia_core::{
    AcceptedEntryWrite, CommitPlanResult, CoreConfig, CoreStore, RebuildWorker, StepWorkerOutcome,
    TxPlan,
};
use lalia_proto::chat::{ChatPayload, derive_personal_replica_id, payload_posted_ms};
use lalia_proto::ids::{AudienceId, DeviceId, EventId, NetworkId, Nonce};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::sender_keys::{
    PersistedKeyBook, PersistedSenderKey, SymmetricKey, encrypt_with_key,
};
use lalia_proto::sync::{Hour, Outcome};
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};
use lalia_proto::trust::Event;
use lalia_proto::wire::decode;

fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

fn hash(label: &str, parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key(label);
    for part in parts {
        hash.update(part);
    }
    *hash.finalize().as_bytes()
}

fn key(chat: AudienceId, sender: DeviceId) -> [u8; 32] {
    hash(
        "lalia/test/store-key",
        &[chat.as_bytes(), sender.as_bytes()],
    )
}

pub fn config() -> Config {
    Config {
        network: network(),
        service: seed_dev(250),
        local: seed_dev(1),
        limits: Default::default(),
    }
}

pub fn open(core: CoreConfig) -> CoreStore {
    CoreStore::open(core, config()).unwrap()
}

/// From this roster on, device 1 reads exactly these channels.
pub fn grant(store: &mut CoreStore, version: u64, chats: &[AudienceId]) {
    let roster = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .member(2, Role::Member, true)
        .device(1, 1, true)
        .device(2, 2, true);
    let own = derive_personal_replica_id(network(), seed_member(1));
    let roster = chats.iter().fold(roster, |r, &chat| {
        if chat == own {
            r.audience(chat, AudienceKind::Personal, &[1])
        } else {
            r.audience(chat, AudienceKind::Channel, &[1, 2])
        }
    });
    grant_with(store, roster, chats, &[1, 2]);
}

/// Install the roster and the test sender keys for these devices.
pub fn grant_with(
    store: &mut CoreStore,
    roster: TestRosterBuilder,
    chats: &[AudienceId],
    devices: &[u8],
) {
    let sync = store.sync().unwrap();
    let staged = sync.stage(Event::Roster(roster.sign())).unwrap();
    let keys = chats.iter().flat_map(|&chat| {
        devices.iter().map(move |&d| {
            let key_bytes = key(chat, seed_dev(d));
            PersistedSenderKey {
                audience_id: chat,
                sender_device: seed_dev(d),
                key_id: SymmetricKey::from_bytes(key_bytes).key_id(),
                key_bytes: key_bytes.into(),
                is_outbound: d == 1,
            }
        })
    });
    // What it has stays as it is, also in a chat that it no longer reads.
    let mut held = store.load_key_book().unwrap().keys;
    for k in keys {
        if !held.iter().any(|h| h.key_id == k.key_id) {
            held.push(k);
        }
    }
    let plan = TxPlan {
        sync: Some(Action::Trust {
            staged,
            origin: None,
        }),
        key_base: Some(sync.key_base()),
        key_book: Some(PersistedKeyBook {
            keys: held,
            revoked_approvals: None,
            refused_approvals: None,
            confirmed_private_devices: None,
        }),
        ..Default::default()
    };
    store.commit_tx_plan(&plan).unwrap();
}

/// One more entry from the exchange, already opened.
pub fn receive(
    store: &mut CoreStore,
    mut input: AcceptedInput,
    entry: AcceptedEntryWrite,
) -> CommitPlanResult {
    let opened = Plaintext::Opened(std::mem::take(&mut input.payload));
    receive_as(store, &input, entry, opened)
}

pub fn receive_as(
    store: &mut CoreStore,
    input: &AcceptedInput,
    entry: AcceptedEntryWrite,
    plaintext: Plaintext,
) -> CommitPlanResult {
    let result = store
        .commit_tx_plan(&TxPlan {
            sync: Some(Action::Record {
                audience: input.chat,
                records: vec![Incoming {
                    envelope: entry.envelope,
                    plaintext: Some(plaintext),
                }],
                origin: None,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.sync.outcomes, [Outcome::Stored]);
    result
}

/// The public hour of a post that nobody can read.
pub const DAMAGED_MS: i64 = 2 * 3_600_000;

/// The same content signed again is the same entry.
pub fn stage(
    chat: AudienceId,
    signer: DeviceId,
    event_id: EventId,
    feature: FeatureLabel,
    payload: &[u8],
    seq: u64,
) -> Result<AcceptedEntryWrite, lalia_proto::wire::WireError> {
    let stamp = match (feature, decode::<ChatPayload>(payload)) {
        (FeatureLabel::Chat, Ok(post)) => payload_posted_ms(&post),
        (FeatureLabel::Chat, Err(_)) => DAMAGED_MS,
        _ => 0,
    };
    stage_at(chat, signer, event_id, feature, payload, seq, stamp)
}

/// With the public hour of `stamp`, whatever the payload says.
pub fn stage_at(
    chat: AudienceId,
    signer: DeviceId,
    event_id: EventId,
    feature: FeatureLabel,
    payload: &[u8],
    seq: u64,
    stamp: i64,
) -> Result<AcceptedEntryWrite, lalia_proto::wire::WireError> {
    let full = hash(
        "lalia/test/store-nonce",
        &[
            event_id.as_bytes(),
            &feature.to_tag().to_be_bytes(),
            &seq.to_be_bytes(),
            payload,
        ],
    );
    let mut nonce = [0; Nonce::LEN];
    nonce.copy_from_slice(&full[..Nonce::LEN]);
    let nonce = Nonce::from_bytes(nonce);
    let key = SymmetricKey::from_bytes(key(chat, signer));
    let key_id = key.key_id();
    let ciphertext = encrypt_with_key(
        &key,
        network(),
        chat,
        signer,
        key_id,
        event_id,
        nonce,
        payload,
    )
    .unwrap();
    let body = EncryptedEntryBody {
        network_id: network(),
        audience_id: chat,
        event_id,
        key_id,
        nonce,
        ciphertext: ciphertext.into(),
        blob_hash: None,
        feature: Some(feature),
        author_seq: Some(seq),
        stream_id: Some([1; 16]),
        hour: Some(Hour::from_stamp(stamp).unwrap_or(Hour::MAX).value()),
        erase: Default::default(),
    };
    let author = [1, 2, 3]
        .into_iter()
        .find(|&d| seed_dev(d) == signer)
        .unwrap();
    Ok(AcceptedEntryWrite {
        envelope: sign_encrypted_entry(&seed_sk(author), &body)?,
    })
}

pub fn rebuild(store: &mut CoreStore, chat: AudienceId) -> Result<usize> {
    ensure!(store.is_readable(chat)?, "cannot drive denied chat");
    store.start_chat_rebuild_version(chat, store.view_version())?;
    let mut worker = RebuildWorker::from_store(store)?;
    worker.set_priority(vec![chat]);
    let mut processed = 0;
    loop {
        let (step, _) = worker.step_once(store, 0);
        processed += worker.observation(store)?.last_chunk_processed_entries;
        match step {
            StepWorkerOutcome::Progressed { chat: c, .. } if c == chat => {}
            StepWorkerOutcome::Finished { chat: c, .. } if c == chat => return Ok(processed),
            other @ (StepWorkerOutcome::Idle
            | StepWorkerOutcome::Progressed { .. }
            | StepWorkerOutcome::Finished { .. }
            | StepWorkerOutcome::Stalled { .. }
            | StepWorkerOutcome::AlreadyDone { .. }) => {
                anyhow::bail!("unexpected worker outcome: {other:?}")
            }
        }
    }
}
