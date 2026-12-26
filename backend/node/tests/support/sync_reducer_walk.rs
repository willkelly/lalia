//! Walk boundary: store responses are facts. A third source can fill in
//! missing rows on L between Select and the next key read. No store credit.
use super::*;
use lalia_proto::sync::walk::{Effect as Work, Event as Input, Walk};
use lalia_proto::sync::{Fingerprint, Hour, Key, Message, Range, Set};

#[path = "sync_reducer_rounds.rs"]
mod rounds;
#[path = "sync_reducer_push.rs"]
mod transfer;

/// Keys of records from before every cut.
fn saved(keys: Vec<Key>) -> Input {
    Input::Keys(keys.into_iter().map(|key| (key, 1)).collect())
}

struct Side {
    local: DeviceId,
    trust: Trust,
    keeper: Keeper,
    pair: Pair,
    walk: Walk,
    work: Work,
    start: Start,
}

impl Side {
    fn new(i: usize, body: &DmBody, control: bool, cut: i64) -> Self {
        let local = DEVICES[i];
        let peer = DEVICES[1 - i];
        let audience = body.id();
        let mut trust = trust_for(local);
        let witness = sign_attestation(&seed_sk(SEEDS[0]), audience).unwrap();
        let mark = control.then(|| (DEVICES[0], seed_member(1)));
        trust
            .restore_dm(audience, body.clone(), [witness], mark)
            .unwrap();
        Self::open(local, peer, audience, trust, INITIAL.0, cut)
    }

    fn open(
        local: DeviceId,
        peer: DeviceId,
        audience: AudienceId,
        trust: Trust,
        head: Head,
        cut: i64,
    ) -> Self {
        assert_eq!(Head::current(&trust), Some(head));
        let mut k = keeper(local, &trust);
        let handle = hello(&mut k, peer, START, head, &[]);
        let id = Session {
            peer,
            audience,
            start: START,
            counter: 1,
        };
        let start = Start {
            binding: Binding { handle, id },
            head,
            cut,
            observed: cut / 2,
        };
        let o = Open {
            opener: local.min(peer),
            audience,
            start: START,
            counter: 1,
            covers: 0,
        };
        let mut pair = Pair::new(&k, peer, audience);
        let facts = Facts {
            keeper: &k,
            trust: &trust,
            cut,
            observed: cut / 2,
            ready: Ok(true),
        };
        let (event, expected) = if local < peer {
            (Event::Trigger, Effect::Open(start, o))
        } else {
            (Event::Open(handle, o), Effect::Accept(start))
        };
        assert_eq!(pair.step(&facts, event), [expected]);
        assert_eq!(pair.state(), State::Open(start, Stage::Walking));
        let (walk, work) = Walk::begin(start, &k, &trust).unwrap();
        assert_eq!(walk.ranges(), [Range::whole(Set::Membership)]);
        Self {
            local,
            trust,
            keeper: k,
            pair,
            walk,
            work,
            start,
        }
    }

    fn step(&mut self, input: Input, ranges: &[Range]) {
        self.work = self.walk.step(&self.trust, input).unwrap();
        assert_eq!(self.walk.ranges(), ranges);
    }

    fn frame(&mut self, message: Message, ranges: &[Range]) {
        assert!(matches!(self.work, Work::Read), "{:?}", self.work);
        self.step(Input::Frame(message), ranges);
    }

    fn send(&mut self, expected: Message, ranges: &[Range]) -> Message {
        let Work::Send(message) = &self.work else {
            panic!("expected {expected:?}, saw {:?}", self.work)
        };
        assert_eq!(message, &expected);
        let message = Message::decode(&message.encode().unwrap()).unwrap();
        assert_eq!(message, expected);
        self.step(Input::Sent, ranges);
        message
    }

    fn check_completion(&self, full: bool, complete: bool) {
        self.check_proof(full, complete, full);
    }

    fn check_proof(&self, full: bool, complete: bool, proof: bool) {
        let Work::Complete(c) = &self.work else {
            panic!("missing completion: {:?}", self.work)
        };
        assert_eq!(c.complete, complete);
        assert_eq!(
            c.scope,
            if full {
                SyncScope::Full
            } else {
                SyncScope::Controls
            }
        );
        assert_eq!(c.full_cut, proof.then_some(self.start.cut));
        assert_eq!(
            c.clean_through,
            (full && complete).then_some(self.start.observed)
        );
        assert_eq!(c.push.cursor(), self.start.cut);
        assert!(c.push.ready());
        assert!(c.push.due(None, Set::Membership));
        assert_eq!(c.push.due(None, Set::Entries), full);
        assert!(!c.push.due(Some(self.start.binding.id), Set::Membership));
    }

    fn reject(
        &mut self,
        msg: Message,
        trace: &mut Trace,
        axis: &'static str,
        before: &'static str,
        event: &'static str,
    ) {
        let stack = self.walk.ranges().to_vec();
        assert!(
            matches!(self.work, Work::Read)
                || matches!((&self.work, &msg), (Work::Original(_), Message::End(r)) if stack.last()==Some(r))
        );
        assert!(matches!(
            self.walk.step(&self.trust, Input::Frame(msg)),
            Err(Reason::Protocol)
        ));
        assert_eq!(self.walk.ranges(), stack);
        trace.observed("RD", axis, before, event, "protocol");
    }
}

// Distinct summary labels for the supplied sets. The reducer only
// compares labels and counts; no production range or aggregation code.
fn summary(keys: &[Key]) -> Fingerprint {
    let mut hash = blake3::Hasher::new();
    for &k in keys {
        let id = match k {
            Key::Id(id) => id,
            Key::Entry(h, id) => {
                hash.update(&h.value().to_be_bytes());
                id
            }
        };
        hash.update(id.as_bytes());
    }
    Fingerprint {
        count: u64::try_from(keys.len()).unwrap(),
        digest: *hash.finalize().as_bytes(),
    }
}

fn select(l: &mut Side, h: &mut Side, ranges: &[Range], local: Fingerprint) {
    let r = *ranges.last().unwrap();
    assert!(matches!(l.work, Work::Fingerprint(x) if x == r));
    l.step(Input::Fingerprint(local), ranges);
    let msg = l.send(Message::Select(r, local), ranges);
    h.frame(msg, ranges);
    assert!(matches!(h.work, Work::Fingerprint(x) if x == r));
}

fn equal(
    l: &mut Side,
    h: &mut Side,
    stack: &[Range],
    next: &[Range],
    keys: &[Key],
    trace: &mut Trace,
) {
    let fp = summary(keys);
    select(l, h, stack, fp);
    h.step(Input::Fingerprint(fp), &stack[..stack.len() - 1]);
    let reply = h.send(Message::Equal, next);
    l.frame(reply, next);
    trace.observed("R", "select", "pending", "equal", "settled");
}

fn rows(set: Set, n: usize, salt: u8) -> Vec<Key> {
    (0..n)
        .rev()
        .map(|i| {
            let mut raw = [salt; 32];
            raw[0] = if i < n / 2 { 0 } else { 255 };
            raw[1..3].copy_from_slice(&u16::try_from(i).unwrap().to_be_bytes());
            raw[3] = u8::from(set == Set::Entries);
            let id = EntryHash::from_bytes(raw);
            if set == Set::Entries {
                Key::Entry(if i < n / 2 { Hour::MIN } else { Hour::MAX }, id)
            } else {
                Key::Id(id)
            }
        })
        .collect()
}

fn split(l: &mut Side, h: &mut Side, set: Set, keys: &[Key], mask: [bool; 2], trace: &mut Trace) {
    let whole = [Range::whole(set)];
    let next = if set == Set::Keys {
        vec![Range::whole(Set::Entries)]
    } else {
        vec![]
    };
    let mut half = [0; 32];
    half[0] = 128;
    let mid = if set == Set::Entries {
        let first = i64::MIN.div_euclid(3_600_000);
        let last = 253_402_300_799_999_i64.div_euclid(3_600_000);
        Key::Entry(
            Hour::new(first + (last - first + 1) / 2).unwrap(),
            EntryHash::from_bytes([0; 32]),
        )
    } else {
        Key::Id(EntryHash::from_bytes(half))
    };
    let halves = [
        Range::new(set, None, Some(mid)).unwrap(),
        Range::new(set, Some(mid), None).unwrap(),
    ];
    let groups = [
        &keys[keys.len() - keys.len() / 2..],
        &keys[..keys.len() - keys.len() / 2],
    ];
    let remote = groups.map(summary);
    let local = std::array::from_fn(|i| if mask[i] { summary(&[]) } else { remote[i] });
    select(l, h, &whole, summary(&[]));
    h.step(Input::Fingerprint(summary(keys)), &whole);
    assert!(matches!(h.work, Work::Children(r) if r == halves));
    h.step(Input::Children(remote), &whole);
    let msg = h.send(Message::Split(remote), &whole);
    l.frame(msg, &whole);
    assert!(matches!(l.work, Work::Children(r) if r == halves));
    trace.observed(
        "R",
        "select",
        "pending",
        if set == Set::Entries {
            "unequal257Hour"
        } else {
            "unequal257Prefix"
        },
        "split",
    );
    let mut stack: Vec<_> = (0..2).filter(|&i| mask[i]).map(|i| halves[i]).collect();
    l.step(Input::Children(local), &stack);
    let after = if stack.is_empty() { &next } else { &stack };
    let difference = l.send(Message::Difference(mask), after);
    h.frame(difference, after);
    let event = match mask {
        [false, false] => "neitherDifferent",
        [true, false] => "lowOnly",
        [false, true] => "highOnly",
        [true, true] => "bothDifferent",
    };
    trace.observed(
        "R",
        "select",
        "split",
        event,
        if stack.is_empty() {
            "settled"
        } else {
            "pending"
        },
    );
    while let Some(&r) = stack.last() {
        let after = if stack.len() == 1 {
            &next[..]
        } else {
            &stack[..1]
        };
        equal(
            l,
            h,
            &stack,
            after,
            groups[usize::from(r == halves[1])],
            trace,
        );
        stack.pop();
    }
}

fn ids(l: &mut Side, h: &mut Side, set: Set, keys: Vec<Key>, trace: &mut Trace) {
    let r = Range::whole(set);
    let next = if set == Set::Keys {
        vec![Range::whole(Set::Entries)]
    } else {
        vec![]
    };
    select(l, h, &[r], summary(&[]));
    h.step(Input::Fingerprint(summary(&keys)), &[r]);
    assert!(matches!(h.work, Work::Keys(x,None) if x == r));
    h.step(saved(keys.clone()), &[r]);
    let msg = h.send(Message::Ids(keys.clone()), &[r]);
    l.frame(msg, &[r]);
    assert!(matches!(l.work, Work::Keys(x,None) if x == r));
    let event = match keys.len() {
        1 => "unequalOne",
        255 => "unequal255",
        256 => "unequal256",
        n => panic!("unexpected count {n}"),
    };
    trace.observed("R", "select", "pending", event, "ids");
    let full = keys.len() == 256;
    let cursor = keys.last().copied();
    l.step(
        saved(keys),
        if full { std::slice::from_ref(&r) } else { &[] },
    );
    if full {
        assert!(matches!(l.work, Work::Keys(x,c) if x == r && c == cursor));
        // The next public read must have consumed the common page through
        // its lowest key. Empty input here must settle exactly this range.
        trace.observed("R", "merge", "comparing", "common", "comparing");
        l.step(Input::Keys(vec![]), &[]);
        assert!(matches!(l.work, Work::Send(Message::End(x)) if x == r));
        trace.observed("R", "merge", "comparing", "exhausted", "settled");
    }
    let msg = l.send(Message::End(r), &next);
    h.frame(msg, &next);
    trace.observed("R", "select", "ids", "end", "settled");
}

#[test]
fn aligned_ranges_and_done() {
    evidence::histories("walk", 100, |tc, trace| {
        let salt = tc.draw(gs::integers::<u8>());
        let direct = tc.draw(gs::booleans());
        let body = if direct {
            DmBody::direct(network(), [seed_member(1), seed_member(2)]).unwrap()
        } else {
            group(u32::from(salt))
        };
        let marked = if direct { 2 } else { pick(&tc, &[0, 1, 2]) };
        let full = marked == 2;
        let mut l = Side::new(
            0,
            &body,
            marked == 0,
            tc.draw(gs::integers::<i64>().min_value(1).max_value(600)),
        );
        let mut h = Side::new(
            1,
            &body,
            marked == 1,
            tc.draw(gs::integers::<i64>().min_value(1).max_value(600)),
        );
        let witness = record_id(&sign_attestation(&seed_sk(SEEDS[0]), body.id()).unwrap());
        equal(
            &mut l,
            &mut h,
            &[Range::whole(Set::Membership)],
            &[],
            &[Key::Id(witness)],
            trace,
        );
        trace.observed(
            "R",
            "stage",
            "start",
            if direct { "directDM" } else { "groupDM" },
            "membership",
        );
        let scope = |i| {
            if i == marked {
                SyncScope::Controls
            } else {
                SyncScope::Full
            }
        };
        let msg = l.send(Message::Scope(scope(0)), &[]);
        h.frame(msg, &[]);
        let next = if full {
            vec![Range::whole(Set::Keys)]
        } else {
            vec![]
        };
        let msg = h.send(Message::Scope(scope(1)), &next);
        l.frame(msg, &next);
        if full {
            trace.observed("R", "stage", "membership", "mutualFull", "control");
            for set in [Set::Keys, Set::Entries] {
                let n = pick(&tc, &[1, 255, 256, 257, 257]);
                let keys = rows(set, n, salt);
                if n == 257 {
                    split(
                        &mut l,
                        &mut h,
                        set,
                        &keys,
                        [tc.draw(gs::booleans()), tc.draw(gs::booleans())],
                        trace,
                    );
                } else {
                    ids(&mut l, &mut h, set, keys, trace);
                }
                let (from, to) = if set == Set::Keys {
                    ("control", "entries")
                } else {
                    ("entries", "done")
                };
                trace.observed("R", "stage", from, "settled", to);
            }
        } else {
            trace.observed("R", "stage", "membership", "lesserControls", "done");
        }
        let msg = l.send(Message::Done { complete: true }, &[]);
        assert!(matches!(l.work, Work::Read));
        trace.observed("R", "done", "waiting", "lSent", "waiting");
        h.frame(msg, &[]);
        assert!(matches!(
            h.work,
            Work::Send(Message::Done { complete: true })
        ));
        trace.observed("R", "done", "waiting", "hReceived", "waiting");
        let reply = h.send(Message::Done { complete: true }, &[]);
        h.check_completion(full, true);
        trace.observed("R", "done", "waiting", "hReplyHandedOff", "complete");
        l.frame(reply, &[]);
        l.check_completion(full, true);
        trace.observed("R", "done", "waiting", "lReplyReceived", "complete");
        let peer = l.start.binding.id;
        if full {
            assert!(l.trust.rights(peer.peer, peer.audience).reads);
            assert!(matches!(&l.work,Work::Complete(c) if c.full_cut==Some(l.start.cut)));
            trace.observed("R", "qualify", "undecided", "cleanReader", "proof");
        }
        trace.observed("R", "stage", "done", "clean", "push");
        rounds::history(&tc, trace);
    });
}

#[test]
fn reject_unsettled_or_discontinuous_ranges() {
    fn stack_fault(tc: &TestCase, trace: &mut Trace) {
        let body = group(u32::from(tc.draw(gs::integers::<u16>())));
        let mut h = Side::new(
            1,
            &body,
            false,
            tc.draw(gs::integers::<i64>().min_value(1).max_value(500)),
        );
        let r = Range::whole(Set::Membership);
        let other = Range::whole(Set::Keys);
        let witness = record_id(&sign_attestation(&seed_sk(SEEDS[0]), body.id()).unwrap());
        let fp = summary(&[Key::Id(witness)]);
        let fault = pick(tc, &[0, 1, 2, 3, 4, 5, 6, 7]);
        if fault == 1 {
            h.reject(
                Message::Scope(SyncScope::Full),
                trace,
                "stack",
                "pending",
                "leaveNonempty",
            );
            return;
        }
        h.frame(Message::Select(r, fp), &[r]);
        assert!(matches!(h.work, Work::Fingerprint(x) if x == r));
        h.step(Input::Fingerprint(fp), &[]);
        h.send(Message::Equal, &[]);
        if fault == 2 {
            h.reject(Message::End(r), trace, "stack", "settled", "unexpectedEnd");
            return;
        }
        if fault == 3 {
            h.reject(
                Message::Scope(SyncScope::None),
                trace,
                "scope",
                "negotiating",
                "invalidScope",
            );
            return;
        }
        if fault == 7 {
            h.frame(Message::Scope(SyncScope::Controls), &[]);
            h.send(Message::Scope(SyncScope::Full), &[]);
            h.frame(Message::Done { complete: false }, &[]);
            h.send(Message::Done { complete: true }, &[]);
            h.check_completion(false, false);
            trace.observed("RD", "done", "waiting", "mismatchedStatus", "incomplete");
            return;
        }
        h.frame(Message::Scope(SyncScope::Full), &[]);
        h.send(Message::Scope(SyncScope::Full), &[other]);
        let keys = rows(
            Set::Keys,
            if fault == 0 {
                257
            } else {
                pick(tc, &[1, 255, 256])
            },
            tc.draw(gs::integers::<u8>()),
        );
        h.frame(Message::Select(other, summary(&[])), &[other]);
        assert!(matches!(h.work, Work::Fingerprint(x) if x == other));
        h.step(Input::Fingerprint(summary(&keys)), &[other]);
        if fault == 0 {
            let mut middle = [0; 32];
            middle[0] = 128;
            let edge = Some(Key::Id(EntryHash::from_bytes(middle)));
            let stack = [
                Range::new(Set::Keys, None, edge).unwrap(),
                Range::new(Set::Keys, edge, None).unwrap(),
            ];
            assert!(matches!(h.work, Work::Children(x) if x == stack));
            let children = [summary(&keys[129..]), summary(&keys[..129])];
            h.step(Input::Children(children), &[other]);
            h.send(Message::Split(children), &[other]);
            h.frame(Message::Difference([true, true]), &stack);
            h.reject(
                Message::Select(stack[0], summary(&[])),
                trace,
                "stack",
                "pending",
                "wrongTop",
            );
            return;
        }
        assert!(matches!(h.work, Work::Keys(x,None) if x == other));
        h.step(saved(keys.clone()), &[other]);
        h.send(Message::Ids(keys.clone()), &[other]);
        match fault {
            4 => h.reject(Message::End(r), trace, "stack", "ids", "wrongEnd"),
            5 => {
                h.frame(Message::Request(vec![keys[0]]), &[other]);
                assert!(matches!(h.work, Work::Original(k) if k == keys[0]));
                h.reject(Message::End(other), trace, "stack", "ids", "earlyEnd");
            }
            _ => h.reject(
                Message::Done { complete: true },
                trace,
                "round",
                "waiting",
                "wrongStage",
            ),
        }
    }

    evidence::histories("walk_defensive", 100, |tc, trace| {
        stack_fault(&tc, trace);
        rounds::invalid(&tc, trace);
    });
}
