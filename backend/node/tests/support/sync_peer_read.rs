//! A person looks at a chat on one of their devices, down to some row.
use super::*;
use lalia_node::{FeatureLabel, PersonalCommand, PersonalFeature, UnreadCount};
use lalia_proto::personal::AlertLevel;

impl History {
    /// Whether anything new was seen.
    pub(super) async fn read_to(
        &mut self,
        i: usize,
        r: Room,
        row: Pick,
        [part, before]: [bool; 2],
        totals: &mut Seen,
    ) -> bool {
        let p = &self.peers[i];
        // While the settings prepare, nobody knows what is unread.
        let open = |r: Room| p.model.reads(r, p.seed) && self.features.ready(p, r.a());
        if !open(r) || !open(Personal) {
            return false;
        }
        if p.node.chat_state(r.a()).unwrap().1 == UnreadCount::Unknown {
            assert_eq!(p.seed, 3, "only the joining device can lack the marks");
            assert!(p.model.head.active(1));
            return false;
        }
        // The page can be older than what the store has by now.
        let Some((arrival, held)) = p.app.shown(r, before) else {
            return false;
        };
        let mut risen = self.features.look(p, r.a(), arrival, held, row);
        let now = self.features.could_be_unread(p, r.a());
        let old = now
            .iter()
            .any(|(key, counted)| held.get(key) != Some(counted));
        self.features
            .seen
            .many("read an old page", usize::from(old));
        // Each writer has an entry of its own. The app can end between two.
        if part {
            risen.truncate(1);
        }
        for &seen in &risen {
            let event = self.next_event();
            let id = (Personal.a(), self.peers[i].message(event));
            let mark = features::seen(id, r.a(), seen);
            let sent = self.send(i, Personal, Some(event), Ask::Again(&mark, false), totals);
            assert!(sent.await.is_some());
        }
        !risen.is_empty()
    }

    /// The person reads each chat to its end on one device. Then nothing is
    /// unread there, nor on their other device once both have the same.
    pub(super) async fn read_all(&mut self, first: usize, totals: &mut Seen) {
        // Device 2 belongs to somebody else.
        let own: Vec<_> = (0..self.peers.len())
            .filter(|&i| self.peers[i].seed != 2)
            .filter(|&i| self.peers[i].model.writes(Personal, self.peers[i].seed))
            .collect();
        let Some(&at) = own.get(first % own.len().max(1)) else {
            return;
        };
        self.drain(first).await;
        for r in SHARED {
            self.look(at);
            self.read_to(at, r, Pick(0), [false; 2], totals).await;
        }
        self.drain(first).await;
        self.check(true);
        for r in SHARED {
            for p in own.iter().map(|&i| &self.peers[i]) {
                if p.model.reads(r, p.seed) && self.peers[at].model.reads(r, self.peers[at].seed) {
                    let count = p.node.chat_state(r.a()).unwrap().1;
                    let who = (p.seed, self.peers[at].seed);
                    assert_eq!(
                        count,
                        UnreadCount::Known(0),
                        "(at, read by) {who:?} in {r:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_post_arrives_between_pages_of_a_read() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000, 3_700_000], true).await;
            let totals = &mut Seen::default();
            for n in 0..51 {
                h.post_text(0, Bridged, n.to_string(), totals).await;
            }
            h.post_text(1, Bridged, "late".into(), totals).await;
            let (hash, _, _) = h.last_post(1, Bridged);
            h.hold = true;
            h.connect().await;
            let a = Bridged.a();
            let node = &h.peers[0].node;
            let first = node.window::<ChatFeature>(a, None, 50).unwrap();
            assert!(first.has_more && node.record(a, hash).unwrap().is_none());
            let at = first.arrival;
            let mut held = h.features.held.take().unwrap();
            held.first = Some((a, hash));
            held.pass(node).await;
            // This is the first post from that writer. The record arrives
            // before the worker installs its key and admits it to the chat.
            assert_eq!(node.record(a, hash).unwrap().unwrap().status, Status::Key);
            h.drain(0).await;
            let node = &h.peers[0].node;
            assert_eq!(
                node.record(a, hash).unwrap().unwrap().status,
                Status::Admitted
            );
            let mut old = Some(first);
            let page = h
                .features
                .read_pages(node, at.try_into().unwrap(), |cursor, limit| {
                    old.take()
                        .unwrap_or_else(|| node.window::<ChatFeature>(a, cursor, limit).unwrap())
                });
            assert_eq!((page.arrival, page.rows.len()), (at + 1, 52));
            let end = page.places.last().unwrap();
            let marks = |nr| node.read_marks(a, end, nr).unwrap().unwrap();
            assert!(marks(at).is_empty());
            assert_eq!(marks(page.arrival), [(id(2), 3_700_000)]);
            h.disconnect(&mut Trace::default()).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

#[test]
fn the_last_device_counts_without_waiting_for_a_lost_one() {
    evidence::fixed(|| {
        worker::run(async {
            let both = Head::new().with(3, Member(1));
            for (head, pending) in [
                (both.clone().unnamed().revoke(1), false),
                (both.clone().unnamed(), false),
                (both.clone(), true),
                (both.with(3, Approved(1, 1)), true),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let p = History::open(dir.path(), 3, 3_600_000).await;
                let node = &p.node;
                node.apply_roster(head.signed()).await.unwrap();
                let chat = Channel.a();
                let counts = || node.chat_state(chat).unwrap().1;
                let channels = || node.channels(&[], |_| Default::default()).unwrap();
                assert_eq!(channels().list.waiting_for_marks, pending);
                let expected = if pending {
                    UnreadCount::Unknown
                } else {
                    UnreadCount::Known(0)
                };
                assert_eq!(counts(), expected);
                let command = |action: &str, command| {
                    node.command::<PersonalFeature>(CommandRequest {
                        chat: Personal.a(),
                        action_id: action.into(),
                        base_nr: None,
                        base_fingerprint: None,
                        explicit_event_id: None,
                        command,
                    })
                };
                let mark = || command("read", PersonalCommand::MarkRead(chat, id(2), 1));
                if pending {
                    let mute = PersonalCommand::SetAlert(chat, Some(AlertLevel::Nothing));
                    for (name, setting) in
                        [("mute", mute), ("dim", PersonalCommand::SetDim(chat, true))]
                    {
                        assert!(matches!(
                            command(name, setting).await.unwrap(),
                            CommandOutcome::Done { .. }
                        ));
                    }
                    let list = channels().list;
                    assert!(list.channel_alert.is_some());
                    let row = list
                        .channels
                        .iter()
                        .find(|c| c.audience_id == chat)
                        .unwrap();
                    assert_eq!(row.summary.alert, Some(AlertLevel::Nothing));
                    assert!(row.summary.dimmed);
                    p.save_draft(chat, "later".into()).await.unwrap();
                    assert_eq!(
                        node.load_drafts(FeatureLabel::Chat).unwrap()[0].text,
                        "later"
                    );
                    let own = CommandRequest {
                        chat,
                        action_id: "mine".into(),
                        base_nr: None,
                        base_fingerprint: None,
                        explicit_event_id: None,
                        command: chat_command::native("mine".into(), None),
                    };
                    assert!(matches!(
                        node.command::<ChatFeature>(own).await.unwrap(),
                        CommandOutcome::Done { .. }
                    ));
                    assert_eq!(counts(), UnreadCount::Unknown);
                    assert!(matches!(
                        mark().await.unwrap(),
                        CommandOutcome::Refused(CommandRefusal::NoAccess)
                    ));
                }
                let mut kept = head.next().revoke(1);
                if kept.approver(3).is_none() {
                    kept.first.insert(1, vec![3]);
                }
                let before = channels();
                node.apply_roster(kept.signed()).await.unwrap();
                let after = channels();
                assert!(!after.list.waiting_for_marks);
                if pending {
                    assert_ne!(before.revision, after.revision);
                    assert_ne!(before.marks, after.marks);
                }
                assert_eq!(counts(), UnreadCount::Known(0));
                assert!(matches!(
                    mark().await.unwrap(),
                    CommandOutcome::Done {
                        replayed: false,
                        ..
                    }
                ));
                node.shutdown().await.unwrap();
            }
        })
    });
}

#[test]
fn a_new_device_cannot_lower_an_earlier_read_mark() {
    evidence::histories("first-marks", 4, |tc, trace| {
        let n = tc.draw(gs::integers::<u32>().min_value(2).max_value(6));
        let hidden = tc.draw(gs::integers::<u32>().min_value(1).max_value(n - 1));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let totals = &mut Seen::default();
            let count = |h: &History, i: usize| h.peers[i].node.chat_state(Channel.a()).unwrap().1;
            let alerts = |h: &History| {
                let frame = h.peers[2]
                    .node
                    .channels(&[], |_| Default::default())
                    .unwrap();
                assert_eq!(frame.problem, None);
                frame
                    .list
                    .channels
                    .into_iter()
                    .find(|c| c.audience_id == Channel.a())
                    .unwrap()
                    .unread
            };
            // Nobody has written yet, but the first load may still bring it.
            let empty = |h: &History, i: usize| {
                let frame = h.peers[i]
                    .node
                    .channels(&[], |_| Default::default())
                    .unwrap();
                assert_eq!(frame.problem, None);
                frame
                    .list
                    .channels
                    .into_iter()
                    .filter(|c| c.audience_id.is_channel_id())
                    .map(|c| c.empty)
                    .collect::<Vec<_>>()
            };
            // A reads everything C posted before B joins.
            let progress = |h: &History, i: usize| {
                let frame = h.peers[i]
                    .node
                    .channels(&[], |_| Default::default())
                    .unwrap();
                assert_eq!(frame.problem, None);
                frame.list.first_sync.map(|s| (s.done, s.total, s.waiting))
            };
            assert_eq!(progress(&h, 0), Some((0, 2, true)));
            h.hold = true;
            h.only(1).await;
            assert_eq!(progress(&h, 0), Some((0, 2, false)));
            assert_eq!(empty(&h, 0), [false, false]);
            h.features.held.take().unwrap().release.cancel();
            for i in 0..n {
                h.post_text(1, Channel, format!("from C {i}"), totals).await;
            }
            h.settle_edges(&[1], &[]).await;
            assert_eq!(progress(&h, 0), None);
            let mut loaded = empty(&h, 0);
            loaded.sort_unstable();
            assert_eq!(loaded, [false, true], "C wrote into one of the two");
            let (_, online, done, total) = h.peers[0].node.channel_progress().unwrap();
            assert_eq!((online, done, total), (true, 2, 2));
            h.cut(1, trace).await;
            assert_eq!(progress(&h, 0), None);
            assert_eq!(count(&h, 0), UnreadCount::Known(u64::from(n)));
            h.look(0);
            assert!(h.read_to(0, Channel, Pick(0), [false; 2], totals).await);
            assert_eq!(count(&h, 0), UnreadCount::Known(0));
            h.unconfirmed = Some((0, 0));
            h.add_peer(0, 3_700_000).await;
            h.finish(&[0, 2]).await;
            assert_eq!(progress(&h, 0), None);
            assert_eq!(progress(&h, 2), Some((0, 2, true)));
            assert_eq!(count(&h, 0), UnreadCount::Known(0));
            assert_eq!(count(&h, 2), UnreadCount::Unknown);
            h.only(2).await;
            h.await_key(2, Personal).await;
            h.settle_edges(&[2], &[]).await;
            assert!(alerts(&h).is_none());
            h.cut(2, trace).await;
            h.restart_as(2, h.peers[2].core.clone(), trace).await;
            h.finish(&[2]).await;
            assert_eq!(progress(&h, 2), None);
            assert_eq!(count(&h, 2), UnreadCount::Unknown);
            // B's window stops part way down C's messages. Give the writer
            // this mark directly, even though the app would hold it back.
            h.look(2);
            let p = &h.peers[2];
            let (at, held) = p.app.shown(Channel, false).unwrap();
            let prefix = h.features.look(p, Channel.a(), at, held, Pick(hidden));
            assert_eq!(prefix.len(), 1);
            assert_eq!(prefix[0].0, id(2));
            let mut wrote = false;
            for confirmed in [false, true] {
                if confirmed {
                    h.confirm_joined().await;
                    h.peers[2].hear(&h.head).await;
                    h.only(2).await;
                    // Compare again, holding back A's sharing work.
                    h.settle_edges(&[2], &[0]).await;
                    assert_eq!(count(&h, 2), UnreadCount::Unknown);
                    assert!(alerts(&h).is_none());
                }
                let event = h.next_event();
                let mark = features::seen(
                    (Personal.a(), h.peers[2].message(event)),
                    Channel.a(),
                    prefix[0],
                );
                wrote |= h
                    .send(2, Personal, Some(event), Ask::Again(&mark, false), totals)
                    .await
                    .is_some();
            }
            h.settle_edges(&[2], &[]).await;
            let earlier = count(&h, 0);
            h.look(2);
            let later = count(&h, 2);
            let news = alerts(&h);
            h.cut(2, trace).await;
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            // Check the effect on the other device before the local answer.
            assert_eq!(earlier, UnreadCount::Known(0), "B lowered A's mark");
            assert!(!wrote);
            assert_eq!(later, UnreadCount::Known(0));
            assert!(news.unwrap().new.is_empty());
            trace.observed("N", "Personal", "locked", "confirm", "read");
        });
    });
}
