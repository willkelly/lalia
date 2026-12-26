//! Follow the actual driver from Begin through each inner store reply,
//! transport handoff and Pair notification. A cut can leave a proper prefix.
use crate::wire::{Pages, Process};
use crate::{History, ROOMS, Room, Trace, id};
use lalia_core::sync::Inclusion;
use lalia_node::sync::Observation;
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync::pair::{self, Binding, Reason};
use lalia_proto::sync::walk::{Effect, Event};
use lalia_proto::sync::{Fingerprint, Key, Message, Outcome, Range, RecordBatch, Set, T};
use lalia_proto::trust::SyncScope;
use lalia_proto::wire::SignedEnvelope;
use std::collections::BTreeMap;
use std::task::Poll;

enum Input {
    Records(RecordBatch),
    OtherFrame,
    Sent,
    Fingerprint(Fingerprint),
    Children([Fingerprint; 2]),
    Keys(Vec<(Key, i64)>),
    Original(Option<SignedEnvelope>),
    Committed(Vec<Outcome>),
}

impl From<&Event> for Input {
    fn from(event: &Event) -> Self {
        match event {
            Event::Frame(Message::Records(batch)) => Self::Records(batch.clone()),
            Event::Frame(_) => Self::OtherFrame,
            Event::Sent => Self::Sent,
            Event::Fingerprint(fp) => Self::Fingerprint(*fp),
            Event::Children(fp) => Self::Children(*fp),
            Event::Keys(keys) => Self::Keys(keys.clone()),
            Event::Original(env) => Self::Original(env.clone()),
            Event::Committed(outcomes) => Self::Committed(outcomes.clone()),
        }
    }
}

enum Output {
    Read,
    Send(Message),
    Fingerprint(Range),
    Children([Range; 2]),
    Keys(Range, Option<Key>),
    Original(Key),
    Commit(RecordBatch, bool),
    Complete(SyncScope, bool),
}

impl From<&Effect> for Output {
    fn from(effect: &Effect) -> Self {
        match effect {
            Effect::Read => Self::Read,
            Effect::Send(frame) => Self::Send(frame.clone()),
            Effect::Fingerprint(r) => Self::Fingerprint(*r),
            Effect::Children(r) => Self::Children(*r),
            Effect::Keys(r, before) => Self::Keys(*r, *before),
            Effect::Original(key) => Self::Original(*key),
            Effect::Commit(input) => Self::Commit(input.batch.clone(), input.membership),
            Effect::Complete(done) => Self::Complete(done.scope, done.complete),
        }
    }
}

enum Fact {
    Begin(i64, Option<Output>),
    Input(Input),
    Result(Option<Output>),
    Write(Vec<u8>, usize, Poll<Result<usize, Option<Reason>>>),
    Done((DeviceId, AudienceId), pair::State, i64, SyncScope, bool),
}

#[derive(Default)]
pub(super) struct Log(Vec<(Binding, Fact)>);

impl Log {
    /// Whether these entries arrived in a single Records frame.
    pub(super) fn together(&self, first: EntryHash, second: EntryHash) -> bool {
        self.0.iter().any(|(_, fact)| {
            let Fact::Input(Input::Records(batch)) = fact else {
                return false;
            };
            let has = |hash| {
                batch
                    .records()
                    .iter()
                    .any(|e| entry_envelope_hash(e) == hash)
            };
            has(first) && has(second)
        })
    }

    pub(super) fn record(&mut self, _local: DeviceId, fact: &Observation<'_>) {
        use Observation as O;
        self.0.push(match fact {
            O::Begin(s, Ok((_, first))) => (s.binding, Fact::Begin(s.cut, Some(first.into()))),
            O::Begin(s, Err(_)) => (s.binding, Fact::Begin(s.cut, None)),
            O::WalkInput(s, _, event) => (s.binding, Fact::Input((*event).into())),
            O::WalkResult(s, _, Ok(next)) => (s.binding, Fact::Result(Some(next.into()))),
            O::WalkResult(s, _, Err(_)) => (s.binding, Fact::Result(None)),
            O::Write(s, bytes, offset, result) => {
                (s.binding, Fact::Write(bytes.to_vec(), *offset, *result))
            }
            O::PairInput(key, pair, facts, pair::Event::Done(b, scope, complete)) => (
                *b,
                Fact::Done(*key, pair.state(), facts.cut, *scope, *complete),
            ),
            _ => return,
        });
    }

    pub(super) fn check(
        self,
        process: &Process,
        replaced: Option<&Pages>,
        history: &History,
        t: &mut Trace,
    ) {
        let local = process.local;
        let mut streams = BTreeMap::<_, Vec<Fact>>::new();
        for (b, fact) in self.0 {
            assert_eq!(b.handle.peer, b.id.peer);
            streams.entry((b.handle, b.id)).or_default().push(fact);
        }
        let peer = history.peers.iter().find(|p| id(p.seed) == local).unwrap();
        let mut pages = BTreeMap::new();
        for ((handle, session), facts) in streams {
            // An outbound Open can be written before Begin. Push can use
            // the same stream after Done. Neither is a Walk send.
            let mut steps = facts.iter().skip_while(|f| matches!(f, Fact::Write(..)));
            let Some(Fact::Begin(cut, first)) = steps.next() else {
                assert!(facts.iter().all(|f| matches!(f, Fact::Write(..))));
                continue;
            };
            let Some(first) = first else { continue };
            let a = session.audience;
            let room = ROOMS.into_iter().find(|r| r.a() == a).unwrap();
            let (high, ready, rows) = pages.entry(a).or_insert_with(|| match replaced {
                Some(old) => old[&a].clone(),
                None => peer.node.inclusion_page(a, 0, 1000).unwrap(),
            });
            // A replaced store can have had work left.
            assert!(*ready || replaced.is_some());
            let end = facts
                .iter()
                .find_map(|f| match f {
                    Fact::Done(_, _, high, ..) => Some(*high),
                    _ => None,
                })
                .unwrap_or(*high);
            assert!((*cut..=*high).contains(&end));
            let walk = Walk {
                broke: process.broke(session),
                local,
                binding: Binding {
                    handle,
                    id: session,
                },
                history,
                room,
                rows,
                cut: *cut,
                end,
                replaced: replaced.is_some(),
            };
            walk.check(first, steps, t);
        }
    }
}

struct Walk<'a> {
    // A failed commit ended this session.
    broke: bool,
    local: DeviceId,
    binding: Binding,
    history: &'a History,
    room: Room,
    rows: &'a [Inclusion],
    cut: i64,
    end: i64,
    // An older copy replaced this store later.
    replaced: bool,
}

impl Walk<'_> {
    // An inclusion sequence is never reused. When the prefix is intact
    // and nothing in the requested range was added between the two cuts,
    // the final rows identify the exact read even across process restarts.
    fn keys(&self, r: Range, before: Option<Key>) -> Option<Vec<(Key, i64)>> {
        let prefix = self.rows.get(..usize::try_from(self.end).unwrap())?;
        if prefix.last().is_some_and(|row| row.sequence != self.end) {
            return None; // Withdrawal or relisting left a hole.
        }
        let mut keys = Vec::new();
        for row in prefix {
            if row.set == r.set() && r.contains(row.key) && before.is_none_or(|k| row.key < k) {
                if row.sequence > self.cut {
                    return None;
                }
                keys.push((row.key, row.sequence));
            }
        }
        keys.sort_unstable_by(|a, b| b.cmp(a));
        Some(keys)
    }

    fn fingerprint(&self, r: Range) -> Option<Fingerprint> {
        let keys = self.keys(r, None)?;
        let mut sum = [0u8; 2048];
        for (key, _) in &keys {
            let mut raw = [0; 2048];
            blake3::Hasher::new()
                .update(key.id().as_bytes())
                .finalize_xof()
                .fill(&mut raw);
            for (lane, add) in sum
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(raw.as_chunks::<2>().0)
            {
                *lane = u16::from_le_bytes(*lane)
                    .wrapping_add(u16::from_le_bytes(*add))
                    .to_le_bytes();
            }
        }
        Some(Fingerprint {
            count: keys.len().try_into().unwrap(),
            digest: *blake3::hash(&sum).as_bytes(),
        })
    }

    fn original(&self, env: &SignedEnvelope) -> Option<&Inclusion> {
        let hash = entry_envelope_hash(env);
        assert_eq!(env, self.history.envelope(self.room, hash));
        self.rows.iter().find(|row| row.key.id() == hash)
    }

    fn received(&self, batch: &RecordBatch, membership: bool) {
        // The transport indexes only whole Records frames by receiver-side
        // session. Partial deliveries and post-Done Records cannot qualify.
        let session = self.binding.id;
        let traffic = self.history.traffic_between(self.local, session.peer);
        assert!(!batch.records().is_empty());
        for env in batch.records() {
            let hash = entry_envelope_hash(env);
            match self.original(env) {
                Some(row) => assert_eq!(membership, row.set == Set::Membership),
                // Its commit failed, and it never arrived again.
                None => assert!(self.replaced || self.history.is_gone_record(self.room, hash)),
            }
            let wire = traffic.lock().unwrap();
            assert!(wire.sent(session, hash));
            assert!(!wire.pushed(session, hash));
        }
    }

    fn check<'a>(
        &self,
        mut effect: &'a Output,
        mut steps: impl Iterator<Item = &'a Fact>,
        t: &mut Trace,
    ) {
        let session = self.binding.id;
        let mut stored = false;
        // Every key it has read, with the sequence of that moment.
        let mut read = BTreeMap::new();
        loop {
            if let Output::Send(Message::Records(batch)) = effect {
                for env in batch.records() {
                    let (set, sequence) = read[&entry_envelope_hash(env)];
                    assert!(
                        set == Set::Membership || sequence <= self.cut,
                        "a walk sent a new record"
                    );
                }
            }
            if let Output::Complete(scope, complete) = effect {
                let done = steps.next();
                if done.is_none() && self.broke {
                    return; // The completion could not be saved.
                }
                let Some(Fact::Done(key, state, _, negotiated, finished)) = done else {
                    panic!("missing Pair Done for {session:?}");
                };
                assert_eq!(*key, (session.peer, session.audience));
                let pair::State::Open(start, pair::Stage::Walking) = state else {
                    panic!("Done outside a walking pair: {state:?}");
                };
                assert_eq!(start.binding, self.binding);
                assert_eq!(start.cut, self.cut);
                assert_eq!((negotiated, finished), (scope, complete));
                t.wiring("Walk", "Effect", "Complete");
                return;
            }
            if let Output::Send(frame) = effect
                && !written(frame, &mut steps)
            {
                return;
            }
            let Some(fact) = steps.next() else {
                // A Link loss can strand Read. A membership transaction
                // can cancel this binding instead of returning Committed.
                assert!(match effect {
                    Output::Read | Output::Commit(..) | Output::Original(_) => true,
                    // A further page waits for its own turn. The first one
                    // only fails at a key whose record was lost or moved.
                    Output::Keys(r, before) => before.is_some() || self.keys(*r, *before).is_none(),
                    Output::Send(_)
                    | Output::Fingerprint(_)
                    | Output::Children(_)
                    | Output::Complete(..) => false,
                });
                return;
            };
            let (Fact::Input(input), Some(Fact::Result(next))) = (fact, steps.next()) else {
                panic!("unpaired Walk input for {session:?}");
            };
            let Some(next) = next else { return };
            match (effect, input) {
                (Output::Read, Input::Records(batch)) => {
                    let Output::Commit(input, membership) = next else {
                        panic!("Records without Commit")
                    };
                    assert_eq!(batch, input);
                    self.received(batch, *membership);
                    t.wiring("Walk", "Effect", "Read");
                    t.wiring("Walk", "Event", "Frame");
                }
                (Output::Read, Input::OtherFrame) => {}
                (Output::Send(_), Input::Sent) => {
                    t.wiring("Walk", "Effect", "Send");
                    t.wiring("Walk", "Event", "Sent");
                    if stored {
                        t.wiring("Walk", "Effect", "Commit");
                        t.wiring("Walk", "Event", "Committed");
                        stored = false;
                    }
                }
                (Output::Commit(batch, _), Input::Committed(outcomes)) => {
                    let Output::Send(Message::Ack(acks)) = next else {
                        panic!("Committed without Ack")
                    };
                    assert_eq!(outcomes.len(), batch.records().len());
                    assert_eq!(acks.len(), outcomes.len());
                    let refused = outcomes.contains(&Outcome::RefusedCap);
                    assert!(!refused || !self.history.has_room(self.local));
                    // A duplicate can be Stored under an earlier origin.
                    // Require this exact transmission for the whole batch
                    // and wait for its Ack to finish before taking credit.
                    stored = true;
                    for ((env, &outcome), ack) in batch.records().iter().zip(outcomes).zip(acks) {
                        let row = self.original(env).unwrap();
                        assert_eq!((ack.id, ack.outcome), (row.key.id(), outcome));
                        if row.origin == Some(session) {
                            assert!(row.sequence > self.cut);
                            assert_eq!(outcome, Outcome::Stored);
                        } else {
                            stored = false;
                        }
                    }
                }
                (Output::Original(key), Input::Original(Some(env))) => {
                    assert_eq!(self.original(env).unwrap().key, *key);
                    t.wiring("Walk", "Effect", "Original");
                    t.wiring("Walk", "Event", "Original");
                }
                (Output::Fingerprint(r), Input::Fingerprint(fp)) => {
                    if let Some(expected) = self.fingerprint(*r) {
                        assert_eq!(*fp, expected);
                        t.wiring("Walk", "Effect", "Fingerprint");
                        t.wiring("Walk", "Event", "Fingerprint");
                    }
                }
                (Output::Children(ranges), Input::Children(children)) => {
                    if let [Some(lo), Some(hi)] = ranges.map(|r| self.fingerprint(r)) {
                        assert_eq!(*children, [lo, hi]);
                        t.wiring("Walk", "Effect", "Children");
                        t.wiring("Walk", "Event", "Children");
                    }
                }
                (Output::Keys(r, before), Input::Keys(keys)) => {
                    let set = r.set();
                    read.extend(keys.iter().map(|&(key, n)| (key.id(), (set, n))));
                    if let Some(mut expected) = self.keys(*r, *before) {
                        expected.truncate(T);
                        assert_eq!(*keys, expected);
                        t.wiring("Walk", "Effect", "Keys");
                        t.wiring("Walk", "Event", "Keys");
                    }
                }
                _ => panic!("wrong Walk response for {session:?}"),
            }
            effect = next;
        }
    }
}

fn written<'a>(frame: &Message, steps: &mut impl Iterator<Item = &'a Fact>) -> bool {
    let expected = frame.encode().unwrap();
    let mut accepted = 0;
    while accepted < expected.len() {
        let Some(fact) = steps.next() else {
            return false;
        };
        let Fact::Write(bytes, offset, result) = fact else {
            panic!("missing Walk write")
        };
        assert_eq!(*offset, accepted);
        assert_eq!(*bytes, expected);
        match result {
            Poll::Pending => continue,
            Poll::Ready(Err(_) | Ok(0)) => return false,
            Poll::Ready(Ok(n)) => {
                assert!(*n <= expected.len() - accepted);
                accepted += *n;
            }
        }
    }
    true
}
