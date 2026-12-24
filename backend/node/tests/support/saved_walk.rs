//! A fixed workload with no intervening writes to this chat. Count the
//! original rows, including marks, independently of the cursor and cap.
use crate::timing;
use lalia_core::{
    CoreStore, EntryVisits, RebuildWork, RebuildWorker, StepWorkerOutcome, SystemClock,
    WorkerObservation,
};
use lalia_proto::ids::AudienceId;
use std::io::Write;
use std::time::{Duration, Instant};

// T1 v2: phase 1 classifies capped memberships. Phase 2 spends one
// shared budget on all keys. Only completed keys release their credits.
#[derive(Clone, Copy, Debug, Default)]
pub struct Turn {
    pub arrivals: usize,
    pub probes: usize,
    pub history: usize,
    pub drained: usize,
    pub held: usize,
    pub finished: usize,
    pub marks: usize,
    pub obsolete: usize,
    pub discarded: usize,
    pub stale: usize,
}

pub fn classify(arrivals: usize, held: usize) -> Turn {
    Turn {
        arrivals,
        held,
        ..Turn::default()
    }
}

// Join the per-chat turn numbers in the WAL log to the verified plan.
// Runs with the same work can differ in outstanding progress credits.
pub fn report_plan(chat: AudienceId, plan: &[Turn]) {
    use std::io::Write;
    let work = |t: &Turn| (t.arrivals, t.probes, t.history, t.drained, t.finished);
    let mut first = 1;
    let mut out = std::io::stderr().lock();
    for run in plan.chunk_by(|a, b| work(a) == work(b)) {
        let last = first + run.len() - 1;
        writeln!(
            out,
            "WAL plan chat={chat:?} turns={first}..={last} (A,P,H,D,finished)={:?}",
            work(&run[0])
        )
        .unwrap();
        first = last + 1;
    }
}

// Static fixtures know the last membership of each key. Lay their
// history and drain intervals on a number line cut at multiples of K.
// Never stage a key whose first read falls exactly on the next turn.
pub fn folds(k: usize, keys: impl IntoIterator<Item = (usize, usize, usize)>) -> Vec<Turn> {
    with_probes(k, keys.into_iter().map(|(h, d, c)| (h, d, c, false)))
}

pub fn with_probes(
    k: usize,
    keys: impl IntoIterator<Item = (usize, usize, usize, bool)>,
) -> Vec<Turn> {
    let mut turns = Vec::new();
    let mut pos = 0usize;
    let mut credits = 0;
    for (rows, candidates, owed, probe) in keys {
        assert!(rows > 0 && candidates <= rows);
        if probe {
            pos += 1;
            turns.resize(pos.div_ceil(k), Turn::default());
            turns.last_mut().unwrap().probes += 1;
        }
        let end = pos + rows;
        let staged = rows > k - pos % k;
        let stop = end + if staged { candidates } else { 0 };
        turns.resize(stop.div_ceil(k), Turn::default());
        for (i, turn) in turns.iter_mut().enumerate().skip(pos / k) {
            let overlap = |a: usize, b: usize| b.min((i + 1) * k).saturating_sub(a.max(i * k));
            turn.history += overlap(pos, end);
            turn.drained += overlap(end, stop);
        }
        let last = turns.last_mut().unwrap();
        last.finished += 1;
        last.held += owed;
        credits += owed;
        pos = stop;
    }
    assert_eq!(turns.len(), pos.div_ceil(k));
    for turn in &mut turns {
        credits -= turn.held;
        turn.held = credits;
    }
    assert_eq!(credits, 0);
    turns
}

fn counts(v: EntryVisits) -> [u64; 4] {
    [v.arrivals, v.probes, v.history, v.drained]
}

impl Turn {
    pub fn check(self, metrics: &WorkerObservation, chat: AudienceId, k: usize) {
        let actual = counts(metrics.last_chunk_visits);
        let want = [self.arrivals, self.probes, self.history, self.drained]
            .map(|x| u64::try_from(x).unwrap());
        assert_eq!(actual, want, "T1 A,P,H,D for {chat:?}");
        assert_eq!(metrics.last_chunk_processed_entries, self.arrivals);
        assert_eq!(metrics.last_chunk_rows_scanned, self.arrivals);
        assert!(self.discarded + self.obsolete + self.stale <= k);
        assert_eq!(metrics.last_chunk_discarded_candidates, self.discarded);
        assert_eq!(metrics.last_chunk_obsolete_keys, self.obsolete);
        assert_eq!(metrics.last_chunk_stale_items, self.stale);
        assert!(self.arrivals <= k && actual[1..].iter().sum::<u64>() <= u64::try_from(k).unwrap());
        assert_eq!(
            metrics.last_chunk_entry_visits,
            usize::try_from(actual.iter().sum::<u64>()).unwrap()
        );
        assert_eq!(
            metrics.chats.get(&chat).map_or(0, |c| c.held),
            u64::try_from(self.held).unwrap()
        );
    }
}

#[derive(Debug, Default)]
pub struct Work {
    pub entry_visits: usize,
    visits: [u64; 4],
    marks: u64,
    pub vm_steps: u64,
    pub run_vm_steps: u64,
    max_write_lock_us: u64,
    max_turn_percent: u64,
    pub timing: timing::Totals,
}

impl Work {
    fn turn(
        &mut self,
        worker: &mut RebuildWorker,
        store: &mut CoreStore,
        chat: AudienceId,
        expected: Turn,
        k: usize,
    ) -> (Option<(i64, i64)>, Duration) {
        let start = Instant::now();
        let (result, _) = worker.step_once(store, &SystemClock);
        let elapsed = start.elapsed();
        let metrics = worker.observation(store).unwrap();
        let run = store.chat_run_state(chat).unwrap().unwrap();
        let cursor = run.next.map(|next| (next, run.cap));
        match result {
            StepWorkerOutcome::Progressed { chat: c, .. } if c == chat => assert!(cursor.is_some()),
            StepWorkerOutcome::Finished { chat: c, .. } if c == chat => {
                assert!(cursor.is_none());
                // Multi-chat fixtures walk the next selected sibling separately.
                if store.pending_rebuild_chats().unwrap().is_empty() {
                    assert_eq!(
                        worker.step_once(store, &SystemClock).0,
                        StepWorkerOutcome::Idle
                    );
                }
            }
            _ => panic!("expected a rebuild turn for {chat:?}, got {result:?}"),
        }
        self.record(&metrics, EntryVisits::default(), expected, chat, k);
        (cursor, elapsed)
    }

    pub fn record(
        &mut self,
        metrics: &WorkerObservation,
        before: EntryVisits,
        expected: Turn,
        chat: AudienceId,
        k: usize,
    ) {
        expected.check(metrics, chat, k);
        self.max_turn_percent = self.max_turn_percent.max(metrics.check_turn_cost());
        self.marks += u64::try_from(expected.marks).unwrap();
        for (total, n) in self
            .visits
            .iter_mut()
            .zip(counts(metrics.last_chunk_visits))
        {
            *total += n;
        }
        let initial = counts(before);
        let cumulative = counts(metrics.total_visits);
        assert_eq!(
            self.visits,
            std::array::from_fn(|i| cumulative[i] - initial[i])
        );
        assert_eq!(metrics.total_entry_visits, cumulative.iter().sum::<u64>());
        self.entry_visits += metrics.last_chunk_entry_visits;
        self.vm_steps += metrics.last_chunk_vm_steps;
        self.max_write_lock_us = self.max_write_lock_us.max(metrics.last_chunk_write_lock_us);
    }

    pub fn within_budget(&self, total: usize) -> bool {
        assert_eq!(self.max_write_lock_us, self.timing.max_lock_us);
        let [a, p, h, d] = self.visits;
        assert_eq!(a, u64::try_from(total).unwrap());
        assert_eq!(self.entry_visits, usize::try_from(a + p + h + d).unwrap());
        let m = self.marks;
        m <= a && p <= m && d <= h && h <= a + m && a + p + h + d <= 2 * a + m + p + d
    }

    // C13: even a long item's history must now be paged.
    pub fn finish(&mut self, run: RebuildWork) {
        const K: u64 = 1_000;
        self.run_vm_steps = run.total_vm_steps;
        assert!(
            self.vm_steps > 0 && self.vm_steps <= run.total_vm_steps,
            "P4 {self:?} {run:?}"
        );
        assert!(
            (1..=64 * K).contains(&run.max_non_history_vm_steps),
            "C13 {run:?}"
        );
        assert!(run.max_history_steps_per_row <= 64, "C13 {run:?}");
        let limit = 64 * K;
        assert!(
            (run.max_non_history_vm_steps..=limit.min(run.total_vm_steps))
                .contains(&run.max_statement_vm_steps),
            "C13 {run:?}"
        );
    }
}

pub fn walk(
    store: &mut CoreStore,
    chat: AudienceId,
    total: usize,
    k: usize,
    plan: &[Turn],
    after: impl FnMut(&CoreStore, usize, Option<(i64, i64)>, Duration),
) -> Work {
    let (work, _, _) = measure(store, chat, total, k, plan, |_| {}, after);
    assert!(work.timing.within_budget(), "{work:?}");
    work
}

// Scale tests defer their verdict until all stages finish. Start the
// meter before the optional rebuild request so its commit counts too.
#[must_use]
pub fn measure(
    store: &mut CoreStore,
    chat: AudienceId,
    total: usize,
    k: usize,
    plan: &[Turn],
    begin: impl FnOnce(&mut CoreStore),
    mut after: impl FnMut(&CoreStore, usize, Option<(i64, i64)>, Duration),
) -> (Work, Duration, Duration) {
    store.start_wal_measurement().unwrap();
    let start = Instant::now();
    begin(store);
    let mut work = Work::default();
    let mut worker = RebuildWorker::from_store(store).unwrap();
    worker.set_priority_chat(Some(chat));
    let mut crossed = 0;
    let turns = plan.len();
    let pages = total / k + 1;
    assert!(turns >= pages);
    for (index, &expected) in plan.iter().enumerate() {
        let turn = index + 1;
        if index < pages {
            assert_eq!(expected.arrivals, k.min(total - crossed));
            assert_eq!((expected.history, expected.drained), (0, 0));
        } else {
            assert_eq!(expected.arrivals, 0);
        }
        let (cursor, elapsed) = work.turn(&mut worker, store, chat, expected, k);
        crossed += expected.arrivals;
        let done = 2 * crossed - expected.held;
        let run = store.chat_run_state(chat).unwrap().unwrap();
        assert_eq!(
            (run.done_rows, run.total_rows),
            (
                u64::try_from(done).unwrap(),
                u64::try_from(2 * total).unwrap()
            )
        );
        assert_eq!(
            cursor.is_none(),
            turn == turns,
            "{chat:?} turn {turn}/{turns}, {total} entries: {work:?}"
        );
        after(store, done, cursor, elapsed);
    }
    let elapsed = start.elapsed();
    assert_eq!((crossed, plan.last().unwrap().held), (total, 0));
    let measurement = store.finish_wal_measurement().unwrap();
    let outside = timing::outside(&measurement, start, elapsed);
    report_plan(chat, plan);
    let most = work.max_turn_percent;
    writeln!(
        std::io::stderr().lock(),
        "rebuild turn used {most}% of its steps"
    )
    .unwrap();
    work.timing = timing::check(&measurement, &[(chat, turns)]);
    assert!(measurement.start.is_some());
    work.finish(store.rebuild_work(chat).unwrap());
    assert!(work.within_budget(total), "P4 {work:?} for {total} rows");
    (work, elapsed, outside)
}
