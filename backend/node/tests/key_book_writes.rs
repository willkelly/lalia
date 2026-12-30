//! A send stores the key book only when it adds a key.

use std::path::Path;
use std::sync::Arc;

use lalia_core::Writer;
use lalia_node::sync::Node;
use lalia_node::sync::profile::{Member, Offer, Opening, Reach};
use lalia_node::{
    AudienceId, AudienceRecord, ChatCommand, ChatFeature, CommandOutcome, CommandRefusal,
    CommandRequest, DeviceId, DeviceKind, DeviceProvenance, DeviceRecord, MemberId, NetworkId,
    PersonalCommand, PersonalFeature, SignedEnvelope, SigningKey, X25519Secret, derive_channel_id,
    derive_personal_replica_id, roster,
};

fn network() -> NetworkId {
    NetworkId::from_bytes([1; 32])
}

fn member() -> Member {
    Member {
        network: network(),
        service: DeviceId::from_bytes(service().verifying_key().to_bytes()),
        signing: SigningKey::from_bytes(&[3; 32]),
        encryption: X25519Secret::from_bytes([4; 32]),
    }
}

fn service() -> SigningKey {
    SigningKey::from_bytes(&[2; 32])
}

fn first_roster(chat: AudienceId) -> SignedEnvelope {
    let Member {
        signing,
        encryption,
        ..
    } = member();
    let member_id = MemberId::from_bytes([5; 32]);
    let enc_key = encryption.public_key();
    let proof = roster::sign_device_enrollment(&signing, network(), member_id, enc_key).unwrap();
    let device = DeviceRecord {
        device_id: DeviceId::from_bytes(signing.verifying_key().to_bytes()),
        kind: DeviceKind::MemberDevice {
            member_id,
            enc_key,
            provenance: DeviceProvenance::ServiceReadmitted,
            enrollment_proof: None,
        },
        active: true,
    };
    let channel = AudienceRecord {
        audience_id: chat,
        members: vec![member_id],
        bridged: None,
        initial_name: Some("general".into()),
        archived: None,
        dm_nonce: None,
        original_members: None,
    };
    let body =
        roster::create_initial_roster(network(), member_id, None, device, proof, vec![channel])
            .unwrap();
    roster::sign_roster(&service(), &body).unwrap()
}

async fn open(path: &Path, offer: Option<SignedEnvelope>) -> Arc<Node> {
    member()
        .open(
            Writer::acquire(path).unwrap(),
            Reach::Local {
                port: None,
                peers: Vec::new(),
            },
            offer.map(Offer::from),
            Arc::new(lalia_node::SystemClock),
            Arc::new(lalia_screen::NoScreen),
            Opening::Peer,
        )
        .await
        .unwrap()
}

async fn send(node: &Node, chat: AudienceId, action: &str) {
    let outcome = node
        .command::<ChatFeature>(CommandRequest {
            chat,
            action_id: action.into(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: ChatCommand::Post {
                label: Default::default(),
                text: action.into(),
                reply_to: None,
                requested_ms: None,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                poll: None,
            },
        })
        .await
        .unwrap();
    assert!(
        matches!(outcome, CommandOutcome::Done { .. }),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn only_a_new_key_writes_the_key_book() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lalia.sqlite3");
    let chat = derive_channel_id(network(), [6; 32]);
    let node = open(&path, Some(first_roster(chat))).await;
    send(&node, chat, "first").await;
    node.shutdown().await.unwrap();

    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER key_book BEFORE UPDATE ON sender_keys_store
             BEGIN SELECT RAISE(ABORT, 'key book written'); END",
        )
        .unwrap();
    let node = open(&path, None).await;
    send(&node, chat, "second").await;
    // The first personal setting needs a new key.
    let outcome = node
        .command::<PersonalFeature>(CommandRequest {
            chat: derive_personal_replica_id(network(), MemberId::from_bytes([5; 32])),
            action_id: "mute".into(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: PersonalCommand::SetDim(chat, true),
        })
        .await
        .unwrap();
    assert!(
        matches!(&outcome, CommandOutcome::Refused(CommandRefusal::StoreError(why))
            if why.contains("key book written")),
        "{outcome:?}"
    );
    node.shutdown().await.unwrap();
}
