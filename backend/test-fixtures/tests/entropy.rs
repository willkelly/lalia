//! The random bytes of a build for people. This package takes lalia-node
//! without its feature for tests, which the tests of lalia-node cannot. Run it
//! alone, `cargo test -p lalia-test-fixtures`: with --workspace the other
//! packages bring the feature in. The test must be green in both.
#[path = "../../node/tests/support/chat_command.rs"]
mod chat_command;
#[path = "../../node/tests/support/small_network.rs"]
#[allow(dead_code)]
mod peers;

use lalia_node::sync::profile::{Member, Opening, Reach, Writer};
use lalia_node::{ChatFeature, CommandOutcome, CommandRequest, X25519Secret};
use lalia_proto::sender_keys::PersistedKeyBook;
use std::path::Path;
use std::sync::Arc;

/// What one profile has made up by itself: the name of its stream, and the
/// key and its name for the first message.
async fn made(path: &Path) -> [Vec<u8>; 3] {
    let roster = peers::roster(1, &[(1, true)], &[1]);
    let member = Member {
        network: peers::network(),
        service: peers::device(peers::SERVICE),
        signing: peers::key(1),
        encryption: X25519Secret::from_bytes([1; 32]),
    };
    let reach = Reach::Local {
        port: None,
        peers: Vec::new(),
    };
    let clock = Arc::new(lalia_node::SystemClock);
    let writer = Writer::acquire(path).unwrap();
    let screen = Arc::new(lalia_screen::NoScreen);
    let node = member
        .open(
            writer,
            reach,
            Some(roster.into()),
            clock,
            screen,
            Opening::Peer,
        )
        .await
        .unwrap();
    let mut general = [1; 32];
    general[0] = lalia_proto::ids::AUDIENCE_TAG_CHANNEL;
    let post = CommandRequest {
        chat: lalia_proto::ids::AudienceId::from_bytes(general),
        action_id: "first".into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: chat_command::native("first".into(), None),
    };
    let done = node.command::<ChatFeature>(post).await.unwrap();
    assert!(matches!(done, CommandOutcome::Done { .. }), "{done:?}");
    node.shutdown().await.unwrap();
    drop(node);
    let db = rusqlite::Connection::open(path).unwrap();
    let blob = |sql| {
        db.query_row(sql, [], |row| row.get::<_, Vec<u8>>(0))
            .unwrap()
    };
    let stream = blob("SELECT v FROM meta WHERE k = 'local_stream_id'");
    let book = blob("SELECT payload FROM sender_keys_store");
    let book: PersistedKeyBook = lalia_proto::wire::decode(&book).unwrap();
    let [key] = &book.keys[..] else {
        panic!("one key for one chat, not {}", book.keys.len())
    };
    [
        stream,
        key.key_id.as_bytes().to_vec(),
        key.key_bytes.to_vec(),
    ]
}

/// Everything else about the two is the same.
#[tokio::test(flavor = "multi_thread")]
async fn two_profiles_share_no_random_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let first = made(&dir.path().join("first.sqlite")).await;
    let second = made(&dir.path().join("second.sqlite")).await;
    for (a, b) in first.iter().zip(&second) {
        assert_ne!(a, b);
    }
}
