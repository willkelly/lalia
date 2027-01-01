//! The files of messages (`doc/design/files.md` 6). Most messages have no row
//! in `items`, and their files must be known all the same.
#[path = "../../test_common/store.rs"]
mod saved;
#[path = "../../test_common.rs"]
mod test_common;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lalia_contract::{AcceptedInput, FileRef, ItemStatus, WindowRow};
use lalia_core::sync::{Action, JobKind, Opened, Plaintext};
use lalia_core::{
    AcceptedEntryWrite, Asked, Bytes, Chosen, CoreConfig, CoreStore, FileKey, RebuildWorker,
    StepWorkerOutcome, TxPlan,
};
use lalia_features::{ChatFeature, builtin_features, chat_item_key};
use lalia_proto::chat::{AttachmentRef, AuthorId, ChatPayload, MessageRef};
use lalia_proto::ids::{AudienceId, BlobHash};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::trust::Event;
use lalia_proto::wire::encode;
use test_common::{TestRosterBuilder, seed_aud, seed_dev, seed_event, seed_member};

/// The device of this store, and one of somebody else.
const OWN: u8 = 1;
const OTHER: u8 = 2;
/// This message comes while a rebuild runs, those before it earlier.
const LIVE: u64 = 7;

fn hash(n: u64) -> BlobHash {
    let mut hash = [0; 32];
    hash[..8].copy_from_slice(&n.to_be_bytes());
    BlobHash::from_bytes(hash)
}

fn key(chat: AudienceId, by: u8, n: u64) -> FileKey {
    FileKey {
        chat,
        feature: FeatureLabel::Chat,
        item: chat_item_key(message(by, n)),
        part: 0,
    }
}

fn message(by: u8, n: u64) -> MessageRef {
    MessageRef {
        device: seed_dev(by),
        event_id: seed_event(n),
    }
}

/// A message with one file. Its size is the number of the content.
fn post(n: u64, content: u64) -> ChatPayload {
    let file = AttachmentRef {
        blob_hash: hash(content),
        size: content,
        name: "a".into(),
        mime: None,
        blind_ref: None,
        width: None,
        height: None,
    };
    ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: i64::try_from(n).unwrap(),
        text: format!("message {n}"),
        reply_to: None,
        attachments: Some(vec![file]),
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: None,
        poll: None,
    }
}

fn commit(store: &mut CoreStore, action: Action) {
    let plan = TxPlan {
        sync: Some(action),
        ..Default::default()
    };
    store.commit_tx_plan(&plan).unwrap();
}

/// Everything that a store receives, numbered for each sender.
struct Feed {
    store: CoreStore,
    seq: u64,
}

impl Feed {
    fn open(path: &Path) -> Self {
        Self::with(CoreConfig::persistent(path, builtin_features()))
    }

    fn with(config: CoreConfig) -> Self {
        let mut store = saved::open(config);
        let chats = [1, 2].map(seed_aud);
        if !store.is_readable(chats[0]).unwrap() {
            saved::grant(&mut store, 1, &chats);
        }
        Self { store, seq: 0 }
    }

    fn again(self, path: &Path) -> Self {
        drop(self.store);
        let seq = self.seq;
        Self {
            seq,
            ..Self::open(path)
        }
    }

    fn receive(&mut self, chat: AudienceId, by: u8, event: u64, payload: &ChatPayload) {
        let (input, entry) = self.signed(chat, by, event, payload);
        saved::receive(&mut self.store, input, entry);
    }

    fn signed(
        &mut self,
        chat: AudienceId,
        by: u8,
        event: u64,
        payload: &ChatPayload,
    ) -> (AcceptedInput, AcceptedEntryWrite) {
        self.seq += 1;
        let payload = encode(payload).unwrap();
        let (device, event_id) = (seed_dev(by), seed_event(event));
        let label = FeatureLabel::Chat;
        let entry = saved::stage(chat, device, event_id, label, &payload, self.seq).unwrap();
        let input = AcceptedInput {
            chat,
            device,
            event_id,
            author: AuthorId::Member(seed_member(by)),
            signed_time_ms: None,
            payload,
        };
        (input, entry)
    }

    fn post(&mut self, chat: AudienceId, by: u8, n: u64, content: u64) {
        self.receive(chat, by, n, &post(n, content));
    }

    fn edit(&mut self, chat: AudienceId, by: u8, n: u64, event: u64) {
        let edit = ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: i64::try_from(event).unwrap(),
            target: message(by, n),
            text: "changed".into(),
            link_preview: None,
            origin: None,
        };
        self.receive(chat, by, event, &edit);
    }

    /// The files that are wanted now, by the numbers of their own messages.
    fn wanted(&self, chat: AudienceId) -> BTreeSet<u64> {
        let rows = self.rows();
        let numbers = (1..=LIVE).filter(|&n| {
            let row = (key(chat, OWN, n), hash(10 + n), Bytes::Wanted);
            rows.contains(&row)
        });
        let numbers: BTreeSet<_> = numbers.collect();
        assert_eq!(rows.len(), numbers.len(), "other files: {rows:?}");
        numbers
    }

    /// The device looks into its file store, which has the file of message 1.
    /// As at a start of the app: first for what no message is known to name,
    /// then for what one waits for (`find_strays` and then `found`, in
    /// `backend/node/src/sync/files.rs`).
    fn look(&mut self) {
        let file = (hash(11), 11);
        let strays = self.store.set_stored_files(&[file]).unwrap();
        let mut after = strays.then(Default::default);
        while let Some(page) = after {
            after = self.store.find_stray_files(page).unwrap();
        }
        let waits = (file.0, Bytes::Wanted);
        if self.rows().iter().any(|r| (r.1, r.2) == waits) {
            self.store.file_found(file.0, file.1).unwrap();
        }
    }

    /// So many turns of the rebuild. True if it came to its end.
    fn turns(&mut self, turns: usize) -> bool {
        let mut worker = RebuildWorker::from_store(&self.store).unwrap();
        (0..turns).any(|_| match worker.step_once(&mut self.store, 0).0 {
            StepWorkerOutcome::Progressed { .. } => false,
            StepWorkerOutcome::Finished { .. } | StepWorkerOutcome::Idle => true,
            other @ (StepWorkerOutcome::Stalled { .. } | StepWorkerOutcome::AlreadyDone { .. }) => {
                panic!("{other:?}")
            }
        })
    }

    fn rows(&self) -> Vec<(FileKey, BlobHash, Bytes)> {
        let rows = self.store.files().unwrap().into_iter();
        rows.map(|row| (row.key, row.file.hash, row.bytes))
            .collect()
    }
}

/// Two parts named by the same entry. A different version replaces the
/// first part. That must neither revive a cancelled second part nor start
/// a download of somebody else's replacement.
#[test]
fn only_the_replaced_part_of_an_own_message_is_wanted_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = Feed::open(&dir.path().join("a.sqlite3"));
    let chat = seed_aud(1);
    let pair = |first| {
        let mut message = post(1, first);
        let ChatPayload::Post {
            attachments: Some(files),
            ..
        } = &mut message
        else {
            unreachable!()
        };
        files.push(AttachmentRef {
            name: "b".into(),
            blob_hash: hash(12),
            size: 12,
            ..files[0].clone()
        });
        message
    };
    for by in [OTHER, OWN] {
        let first = key(chat, by, 1);
        let second = FileKey {
            part: 1,
            ..first.clone()
        };
        feed.receive(chat, by, 1, &pair(11));
        if by == OTHER {
            assert_eq!(
                feed.store.want_file(&first, None, None).unwrap(),
                Asked::Done
            );
        } else {
            assert_eq!(feed.rows().len(), 2);
            feed.store.cancel_file(&second).unwrap();
        }
        assert_eq!(feed.rows(), [(first.clone(), hash(11), Bytes::Wanted)]);
        feed.receive(chat, by, 1, &pair(13));
        assert!(feed.store.file(&second).unwrap().is_none());
        if by == OTHER {
            assert!(feed.rows().is_empty());
        } else {
            assert_eq!(feed.rows(), [(first, hash(13), Bytes::Wanted)]);
        }
    }
}

/// A draft may still be there at the next start. Removing it then says
/// nothing about messages that are still on their way back.
#[test]
fn a_stray_outlives_a_draft_that_crossed_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    for stray in [false, true] {
        let path = dir.path().join(format!("{stray}.sqlite3"));
        let mut feed = Feed::open(&path);
        if stray {
            feed.look();
        }
        let file = FileRef {
            hash: hash(11),
            size: 11,
            name: "a".into(),
            shape: None,
        };
        let n = feed.store.next_draft_file().unwrap();
        let added =
            feed.store
                .add_draft_file(n, chat, FeatureLabel::Chat, &file, Chosen::default());
        assert!(added.unwrap());
        feed = feed.again(&path);
        feed.look();
        assert_eq!(feed.rows().len(), 1);
        feed.store.remove_draft_file(n).unwrap();
        assert!(feed.rows().is_empty());
        let pending = feed.store.strays().unwrap();
        let run = feed.store.collect_files(Some(0), 11, &pending).unwrap();
        assert_eq!(run.keep.contains(&file.hash), stray);
        assert_eq!(run.given_up.contains(&file.hash), !stray);
        // Once caught up, neither draft is a reason to keep it. A restart
        // between the decision and the deletion must respect the decision.
        let done = feed.store.collect_files(None, 0, &BTreeSet::new()).unwrap();
        assert!(done.given_up.contains(&file.hash));
        feed = feed.again(&path);
        feed.look();
        assert!(feed.store.strays().unwrap().is_empty());
        feed.post(chat, OTHER, 1, 11);
        assert!(feed.rows().is_empty());
    }
}

#[test]
fn a_stray_found_in_another_chat_is_still_only_local_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sqlite3");
    let [chat, other] = [1, 2].map(seed_aud);
    let mut feed = Feed::open(&path);
    feed.look();
    feed.post(other, OTHER, 1, 11);
    let local = (key(other, OTHER, 1), hash(11), Bytes::Local);
    assert_eq!(feed.rows(), std::slice::from_ref(&local));
    feed = feed.again(&path);
    feed.look();
    assert_eq!(feed.rows(), std::slice::from_ref(&local));
    let pending = feed.store.strays().unwrap();
    let run = feed.store.collect_files(Some(0), 11, &pending).unwrap();
    assert!(run.keep.contains(&hash(11)));
    assert_eq!(feed.store.file_reached(other, hash(11)).unwrap(), 0);
    feed.post(chat, OWN, 2, 11);
    let here = (key(chat, OWN, 2), hash(11), Bytes::Here);
    assert!(feed.rows().contains(&local));
    assert!(feed.rows().contains(&here));
    let done = feed
        .store
        .collect_files(Some(0), 11, &BTreeSet::new())
        .unwrap();
    assert!(done.keep.contains(&hash(11)));
    feed = feed.again(&path);
    feed.look();
    assert!(feed.store.strays().unwrap().is_empty());
    assert!(feed.rows().contains(&local));
    assert!(feed.rows().contains(&here));
}

#[test]
fn a_stray_that_was_lost_cannot_supply_a_message() {
    for at_start in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sqlite3");
        let chat = seed_aud(1);
        let mut feed = Feed::open(&path);
        feed.look();
        feed.post(chat, OTHER, 1, 11);
        if at_start {
            feed = feed.again(&path);
            assert!(!feed.store.set_stored_files(&[]).unwrap());
        } else {
            feed.store.file_lost(hash(11)).unwrap();
        }
        assert!(feed.store.strays().unwrap().is_empty());
        feed.post(chat, OTHER, 2, 11);
        assert!(feed.store.file(&key(chat, OTHER, 2)).unwrap().is_none());
        feed = feed.again(&path);
        // The old table knows the content in full. Even if the bytes come
        // back later, the third message does not acquire them by itself.
        feed.look();
        assert!(feed.store.strays().unwrap().is_empty());
        feed.post(chat, OTHER, 3, 11);
        assert!(feed.store.file(&key(chat, OTHER, 3)).unwrap().is_none());
    }
}

/// The right to a chat comes before its keys, and so can its messages. Without
/// the right the store takes none.
#[test]
fn an_own_file_is_wanted_as_soon_as_a_key_opens_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sqlite3");
    let chat = seed_aud(3);
    let mut feed = Feed::open(&path);
    let roster = TestRosterBuilder::new(saved::config().network, 250)
        .version(2)
        .member(1, Role::Founder, true)
        .member(2, Role::Member, true)
        .device(1, 1, true)
        .device(2, 2, true)
        .audience(chat, AudienceKind::Channel, &[1, 2]);
    let staged = feed.store.sync().unwrap();
    let staged = staged.stage(Event::Roster(roster.sign())).unwrap();
    commit(
        &mut feed.store,
        Action::Trust {
            staged,
            origin: None,
        },
    );
    let message = post(1, 11);
    let (input, entry) = feed.signed(chat, OWN, 1, &message);
    saved::receive_as(&mut feed.store, &input, entry, Plaintext::KeyMissing);
    assert_eq!(feed.rows(), [], "nobody can read it yet");
    let waits = |feed: &Feed| feed.store.sync().unwrap().holds_unread(chat).unwrap();
    assert!(waits(&feed), "it may name a file");
    // A start in between changes nothing about that.
    feed = feed.again(&path);
    saved::grant(&mut feed.store, 3, &[chat]);
    let mut opened = 0;
    loop {
        let sync = feed.store.sync().unwrap();
        let job = sync.job(JobKind::Recheck, Some(chat), Some(seed_dev(OWN)));
        let Some(job) = job.unwrap() else { break };
        let waiting = sync.work(&job.position).unwrap().open.into_iter();
        let waiting: Vec<_> = waiting
            .map(|(id, envelope)| Opened {
                id,
                raw_hash: *blake3::hash(envelope.as_bytes()).as_bytes(),
                plaintext: Plaintext::Opened(encode(&message).unwrap()),
            })
            .collect();
        opened += waiting.len();
        let page = Action::Page {
            position: job.position,
            opened: waiting,
            seal: None,
        };
        commit(&mut feed.store, page);
    }
    assert_eq!(opened, 1, "the key opened its message");
    assert!(!waits(&feed), "all is read");
    let row = (key(chat, OWN, 1), hash(11), Bytes::Wanted);
    assert_eq!(feed.rows(), [row], "an own file that comes back");
}

/// The database came back from an older copy, so it does not know what the
/// file store has. What no message names is deleted then.
#[test]
fn the_search_after_an_older_copy_keeps_the_files_of_all_messages() {
    // It goes through the messages with a row and then through the others, 200
    // at a time. A list can end with a page, or a little beside it.
    for (rows, others) in [(500, 500), (199, 201), (200, 200), (201, 199), (0, 200)] {
        search(rows, others);
    }
}

fn search(rows: u64, others: u64) {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = Feed::open(&dir.path().join("a.sqlite3"));
    let chats = [1, 2].map(seed_aud);
    let mut named = BTreeSet::new();
    let all = rows + others;
    for n in 1..=all {
        let chat = chats[usize::from(n % 5 == 0)];
        feed.post(chat, OTHER, n, n);
        if n <= rows {
            feed.edit(chat, OTHER, n, 10_000 + n);
        }
        named.insert(hash(n));
    }
    assert_eq!(feed.rows(), [], "nobody asked for a file");
    let nobodys = hash(5000);
    let mut stored: Vec<_> = (1..=all).map(|n| (hash(n), n)).collect();
    stored.push((nobodys, 5000));
    assert!(feed.store.set_stored_files(&stored).unwrap());
    let mut next = Some(Default::default());
    while let Some(after) = next {
        next = feed.store.find_stray_files(after).unwrap();
    }
    // Everything has caught up, and nothing is in use.
    let kept = feed.store.collect_files(None, 0, &BTreeSet::new());
    let kept = kept.unwrap().keep;
    let lost: Vec<_> = named.difference(&kept).collect();
    assert!(
        lost.is_empty(),
        "deletes the files of {} messages of {rows} and {others}",
        lost.len()
    );
    assert!(!kept.contains(&nobodys), "keeps what nobody names");

    // An old House has the same history but hasn't asked for the files.
    // Interrupt its first scan. While it resumes, move an ordinary message
    // into the half already passed, and add a post after both halves end.
    let path = dir.path().join("a.sqlite3");
    let house = || {
        let mut config = CoreConfig::persistent(&path, builtin_features());
        config.house = true;
        Feed::with(config)
    };
    let seq = feed.seq;
    drop(feed);
    let mut feed = house();
    assert!(feed.store.scan_house().unwrap());
    drop(feed);
    let mut feed = house();
    feed.seq = seq;
    for _ in 0..rows / 200 {
        assert!(feed.store.scan_house().unwrap());
    }
    let moved = rows + 1;
    let chat = chats[usize::from(moved.is_multiple_of(5))];
    feed.edit(chat, OTHER, moved, 20000);
    // The rebuild may move items across the cursor. It folds each one,
    // so it need not start a new scan of all the other channels.
    assert!(saved::rebuild(&mut feed.store, chat).unwrap() > 0);
    while feed.store.scan_house().unwrap() {}
    assert!(saved::rebuild(&mut feed.store, chat).unwrap() > 0);
    assert!(
        !feed.store.scan_house().unwrap(),
        "a rebuild needs no rescan"
    );
    feed.post(chats[0], OTHER, 30000, 30000);
    feed.edit(chats[0], OTHER, 30000, 30001);
    assert!(
        !feed.store.scan_house().unwrap(),
        "live posts need no rescan"
    );
    named.insert(hash(30000));
    // Across page boundaries the less busy channel must keep getting
    // its turns. Only the last post has no complete copy on disk.
    use lalia_core::house::{Decision, Stored};
    let stored = (1..=all)
        .map(|n| (hash(n), Stored::Complete(n)))
        .chain([(hash(30000), Stored::Partial(42))]);
    feed.store
        .inventory_house(Default::default(), stored.collect(), true)
        .unwrap();
    feed.store.begin_house().unwrap();
    let mut after = None;
    let mut seen = [0; 2];
    let mut reserved = 0;
    loop {
        let page = feed.store.next_house(after, 1_000_000).unwrap();
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 200);
        for (chat, decision) in page {
            match decision {
                Decision::Reserved => reserved += 1,
                Decision::Kept
                | Decision::Bridge
                | Decision::Mount
                | Decision::Withdrawn
                | Decision::Conflict
                | Decision::Full => panic!("unexpected decision: {decision:?}"),
            }
            if seen[1] < all / 5 {
                assert_ne!(after, Some(chat));
            }
            seen[usize::from(chat == chats[1])] += 1;
            after = Some(chat);
        }
    }
    assert_eq!(seen, [all - all / 5 + 1, all / 5]);
    // The complete strays lack a receipt in the channel too.
    assert_eq!(reserved, all + 1);
    assert_eq!(
        feed.store.house_downloads().unwrap(),
        (1..=all)
            .map(|n| (chats[usize::from(n % 5 == 0)], hash(n), n))
            .chain([(chats[0], hash(30000), 30000)])
            .collect()
    );
    assert_eq!(feed.store.house_pins().unwrap(), named);
    let seq = feed.seq;
    drop(feed);
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut sources = db.prepare("SELECT hash,origin FROM house_sources").unwrap();
    let found = sources
        .query_map([], |row| {
            assert!(!row.get::<_, bool>(1)?);
            Ok(BlobHash::from_bytes(row.get(0)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(found.len(), named.len());
    assert_eq!(found.into_iter().collect::<BTreeSet<_>>(), named);

    // After cancellation the original partial and any new pieces stay.
    // A false size in a new post cannot lower their charge.
    drop(sources);
    drop(db);
    let mut feed = house();
    feed.seq = seq;
    feed.receive(
        chats[0],
        OTHER,
        30002,
        &ChatPayload::Withdraw {
            posted_time_ms: 30002,
            target: message(OTHER, 30000),
        },
    );
    feed.store
        .settle_house(vec![(hash(30000), Stored::Partial(57))])
        .unwrap();
    let mut lie = post(30003, 30000);
    let ChatPayload::Post {
        attachments: Some(files),
        ..
    } = &mut lie
    else {
        unreachable!()
    };
    files[0].size = 56;
    feed.receive(chats[0], OTHER, 30003, &lie);
    let limit = all * (all + 1) / 2 + 57;
    assert_eq!(
        feed.store.next_house(None, limit).unwrap(),
        [(chats[0], Decision::Conflict)]
    );
    assert_eq!(feed.store.house_progress().unwrap().conflicts.files, 1);
    feed.post(chats[0], OTHER, 30004, 30000);
    assert_eq!(
        feed.store.next_house(None, limit).unwrap(),
        [(chats[0], Decision::Full)]
    );
    feed.store.begin_house().unwrap();
    let page = feed.store.next_house(None, limit + 30000 - 57).unwrap();
    assert!(page.contains(&(chats[0], Decision::Reserved)));
    feed.post(chats[1], OTHER, 30005, 30005);
    assert_eq!(
        feed.store.next_house(None, limit).unwrap(),
        [(chats[1], Decision::Full)]
    );
    let before = feed.store.house_progress().unwrap();
    assert_eq!(before.full.files, 1);
    feed.receive(
        chats[1],
        OTHER,
        30006,
        &ChatPayload::Withdraw {
            posted_time_ms: 30006,
            target: message(OTHER, 30005),
        },
    );
    let after = feed.store.house_progress().unwrap();
    assert_eq!(after.full.files, 0);
    assert_eq!(after.withdrawn.files, before.withdrawn.files + 1);
}

/// An own message comes back, and its file is not here. The bytes then come
/// through a message of somebody else in another chat. That is as good as if
/// they had been here before it: this device sent them in its chat, and offers
/// them there again. In the chat of a stranger's message they prove nothing.
#[test]
fn an_own_file_that_comes_through_another_chat_is_offered_in_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let [chat, other] = [1, 2].map(seed_aud);
    for bytes_first in [false, true] {
        let mut feed = Feed::open(&dir.path().join(format!("{bytes_first}.sqlite3")));
        let bytes_come = |feed: &mut Feed| {
            feed.post(other, OTHER, 2, 11);
            let asked = feed
                .store
                .want_file(&key(other, OTHER, 2), None, None)
                .unwrap();
            assert_eq!(asked, Asked::Done);
            feed.store.file_arrived(other, hash(11), 11).unwrap();
        };
        if bytes_first {
            bytes_come(&mut feed);
            let theirs = key(chat, OTHER, 3);
            feed.post(chat, OTHER, 3, 11);
            assert_eq!(
                feed.store.want_file(&theirs, None, None).unwrap(),
                Asked::Done
            );
            assert!(feed.rows().contains(&(theirs, hash(11), Bytes::Local)));
        }
        feed.post(chat, OWN, 1, 11);
        if !bytes_first {
            let wanted = (key(chat, OWN, 1), hash(11), Bytes::Wanted);
            assert_eq!(feed.rows(), [wanted], "it is not here yet");
            bytes_come(&mut feed);
        }
        let rows: BTreeMap<_, _> = feed.rows().into_iter().map(|r| (r.0, r.2)).collect();
        let own = rows.get(&key(chat, OWN, 1));
        assert_eq!(own, Some(&Bytes::Here), "bytes first: {bytes_first}");
        assert_eq!(rows.get(&key(other, OTHER, 2)), Some(&Bytes::Here));
    }
}

#[test]
fn a_file_is_followed_when_its_message_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = Feed::open(&dir.path().join("a.sqlite3"));
    let chat = seed_aud(1);
    // An own message comes back: its file is wanted again without a click.
    feed.post(chat, OWN, 1, 11);
    let own = (key(chat, OWN, 1), hash(11), Bytes::Wanted);
    assert_eq!(
        feed.rows(),
        std::slice::from_ref(&own),
        "an own file that comes back"
    );
    // One of somebody else is wanted after a click.
    feed.post(chat, OTHER, 2, 12);
    assert_eq!(
        feed.rows(),
        std::slice::from_ref(&own),
        "nobody asked for it"
    );
    let theirs = key(chat, OTHER, 2);
    let asked = feed.store.want_file(&theirs, None, None).unwrap();
    assert_eq!(asked, Asked::Done);
    let mut rows = feed.rows();
    rows.retain(|row| *row != own);
    assert_eq!(rows, [(theirs.clone(), hash(12), Bytes::Wanted)]);
    // Another version of the message names another file.
    feed.post(chat, OTHER, 2, 13);
    let mut rows = feed.rows();
    rows.retain(|row| *row != own);
    assert_eq!(rows, [], "a file that no message names any more");

    // For House the use may go while the bytes are being synced. They
    // stay private until another message names them in that same chat.
    use lalia_core::house::{Decision, Stored};
    use lalia_proto::roster::{DeviceKind, DeviceRecord};
    const BRIDGE: u8 = 3;
    for interrupted in [false, true] {
        let path = dir.path().join(format!("house-{interrupted}.sqlite3"));
        let mut config = CoreConfig::persistent(&path, builtin_features());
        config.house = true;
        let mut feed = Feed {
            store: saved::open(config.clone()),
            seq: 0,
        };
        let other = key(seed_aud(2), OTHER, 2);
        let mut roster = TestRosterBuilder::new(saved::config().network, 250)
            .member(OWN, Role::Founder, true)
            .member(OTHER, Role::Member, true)
            .device(OWN, OWN, true)
            .device(OTHER, OTHER, true)
            .audience(chat, AudienceKind::Channel, &[OWN, OTHER])
            .audience(other.chat, AudienceKind::Channel, &[OWN, OTHER]);
        for channel in &mut roster.audiences {
            channel.bridged = Some(true);
        }
        roster.devices.push(DeviceRecord {
            device_id: seed_dev(BRIDGE),
            active: true,
            kind: DeviceKind::BridgeDevice {
                enc_key: test_common::seed_enc_pub(BRIDGE),
            },
        });
        saved::grant_with(
            &mut feed.store,
            roster.clone(),
            &[chat, other.chat],
            &[OWN, OTHER, BRIDGE],
        );
        feed.store
            .inventory_house(Default::default(), Vec::new(), true)
            .unwrap();
        feed.post(chat, OTHER, 1, 11);
        feed.post(other.chat, OTHER, 2, 11);
        while feed.store.scan_house().unwrap() {}
        let admit = |feed: &mut Feed, limit| {
            feed.store.begin_house().unwrap();
            feed.store.next_house(None, limit).unwrap()
        };
        assert_eq!(
            admit(&mut feed, 10),
            [(chat, Decision::Full), (other.chat, Decision::Full)]
        );
        let full = feed.store.house_progress().unwrap().full;
        assert_eq!((full.files, full.bytes), (2, 22));
        assert!(feed.rows().is_empty());
        assert_eq!(
            admit(&mut feed, 11),
            [(chat, Decision::Reserved), (other.chat, Decision::Reserved)]
        );
        assert_eq!(feed.store.house_pins().unwrap(), [hash(11)].into());
        feed.store.set_file_reached(chat, hash(11), 11).unwrap();
        feed.receive(
            chat,
            OTHER,
            3,
            &ChatPayload::Withdraw {
                posted_time_ms: 3,
                target: message(OTHER, 1),
            },
        );
        assert!(feed.store.file(&key(chat, OTHER, 1)).unwrap().is_none());
        if interrupted {
            let seq = feed.seq;
            drop(feed);
            feed = Feed {
                seq,
                ..Feed::with(config)
            };
            feed.store
                .inventory_house(
                    Default::default(),
                    vec![(hash(11), Stored::Complete(11))],
                    true,
                )
                .unwrap();
        } else {
            feed.store.file_arrived(chat, hash(11), 11).unwrap();
        }
        assert_eq!(feed.rows(), [(other.clone(), hash(11), Bytes::Local)]);
        assert_eq!(
            feed.store.house_downloads().unwrap(),
            [(other.chat, hash(11), 11)].into()
        );
        let local = feed.store.house_progress().unwrap();
        assert_eq!((local.bytes, local.waiting, local.remaining), (11, 1, 11));
        feed.store.file_arrived(other.chat, hash(11), 11).unwrap();
        assert_eq!(feed.rows(), [(other.clone(), hash(11), Bytes::Here)]);
        assert!(feed.store.house_downloads().unwrap().is_empty());
        feed.receive(
            other.chat,
            OTHER,
            4,
            &ChatPayload::Withdraw {
                posted_time_ms: 4,
                target: message(OTHER, 2),
            },
        );
        assert!(feed.rows().is_empty());
        let pins = feed.store.house_pins().unwrap();
        let collected = feed.store.collect_files(None, 0, &pins).unwrap();
        assert_eq!(collected.keep, [hash(11)].into());
        // Only lists name these bytes now. The withdrawn attachment still
        // counts against the House limit, unlike an ordinary list.
        let share = [1; 48];
        let mut stored = Vec::new();
        for n in [11, 12] {
            feed.store.offer_list(chat, &share, hash(n), n).unwrap();
            stored.push((hash(n), Stored::Complete(n)));
        }
        let inventory = feed
            .store
            .inventory_house(Default::default(), stored, true)
            .unwrap();
        assert_eq!(inventory.complete.bytes, 11);
        assert_eq!(inventory.lists.bytes, 12);
        for n in [11, 12] {
            feed.store.withdraw_list(chat, &share, hash(n)).unwrap();
        }
        assert_eq!(feed.store.house_pins().unwrap(), pins);
        feed.post(chat, OTHER, 5, 11);
        let repost = key(chat, OTHER, 5);
        assert_eq!(admit(&mut feed, 0), [(chat, Decision::Kept)]);
        assert_eq!(feed.rows(), [(repost, hash(11), Bytes::Here)]);
        feed.post(chat, OTHER, 6, 1);
        assert_eq!(admit(&mut feed, 0), [(chat, Decision::Full)]);
        assert_eq!(admit(&mut feed, 11), [(chat, Decision::Full)]);
        assert_eq!(admit(&mut feed, 12), [(chat, Decision::Reserved)]);
        assert_eq!(
            feed.store.house_downloads().unwrap(),
            [(chat, hash(1), 1)].into()
        );
        feed.post(chat, OTHER, 7, 8);
        feed.post(chat, OTHER, 8, 4);
        feed.post(other.chat, OTHER, 9, 2);
        let order = admit(&mut feed, 18);
        assert_eq!(order.len(), 3);
        assert_ne!(order[0].0, order[1].0);
        assert_eq!(
            feed.store.house_downloads().unwrap(),
            [
                (chat, hash(1), 1),
                (other.chat, hash(2), 2),
                (chat, hash(4), 4)
            ]
            .into()
        );
        assert_eq!(admit(&mut feed, 26), [(chat, Decision::Reserved)]);
        assert!(feed.store.next_house(None, 26).unwrap().is_empty());
        // Give up only an incomplete reservation. The other download
        // finished just as its message was withdrawn, before file_arrived.
        for (event, target, reached) in [(10, 7, 3), (11, 8, 4)] {
            let file = if target == 7 { 8 } else { 4 };
            feed.store
                .set_file_reached(chat, hash(file), reached)
                .unwrap();
            feed.receive(
                chat,
                OTHER,
                event,
                &ChatPayload::Withdraw {
                    posted_time_ms: i64::try_from(event).unwrap(),
                    target: message(OTHER, target),
                },
            );
        }
        assert_eq!(feed.store.abandoned_house().unwrap(), [hash(4), hash(8)]);
        feed.store
            .settle_house(vec![
                (hash(4), Stored::Complete(4)),
                (hash(8), Stored::Partial(3)),
            ])
            .unwrap();
        assert_eq!(
            feed.store.house_pins().unwrap(),
            [hash(1), hash(2), hash(4), hash(11)].into()
        );
        assert_eq!(feed.store.house_progress().unwrap().bytes, 15);
        feed.store
            .inventory_house(Default::default(), vec![(hash(4), Stored::Missing)], true)
            .unwrap();
        let lost = feed.store.house_progress().unwrap();
        assert_eq!((lost.bytes, lost.waiting, lost.remaining), (11, 2, 3));
        assert_eq!((lost.damaged.files, lost.damaged.bytes), (1, 4));
        assert!(feed.store.abandoned_house().unwrap().is_empty());
        feed.post(chat, OTHER, 12, 4);
        let repaired = key(chat, OTHER, 12);
        assert_eq!(admit(&mut feed, 18), [(chat, Decision::Reserved)]);
        assert_eq!(
            feed.store.file(&repaired).unwrap().unwrap().bytes,
            Bytes::Wanted
        );
        feed.store.file_arrived(chat, hash(4), 4).unwrap();
        assert_eq!(
            feed.store.file(&repaired).unwrap().unwrap().bytes,
            Bytes::Here
        );

        // Bridge and mount offers cover only their own channel.
        feed.post(chat, BRIDGE, 13, 9);
        feed.post(other.chat, OTHER, 14, 9);
        feed.post(chat, OTHER, 15, 7);
        feed.post(chat, OTHER, 20, 9);
        feed.post(other.chat, OTHER, 21, 7);
        let mount = lalia_core::SharedFile {
            path: "film".into(),
            size: 7,
            time: 0,
            hash: Some(hash(7)),
        };
        feed.store
            .await_share(chat, "/media", None, &[mount], 0)
            .unwrap();
        let mut skipped = admit(&mut feed, 100);
        assert_eq!(skipped.len(), 5);
        assert_eq!(
            skipped
                .iter()
                .filter(|(_, d)| *d == Decision::Bridge)
                .count(),
            2
        );
        assert!(skipped.contains(&(chat, Decision::Mount)));
        assert_eq!(
            skipped
                .iter()
                .filter(|d| **d == (other.chat, Decision::Reserved))
                .count(),
            2
        );
        let counts = feed.store.house_progress().unwrap();
        assert_eq!((counts.bridge.files, counts.bridge.bytes), (1, 9));
        assert_eq!((counts.mounts.files, counts.mounts.bytes), (1, 7));
        assert_eq!(counts.full.files, 0);
        for n in [7, 9] {
            assert!(
                feed.store
                    .house_downloads()
                    .unwrap()
                    .contains(&(other.chat, hash(n), n))
            );
            feed.store.file_arrived(other.chat, hash(n), n).unwrap();
        }
        feed.receive(
            chat,
            BRIDGE,
            22,
            &ChatPayload::Withdraw {
                posted_time_ms: 22,
                target: message(BRIDGE, 13),
            },
        );
        assert_eq!(
            feed.store.next_house(None, 33).unwrap(),
            [(chat, Decision::Reserved)]
        );
        assert!(
            feed.store
                .house_downloads()
                .unwrap()
                .contains(&(chat, hash(9), 9))
        );
        feed.store.file_arrived(chat, hash(9), 9).unwrap();
        // A fresh look drops the mount alias without a process restart.
        assert!(feed.store.save_look(b"", &[], &[], 1).unwrap());
        skipped = feed.store.next_house(None, 100).unwrap();
        assert_eq!(skipped, [(chat, Decision::Reserved)]);
        feed.store.drop_awaited_share().unwrap();
        assert!(
            feed.store
                .house_downloads()
                .unwrap()
                .contains(&(chat, hash(7), 7))
        );
        feed.store.file_arrived(chat, hash(7), 7).unwrap();
        assert_eq!(feed.store.house_progress().unwrap().bytes, 31);
        feed.post(chat, OTHER, 23, 6);
        assert_eq!(admit(&mut feed, 100), [(chat, Decision::Reserved)]);
        feed.post(chat, BRIDGE, 24, 6);
        assert!(
            !feed
                .store
                .house_downloads()
                .unwrap()
                .contains(&(chat, hash(6), 6))
        );
        assert_eq!(feed.store.abandoned_house().unwrap(), [hash(6)]);
        feed.store
            .settle_house(vec![(hash(6), Stored::Missing)])
            .unwrap();
        assert!(!feed.store.house_pins().unwrap().contains(&hash(6)));
        assert_eq!(
            admit(&mut feed, 100),
            [(chat, Decision::Bridge), (chat, Decision::Bridge)]
        );
        let counts = feed.store.house_progress().unwrap();
        assert_eq!((counts.bridge.files, counts.bridge.bytes), (1, 6));
        assert_eq!(counts.mounts.files, 0);

        // A barred row cannot reserve space. A second use appearing
        // during the sync saves the reservation. Later restore access.
        let mut fewer = roster.clone().version(2);
        fewer.audiences.retain(|a| a.audience_id == other.chat);
        saved::grant_with(&mut feed.store, fewer, &[other.chat], &[OWN, OTHER, BRIDGE]);
        assert_eq!(feed.store.abandoned_house().unwrap(), [hash(1)]);
        feed.post(other.chat, OTHER, 17, 1);
        assert_eq!(admit(&mut feed, 100), [(other.chat, Decision::Reserved)]);
        feed.store
            .settle_house(vec![(hash(1), Stored::Missing)])
            .unwrap();
        assert!(
            feed.store
                .house_downloads()
                .unwrap()
                .contains(&(other.chat, hash(1), 1))
        );
        feed.receive(
            other.chat,
            OTHER,
            18,
            &ChatPayload::Withdraw {
                posted_time_ms: 18,
                target: message(OTHER, 17),
            },
        );
        assert_eq!(feed.store.abandoned_house().unwrap(), [hash(1)]);
        feed.store
            .settle_house(vec![(hash(1), Stored::Missing)])
            .unwrap();
        assert!(!feed.store.house_pins().unwrap().contains(&hash(1)));
        assert!(feed.store.house_pins().unwrap().contains(&hash(11)));
        saved::grant_with(
            &mut feed.store,
            roster.version(3),
            &[chat, other.chat],
            &[OWN, OTHER, BRIDGE],
        );
        assert!(feed.store.house_downloads().unwrap().is_empty());
        while feed.store.scan_house().unwrap() {}
        assert!(admit(&mut feed, 100).contains(&(chat, Decision::Reserved)));
        assert!(
            feed.store
                .house_downloads()
                .unwrap()
                .contains(&(chat, hash(1), 1))
        );
    }
}

/// Nothing but its files changes for the message, so it still has no row.
#[test]
fn an_update_that_reads_another_file_follows_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sqlite3");
    let mut feed = Feed::open(&path);
    let chat = seed_aud(1);
    feed.post(chat, OWN, 1, 11);
    let row = |n, bytes| (key(chat, OWN, 1), hash(n), bytes);
    assert_eq!(feed.rows(), [row(11, Bytes::Wanted)]);
    feed.post(chat, OWN, 2, 13);
    let second = key(chat, OWN, 2);
    let file = feed.store.file(&second).unwrap().unwrap();
    assert_eq!(file.bytes, Bytes::Wanted);
    let now = lalia_test_fixtures::EntryChange {
        payload: Some(encode(&post(1, 12)).unwrap()),
        ..Default::default()
    };
    drop(feed);
    lalia_test_fixtures::old_view(&path, chat, &[(now, 1)]).unwrap();
    let mut feed = Feed::open(&path);
    // The file is here, but no row says so.
    assert!(feed.store.set_stored_files(&[(hash(12), 12)]).unwrap());
    // The walk has not reached the second post. Its later withdrawal
    // must survive both in the chat and in the list of wanted files.
    feed.receive(
        chat,
        OWN,
        3,
        &ChatPayload::Withdraw {
            posted_time_ms: 3,
            target: message(OWN, 2),
        },
    );
    assert!(feed.store.file(&second).unwrap().is_none());
    while !feed.turns(1) {}
    assert_eq!(feed.rows(), [row(12, Bytes::Here)]);
    let page = feed.store.window::<ChatFeature>(chat, None, 2).unwrap();
    assert!(page.rows.iter().any(|row| matches!(
        row,
        WindowRow::Item { item_key, view, .. }
            if *item_key == second.item && view.status == ItemStatus::Deleted
    )));
}

#[test]
fn a_stopped_download_does_not_start_again_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sqlite3");
    let mut feed = Feed::open(&path);
    let chat = seed_aud(1);
    for n in 1..=3 {
        feed.post(chat, OWN, n, 10 + n);
        feed.store.cancel_file(&key(chat, OWN, n)).unwrap();
    }
    assert_eq!(feed.rows(), [], "stopped");
    feed.post(chat, OTHER, 9, 19);
    assert_eq!(feed.rows(), [], "after another message");
    feed.edit(chat, OWN, 1, 21);
    assert_eq!(feed.rows(), [], "after the first edit");
    feed.post(chat, OWN, 2, 12);
    assert_eq!(feed.rows(), [], "after another version");
    feed = feed.again(&path);
    assert_eq!(feed.rows(), [], "after a restart");
    assert!(saved::rebuild(&mut feed.store, chat).unwrap() > 0);
    assert_eq!(feed.rows(), [], "after the chat was prepared again");
    drop(feed);
    // Also if nothing is left of the view.
    lalia_test_fixtures::apply_disk_corruption(
        &path,
        lalia_test_fixtures::DiskCorruption::WipeViews {
            audience_id: Some(chat),
        },
    )
    .unwrap();
    let mut feed = Feed::open(&path);
    assert!(saved::rebuild(&mut feed.store, chat).unwrap() > 0);
    assert_eq!(feed.rows(), [], "after the view was lost");
}

/// The table came back from an older copy, and the app of that time cannot read
/// messages. Whether the update first looks into its file store or first reads
/// the chat again, the file is here, and nobody has to give it.
#[test]
fn a_file_stays_until_an_update_understands_its_message() {
    for store_first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sqlite3");
        let chat = seed_aud(1);
        let mut old = CoreConfig::persistent(&path, builtin_features());
        old.features.retain(|f| f.label != FeatureLabel::Chat);
        let mut feed = Feed::with(old);
        assert!(!feed.store.holds_unshown(chat).unwrap(), "an empty chat");
        feed.post(chat, OWN, 1, 11);
        feed.look();
        assert_eq!(feed.rows(), [], "nobody can read it");
        assert!(feed.store.holds_unshown(chat).unwrap(), "it may name files");
        // So not everything has caught up.
        let strays = feed.store.strays().unwrap();
        let kept = feed.store.collect_files(Some(0), 1, &strays).unwrap();
        assert!(kept.keep.contains(&hash(11)) && kept.given_up.is_empty());
        drop(feed);
        let mut config = CoreConfig::persistent(&path, builtin_features());
        config.view_version += 1;
        let mut feed = Feed::with(config);
        if store_first {
            feed.look();
        }
        while !feed.turns(1) {}
        if !store_first {
            feed.look();
        }
        let row = (key(chat, OWN, 1), hash(11), Bytes::Here);
        assert_eq!(feed.rows(), [row], "store first: {store_first}");
        assert!(!feed.store.holds_unshown(chat).unwrap(), "all is shown");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    No,
    /// The same version goes on with the run.
    Restart,
    /// The next version begins a run of its own.
    Update,
}

/// The table was lost, and an app that cannot read messages got them back. The
/// next version can, and its rebuild is the first to see their files.
#[test]
fn an_own_file_is_wanted_when_an_update_understands_its_message() {
    for cut in [Cut::No, Cut::Restart, Cut::Update] {
        let cut_off = (0..).take_while(|&turns| !update(cut, turns)).count();
        assert!(cut_off > 3, "{cut:?}: a run of only {cut_off} turns");
    }
}

/// True if the run ended before it was cut off.
fn update(cut: Cut, turns: usize) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sqlite3");
    let chat = seed_aud(1);
    let mut old = CoreConfig::persistent(&path, builtin_features());
    old.features.retain(|f| f.label != FeatureLabel::Chat);
    let mut feed = Feed::with(old);
    for n in 1..LIVE {
        feed.post(chat, OWN, n, 10 + n);
    }
    feed.edit(chat, OWN, 2, 22);
    feed.post(chat, OTHER, 9, 19);
    assert_eq!(feed.rows(), [], "nobody can read them");
    let seq = feed.seq;
    drop(feed);
    let open = |update: bool, seq: u64| {
        let mut config = CoreConfig::persistent(&path, builtin_features());
        config.chunk_size = 2;
        config.view_version += u32::from(update);
        Feed {
            seq,
            ..Feed::with(config)
        }
    };
    let mut feed = open(false, seq);
    let ended = feed.turns(turns);
    // The person stops what there is by now, also one that has just come.
    feed.post(chat, OWN, LIVE, 10 + LIVE);
    let stopped = feed.wanted(chat);
    assert!(stopped.contains(&LIVE), "a file that comes back");
    for &n in &stopped {
        feed.store.cancel_file(&key(chat, OWN, n)).unwrap();
    }
    if cut != Cut::No {
        let seq = feed.seq;
        drop(feed);
        feed = open(cut == Cut::Update, seq);
    }
    while !feed.turns(1) {}
    let mut expected: BTreeSet<_> = (1..=LIVE).collect();
    expected.retain(|n| !stopped.contains(n));
    assert_eq!(feed.wanted(chat), expected, "{cut:?} after {turns} turns");
    // Another run over the same messages finds nothing new.
    for &n in &expected {
        feed.store.cancel_file(&key(chat, OWN, n)).unwrap();
    }
    assert!(saved::rebuild(&mut feed.store, chat).unwrap() > 0);
    assert_eq!(feed.wanted(chat), [].into(), "{cut:?}: started again");
    ended
}

/// A person goes back to an app that cannot read messages, and then forward
/// again. That is not the first time that somebody sees their files.
#[test]
fn a_stopped_download_stays_stopped_in_an_older_app_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sqlite3");
    let chat = seed_aud(1);
    let mut feed = Feed::open(&path);
    feed.post(chat, OWN, 1, 11);
    feed.post(chat, OWN, 2, 12);
    feed.edit(chat, OWN, 2, 12);
    assert_eq!(feed.wanted(chat), [1, 2].into());
    for n in [1, 2] {
        feed.store.cancel_file(&key(chat, OWN, n)).unwrap();
    }
    let seq = feed.seq;
    drop(feed);
    let mut old = CoreConfig::persistent(&path, builtin_features());
    old.features.retain(|f| f.label != FeatureLabel::Chat);
    let mut feed = Feed {
        seq,
        ..Feed::with(old)
    };
    while !feed.turns(1) {}
    feed.post(chat, OWN, 3, 13);
    assert_eq!(feed.rows(), [], "nobody can read them");
    let mut feed = feed.again(&path);
    while !feed.turns(1) {}
    assert_eq!(feed.wanted(chat), [3].into(), "only what is new");
}

/// An own message that comes back without its bytes still proves that this
/// device sent the file in that chat. If the bytes then arrive through another
/// chat, or if a previous deletion finishes meanwhile, the file is `Here` and
/// stays own, while a file of somebody else from another chat stays `Local`.
#[test]
fn own_file_that_comes_back_is_here_when_bytes_arrive_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let mut feed = Feed::open(&dir.path().join("a.sqlite3"));
    let (chat1, chat2) = (seed_aud(1), seed_aud(2));

    // Own message in chat1 comes back without bytes, then bytes arrive via chat2.
    feed.post(chat1, OWN, 1, 11);
    // Partial progress in chat1 must not erase the own-chat proof.
    feed.store.set_file_reached(chat1, hash(11), 5).unwrap();
    feed.post(chat2, OWN, 2, 11);
    feed.store.file_arrived(chat2, hash(11), 11).unwrap();
    assert_eq!(
        feed.store.file(&key(chat1, OWN, 1)).unwrap().unwrap().bytes,
        Bytes::Here,
        "own file in chat1 became Local after arriving in chat2"
    );
    assert_eq!(
        feed.store.file(&key(chat2, OWN, 2)).unwrap().unwrap().bytes,
        Bytes::Here
    );

    // Negative check: a file of somebody else in chat1 stays Local even after partial progress.
    feed.post(chat1, OTHER, 3, 12);
    assert_eq!(
        feed.store
            .want_file(&key(chat1, OTHER, 3), None, None)
            .unwrap(),
        Asked::Done
    );
    feed.store.set_file_reached(chat1, hash(12), 5).unwrap();
    feed.store.file_arrived(chat2, hash(12), 12).unwrap();
    assert_eq!(
        feed.store
            .file(&key(chat1, OTHER, 3))
            .unwrap()
            .unwrap()
            .bytes,
        Bytes::Local,
        "non-own file must stay Local when bytes came through another chat"
    );

    // If a file was given up and an own message arrives before files_deleted runs,
    // files_deleted must not erase its own-file or chat proof.
    feed.store.file_arrived(chat2, hash(13), 13).unwrap();
    let given_up = feed
        .store
        .collect_files(None, 0, &BTreeSet::new())
        .unwrap()
        .given_up;
    assert!(given_up.contains(&hash(13)));
    feed.post(chat1, OWN, 4, 13);
    feed.store.files_deleted(&given_up).unwrap();
    feed.store.file_arrived(chat2, hash(13), 13).unwrap();
    assert_eq!(
        feed.store.file(&key(chat1, OWN, 4)).unwrap().unwrap().bytes,
        Bytes::Here,
        "files_deleted erased own-chat proof for a returning own message"
    );
    let collected = feed
        .store
        .collect_files(Some(0), 0, &BTreeSet::new())
        .unwrap();
    assert!(
        collected.keep.contains(&hash(13)),
        "files_deleted erased own-file protection"
    );
}
