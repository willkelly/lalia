//! 09:28–09:32. Report total latency; gate time outside SQLite commits.
use lalia_core::observe::{CHECKPOINT_PAGES, WalCommit, WalMeasurement};
use lalia_proto::ids::AudienceId;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::time::{Duration, Instant};

const N: i32 = 256;
pub const LIMIT: Duration = Duration::from_millis(50);

// A sibling may be waiting on another writer. Clip each interval to the
// command timer and take the union: PASSIVE runs inside tx.commit.
pub fn outside(m: &WalMeasurement, start: Instant, elapsed: Duration) -> Duration {
    let end = start + elapsed;
    let mut spans = Vec::new();
    for c in &m.commits {
        for span in [&c.commit_interval, &c.passive_interval]
            .into_iter()
            .flatten()
        {
            assert!(span.start <= span.end);
            if span.start < end && span.end > start {
                spans.push((start.max(span.start), end.min(span.end)));
            }
        }
    }
    spans.sort_unstable();
    let mut cursor = start;
    let mut outside = Duration::ZERO;
    for (a, b) in spans {
        outside += a.saturating_duration_since(cursor);
        cursor = cursor.max(b);
    }
    outside + (end - cursor)
}

pub fn p99<T: Copy>(sorted: &[T]) -> T {
    sorted[99 * sorted.len() / 100]
}

#[must_use]
#[derive(Debug, Default)]
pub struct Totals {
    pub max_lock_us: u64,
    pub initial_bytes: u64,
    pub bound_bytes: u64,
    final_bytes: u64,
    outside_p99_us: u64,
    outside_max_us: u64,
}

impl Totals {
    // Multi-stage workloads collect all results before asserting the verdict.
    pub fn within_budget(&self) -> bool {
        self.final_bytes <= self.initial_bytes.max(self.bound_bytes)
            && u128::from(self.outside_p99_us) <= LIMIT.as_micros()
            && u128::from(self.outside_max_us) <= LIMIT.as_micros()
    }
}

pub fn node(m: &WalMeasurement, expected: &[(AudienceId, usize)], commands: usize) -> Totals {
    let writes = m
        .commits
        .iter()
        .filter(|c| c.chat.is_none() && c.frames > 0 && c.commit_interval.is_some())
        .count();
    writeln!(
        std::io::stderr().lock(),
        "WAL commands={commands} observed={writes}"
    )
    .unwrap();
    let totals = check(m, expected);
    assert!(m.start.is_some());
    assert!(
        writes >= commands,
        "timed {commands} writes but observed {writes} commits"
    );
    totals
}

// Use the same inclusive rank as p99. Keep indices in recording order so
// the transaction before a selected commit is its actual predecessor.
fn tail<T: Ord>(values: impl Iterator<Item = (usize, T)>) -> Vec<usize> {
    let mut rows: Vec<_> = values.collect();
    rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    rows.truncate(rows.len().div_ceil(100));
    rows.into_iter().map(|(i, _)| i).collect()
}

fn duration(c: &WalCommit) -> Option<u64> {
    c.commit_us?.checked_add(c.passive_us)
}

fn outside_lock(c: &WalCommit) -> Option<u64> {
    c.lock_us?.checked_sub(duration(c)?)
}

// Attribute an own commit only when exactly one foreground write fits.
// The gate uses the clipped union even when ownership is ambiguous.
#[must_use]
pub fn commands(
    m: &WalMeasurement,
    chat: AudienceId,
    calls: impl IntoIterator<Item = (Instant, Duration)>,
) -> Vec<Duration> {
    let live: Vec<_> = m
        .commits
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let span = c.commit_interval.as_ref()?;
            (c.chat.is_none() && c.frames > 0).then_some((i, span))
        })
        .collect();
    let mut residuals = Vec::new();
    let mut matched = 0;
    let mut out = std::io::stderr().lock();
    for (i, (start, elapsed)) in calls.into_iter().enumerate() {
        let residual = outside(m, start, elapsed);
        residuals.push(residual);
        let end = start + elapsed;
        let first = live.partition_point(|(_, span)| span.start < start);
        let last = live.partition_point(|(_, span)| span.end <= end);
        if last != first + 1 {
            writeln!(
                out,
                "WAL call={} chat={chat:?} elapsed_us={} union_us={} residual_us={} residual_ns={} own_only_us=ambiguous other_commit_us=ambiguous candidates={}",
                i + 1,
                elapsed.as_micros(),
                (elapsed - residual).as_micros(),
                residual.as_micros(),
                residual.as_nanos(),
                last.saturating_sub(first)
            )
            .unwrap();
            continue;
        }
        matched += 1;
        let (index, span) = live[first];
        let own_only = elapsed - (span.end - span.start);
        let other = own_only - residual;
        let c = &m.commits[index];
        let gap = index
            .checked_sub(1)
            .and_then(|prev| m.commits[prev].commit_interval.as_ref())
            .and_then(|prev| span.start.checked_duration_since(prev.end))
            .map(|d| d.as_micros());
        writeln!(out,
            "WAL call={} chat={chat:?} tx={} elapsed_us={} union_us={} pre_commit_us={} commit_us={:?} passive_us={} own_only_us={} other_commit_us={} residual_us={} residual_ns={} frames={} gap_us={gap:?}",
            i+1, index+1, elapsed.as_micros(), (elapsed-residual).as_micros(), span.start.saturating_duration_since(start).as_micros(),
            c.commit_us, c.passive_us, own_only.as_micros(), other.as_micros(), residual.as_micros(), residual.as_nanos(), c.frames).unwrap();
    }
    writeln!(
        out,
        "WAL calls={} matched={matched} chat={chat:?} residual_max={:?}",
        residuals.len(),
        residuals.iter().max()
    )
    .unwrap();
    residuals
}

// Print the complete summary and the tails before checking any limit.
// Frame counts describe the work. Gate lock latency and WAL bytes directly.
fn report(m: &WalMeasurement) -> Totals {
    let mut selected = BTreeSet::new();
    for worker in [None, Some(true), Some(false)] {
        selected.extend(tail(m.commits.iter().enumerate().filter_map(|(i, c)| {
            worker
                .is_none_or(|w| w == c.chat.is_some())
                .then_some((i, duration(c)?))
        })));
    }
    selected.extend(tail(
        m.commits
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((i, c.lock_us?))),
    ));
    selected.extend(tail(
        m.commits
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((i, outside_lock(c)?))),
    ));
    selected.extend(tail(
        m.commits.iter().enumerate().map(|(i, c)| (i, c.frames)),
    ));
    let mut out = std::io::stderr().lock();
    let mut turns = BTreeMap::new();
    let mut previous = None;
    let mut locks = Vec::new();
    let mut outside_locks = Vec::new();
    let mut commits = Vec::new();
    let mut max_chunk = 0;
    let mut max_tx = 0;
    let mut max_checkpoint = 0;
    let mut checkpoints = 0;
    let mut totals = Totals::default();
    let mut prior = m.start.as_ref().map_or(0, |s| s.backfilled);
    for (i, c) in m.commits.iter().enumerate() {
        if let Some(us) = duration(c) {
            commits.push(us);
        }
        let turn = c.chat.map(|chat| {
            let n = turns.entry(chat).or_insert(0usize);
            *n += 1;
            *n
        });
        if let Some(lock) = c.lock_us {
            locks.push(lock);
            max_chunk = max_chunk.max(c.frames);
            outside_locks.push(outside_lock(c).unwrap_or_default());
        }
        max_tx = max_tx.max(c.frames);
        if c.frames > 0 && c.frames == c.log {
            prior = 0;
        }
        if let Some((_, done)) = c.passive {
            max_checkpoint = max_checkpoint.max(done.saturating_sub(prior));
            checkpoints += 1;
            prior = done;
        }
        if selected.contains(&i) || c.frames > N {
            let gap = c
                .commit_interval
                .as_ref()
                .zip(previous)
                .and_then(|(span, end)| span.start.checked_duration_since(end))
                .map(|d| d.as_micros());
            writeln!(out,
                "WAL tx_id={} chat={:?} turn={turn:?} frames={} log={} lock_us={:?} commit_us={:?} passive_us={} outside_us={:?} gap_us={gap:?}",
                i+1, c.chat, c.frames, c.log, c.lock_us, c.commit_us, c.passive_us, outside_lock(c)).unwrap();
        }
        previous = c.commit_interval.as_ref().map(|span| span.end);
    }
    if let (Some(start), Some(end)) = (&m.start, &m.end) {
        totals.initial_bytes = start.bytes;
        totals.final_bytes = end.bytes;
        totals.bound_bytes = 32 + u64::try_from(N + max_tx).unwrap() * (24 + start.page_size);
        writeln!(out,
            "WAL tx={} max_frames={max_tx} chunk={max_chunk} checkpoints={checkpoints} max_backfill={max_checkpoint} bytes={}->{} bound={}",
            m.commits.len(), start.bytes, end.bytes, totals.bound_bytes).unwrap();
    }
    commits.sort_unstable();
    if let Some(max) = commits.last() {
        writeln!(
            out,
            "SQLite commits including PASSIVE n={} p99_us={} max_us={max}",
            commits.len(),
            p99(&commits)
        )
        .unwrap();
    }
    locks.sort_unstable();
    outside_locks.sort_unstable();
    if let Some(&max) = locks.last() {
        totals.max_lock_us = max;
        totals.outside_p99_us = p99(&outside_locks);
        totals.outside_max_us = *outside_locks.last().unwrap();
        writeln!(
            out,
            "rebuild locks n={} p99_us={} max_us={max} outside_max_us={} outside_p99_us={}",
            locks.len(),
            p99(&locks),
            totals.outside_max_us,
            totals.outside_p99_us
        )
        .unwrap();
    }
    totals
}

pub fn check(m: &WalMeasurement, expected: &[(AudienceId, usize)]) -> Totals {
    let totals = report(m);
    assert_eq!(CHECKPOINT_PAGES, N);
    let mut counts = BTreeMap::new();
    let (mut log, mut done) = m.start.as_ref().map_or((0, 0), |s| (s.log, s.backfilled));
    assert!((0..=log).contains(&done) && log - done < N);
    for c in &m.commits {
        assert_eq!(c.lock_us.is_some(), c.chat.is_some());
        assert_eq!(c.passive.is_some(), c.passive_interval.is_some());
        if let Some(chat) = c.chat {
            *counts.entry(chat).or_insert(0) += 1;
            let lock = c.lock_us.unwrap();
            let commit = c.commit_us.unwrap().checked_add(c.passive_us).unwrap();
            let span = c.commit_interval.as_ref().unwrap();
            let measured = u64::try_from((span.end - span.start).as_micros()).unwrap();
            assert!(
                measured.abs_diff(commit) <= 1,
                "commit {commit} us, interval {measured} us"
            );
            assert!(lock >= commit);
        }
        assert!(c.frames >= 0);
        if c.frames > 0 && log == done {
            (log, done) = (0, 0);
        }
        log = log.checked_add(c.frames).unwrap();
        assert_eq!(c.log, log);
        if let Some((end, backfilled)) = c.passive {
            assert_eq!((end, backfilled), (log, log));
            let pages = backfilled - done;
            assert!(pages <= N + c.frames);
            done = backfilled;
        }
        assert!(log - done < N);
    }
    assert_eq!(counts, expected.iter().copied().collect());
    assert_eq!(m.start.is_some(), m.end.is_some());
    if let (Some(start), Some(end)) = (&m.start, &m.end) {
        assert_eq!((log, done), (end.log, end.backfilled));
        assert_eq!(start.page_size, end.page_size);
        assert!(start.page_size.is_power_of_two() && (512..=65536).contains(&start.page_size));
        assert!(m.commits.iter().any(|c| c.frames > 0));
    } else {
        assert!(
            m.commits
                .iter()
                .all(|c| c.frames == 0 && c.passive.is_none())
        );
    }
    totals
}
