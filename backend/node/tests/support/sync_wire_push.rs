//! Follow both directions of each live push, including writes held across
//! turns. A new Node gets a fresh Log even if it reuses a Link serial.
use crate::wire::{Pages, Process};
use crate::{History, Peer, ROOMS, Room, Trace, id};
use lalia_core::sync::Inclusion;
use lalia_node::sync::Observation as O;
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash};
use lalia_proto::link::Handle;
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync::pair::{Binding, Event, Reason};
use lalia_proto::sync::{Ack, Message, Outcome, RecordBatch, Session, Set, T, walk};
use lalia_proto::trust::{DOMAIN_ATTESTATION, SyncScope};
use lalia_proto::wire::SignedEnvelope;
use std::collections::BTreeMap;
use std::task::Poll;

type Write = Poll<Result<usize, Option<Reason>>>;

#[derive(Debug)]
enum Fact {
    Start(i64, SyncScope),
    Page(i64, bool, i64, Vec<Inclusion>),
    Due(Inclusion, bool),
    Include(Inclusion, Option<SignedEnvelope>, Result<bool, Reason>),
    Flush(i64, Option<i64>, Result<Option<Message>, Reason>),
    Input(Message),
    Receive(RecordBatch, bool),
    Committed(Vec<Outcome>, Result<Message, Reason>),
    Acknowledge(Vec<Ack>, i64, Vec<EntryHash>, bool),
    Credited(Vec<EntryHash>),
    Refused(DeviceId, AudienceId),
    Write(Vec<u8>, usize, Write),
    Answered(bool),
}

#[derive(Default)]
pub(super) struct Log {
    streams: BTreeMap<(Handle, Session), Vec<Fact>>,
}

pub(super) struct Tail(pub Binding, pub Vec<Inclusion>, pub Vec<Inclusion>);

impl Log {
    pub(super) fn check_tail(&self, Tail(binding, skipped, tail): &Tail) {
        let end = tail.last().unwrap().sequence;
        let cursor = skipped.last().unwrap().sequence;
        let stream = &self.streams[&(binding.handle, binding.id)];
        let mut scans = stream
            .iter()
            .filter(|f| matches!(f, Fact::Page(..) | Fact::Flush(..)));
        assert!(scans.any(
            |f| matches!(f, Fact::Page(4, true, high, rows) if *high == end && rows == skipped)
        ));
        assert!(matches!(scans.next(), Some(Fact::Flush(at, None, Ok(None))) if *at == cursor));
        assert!(
            matches!(scans.next(), Some(Fact::Page(at, true, high, rows)) if (*at, *high, rows) == (cursor, end, tail))
        );
    }

    pub(super) fn record(&mut self, _local: DeviceId, fact: &O<'_>) {
        let (b, fact) = match fact {
            O::WalkResult(s, _, Ok(walk::Effect::Complete(done))) => {
                (s.binding, Fact::Start(s.cut, done.scope))
            }
            O::PushPage(s, push, high, rows) => (
                s.binding,
                Fact::Page(push.cursor(), push.ready(), *high, rows.to_vec()),
            ),
            O::Due(s, row, due) => (s.binding, Fact::Due(**row, *due)),
            O::Include(s, row, env, result) => {
                (s.binding, Fact::Include(**row, env.cloned(), *result))
            }
            O::Credited(s, ids) => (s.binding, Fact::Credited(ids.to_vec())),
            O::Flush(s, push, end, result) => (
                s.binding,
                Fact::Flush(push.cursor(), *end, (**result).clone()),
            ),
            O::PushInput(s, _, frame) => (s.binding, Fact::Input((**frame).clone())),
            O::Receive(s, _, Ok(input)) => (
                s.binding,
                Fact::Receive(input.batch.clone(), input.membership),
            ),
            O::Committed(s, _, outcomes, ack) => (
                s.binding,
                Fact::Committed(outcomes.to_vec(), (**ack).clone()),
            ),
            O::Acknowledge(s, push, acks, Ok(credit)) => (
                s.binding,
                Fact::Acknowledge(
                    acks.to_vec(),
                    push.cursor(),
                    credit.ids.clone(),
                    credit.refused,
                ),
            ),
            O::PairInput((peer, a), _, _, Event::Refused(b)) => (*b, Fact::Refused(*peer, *a)),
            O::Write(s, bytes, offset, result) => {
                // Leave all pre-Complete writes to the walk observer.
                if let Some(stream) = self.streams.get_mut(&(s.binding.handle, s.binding.id)) {
                    stream.push(Fact::Write(bytes.to_vec(), *offset, *result));
                }
                return;
            }
            O::Answered(s, push) => (s.binding, Fact::Answered(push.ready())),
            _ => return,
        };
        self.streams.entry((b.handle, b.id)).or_default().push(fact);
    }

    pub(super) fn check(
        self,
        process: &Process,
        replaced: Option<&Pages>,
        history: &History,
        t: &mut Trace,
    ) {
        let local = process.local;
        let peer = history.peers.iter().find(|p| id(p.seed) == local).unwrap();
        let live = peer.node.live_streams();
        for ((handle, session), facts) in self.streams {
            assert_eq!(handle.peer, session.peer);
            assert_ne!(session.peer, local);
            let room = ROOMS
                .into_iter()
                .find(|r| r.a() == session.audience)
                .unwrap();
            let mut facts = facts.into_iter().peekable();
            let Some(Fact::Start(cut, scope)) = facts.next() else {
                panic!("push without walk completion: {session:?}");
            };
            let stream = Stream {
                history,
                peer,
                replaced,
                broke: process.broke(session),
                room,
                session,
                scope,
            };
            let binding = Binding {
                handle,
                id: session,
            };
            let clean = live.get(&(session.peer, session.audience)) == Some(&(binding, false));
            stream.check(cut, clean, facts, t);
        }
    }
}

type Facts = std::iter::Peekable<std::vec::IntoIter<Fact>>;

struct Stream<'a> {
    history: &'a History,
    peer: &'a Peer,
    replaced: Option<&'a Pages>,
    // A failed commit ended this session.
    broke: bool,
    room: Room,
    session: Session,
    scope: SyncScope,
}

impl Stream<'_> {
    fn check(&self, mut cursor: i64, clean: bool, mut facts: Facts, t: &mut Trace) {
        let mut sent = None;
        let mut answer = None;
        let mut skipped = false;
        while let Some(fact) = facts.next() {
            match fact {
                Fact::Page(after, ready, high, rows) => {
                    assert!(ready && sent.is_none() && answer.is_none());
                    assert_eq!(after, cursor);
                    assert!(high >= after && rows.len() <= T);
                    if skipped {
                        // The next real store scan used the retired cursor.
                        t.wiring("Push", "Result", "flush.None");
                    }
                    let (through, batch) = self.page(after, high, rows, &mut facts, t);
                    skipped = batch.is_empty();
                    if skipped {
                        cursor = through;
                    } else {
                        sent = Some((through, batch));
                    }
                }
                Fact::Input(Message::Records(batch)) => {
                    assert!(answer.is_none());
                    answer = self.receive(batch, &mut facts, t);
                }
                Fact::Write(bytes, offset, result) => {
                    let (ack, stored) = answer.as_ref().expect("write without pending answer");
                    assert_eq!(offset, 0);
                    assert_eq!(bytes, ack.encode().unwrap());
                    if let Poll::Ready(Ok(n)) = result {
                        // This transport accepts a whole frame or holds it.
                        assert_eq!(n, bytes.len());
                        if *stored {
                            t.wiring("Push", "Result", "committed.Ack");
                        }
                        let Some(Fact::Answered(ready)) = facts.next() else {
                            panic!("missing answered after complete Ack");
                        };
                        assert_eq!(ready, sent.is_none());
                        t.wiring("Push", "Input", "answered");
                        answer = None;
                    }
                }
                Fact::Input(Message::Ack(acks)) => {
                    let (through, batch) = sent.take().expect("Ack without a written push");
                    let Some(Fact::Acknowledge(input, after, ids, refused)) = facts.next() else {
                        panic!("missing acknowledge for {acks:?}");
                    };
                    assert_eq!(input, acks);
                    assert_eq!(after, through);
                    assert_eq!(acks.len(), batch.len());
                    let mut expected = Vec::new();
                    for (ack, row) in acks.iter().zip(batch) {
                        assert_eq!(ack.id, row.key.id());
                        // Every generated endpoint in a Full session is a reader.
                        if self.scope == SyncScope::Full
                            && row.signer == id(self.peer.seed)
                            && row.set == Set::Entries
                            && ack.outcome == Outcome::Stored
                        {
                            expected.push(ack.id);
                        }
                    }
                    assert_eq!(ids, expected);
                    // The driver applies credit under this same writer lock.
                    // A subsequent walk could independently deliver the id.
                    if ids.is_empty() {
                        assert!(!matches!(facts.peek(), Some(Fact::Credited(_))));
                        t.wiring("Push", "Result", "acknowledge.ids.empty");
                    } else {
                        if facts.peek().is_none() && self.broke {
                            return; // The credit could not be saved.
                        }
                        let Some(Fact::Credited(committed)) = facts.next() else {
                            panic!("missing successful credit for {ids:?}");
                        };
                        assert_eq!(committed, ids);
                        t.wiring("Push", "Result", "acknowledge.ids.nonempty");
                    }
                    assert_eq!(
                        refused,
                        acks.iter().any(|a| a.outcome == Outcome::RefusedCap)
                    );
                    t.wiring("Push", "Input", "acknowledge");
                    if refused {
                        self.refused(&mut facts);
                        t.wiring("Push", "Result", "acknowledge.refused.true");
                    } else if matches!(facts.peek(), Some(Fact::Page(..) | Fact::Input(_))) {
                        // The driver resumed scanning or reading on this
                        // binding without sending a Refused notice to Pair.
                        t.wiring("Push", "Result", "acknowledge.refused.false");
                    }
                    cursor = through;
                }
                other => panic!("unexpected push fact for {:?}: {other:?}", self.session),
            }
        }
        if skipped && clean {
            assert_eq!(
                self.peer
                    .node
                    .inclusion_page(self.room.a(), 0, 1)
                    .unwrap()
                    .0,
                cursor
            );
            t.wiring("Push", "Result", "flush.None");
        }
    }

    fn refused(&self, facts: &mut Facts) {
        let Some(Fact::Refused(peer, a)) = facts.next() else {
            panic!("missing Refused for {:?}", self.session);
        };
        assert_eq!((peer, a), (self.session.peer, self.session.audience));
    }

    fn page(
        &self,
        cursor: i64,
        high: i64,
        rows: Vec<Inclusion>,
        facts: &mut Facts,
        t: &mut Trace,
    ) -> (i64, Vec<Inclusion>) {
        let mut end = (rows.len() < T).then_some(high);
        let mut through = cursor;
        let mut batch = RecordBatch::default();
        let mut sent = Vec::new();
        for row in rows {
            assert!(through < row.sequence && row.sequence <= high);
            let Some(Fact::Due(candidate, due)) = facts.next() else {
                panic!("missing due for {row:?}");
            };
            assert_eq!(candidate, row);
            assert_eq!(
                due,
                row.origin != Some(self.session)
                    && (self.scope == SyncScope::Full || row.set == Set::Membership)
            );
            let Some(Fact::Include(input, original, result)) = facts.next() else {
                panic!("missing include for {row:?}");
            };
            assert_eq!(input, row);
            let env = self.history.envelope(self.room, row.key.id());
            assert_eq!(row.signer, env.signer);
            assert_eq!(original.as_ref(), due.then_some(env));
            t.wiring("Push", "Result", if due { "due.true" } else { "due.false" });
            let membership = env.domain == DOMAIN_ATTESTATION;
            assert_eq!(row.set == Set::Membership, membership);
            let separate = batch
                .records()
                .first()
                .is_some_and(|first| membership || first.domain == DOMAIN_ATTESTATION);
            let fits = !due || (!separate && batch.push(env).unwrap());
            assert_eq!(result, Ok(fits));
            t.wiring("Push", "Input", "include");
            if !fits {
                end = None;
                assert!(matches!(facts.peek(), Some(Fact::Flush(_, None, _))));
                t.wiring("Push", "Result", "include.false");
                break;
            }
            if due {
                sent.push(row);
            }
            through = row.sequence;
            if matches!(
                facts.peek(),
                Some(Fact::Due(..) | Fact::Flush(_, Some(_), _))
            ) {
                t.wiring("Push", "Result", "include.true");
            }
        }
        let Some(Fact::Flush(after, limit, frame)) = facts.next() else {
            panic!("missing flush for {:?}", self.session);
        };
        assert_eq!(limit, end);
        let through = end.unwrap_or(through);
        if sent.is_empty() {
            assert_eq!(frame, Ok(None));
            assert_eq!(after, through);
        } else {
            assert_eq!(after, cursor);
            let frame = frame.unwrap().expect("missing push Records");
            assert_eq!(frame, Message::Records(batch));
            if let Some(next) = facts.next() {
                let Fact::Write(bytes, offset, result) = next else {
                    panic!("missing Records write: {next:?}");
                };
                assert_eq!(offset, 0);
                assert_eq!(bytes, frame.encode().unwrap());
                match result {
                    Poll::Ready(Ok(n)) => {
                        assert_eq!(n, bytes.len());
                        t.wiring("Push", "Result", "flush.Some");
                    }
                    // The peer transport only holds Ack frames. A failed
                    // Records write cannot be followed by a matching Ack.
                    Poll::Ready(Err(_)) => assert!(facts.peek().is_none()),
                    Poll::Pending => panic!("unexpected backpressure on Records"),
                }
            }
        }
        t.wiring("Push", "Input", "flush");
        (through, sent)
    }

    fn receive(
        &self,
        batch: RecordBatch,
        facts: &mut Facts,
        t: &mut Trace,
    ) -> Option<(Message, bool)> {
        let Some(Fact::Receive(input, membership)) = facts.next() else {
            panic!("missing receive for {:?}", self.session);
        };
        assert_eq!(input, batch);
        let records = batch.records();
        assert!((1..=T).contains(&records.len()));
        assert!(!membership || records.len() == 1);
        let traffic = self
            .history
            .traffic_between(id(self.peer.seed), self.session.peer);
        let mut stored = true;
        let mut ids = Vec::new();
        let mut missing = Vec::new();
        for env in records {
            let hash = entry_envelope_hash(env);
            assert_eq!(env, self.history.envelope(self.room, hash));
            assert_eq!(membership, env.domain == DOMAIN_ATTESTATION);
            let origin = if let Some(old) = self.replaced {
                let (_, _, rows) = &old[&self.room.a()];
                let row = rows.iter().find(|r| r.key.id() == hash);
                // Its commit can have failed, with no later contact.
                if row.is_none() {
                    missing.push(hash);
                }
                row.and_then(|r| r.origin)
            } else if let Some(row) = self.peer.node.record(self.room.a(), hash).unwrap() {
                self.history.original(self.room, hash, &row);
                row.origin
            } else {
                assert!(self.history.is_gone_record(self.room, hash));
                missing.push(hash);
                None
            };
            // A duplicate may already have arrived in the walk. A relist or
            // repair may have replaced the original inclusion altogether.
            let pushed = traffic.lock().unwrap().pushed(self.session, hash);
            stored &= pushed && origin == Some(self.session);
            if membership {
                assert_eq!(
                    self.peer.node.trust().unwrap().membership_winner(
                        self.room.a(),
                        env.signer,
                        None
                    ),
                    Some(hash)
                );
            }
            ids.push(hash);
        }
        t.wiring("Push", "Input", "receive");
        // A commit can invalidate the binding before outcomes are fed back.
        let Fact::Committed(outcomes, ack) = facts.next()? else {
            panic!("missing committed for {:?}", self.session);
        };
        assert_eq!(outcomes.len(), ids.len());
        for (id, &outcome) in ids.iter().zip(&outcomes) {
            assert!(outcome != Outcome::Stored || !missing.contains(id));
        }
        let ack = ack.unwrap();
        assert_eq!(
            ack,
            Message::Ack(
                ids.into_iter()
                    .zip(&outcomes)
                    .map(|(id, &outcome)| Ack { id, outcome })
                    .collect(),
            )
        );
        if stored {
            assert!(outcomes.iter().all(|&o| o == Outcome::Stored));
            t.wiring(
                "Push",
                "Result",
                if membership {
                    "receive.membership.true"
                } else {
                    "receive.membership.false"
                },
            );
            t.wiring("Push", "Input", "committed");
        }
        if outcomes.contains(&Outcome::RefusedCap) {
            assert!(!self.history.has_room(self.peer.node.device_id()));
            self.refused(facts);
        }
        Some((ack, stored))
    }
}
