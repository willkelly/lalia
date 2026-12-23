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
use std::collections::VecDeque;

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

/// What one end saved and when. A record without a sequence is older than
/// every cut.
#[derive(Default)]
struct Log {
    sequences: BTreeMap<Key, i64>,
    received: BTreeSet<Key>,
}

impl Log {
    fn add(&mut self, key: Key, received: bool) {
        let high = self.sequences.values().max().copied().unwrap_or(0);
        self.sequences.entry(key).or_insert(high + 1);
        if received {
            self.received.insert(key);
        }
    }
}

/// Records that one end saves in one commit while the walk runs, before a
/// frame of this number is on its way.
struct Save {
    frame: usize,
    at: usize,
    rows: Vec<(Key, SignedEnvelope)>,
}

/// Which wraps each entry needs. They were saved before it.
type Needs = BTreeMap<Key, Vec<Key>>;

#[derive(Default)]
struct During {
    logs: [Log; 2],
    saves: VecDeque<Save>,
    needs: Needs,
    seen: BTreeSet<&'static str>,
}

impl During {
    fn save(&mut self, frame: usize, pages: &mut [Page; 2], set: Option<Set>) {
        while let Some(save) = self.saves.pop_front_if(|s| s.frame <= frame) {
            if set == Some(Set::Keys) && self.needs.contains_key(&save.rows.last().unwrap().0) {
                self.seen.insert("insideKeys");
            }
            for (key, env) in save.rows {
                if pages[save.at].insert(key, env).is_none() {
                    self.logs[save.at].add(key, false);
                }
            }
        }
    }

    fn receive(&mut self, at: usize, page: &mut Page, key: Key, env: SignedEnvelope) {
        let missing = |k: &&Key| !page.contains_key(k);
        let missing: Vec<_> = self
            .needs
            .get(&key)
            .into_iter()
            .flatten()
            .filter(missing)
            .collect();
        assert!(missing.is_empty(), "{key:?} came before {missing:?}");
        if page.insert(key, env).is_none() {
            self.logs[at].add(key, true);
        }
    }
}

/// Answer both walks from their own page until both are complete.
fn walk(ends: &mut [Side; 2], pages: &mut [Page; 2], during: &mut During) -> Cost {
    let mut cost = Cost::default();
    let mut at = None;
    let still = during.saves.is_empty();
    let mut frame = 0;
    let mut arrived = [BTreeSet::new(), BTreeSet::new()];
    loop {
        if ends.iter().all(|s| matches!(s.work, Work::Complete(_))) {
            assert!(at.is_none() && during.saves.is_empty());
            return cost;
        }
        let i = usize::from(matches!(ends[0].work, Work::Read | Work::Complete(_)));
        let work = std::mem::replace(&mut ends[i].work, Work::Read);
        if let Work::Send(msg) = &work {
            if let Message::Done { complete } = msg {
                assert!(*complete && at.is_none());
                assert!(ends.iter().all(|s| s.walk.ranges().is_empty()));
                // Later saves are for push alone.
                frame = usize::MAX;
            } else if still {
                observe(i, msg, &mut at, pages, &mut cost);
            } else if let Message::Records(batch) = msg {
                let cut = ends[i].start.cut;
                let sequences = &during.logs[i].sequences;
                let new = |k: &Key| sequences.get(k).is_some_and(|&n| n > cut);
                assert!(
                    pages[i]
                        .iter()
                        .all(|(k, env)| !new(k) || !batch.records().contains(env)),
                    "a walk sent a new record"
                );
            }
            during.save(frame, pages, ends[0].walk.ranges().last().map(|r| r.set()));
            frame = frame.saturating_add(1);
        }
        let page = &mut pages[i];
        let log = &during.logs[i];
        let input = match work {
            Work::Fingerprint(r) => Input::Fingerprint(summary(&within(page, r))),
            Work::Children(r) => Input::Children(r.map(|r| summary(&within(page, r)))),
            Work::Keys(r, before) => {
                let below = |k: &Key| before.is_none_or(|b| *k < b);
                let mut all = within(page, r).into_iter().filter(below);
                let rows: Vec<_> = (&mut all)
                    .take(T)
                    .map(|k| (k, log.sequences.get(&k).copied().unwrap_or(1)))
                    .collect();
                let cut = ends[i].start.cut;
                let new = rows.iter().filter(|row| row.1 > cut).count();
                if i == 0 && r.set() == Set::Entries && rows.len() == T && new > 0 {
                    during.seen.insert("newFillsPage");
                    let old = |k: Key| log.sequences.get(&k).is_none_or(|&n| n <= cut);
                    if all.any(old) {
                        during.seen.insert("oldBelow");
                    }
                }
                Input::Keys(rows)
            }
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
                    // The walk sends each record once. This end can have it
                    // only if it was saved here meanwhile.
                    assert!(arrived[i].insert(key), "{key:?} came twice");
                    let cut = ends[i].start.cut;
                    let saved = during.logs[i].sequences.get(&key);
                    assert!(!page.contains_key(&key) || saved.is_some_and(|&n| n > cut));
                    during.receive(i, page, key, env);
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
            let cost = walk(&mut ends, &mut pages, &mut During::default());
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

const OVERTAKE: [evidence::Observation; 3] = [
    ["R", "overtake", "keys", "newKey", "pushed"],
    ["R", "overtake", "page", "onlyNewFirst", "nextPage"],
    ["R", "overtake", "page", "oldBelowNew", "sent"],
];

/// Commands save a new key and posts under it, before any frame of the
/// walk. Others come from a third device that has what one end lacks. A post
/// never arrives before its key, and in the end both have everything.
#[test]
fn a_new_key_never_arrives_after_its_posts() {
    evidence::owning("reducer-overtake", 100, &OVERTAKE, |tc, t| {
        let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
        let body = group(tc.draw(gs::integers::<u32>()));
        let a = body.id();
        let mut pages = [Page::new(), Page::new()];
        let mut during = During::default();
        let cut = 1_000;
        let mut next = 0;
        let mut fresh = |hour| {
            next += 1;
            sized_entry(a, below(2), next, hour, 32)
        };
        // Old posts at both ends, at L alone and at H alone. The last one is
        // the last commit before the cut.
        for sides in [&[0, 1][..], &[0], &[1]] {
            for _ in 0..below(4) + usize::from(sides.len() == 1) {
                let (key, env) = fresh(i64::try_from(below(3)).unwrap());
                for &i in sides {
                    pages[i].insert(key, env.clone());
                    during.logs[i].sequences.insert(key, cut);
                }
            }
        }
        let missing: [Vec<_>; 2] = [0, 1].map(|i| {
            let only = pages[1 - i]
                .iter()
                .filter(|(k, _)| !pages[i].contains_key(k));
            only.map(|(k, env)| (*k, env.clone())).collect()
        });
        let mut saves = Vec::new();
        for (at, rows) in missing.into_iter().enumerate() {
            if !rows.is_empty() && below(4) == 0 {
                let frame = below(12);
                saves.push(Save { frame, at, rows });
            }
        }
        for n in 0..1 + below(3) {
            let seq = 9 * u64::try_from(n).unwrap() + 1;
            let mut rows: Vec<_> = (0..1 + below(3))
                .map(|i| control(a, below(2), 100_000 + seq + u64::try_from(i).unwrap(), 32))
                .collect();
            let wraps: Vec<_> = rows.iter().map(|row| row.0).collect();
            // A page of T keys, and one more than two of them.
            let count = pick(&tc, &[1, 1, 2, T - 1, T, T + 1, 2 * T + 1]);
            // New posts are mostly later than all the old ones.
            let hour = pick(&tc, &[0, 5, 5, 5]);
            for _ in 0..count {
                let (key, env) = fresh(hour);
                during.needs.insert(key, wraps.clone());
                rows.push((key, env));
            }
            saves.push(Save {
                frame: below(12),
                at: below(2),
                rows,
            });
        }
        saves.sort_by_key(|save| save.frame);
        during.saves = saves.into();
        let mut ends = [0, 1].map(|i| Side::new(i, &body, false, cut));
        let [low, high] = &mut ends;
        full(low, high, &mut Trace::default());
        walk(&mut ends, &mut pages, &mut during);
        // Each end now pushes what its own log holds after the cursor.
        for (i, side) in ends.iter().enumerate() {
            let Work::Complete(done) = &side.work else {
                panic!("the walk did not complete")
            };
            assert!(done.complete);
            let session = side.start.binding.id;
            let log = &during.logs[i];
            let mut rows: Vec<_> = log.sequences.iter().map(|(k, n)| (*n, *k)).collect();
            rows.retain(|(n, key)| {
                let origin = log.received.contains(key).then_some(session);
                *n > done.push.cursor() && done.push.due(origin, key_set(*key))
            });
            rows.sort_unstable();
            for (_, key) in rows {
                let env = pages[i][&key].clone();
                during.receive(1 - i, &mut pages[1 - i], key, env);
            }
        }
        assert!(pages[0].keys().eq(pages[1].keys()));
        for (cell, row) in ["insideKeys", "newFillsPage", "oldBelow"]
            .iter()
            .zip(OVERTAKE)
        {
            if during.seen.contains(cell) {
                let [part, axis, before, event, after] = row;
                t.observed(part, axis, before, event, after);
            }
        }
    });
}

fn key_set(key: Key) -> Set {
    match key {
        Key::Id(_) => Set::Keys,
        Key::Entry(..) => Set::Entries,
    }
}
