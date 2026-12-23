//! The cost of a walk. A round trip or a commit per record makes a first
//! sync far too slow (§5), so the way two sets interleave must not matter.
//!
//! For each range that ends in an Ids page, with l records only at L and h
//! only at H, each direction packs its records into as few frames as T and
//! the frame size allow. Small records need ceil(l / T) and ceil(h / T)
//! batches, and h needs one Request, because a page has at most T keys.
//! A batch is one commit and two frames, Records and Ack. Select, Ids and
//! End are three more frames.
//!
//! A walk compares two sets here: wraps and seals, then entries. In total,
//! with s splits (three frames each), at most s + 2 ranges end in Equal (two
//! frames) or in a page. So D differing small records take at most
//! D / T + 2(s + 2) batches and 2D / T + 11s + 16 frames.
use super::*;
use hegel::{Hegel, Settings};
use lalia_proto::ids::EventId;
use lalia_proto::seal::{HistorySealBody, sign_history_seal};
use lalia_proto::sender_keys::{DOMAIN_KEY_WRAP, KeyWrapBody};

const T: usize = 256;

#[derive(Default)]
struct Cost {
    frames: usize,
    batches: [usize; 2],
    splits: usize,
    leaves: usize,
}

/// The range L selected last, and what both sides held at that moment.
struct Selected {
    range: Range,
    only: [Page; 2],
    remote: usize,
    // Per direction: keys moved so far, highest first, and their batches.
    moved: [Vec<Key>; 2],
    batches: [usize; 2],
    requested: Vec<Key>,
    requests: usize,
}

fn within(page: &Page, r: Range) -> Vec<Key> {
    keys(page).into_iter().filter(|&k| r.contains(k)).collect()
}

fn packed(page: &Page) -> usize {
    let mut batches = 0;
    let mut batch = RecordBatch::default();
    for env in page.values().rev() {
        if batches == 0 || !batch.push(env).unwrap() {
            batches += 1;
            batch = RecordBatch::default();
            assert!(batch.push(env).unwrap());
        }
    }
    batches
}

impl Selected {
    fn new(range: Range, pages: &[Page; 2]) -> Self {
        let only = [0, 1].map(|i| {
            within(&pages[i], range)
                .into_iter()
                .filter(|k| !pages[1 - i].contains_key(k))
                .map(|k| (k, pages[i][&k].clone()))
                .collect()
        });
        Self {
            range,
            only,
            remote: within(&pages[1], range).len(),
            moved: Default::default(),
            batches: [0; 2],
            requested: vec![],
            requests: 0,
        }
    }

    fn equal(&self) -> bool {
        self.only.iter().all(Page::is_empty)
    }

    fn settled(&self) {
        for (moved, only) in self.moved.iter().zip(&self.only) {
            assert_eq!(moved, &keys(only));
        }
        assert_eq!(self.requested, keys(&self.only[1]));
        let sizes = self.only.each_ref().map(Page::len);
        let bound = self.only.each_ref().map(packed);
        assert!(
            self.batches.iter().zip(bound).all(|(&n, max)| n <= max),
            "{:?}: {sizes:?} records in {:?} batches, not {bound:?}",
            self.range.set(),
            self.batches
        );
        assert!(
            self.requests <= usize::from(sizes[1] > 0),
            "{} requests for {} records",
            self.requests,
            sizes[1]
        );
    }
}

fn observe(from: usize, msg: &Message, at: &mut Option<Selected>, pages: &[Page; 2], c: &mut Cost) {
    c.frames += 1;
    if let Message::Select(r, _) = msg {
        assert!(at.replace(Selected::new(*r, pages)).is_none());
        return;
    }
    let s = at.as_mut().expect("a selected range");
    match msg {
        Message::Equal => {
            assert!(s.equal());
            c.leaves += 1;
            *at = None;
        }
        Message::Split(_) => assert!(!s.equal() && s.remote > T),
        Message::Difference(_) => {
            c.splits += 1;
            *at = None;
        }
        Message::Ids(ids) => {
            assert!(!s.equal() && s.remote <= T);
            assert_eq!(ids.len(), s.remote);
        }
        Message::Request(keys) => {
            s.requested.extend(keys);
            s.requests += 1;
        }
        Message::Records(batch) => {
            let by_id: BTreeMap<_, _> = s.only[from].keys().map(|k| (k.id(), *k)).collect();
            let sent = batch.records().iter().map(|env| by_id[&record_id(env)]);
            s.moved[from].extend(sent);
            s.batches[from] += 1;
        }
        Message::Ack(_) => {}
        Message::End(r) => {
            assert_eq!(*r, s.range);
            s.settled();
            c.leaves += 1;
            for (n, batches) in c.batches.iter_mut().zip(s.batches) {
                *n += batches;
            }
            *at = None;
        }
        Message::Open(_)
        | Message::Select(..)
        | Message::Superseded(_)
        | Message::Scope(_)
        | Message::Done { .. } => panic!("unexpected {msg:?}"),
    }
}

/// Answer both walks from their own page until L is ready to say Done.
fn walk(ends: &mut [Side; 2], pages: &mut [Page; 2]) -> Cost {
    let mut cost = Cost::default();
    let mut at = None;
    loop {
        let i = usize::from(matches!(ends[0].work, Work::Read));
        let work = std::mem::replace(&mut ends[i].work, Work::Read);
        if let Work::Send(msg) = &work {
            if let Message::Done { complete } = msg {
                assert!(*complete && i == 0 && at.is_none());
                assert!(matches!(ends[1].work, Work::Read));
                assert!(ends.iter().all(|s| s.walk.ranges().is_empty()));
                return cost;
            }
            observe(i, msg, &mut at, pages, &mut cost);
        }
        let page = &mut pages[i];
        let input = match work {
            Work::Fingerprint(r) => Input::Fingerprint(summary(&within(page, r))),
            Work::Children(r) => Input::Children(r.map(|r| summary(&within(page, r)))),
            Work::Keys(r, before) => Input::Keys(
                within(page, r)
                    .into_iter()
                    .filter(|&k| before.is_none_or(|b| k < b))
                    .take(T)
                    .collect(),
            ),
            Work::Original(k) => Input::Original(page.get(&k).cloned()),
            Work::Commit(receive) => {
                let a = ends[i].start.binding.id.audience;
                let records = receive.batch.records().to_vec();
                let outcomes = vec![Outcome::Stored; records.len()];
                for env in records {
                    let key = if let Ok(e) = ends[i].trust.entry(a, &env) {
                        Key::Entry(e.hour(), e.id())
                    } else {
                        Key::Id(ends[i].trust.control(a, &env).unwrap().id())
                    };
                    assert!(page.insert(key, env).is_none());
                }
                Input::Committed(outcomes)
            }
            Work::Send(msg) => {
                let msg = Message::decode(&msg.encode().unwrap()).unwrap();
                let peer = &mut ends[1 - i];
                assert!(matches!(peer.work, Work::Read));
                peer.work = peer.walk.step(&peer.trust, Input::Frame(msg)).unwrap();
                Input::Sent
            }
            Work::Read | Work::Complete(_) => panic!("unexpected {work:?}"),
        };
        let s = &mut ends[i];
        s.work = s.walk.step(&s.trust, input).unwrap();
    }
}

/// A wrap or a seal of about this many bytes.
fn control(a: AudienceId, author: usize, seq: u64, size: usize) -> (Key, SignedEnvelope) {
    let key = seed_sk(SEEDS[author]);
    let mut key_id = [0; 16];
    key_id[..8].copy_from_slice(&seq.to_be_bytes());
    let env = if seq.is_multiple_of(3) {
        // One sealed entry takes 52 bytes.
        let sealed = (EventId::from_bytes(key_id), EntryHash::from_bytes([13; 32]));
        let body = HistorySealBody {
            network_id: network(),
            audience_id: a,
            revoked_device: DEVICES[3],
            chunk_index: Some(0),
            sealed_entries: vec![sealed; size / 52 + 1],
        };
        sign_history_seal(&key, &body)
    } else {
        let body = KeyWrapBody {
            network_id: network(),
            audience_id: a,
            sender_device: DEVICES[author],
            recipient_device: DEVICES[1 - author],
            key_id: KeyId::from_bytes(key_id),
            ephemeral_pub: common::seed_enc_pub(12),
            ciphertext: vec![8; size].into(),
        };
        SignedEnvelope::sign(&key, DOMAIN_KEY_WRAP, &body)
    }
    .unwrap();
    (Key::Id(record_id(&env)), env)
}

/// Give each record, in key order, to L, H or both by a repeated pattern of
/// runs. A single run leaves one side empty or both equal.
fn draw(tc: &TestCase, a: AudienceId, set: Set) -> ([Page; 2], bool) {
    let large = tc.draw(gs::integers::<u8>().max_value(4)) == 0;
    let n = if large {
        tc.draw(gs::integers::<usize>().min_value(1).max_value(24))
    } else {
        let around = pick(tc, &[1, 8, T, T, 2 * T, 2 * T, 3 * T, 4 * T]);
        around + tc.draw(gs::integers::<usize>().max_value(2)) - 1
    };
    let hours = pick(tc, &[1, 1, 2, 50]);
    let all: Page = (0..n)
        .map(|i| {
            let size = if large {
                pick(tc, &[32, 100_000, 250_000])
            } else {
                32
            };
            let seq = u64::try_from(i + 1).unwrap();
            let hour = i64::try_from(i % hours).unwrap();
            if set == Set::Keys {
                control(a, i % 2, seq, size)
            } else {
                sized_entry(a, i % 2, seq, hour, size)
            }
        })
        .collect();
    let mut pattern = vec![];
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(5)) {
        let place = pick(tc, &[1, 2, 3]);
        let run = pick(tc, &[1, 1, 1, 1, 2, T - 1, T, T + 1]);
        pattern.extend(std::iter::repeat_n(place, run));
    }
    let pages = [1, 2].map(|side| {
        all.iter()
            .rev()
            .zip(pattern.iter().cycle())
            .filter(|&(_, place)| place & side != 0)
            .map(|((k, env), _)| (*k, env.clone()))
            .collect()
    });
    (pages, large)
}

#[test]
fn batches_follow_the_difference_and_not_its_pattern() {
    Hegel::new(|tc| {
        let body = group(tc.draw(gs::integers::<u32>()));
        let ([mut l, mut h], large_control) = draw(&tc, body.id(), Set::Keys);
        let ([low, high], large_entry) = draw(&tc, body.id(), Set::Entries);
        l.extend(low);
        h.extend(high);
        let mut union = l.clone();
        union.extend(h.clone());
        let differing = 2 * union.len() - l.len() - h.len();
        // The same two sets with the roles of L and H exchanged.
        for mut pages in [[l.clone(), h.clone()], [h, l]] {
            let mut ends = [0, 1].map(|i| Side::new(i, &body, false, 1));
            let [low, high] = &mut ends;
            full(low, high, &mut Trace::default());
            let cost = walk(&mut ends, &mut pages);
            assert!(pages.iter().all(|p| p.keys().eq(union.keys())));
            assert!(cost.leaves <= cost.splits + 2);
            if !large_control && !large_entry {
                let batches: usize = cost.batches.iter().sum();
                assert!(batches <= differing / T + 2 * (cost.splits + 2));
                assert!(cost.frames <= 2 * differing / T + 11 * cost.splits + 16);
            }
        }
    })
    .settings(Settings::new().test_cases(100))
    .run();
}
