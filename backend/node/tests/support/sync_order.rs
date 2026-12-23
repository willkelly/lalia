//! The comparison oracle uses signed hours and raw ids, never encoded keys
//! or directory rows from the store to decide which records are in a range.
use super::{K, Trace};
use hegel::{TestCase, generators as gs};
use lalia_core::CoreStore;
use lalia_core::observe::LiveWork;
use lalia_core::sync::Chunk;
use lalia_proto::ids::{AudienceId, EntryHash};
use lalia_proto::sync::{Hour, Key, Range, Set};

pub type Rank = (Option<i64>, [u8; 32]);
const LOW: i64 = i64::MIN.div_euclid(3_600_000);
const HIGH: i64 = 253_402_300_799_999_i64.div_euclid(3_600_000);

pub(super) fn key((hour, id): Rank) -> Key {
    let id = EntryHash::from_bytes(id);
    match hour {
        None => Key::Id(id),
        Some(h) => Key::Entry(Hour::new(h).unwrap(), id),
    }
}

fn bytes((hour, id): Rank) -> Vec<u8> {
    let mut raw = Vec::new();
    if let Some(h) = hour {
        let mut prefix = h.to_be_bytes();
        prefix[0] ^= 0x80;
        raw.extend(prefix);
    }
    raw.extend(id);
    raw
}

#[hegel::test(test_cases = 100, show_statistics = true)]
fn order_and_half_open_bounds(tc: TestCase) {
    let mut id = [0; 32];
    for word in id.as_chunks_mut::<8>().0 {
        *word = tc.draw(gs::integers::<u64>()).to_be_bytes();
    }
    let mut close = id;
    close[31] ^= 1;
    let h = tc.draw(gs::integers::<i64>().min_value(LOW).max_value(HIGH));
    for set in [Set::Membership, Set::Keys, Set::Entries] {
        let entries = set == Set::Entries;
        let rank = |hour, id| (entries.then_some(hour), id);
        let mut ranks = vec![
            rank(LOW, [0; 32]),
            rank(-1, [255; 32]),
            rank(0, [0; 32]),
            rank(h, id),
            rank(h, close),
            rank(HIGH, [255; 32]),
        ];
        ranks.sort();
        ranks.dedup();
        assert_eq!(set.minimum(), key(ranks[0]));
        let wrong = if entries {
            Key::Id(id.into())
        } else {
            Key::Entry(Hour::MIN, id.into())
        };
        assert!(Range::new(set, None, Some(wrong)).is_none());
        assert!(Range::new(set, Some(wrong), None).is_none());
        assert!(!Range::whole(set).contains(wrong));
        for &a in &ranks {
            let mut raw = bytes(a);
            assert_eq!(key(a).bytes(), raw);
            assert_eq!(Key::parse(set, &raw), Some(key(a)));
            assert_eq!(Key::parse(set, &raw[1..]), None);
            raw.push(0);
            assert_eq!(Key::parse(set, &raw), None);
            let below = Range::new(set, None, Some(key(a))).unwrap();
            let above = Range::new(set, Some(key(a)), None).unwrap();
            for &b in &ranks {
                assert_eq!(below.contains(key(b)), b < a);
                assert_eq!(above.contains(key(b)), b >= a);
                assert!(Range::whole(set).contains(key(b)));
                assert_eq!(key(a).cmp(&key(b)), a.cmp(&b));
                assert_eq!(key(a).bytes().cmp(&key(b).bytes()), a.cmp(&b));
                let range = Range::new(set, Some(key(a)), Some(key(b)));
                assert_eq!(range.is_some(), a <= b);
                if let Some(r) = range {
                    for &x in &ranks {
                        assert_eq!(r.contains(key(x)), a <= x && x < b);
                    }
                }
            }
        }
    }
    for hour in [LOW - 1, HIGH + 1] {
        assert_eq!(Key::parse(Set::Entries, &bytes((Some(hour), id))), None);
    }
}

// Sum the complete slice in wider integers. No incremental mutations,
// subtraction, stored aggregates or production chunk boundaries.
pub(super) fn lanes(ranks: &[Rank]) -> Vec<u8> {
    let mut totals = [0u64; 1024];
    for (_, id) in ranks {
        let mut raw = [0; 2048];
        let mut input = blake3::Hasher::new();
        input.update(id);
        input.finalize_xof().fill(&mut raw);
        for (i, sum) in totals.iter_mut().enumerate() {
            *sum += u64::from(raw[2 * i]) + 256 * u64::from(raw[2 * i + 1]);
        }
    }
    totals
        .into_iter()
        .flat_map(|n| u16::try_from(n % 65536).unwrap().to_le_bytes())
        .collect()
}

pub(super) fn measured<T>(store: &CoreStore, read: impl FnOnce() -> T) -> (T, LiveWork) {
    store.start_live_measurement().unwrap();
    let result = read();
    let work = store.finish_live_measurement().unwrap();
    assert!(work.max_statement_rows <= 1000, "{work:?}");
    assert!(work.max_statement_vm_steps <= 64_000, "{work:?}");
    (result, work)
}

fn seek(store: &CoreStore, chat: AudienceId, set: Set, at: Key) -> (Option<Chunk>, Option<Chunk>) {
    let db = store.sync().unwrap();
    let (pair, work) = measured(store, || db.neighbours(chat, set, at).unwrap());
    assert!(work.max_statement_vm_steps > 0);
    assert_eq!(
        work.rows,
        u64::from(pair.0.is_some()) + u64::from(pair.1.is_some())
    );
    pair
}

/// Follow only the observed lower bounds. A missing, repeated or backwards
/// successor must not silently truncate a directory.
pub(super) fn directory(store: &CoreStore, chat: AudienceId, set: Set) -> Vec<Chunk> {
    let mut rows = Vec::new();
    let (mut current, mut next) = seek(store, chat, set, set.minimum());
    if let Some(first) = current.take() {
        assert_eq!(first.lower, set.minimum());
        rows.push(first);
    }
    while let Some(expected) = next {
        assert!(rows.last().unwrap().lower < expected.lower);
        (current, next) = seek(store, chat, set, expected.lower);
        assert_eq!(current.as_ref(), Some(&expected));
        rows.push(expected);
    }
    rows
}

pub(super) fn state(rows: &[Chunk]) -> &'static str {
    match rows.len() {
        0 => "empty",
        1 => "sole",
        _ => "multi",
    }
}

pub(super) struct Readback {
    range: Range,
    work: LiveWork,
    cursors: Vec<Key>,
}

impl Readback {
    /// The caller checked the same directory before and after the reads.
    /// Count boundary chunks once, even for two bounds in a single row.
    pub(super) fn observe(self, trace: &mut Trace, rows: &[Chunk], sorted: &[Rank]) {
        let dir = state(rows);
        let lo = self.range.lower();
        let hi = self.range.upper();
        let mut partials = 0;
        let mut wholes = 0;
        let mut fetched = 0;
        let mut start = 0;
        for (i, row) in rows.iter().enumerate() {
            let end = start + usize::try_from(row.count).unwrap();
            let upper = rows.get(i + 1).map(|r| r.lower);
            if hi.is_none_or(|h| h > row.lower) && lo.zip(upper).is_none_or(|(l, u)| l < u) {
                if lo.is_some_and(|l| l > row.lower)
                    || hi.is_some_and(|h| upper.is_none_or(|u| h < u))
                {
                    partials += 1;
                    fetched += sorted[start..end]
                        .iter()
                        .filter(|&&r| {
                            lo.is_none_or(|l| key(r) >= l) && hi.is_none_or(|h| key(r) < h)
                        })
                        .count();
                } else {
                    wholes += 1;
                }
            }
            start = end;
        }
        assert_eq!(start, sorted.len());
        assert!(partials <= 2);
        // A whole range reads only directory rows. For a subrange allow
        // both boundary seeks and the successor of the lower bound.
        if lo.is_none() && hi.is_none() {
            assert_eq!(self.work.rows, u64::try_from(rows.len()).unwrap());
            trace.same("range", dir, "whole");
        } else if lo == hi {
            assert!(self.cursors.is_empty());
            trace.same("range", dir, "emptyInterval");
        } else {
            assert!(
                self.work.rows <= u64::try_from(fetched + wholes + 3).unwrap(),
                "{:?}",
                self.work
            );
            if rows.iter().skip(1).any(|row| {
                (lo == Some(row.lower) || hi == Some(row.lower))
                    && sorted
                        .binary_search_by_key(&row.lower, |&r| key(r))
                        .is_err()
            }) {
                trace.same("range", dir, "unoccupiedSeparator");
            } else if partials == 1 && fetched > 0 {
                trace.same("range", dir, "onePartial");
            } else if partials == 2 {
                trace.same(
                    "range",
                    dir,
                    if wholes > 0 {
                        "wholeBetween"
                    } else {
                        "twoPartials"
                    },
                );
            }
        }
        // Each nonfinal page is witnessed by another checked, nonempty
        // fetch at its exclusive cursor. The final empty probe is mandatory.
        if self.cursors.is_empty() {
            trace.observed("S", "cursor", "start", "empty", "end");
        }
        assert!(self.cursors.windows(2).all(|w| w[0] > w[1]));
        for i in 0..self.cursors.len() {
            let (from, event, to) = match (i == 0, i + 1 == self.cursors.len()) {
                (true, true) => ("start", "onePage", "end"),
                (true, false) => ("start", "firstNonfinal", "more"),
                (false, false) => ("more", "nextNonfinal", "more"),
                (false, true) => ("more", "final", "end"),
            };
            trace.observed("S", "cursor", from, event, to);
        }
    }
}

pub fn check_range(
    store: &CoreStore,
    chat: AudienceId,
    set: Set,
    sorted: &[Rank],
    lower: Option<Rank>,
    upper: Option<Rank>,
    limit: usize,
) -> Readback {
    let start = lower.map_or(0, |l| sorted.partition_point(|&x| x < l));
    let end = upper.map_or(sorted.len(), |u| sorted.partition_point(|&x| x < u));
    let expected = &sorted[start..end];
    let range = Range::new(set, lower.map(key), upper.map(key)).unwrap();
    assert_eq!(
        (range.set(), range.lower(), range.upper()),
        (set, lower.map(key), upper.map(key))
    );
    let db = store.sync().unwrap();
    let (got, work) = measured(store, || db.fingerprint(chat, range).unwrap());
    assert_eq!(got.count, u64::try_from(expected.len()).unwrap());
    assert_eq!(&got.digest, blake3::hash(&lanes(expected)).as_bytes());
    if lower.is_none() && upper.is_none() {
        // Only directory rows can be needed for the whole set.
        assert!(work.rows <= got.count.div_ceil(500), "{work:?}");
        assert!(work.max_statement_vm_steps > 0);
    }
    let mut cursor = None;
    let mut cursors = Vec::new();
    let mut first_steps = None;
    for page in expected.rchunks(limit).chain([&[][..]]) {
        let (rows, work) = measured(store, || db.keys(chat, range, cursor, limit).unwrap());
        for &(key, sequence) in rows.first().into_iter().chain(rows.last()) {
            let there = db.inclusions(chat, sequence - 1, 1).unwrap();
            assert_eq!((there[0].key, there[0].sequence), (key, sequence));
        }
        let actual: Vec<_> = rows.into_iter().map(|(key, _)| key).collect();
        assert_eq!(
            actual,
            page.iter().rev().copied().map(key).collect::<Vec<_>>()
        );
        assert_eq!(work.rows, u64::try_from(page.len()).unwrap());
        assert_eq!(work.max_statement_rows, work.rows);
        assert!(
            (1..=64_000).contains(&work.max_statement_vm_steps),
            "{work:?}"
        );
        if let Some(&last) = actual.last() {
            first_steps.get_or_insert(work.total_vm_steps);
            cursors.push(last);
            cursor = Some(last);
        } else if expected.len() > 2 * K {
            // Even at the end of a long equal-hour run a seek to the
            // exhausted suffix costs less than reading the first full page.
            assert!(work.total_vm_steps < first_steps.unwrap(), "{work:?}");
        }
    }
    Readback {
        range,
        work,
        cursors,
    }
}

/// `lengths` comes from the input schedule. Separators are pinned at split
/// time and can outlive the particular key that first occupied the boundary.
pub fn check_directory(
    store: &CoreStore,
    chat: AudienceId,
    set: Set,
    sorted: &[Rank],
    lengths: &[usize],
    separators: &[Rank],
) -> Readback {
    assert!(sorted.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(lengths.iter().sum::<usize>(), sorted.len());
    assert_eq!(lengths.len().saturating_sub(1), separators.len());
    let first = ((set == Set::Entries).then_some(LOW), [0; 32]);
    let mut at = 0;
    let (mut row, mut next) = seek(store, chat, set, key(first));
    for (i, &n) in lengths.iter().enumerate() {
        let chunk = row.take().unwrap();
        let floor = if i == 0 { first } else { separators[i - 1] };
        assert_eq!(chunk.lower, key(floor));
        assert_eq!(chunk.count, u64::try_from(n).unwrap());
        assert!(floor <= sorted[at]);
        if i > 0 {
            assert!(sorted[at - 1] < floor);
        }
        assert_eq!(chunk.state, lanes(&sorted[at..at + n]));
        for rank in [sorted[at], sorted[at + n - 1]] {
            let found = seek(store, chat, set, key(rank));
            assert_eq!(found.0.as_ref(), Some(&chunk));
            assert_eq!(found.1, next);
        }
        at += n;
        if let Some(&separator) = separators.get(i) {
            let found = seek(store, chat, set, key(separator));
            assert_eq!(next, found.0);
            (row, next) = found;
        }
    }
    assert_eq!((row, next), (None, None));
    check_range(store, chat, set, sorted, None, None, K)
}
