//! N: one authenticated Link must carry every shared channel at once.
#[path = "support/chat_command.rs"]
mod chat_command;
#[path = "support/sync_evidence.rs"]
pub mod evidence;
#[path = "support/sync_harness.rs"]
pub mod harness;
#[path = "support/saved_profile.rs"]
pub mod profile;
#[path = "support/worker.rs"]
pub mod worker;

use harness::link::{self, Link};
use lalia_core::StoreFault;
use lalia_core::sync::Status;
use lalia_node::sync::Node;
use lalia_node::{
    ChatFeature, ChatStatus, CommandOutcome, CommandRequest, ItemRowView, ItemStatus,
    SignedEnvelope, WindowRow,
};
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::link::{Handle, Keeper, State as Contact};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync::pair::{Demand, Reason, Stage, State};
use lalia_proto::sync::{Session, Set};
use lalia_proto::trust::SyncScope;
use profile::common::{TestRosterBuilder, seed_aud, seed_event};
use std::collections::{BTreeMap, BTreeSet};

const CHANNELS: usize = 101;

async fn on_progress(node: &Node, ready: impl Fn() -> bool) {
    let mut progress = node.watch_progress().unwrap();
    while !ready() {
        assert!(node.stalled_work().is_empty());
        progress.changed().await.unwrap();
    }
}

fn handle(keeper: &Keeper, peer: DeviceId) -> Handle {
    let contact = keeper.snapshot(peer, 0).unwrap();
    assert_eq!(contact.state, Contact::Linked);
    assert!(contact.closing.is_empty() && contact.last_failure.is_none());
    assert_eq!(contact.links.len(), 1);
    let h = contact.generation.unwrap();
    assert!(keeper.agreed(h));
    h
}

struct Sessions {
    low: Handle,
    high: Handle,
    // Receiver's session identity, also saved on the incoming record.
    expected: BTreeMap<AudienceId, Session>,
}

impl Sessions {
    async fn capture(link: &Link, channels: &BTreeSet<AudienceId>) -> Self {
        let l = link.low.device_id();
        let h = link.high.device_id();
        // Let every initial Want cross before allocating streams. The
        // superseded tasks have never opened anything on the connection.
        on_progress(&link.low, || {
            link.low.inspect_sync(|_, _, _, pairs| {
                channels.iter().all(|&a| {
                    pairs.get(&(h, a)).is_some_and(|p| {
                        matches!(
                            p.demand(),
                            Demand::Low { wanted, attempted, local_pending: false }
                                if *wanted > 0 && wanted == attempted
                        )
                    })
                })
            })
        })
        .await;
        link.low.inspect_sync(|lk, _, _, pairs| {
            link.high.inspect_sync(|hk, _, _, _| {
                let low = handle(lk, h);
                let high = handle(hk, l);
                let start = hk.snapshot(l, 0).unwrap().start.unwrap();
                let expected = channels
                    .iter()
                    .map(|&a| {
                        let State::Open(s, Stage::Walking) = pairs[&(h, a)].state() else {
                            panic!("missing pending open for {a:?}");
                        };
                        assert_eq!(s.binding.handle, low);
                        let id = s.binding.id;
                        assert_eq!((id.peer, id.audience, id.start), (h, a, start));
                        (a, Session { peer: l, ..id })
                    })
                    .collect();
                Self {
                    low,
                    high,
                    expected,
                }
            })
        })
    }

    fn check(&self, link: &Link, live: &BTreeSet<AudienceId>) {
        // Both snapshots are pinned together. A restart cannot regain the
        // same id, and a reconnect cannot regain the same local handle.
        link.low.inspect_sync(|lk, lt, _, lp| {
            link.high.inspect_sync(|hk, ht, _, hp| {
                assert_eq!(handle(lk, self.low.peer), self.low);
                assert_eq!(handle(hk, self.high.peer), self.high);
                for (keeper, trust, pairs, h) in [(lk, lt, lp, self.low), (hk, ht, hp, self.high)] {
                    assert_eq!(pairs.len(), CHANNELS);
                    for (&a, &session) in &self.expected {
                        let pair = &pairs[&(h.peer, a)];
                        assert_eq!(trust.session(h.peer, a), SyncScope::Full);
                        assert_eq!(pair.in_sync(keeper, trust), live.contains(&a));
                        if !live.contains(&a) && h == self.high {
                            assert_eq!(pair.newest(), None, "blocked Open reached H");
                            continue;
                        }
                        let State::Open(s, stage) = pair.state() else {
                            panic!("lost session for {a:?}");
                        };
                        assert_eq!(s.binding.handle, h);
                        assert_eq!(
                            s.binding.id,
                            Session {
                                peer: h.peer,
                                ..session
                            }
                        );
                        if live.contains(&a) {
                            assert_eq!(
                                stage,
                                Stage::Push {
                                    scope: SyncScope::Full,
                                    complete: true
                                }
                            );
                        } else {
                            assert_eq!(stage, Stage::Walking);
                        }
                    }
                }
                let log = link.log.borrow();
                assert!(!log.ended);
                assert_eq!(log.streams.len(), live.len());
                assert_eq!(log.blocked, CHANNELS - live.len());
            })
        });
    }
}

async fn current(node: &Node, peer: DeviceId, live: &BTreeSet<AudienceId>) {
    on_progress(node, || {
        node.inspect_sync(|keeper, trust, _, pairs| {
            live.iter()
                .all(|&a| pairs[&(peer, a)].in_sync(keeper, trust))
        })
    })
    .await;
}

async fn send(node: &Node, chat: AudienceId, event: EventId, text: &str) {
    let request = CommandRequest {
        chat,
        action_id: hex::encode(event.as_bytes()),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: Some(event),
        command: chat_command::native(text.into(), None),
    };
    let result = node.command::<ChatFeature>(request).await.unwrap();
    assert!(
        matches!(result, CommandOutcome::Done { device, event_id, replayed: false, .. }
        if device == node.device_id() && event_id == event),
        "{result:?}"
    );
}

async fn post(link: &Link, session: Session) {
    let chat = session.audience;
    let event = seed_event(101);
    let text = "after one hundred other channel opens";
    let sender = &link.low;
    let receiver = &link.high;
    // Even the high-water mark is zero: no earlier inclusion of this
    // randomly encrypted record (or any other record) in this channel.
    assert_eq!(
        receiver.inclusion_page(chat, 0, 1).unwrap(),
        (0, true, vec![])
    );
    assert!(
        receiver
            .window::<ChatFeature>(chat, None, 2)
            .unwrap()
            .rows
            .is_empty()
    );
    send(sender, chat, event, text).await;

    let (high, ready, rows) = sender.inclusion_page(chat, 0, 256).unwrap();
    assert!(ready && rows.last().unwrap().sequence == high);
    let mut entries = rows.iter().filter(|row| row.set == Set::Entries);
    let id = entries.next().unwrap().key.id();
    assert!(entries.next().is_none());
    let sent = sender.record(chat, id).unwrap().unwrap();
    assert_eq!(
        (sent.signer, sent.event, sent.origin),
        (session.peer, Some(event), None)
    );
    assert_eq!(
        entry_envelope_hash(&SignedEnvelope::from_bytes(&sent.raw).unwrap()),
        id
    );

    on_progress(receiver, || {
        receiver
            .record(chat, id)
            .unwrap()
            .is_some_and(|r| r.status == Status::Admitted)
    })
    .await;
    let got = receiver.record(chat, id).unwrap().unwrap();
    assert_eq!(
        (got.signer, got.event, got.origin),
        (session.peer, Some(event), Some(session))
    );
    assert_eq!(got.raw, sent.raw);
    assert_eq!(
        entry_envelope_hash(&SignedEnvelope::from_bytes(&got.raw).unwrap()),
        id
    );
    let page = receiver.window::<ChatFeature>(chat, None, 2).unwrap();
    assert!(matches!(page.status, ChatStatus::Ready { .. }));
    assert!(!page.has_more);
    let [
        WindowRow::Item {
            item_key,
            view:
                ItemRowView {
                    status: ItemStatus::Shown,
                    text: Some(body),
                    ..
                },
            ..
        },
    ] = page.rows.as_slice()
    else {
        panic!("expected one visible post, got {:?}", page.rows);
    };
    let mut key = session.peer.as_bytes().to_vec();
    key.extend_from_slice(event.as_bytes());
    assert_eq!(item_key, &key);
    assert_eq!(body, text);
}

async fn exercise(link: &mut Link, channels: &BTreeSet<AudienceId>) -> (Sessions, AudienceId) {
    let sessions = Sessions::capture(link, channels).await;
    // L opened the network stream in this direction. It uses one credit
    // but never enters the observed audience order.
    let mut opens = link.opens(99, CHANNELS).await;
    if opens.len() < CHANNELS {
        // Pending by itself is ordinary flow control. Allow the first
        // walks to finish on both ends before checking advertised credit.
        let live = opens.iter().map(|o| o.audience).collect();
        tokio::join!(
            current(&link.low, sessions.low.peer, &live),
            current(&link.high, sessions.high.peer, &live)
        );
        if !link.credit_sent() {
            assert_eq!(opens.len(), 99);
            sessions.check(link, &live);
            let blocked: Vec<_> = channels
                .difference(&live)
                .map(|a| sessions.expected[a])
                .collect();
            assert_eq!(blocked.len(), 2);
            panic!(
                "default stream limit: network + 99 Full Push, two open_bi Pending, no MAX_STREAMS_BIDI; handles {:?} {:?}, live {live:?}, blocked {blocked:?}",
                sessions.low, sessions.high
            );
        }
        opens = link.opens(CHANNELS, CHANNELS).await;
    }
    let mut live = BTreeSet::new();
    for open in &opens {
        assert!(live.insert(open.audience));
        let id = sessions.expected[&open.audience];
        assert_eq!(
            (open.opener, open.start, open.counter),
            (id.peer, id.start, id.counter)
        );
    }
    tokio::join!(
        current(&link.low, sessions.low.peer, &live),
        current(&link.high, sessions.high.peer, &live)
    );
    sessions.check(link, &live);
    let order: Vec<_> = opens.iter().map(|o| o.audience.as_bytes()[1]).collect();
    eprintln!(
        "fanout handles {:?} {:?}; live channel seeds in open order: {order:?}",
        sessions.low, sessions.high
    );
    assert_eq!(&live, channels);
    let last = opens.last().unwrap().audience;
    post(link, sessions.expected[&last]).await;
    sessions.check(link, &live);
    (sessions, last)
}

/// A session that still compares can save something small on a full disk. One
/// that has finished shows that the disk works, so its commit alone starts the
/// chat again that a failed commit stopped. The clock stands still here.
async fn a_push_starts_the_stopped_chat(link: &Link, sessions: &Sessions, used: AudienceId) {
    let mut chats = sessions.expected.keys();
    let chat = *chats.find(|a| **a != used).unwrap();
    let receiver = &link.high;
    let state =
        || receiver.inspect_sync(|_, _, _, pairs| pairs[&(sessions.high.peer, chat)].state());
    let shown = |chat| {
        let page = receiver.window::<ChatFeature>(chat, None, 3).unwrap();
        page.rows.len()
    };
    // Nothing else may use up the fault.
    on_progress(receiver, || receiver.jobs(0).unwrap().is_empty()).await;
    receiver.set_store_fault(StoreFault::FailNextCommit("one push".into()));
    send(&link.low, chat, seed_event(102), "not saved at first").await;
    on_progress(receiver, || state() == State::Idle(Reason::Local)).await;
    // Its keys are there since the first post. So this one makes no job at the
    // receiver, whose commit would start the other chat too.
    send(&link.low, used, seed_event(103), "saved").await;
    on_progress(receiver, || shown(used) == 2).await;
    assert_ne!(
        state(),
        State::Idle(Reason::Local),
        "a commit of a finished session left {chat:?} stopped"
    );
    on_progress(receiver, || shown(chat) == 1).await;
}

async fn run() {
    let network = profile::network();
    let mut roster = TestRosterBuilder::new(network, 250)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true);
    let channels: BTreeSet<_> = (1..=101).map(seed_aud).collect();
    assert_eq!(channels.len(), CHANNELS);
    for &a in &channels {
        roster = roster.audience(a, AudienceKind::Channel, &[1, 2]);
    }
    let mut link = link::connect([1, 2], roster.sign()).await;
    let mut events = link.log.clone();
    let (sessions, last) = tokio::select! {
        biased;
        _ = events.wait_for(|log| log.ended) => panic!("Link closed or audience reset"),
        sessions = exercise(&mut link, &channels) => sessions,
    };
    // This resets one stream, so it comes after the look at the log.
    a_push_starts_the_stopped_chat(&link, &sessions, last).await;
    let (low, high) = tokio::join!(link.low.shutdown(), link.high.shutdown());
    low.unwrap();
    high.unwrap();
    assert_eq!(link.low.contact(sessions.low.peer), Contact::Absent);
    assert_eq!(link.high.contact(sessions.high.peer), Contact::Absent);
}

#[test]
fn late_post_past_100() {
    worker::run(run());
    let mut trace = evidence::Trace::default();
    trace.observed("N", "fanout", "allCurrent", "latePostPast100", "allCurrent");
    trace.emit("fanout");
}
