//! A store that turns out to be damaged asks the person, and until then
//! nothing is written to it (`sync-3h.md`).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use lalia_core::search::{End, Pace, Place, Words};
use lalia_core::{SnapshotVersion, Unreadable, Writer};
use lalia_node::sync::profile::{Member, Offer, Opening, Reach};
use lalia_node::sync::{Ended, Node};
use lalia_node::{
    AudienceId, AudienceRecord, ChatCommand, ChatFeature, ChatStatus, CommandOutcome,
    CommandRequest, DeviceId, DeviceKind, DeviceProvenance, DeviceRecord, EventId, ManualClock,
    MemberId, NetworkId, SignedEnvelope, SigningKey, StoreFault, X25519Secret, derive_channel_id,
    roster,
};

#[path = "support/damage.rs"]
mod damage;
use damage::{Damage, beside, bytes, key_book, save};

const NOW: i64 = 1_798_070_400_000;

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

fn first_roster(chats: &[AudienceId]) -> SignedEnvelope {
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
    let channel = |&audience_id| AudienceRecord {
        audience_id,
        members: vec![member_id],
        bridged: None,
        initial_name: Some("general".into()),
        archived: None,
        dm_nonce: None,
        original_members: None,
    };
    let channels = chats.iter().map(channel).collect();
    let body =
        roster::create_initial_roster(network(), member_id, None, device, proof, channels).unwrap();
    roster::sign_roster(&service(), &body).unwrap()
}

async fn try_open(path: &Path, offer: Option<Offer>, clock: i64) -> Result<Arc<Node>> {
    member()
        .open(
            Writer::acquire(path).unwrap(),
            Reach::Local {
                port: None,
                peers: Vec::new(),
            },
            offer,
            Arc::new(ManualClock::new(clock)),
            Arc::new(lalia_screen::NoScreen),
            Opening::Peer,
        )
        .await
}

async fn open(path: &Path, offer: Option<Offer>) -> Arc<Node> {
    try_open(path, offer, NOW).await.unwrap()
}

fn offer(chat: AudienceId, own_after: Option<u64>) -> Option<Offer> {
    Some(Offer {
        roster: first_roster(&[chat]),
        own_after,
    })
}

fn text(text: &str, requested_ms: Option<i64>) -> ChatCommand {
    ChatCommand::Post {
        label: Default::default(),
        text: text.into(),
        reply_to: None,
        requested_ms,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        poll: None,
    }
}

/// Texts of long ago, as one page. No clock here is before them.
async fn import(node: &Node, chat: AudienceId, texts: &[&str]) {
    let made = (1..)
        .zip(texts)
        .map(|(n, said)| (EventId::from_bytes([n; 16]), text(said, Some(n.into()))));
    let written = node.import::<ChatFeature>(chat, made.collect()).await;
    assert_eq!(written.unwrap().unwrap(), texts.len());
}

async fn post(node: &Node, chat: AudienceId, action: &str) -> Result<()> {
    let outcome = node
        .command::<ChatFeature>(CommandRequest {
            chat,
            action_id: action.into(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: text(action, None),
        })
        .await?;
    anyhow::ensure!(
        matches!(outcome, CommandOutcome::Done { .. }),
        "{outcome:?}"
    );
    Ok(())
}

fn asks(error: &anyhow::Error) -> bool {
    Unreadable::is_in(error) || matches!(error.downcast_ref::<Ended>(), Some(Ended::Unreadable))
}

/// A closed store in a folder of its own, with two messages, each a record or
/// both in a page.
async fn used(dir: &Path, chat: AudienceId, paged: bool) -> std::path::PathBuf {
    let path = dir.join("lalia.sqlite3");
    let node = open(&path, offer(chat, None)).await;
    if paged {
        import(&node, chat, &["first", "second"]).await;
    } else {
        for text in ["first", "second"] {
            post(&node, chat, text).await.unwrap();
        }
    }
    node.shutdown().await.unwrap();
    path
}

#[tokio::test]
async fn a_start_finds_what_no_commit_can_write() {
    let chat = derive_channel_id(network(), [6; 32]);
    for damage in Damage::ALL {
        let dir = tempfile::tempdir().unwrap();
        let path = used(dir.path(), chat, false).await;
        // A whole store opens, and so does one after a failed commit.
        let node = open(&path, None).await;
        node.set_store_fault(StoreFault::CommitHook {
            fail_at: Some(0),
            counter: Arc::default(),
        });
        let error = post(&node, chat, "refused").await.unwrap_err();
        assert!(!asks(&error), "{error:#}");
        node.set_store_fault(StoreFault::None);
        post(&node, chat, "third").await.unwrap();
        assert!(node.ended().is_none(), "a full disk is no damage");
        node.shutdown().await.unwrap();

        assert!(damage.strike(&path), "{damage:?}");
        let before = bytes(&path);
        assert!(before[1].as_ref().is_some_and(|wal| !wal.is_empty()));
        for _ in 0..2 {
            let error = try_open(&path, offer(chat, None), NOW).await.err();
            assert!(asks(&error.unwrap()), "{damage:?}");
            assert_eq!(bytes(&path), before, "{damage:?} wrote something");
        }
    }
}

/// A key is gone from the book and from the list, so no start can tell. The
/// wrap for this device itself, which would bring it back, is damaged too.
fn unlist(path: &Path, chat: AudienceId) {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut book = key_book(&db).unwrap();
    let at = book.keys.iter().rposition(|k| k.audience_id == chat);
    let key = book.keys.remove(at.unwrap());
    let sql = "DELETE FROM sync_installed WHERE key_id=?";
    db.execute(sql, [key.key_id.as_bytes()]).unwrap();
    let wrap = "UPDATE sync_records SET damage=id,raw=x'ff' WHERE kind=1";
    assert_eq!(db.execute(wrap, []).unwrap(), 1);
    save(&db, &book);
}

#[derive(Clone, Copy, Debug)]
enum Finder {
    Command,
    Window,
    /// It reads on a connection of its own.
    Search,
    /// A rebuild after the start, which nobody watches.
    Rebuild,
}

#[tokio::test]
async fn an_open_store_stops_at_the_first_sight_of_damage() {
    let chat = derive_channel_id(network(), [6; 32]);
    for (damage, finder, paged) in [
        (Some(Damage::Pages), Finder::Command, false),
        (Some(Damage::Pages), Finder::Window, false),
        (None, Finder::Window, false),
        (None, Finder::Rebuild, false),
        (Some(Damage::Pages), Finder::Search, false),
        (None, Finder::Search, false),
        (None, Finder::Search, true),
        (None, Finder::Window, true),
        (None, Finder::Rebuild, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = used(dir.path(), chat, paged).await;
        // What an open app holds in memory was read at its start. A search takes
        // its keys from the file.
        let while_open = damage.is_some() || matches!(finder, Finder::Search);
        if !while_open {
            unlist(&path, chat);
        }
        if matches!(finder, Finder::Rebuild) {
            let db = rusqlite::Connection::open(&path).unwrap();
            let sql = "UPDATE meta SET v=x'00' WHERE k='feature_views'";
            assert_eq!(db.execute(sql, []).unwrap(), 1);
        }
        let node = open(&path, None).await;
        let mut ended = node.watch_ended();
        // Its beginning asks only for the chats that the node knows.
        let mut search = node.new_search(Words::new("first"), Place::Both, &[]);
        if while_open {
            node.barrier().await.unwrap();
            match damage {
                Some(damage) => assert!(damage.strike(&path)),
                None => unlist(&path, chat),
            }
        }
        let mut news = node.watch_state();
        match finder {
            Finder::Command => assert!(post(&node, chat, "lost").await.is_err()),
            Finder::Window => {
                let page = node.window::<ChatFeature>(chat, None, 50);
                assert!(page.is_err(), "{damage:?}: {page:?}");
            }
            Finder::Search => {
                let search = search.as_mut().unwrap();
                let found = node.search::<ChatFeature>(search, Pace::default(), || true);
                assert!(
                    matches!(found, Err(Ended::Unreadable)),
                    "{damage:?} {paged}"
                );
            }
            Finder::Rebuild => {
                let prepares = || {
                    let state = node.chat_state(chat);
                    state.is_ok_and(|(state, _)| matches!(state, ChatStatus::Preparing { .. }))
                };
                while prepares() {
                    tokio::select! {
                        end = ended.changed() => end.unwrap(),
                        new = news.changed() => new.unwrap(),
                    }
                }
            }
        }
        // A command answers before it lets go of the store, and then the node
        // ends. Asking for the store waits for that.
        let end = Some(Ended::Unreadable);
        assert_eq!(node.directory().err(), end, "{damage:?} {finder:?} {paged}");
        assert_eq!(node.ended(), end);
        let before = bytes(&path);
        let error = post(&node, chat, "later").await.unwrap_err();
        // Not only that this one was refused: nobody gets an answer any more.
        assert_eq!(error.downcast_ref(), Some(&Ended::Unreadable), "{error:#}");
        // Closing neither waits for it nor writes, and lets go of the files.
        node.shutdown().await.ok();
        drop(node);
        assert_eq!(
            bytes(&path),
            before,
            "{damage:?} {finder:?} wrote something"
        );
        drop(Writer::acquire(&path).unwrap());
    }
}

/// Somebody writes in another chat while a search reads, so with a new key. The
/// search took its keys before that. It must not take the key for lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_comes_during_a_search_is_no_damage() {
    let mut chats = [6, 7].map(|n| derive_channel_id(network(), [n; 32]));
    // It begins with the last one.
    chats.sort_unstable();
    let [later, first] = chats;
    let dir = tempfile::tempdir().unwrap();
    let offer = Offer {
        roster: first_roster(&chats),
        own_after: None,
    };
    let node = open(&dir.path().join("lalia.sqlite3"), Some(offer)).await;
    post(&node, first, "said before").await.unwrap();
    let mut search = node
        .new_search(Words::new("said"), Place::Both, &chats)
        .unwrap();
    let mut turns = 0;
    let found = node.search::<ChatFeature>(&mut search, Pace::default(), || {
        turns += 1;
        if turns == 2 {
            tokio::task::block_in_place(|| {
                let said = post(&node, later, "said meanwhile");
                tokio::runtime::Handle::current().block_on(said).unwrap();
            });
        }
        true
    });
    let found = found.unwrap();
    assert!(matches!(found.end, End::Done), "{:?}", found.end);
    let in_chats: Vec<_> = found.hits.iter().map(|hit| hit.chat).collect();
    // The clock stands, and of two at one time the higher chat comes first.
    assert_eq!(in_chats, [first, later]);
    assert_eq!(node.ended(), None);
    node.shutdown().await.unwrap();
}

#[tokio::test]
async fn own_numbers_go_on_above_those_of_a_lost_store() {
    let chat = derive_channel_id(network(), [6; 32]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lalia.sqlite3");
    let service = u64::try_from(NOW).unwrap();
    let mut used = BTreeSet::new();
    // The clock of this computer goes wrong between the losses.
    for (own_after, clock) in [
        (None, NOW),
        (Some(service), NOW + 86_400_000_000),
        (Some(service + 1_000), 0),
    ] {
        for end in ["", "-wal", "-shm"] {
            let file = beside(&path, end);
            if file.exists() {
                std::fs::remove_file(file).unwrap();
            }
        }
        let node = try_open(&path, offer(chat, own_after), clock)
            .await
            .unwrap();
        import(&node, chat, &["again", "in one page"]).await;
        node.shutdown().await.unwrap();
        drop(node);
        // The number is saved, not only held.
        let node = try_open(&path, None, clock).await.unwrap();
        post(&node, chat, "and again").await.unwrap();
        let (_, _, rows) = node.inclusion_page(chat, 0, 1000).unwrap();
        let mut mine: BTreeSet<_> = rows
            .iter()
            .filter_map(|row| node.record(chat, row.key.id()).unwrap()?.author_seq)
            .collect();
        assert_eq!(mine.len(), 2, "the page and the last message");
        let saved = node.observe_snapshot().unwrap().next_page(1000).unwrap();
        mine.extend(saved.unwrap().entries.iter().filter_map(|entry| {
            match (entry.chat == chat.as_bytes(), &entry.version) {
                (true, SnapshotVersion::Entry { author_seq, .. }) => *author_seq,
                _ => None,
            }
        }));
        assert_eq!(mine.len(), 4, "and the two in the page: {mine:?}");
        for number in mine {
            assert!(used.last().is_none_or(|last| number > *last), "{used:?}");
            assert!(number > own_after.unwrap_or_default());
            assert!(used.insert(number));
        }
        node.shutdown().await.unwrap();
    }
}
