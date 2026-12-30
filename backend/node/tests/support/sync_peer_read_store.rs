//! A read mark on one store, with what no app writes: two posts of a writer
//! with one count, counts out of range, posts without one. The model numbers
//! what it delivers itself and takes nothing from the window.
use super::features::personal::{self, Marks, Setting, Value};
use super::store;
use super::*;
use hegel::TestCase;
use lalia_contract::{AcceptedInput, FeatureDef, WindowCursor};
use lalia_core::sync::{Action, Incoming, Plaintext};
use lalia_core::{CoreStore, RebuildWorker, TxPlan};
use lalia_node::{PersonalFeature, UnreadCount, builtin_features};
use lalia_proto::chat::derive_personal_replica_id;
use lalia_proto::chat::{AuthorId, ChatPayload, Count};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::encode;

struct Post {
    id: MessageRef,
    place: i64,
    count: Option<i64>,
}

impl Post {
    fn payload(&self) -> Vec<u8> {
        let post = ChatPayload::Post {
            label: Default::default(),
            posted_time_ms: self.place,
            text: "post".into(),
            reply_to: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            origin: None,
            sent_ms: None,
            count: self.count.map(|now| Count { now, prev: 0 }),
            poll: None,
        };
        encode(&post).unwrap()
    }
    fn order(&self) -> (i64, Vec<u8>) {
        (self.place, personal::key((FeatureLabel::Chat, self.id)))
    }
    fn place(&self) -> WindowCursor {
        let (place, key) = self.order();
        let tie = [&key[..4], &key[32..]].concat();
        WindowCursor {
            place,
            damage: false,
            tie,
        }
    }
}

struct Reader {
    store: CoreStore,
    /// What came, in this order, and whether it was deleted.
    held: Vec<(usize, bool)>,
    marks: Marks,
    written: u64,
}

impl Reader {
    fn open(core: CoreConfig, [chat, home]: [AudienceId; 2]) -> Self {
        let mut store = store::open(core);
        store::grant(&mut store, 1, &[chat, home]);
        let personal = TxPlan {
            personal: Some(home),
            ..TxPlan::default()
        };
        store.commit_tx_plan(&personal).unwrap();
        Self {
            store,
            held: vec![],
            marks: Marks::new(),
            written: 0,
        }
    }
    fn mark(&mut self, home: AudienceId, chat: AudienceId, (device, count): personal::Seen) {
        self.written += 1;
        let setting = Setting {
            chat,
            value: Value::Read(device, count),
            stamp: i64::try_from(self.written).unwrap(),
        };
        let id = MessageRef {
            device: seed_dev(1),
            event_id: seed_event(1_000 + self.written),
        };
        self.deliver(home, PersonalFeature::LABEL, id, setting.bytes());
        self.marks.insert((chat, device), count);
    }
    fn unread(&self, chat: AudienceId) -> UnreadCount {
        let worker = RebuildWorker::from_store(&self.store).unwrap();
        worker.chat_state(&self.store, chat).unwrap().1
    }
    fn deliver(&mut self, chat: AudienceId, label: FeatureLabel, id: MessageRef, payload: Vec<u8>) {
        let entry = store::stage(chat, id.device, id.event_id, label, &payload, 1).unwrap();
        let input = AcceptedInput {
            chat,
            device: id.device,
            event_id: id.event_id,
            author: AuthorId::Device(id.device),
            signed_time_ms: None,
            payload,
        };
        store::receive(&mut self.store, input, entry);
    }
}

#[test]
fn a_missing_key_does_not_restart_a_settled_readers_wait() {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("reader.sqlite"), builtin_features());
    let network = store::config().network;
    let home = derive_personal_replica_id(network, seed_member(1));
    let chat = seed_aud(1);
    let roster = TestRosterBuilder::new(network, 250)
        .member(1, Role::Founder, true)
        .device(2, 1, true)
        .approved_device(1, 1, 2, true)
        .audience(home, AudienceKind::Personal, &[1])
        .audience(chat, AudienceKind::Channel, &[1]);
    let mut db = store::open(core.clone());
    store::grant_with(&mut db, roster, &[chat, home], &[1]);
    let session = Session {
        peer: seed_dev(2),
        audience: home,
        start: [7; 16],
        counter: 1,
    };
    assert!(db.sync().unwrap().waiting_for_marks().unwrap());
    db.commit_tx_plan(&TxPlan {
        personal: Some(home),
        sync: Some(Action::Complete {
            session,
            clean_through: Some(0),
            full_cut: Some(0),
        }),
        ..Default::default()
    })
    .unwrap();
    assert!(!db.sync().unwrap().waiting_for_marks().unwrap());
    // A later mark reaches us without its key. The sender is now offline.
    let mark = Setting {
        chat,
        value: Value::Read(seed_dev(3), 1),
        stamp: 1,
    };
    let entry = store::stage(
        home,
        session.peer,
        seed_event(1),
        PersonalFeature::LABEL,
        &mark.bytes(),
        1,
    )
    .unwrap();
    let hash = entry_envelope_hash(&entry.envelope);
    db.commit_tx_plan(&TxPlan {
        sync: Some(Action::Record {
            audience: home,
            records: vec![Incoming {
                envelope: entry.envelope,
                plaintext: Some(Plaintext::KeyMissing),
            }],
            origin: Some(session),
        }),
        ..Default::default()
    })
    .unwrap();
    let check = |db: &CoreStore| {
        let read = db.sync().unwrap();
        assert_eq!(
            read.record(home, hash).unwrap().unwrap().status,
            Status::Key
        );
        assert!(!read.waiting_for_marks().unwrap());
        let worker = RebuildWorker::from_store(db).unwrap();
        assert_eq!(
            worker.chat_state(db, chat).unwrap().1,
            UnreadCount::Known(0)
        );
    };
    check(&db);
    drop(db);
    check(&store::open(core));
}

#[hegel::test(test_cases = 200)]
fn a_read_hides_what_was_seen_and_nothing_else(tc: TestCase) {
    let [chat, home] = [1, 2].map(seed_aud);
    let small = |max: usize| gs::integers::<usize>().max_value(max);
    let count = |max: i64| gs::integers::<i64>().min_value(1).max_value(max);
    let posts: Vec<_> = (0..tc.draw(small(8)) + 1)
        .map(|n| Post {
            id: MessageRef {
                device: seed_dev([1, 2][tc.draw(small(1))]),
                event_id: seed_event(u64::try_from(n + 1).unwrap()),
            },
            place: tc.draw(count(6)),
            count: match tc.draw(small(9)) {
                0 => None,
                1 => Some([0, -1, i64::MAX][tc.draw(small(2))]),
                _ => Some(tc.draw(count(12))),
            },
        })
        .collect();
    let limit = u32::try_from(tc.draw(small(6)) + 1).unwrap();
    let core = CoreConfig {
        unread_limit: limit,
        features: builtin_features(),
        ..CoreConfig::default()
    };
    let mut r = Reader::open(core, [chat, home]);
    // The page on the screen, and how much had come by then.
    let mut frame = None;
    let can = |post: &Post| post.count.is_some_and(|n| (1..i64::MAX).contains(&n));
    for step in 0..tc.draw(small(30)) + 5 {
        match tc.draw(small(9)) {
            0..=3 => {
                let n = tc.draw(small(posts.len() - 1));
                if r.held.iter().all(|&(held, _)| held != n) {
                    r.deliver(chat, FeatureLabel::Chat, posts[n].id, posts[n].payload());
                    r.held.push((n, false));
                }
            }
            4 | 5 => {
                let page = r.store.window::<ChatFeature>(chat, None, 100).unwrap();
                frame = Some((page.arrival, r.held.len()));
            }
            6 | 7 => {
                let Some((arrival, came)) = frame.filter(|&(_, came)| came > 0) else {
                    continue;
                };
                let end = &posts[r.held[tc.draw(small(came - 1))].0];
                let items: Vec<_> = (r.held.iter().enumerate())
                    .filter(|&(_, &(n, deleted))| !deleted && can(&posts[n]))
                    .map(|(nr, &(n, _))| {
                        let viewed = nr < came && posts[n].order() <= end.order();
                        (posts[n].id.device, posts[n].count.unwrap(), viewed)
                    })
                    .collect();
                let risen = r.store.seen(chat, &end.place(), arrival).unwrap();
                personal::check_read(&r.marks, chat, &items, &risen);
                assert_eq!(risen, personal::rise(&r.marks, chat, items.iter().copied()));
                for seen in risen {
                    r.mark(home, chat, seen);
                }
            }
            8 if !r.held.is_empty() => {
                let at = tc.draw(small(r.held.len() - 1));
                if !std::mem::replace(&mut r.held[at].1, true) {
                    let target = posts[r.held[at].0].id;
                    let gone = ChatPayload::Withdraw {
                        posted_time_ms: 9,
                        target,
                    };
                    let id = MessageRef {
                        event_id: seed_event(100 + u64::try_from(step).unwrap()),
                        ..target
                    };
                    r.deliver(chat, FeatureLabel::Chat, id, encode(&gone).unwrap());
                }
            }
            _ => drop(store::rebuild(&mut r.store, [chat, home][tc.draw(small(1))]).unwrap()),
        }
        let unread = (r.held.iter())
            .filter(|&&(n, deleted)| !deleted && can(&posts[n]))
            .filter(|&&(n, _)| {
                let seen = r.marks.get(&(chat, posts[n].id.device)).copied();
                posts[n].count.unwrap() > seen.unwrap_or_default()
            })
            .count();
        let shown = r.unread(chat);
        let expected = u64::try_from(unread).unwrap().min(u64::from(limit));
        assert_eq!(shown, UnreadCount::Known(expected), "of {unread}");
    }
}

/// One device of a member reads, another one gets the marks. They have the
/// posts in different orders, and the second one can perhaps read them only
/// after an update. What nobody saw is unread there, with one exception: a
/// mark still covers a post that the first device did not have, below a seen
/// one of the same writer. The holes of draft 5 will end that.
#[hegel::test(test_cases = 200)]
fn a_mark_hides_nothing_unseen_on_another_device(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let audiences @ [chat, home] = [1, 2].map(seed_aud);
    let small = |max: usize| gs::integers::<usize>().max_value(max);
    let posts: Vec<_> = (1..tc.draw(small(6)) + 3)
        .map(|n| Post {
            id: MessageRef {
                device: seed_dev([1, 2][tc.draw(small(1))]),
                event_id: seed_event(u64::try_from(n).unwrap()),
            },
            place: i64::try_from(n).unwrap(),
            count: Some(i64::try_from(n).unwrap()),
        })
        .collect();
    let order = || {
        let mut order: Vec<_> = (0..posts.len()).map(|n| (tc.draw(small(99)), n)).collect();
        order.sort_unstable();
        order.into_iter().map(|(_, n)| n).collect::<Vec<_>>()
    };
    let mut core = CoreConfig::persistent(dir.path().join("first.sqlite"), builtin_features());
    let mut first = Reader::open(core.clone(), audiences);
    core.path = Some(dir.path().join("second.sqlite"));
    let update = tc.draw(gs::booleans());
    if update {
        core.features.retain(|f| f.label != ChatFeature::LABEL);
    }
    let mut second = Reader::open(core.clone(), audiences);

    let mut came = order();
    came.truncate(tc.draw(small(posts.len() - 1)) + 1);
    for &n in &came {
        first.deliver(chat, ChatFeature::LABEL, posts[n].id, posts[n].payload());
    }
    let end = came[tc.draw(small(came.len() - 1))];
    let page = first.store.window::<ChatFeature>(chat, None, 100).unwrap();
    let risen = first
        .store
        .seen(chat, &posts[end].place(), page.arrival)
        .unwrap();

    let late = tc.draw(small(posts.len()));
    for (at, n) in order().into_iter().enumerate() {
        if at == late {
            risen.iter().for_each(|&seen| second.mark(home, chat, seen));
        }
        second.deliver(chat, ChatFeature::LABEL, posts[n].id, posts[n].payload());
    }
    if late == posts.len() {
        risen.iter().for_each(|&seen| second.mark(home, chat, seen));
    }
    if update {
        drop(second.store);
        core.features = builtin_features();
        core.view_version += 1;
        second.store = store::open(core);
        for a in [home, chat] {
            store::rebuild(&mut second.store, a).unwrap();
        }
    }
    let seen = |n: usize| came.contains(&n) && n <= end;
    let same = |n: usize, m: usize| posts[n].id.device == posts[m].id.device;
    let unread = (0..posts.len()).filter(|&n| {
        let gap = !came.contains(&n) && (n + 1..posts.len()).any(|m| same(n, m) && seen(m));
        !seen(n) && !gap
    });
    let least = u64::try_from(unread.count()).unwrap();
    let UnreadCount::Known(shown) = second.unread(chat) else {
        panic!("the second device is not ready");
    };
    assert!(
        shown >= least,
        "{shown} unread, {least} were seen by nobody"
    );
}
