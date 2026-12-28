//! Each schedule publishes only after every assertion in every draw passed.
//! Keep the frozen requirements out of the input generator and the oracles.
use hegel::{HealthCheck, Hegel, Settings, TestCase};
use lalia_node::Entropy;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering};

pub type Observation = [&'static str; 5];

#[derive(Default)]
pub struct Trace(Vec<Observation>);

impl Trace {
    pub fn rows(&self) -> impl Iterator<Item = &Observation> {
        self.0.iter()
    }

    pub fn wiring(&mut self, reducer: &'static str, kind: &'static str, operation: &'static str) {
        self.0.push(["wiring", reducer, kind, operation, ""]);
    }

    pub fn observed(
        &mut self,
        part: &'static str,
        axis: &'static str,
        before: &'static str,
        event: &'static str,
        after: &'static str,
    ) {
        self.0.push([part, axis, before, event, after]);
    }

    pub fn same(&mut self, axis: &'static str, state: &'static str, event: &'static str) {
        self.observed("S", axis, state, event, state);
    }

    pub fn emit(self, name: &str) {
        let mut counts = BTreeMap::new();
        for fact in self.0 {
            *counts.entry(fact).or_default() += 1;
        }
        emit(name, 1, counts);
    }
}

pub fn histories(name: &str, draws: u64, mut run: impl FnMut(TestCase, &mut Trace)) {
    batch(name, draws, None, &AtomicBool::default(), &mut run);
}

/// One history that draws nothing. Its nodes get the bytes of a given seed too.
#[allow(dead_code, reason = "not every test target has one")]
pub fn fixed(run: impl FnOnce()) {
    // A fixed setup before a draw must not use up any of its node bytes.
    let before = OPENED.replace(given_seed().map(|seed| [seed, 0, 0]));
    run();
    OPENED.set(before);
}

thread_local! {
    // The seed of the batch that this thread runs, the number of its history
    // and how many nodes that has opened.
    static OPENED: Cell<Option<[u64; 3]>> = const { Cell::new(None) };
}

/// The number of the history that this thread runs in its batch.
#[allow(dead_code, reason = "not every test target asks for it")]
pub fn history() -> usize {
    let [_, history, _] = OPENED.get().expect("a batch with a seed");
    history.try_into().unwrap()
}

/// The random bytes of a node that opens now. A history of a given seed gets
/// the same ones again, so its records have the same names and order. No two
/// openings share them, or a key would come again after a restart.
#[allow(dead_code, reason = "not every test target opens nodes")]
pub fn entropy() -> Entropy {
    let Some([seed, history, opened]) = OPENED.get() else {
        assert!(given_seed().is_none(), "no history of the seed opens this");
        return Entropy::system();
    };
    OPENED.set(Some([seed, history, opened + 1]));
    let place = [seed, history, opened].map(u64::to_le_bytes);
    Entropy::fixed(*blake3::hash(place.as_flattened()).as_bytes())
}

fn batch(
    name: &str,
    draws: u64,
    seed: Option<u64>,
    stopped: &AtomicBool,
    run: &mut impl FnMut(TestCase, &mut Trace),
) {
    // A draw runs whole nodes, so its time says nothing about generation.
    // The check would fail correct code on a slow or busy machine.
    let mut settings = Settings::new()
        .test_cases(draws)
        .suppress_health_check([HealthCheck::TooSlow]);
    if seed.is_some() {
        settings = settings.seed(seed);
    }
    let mut counts = BTreeMap::<Observation, u64>::new();
    let mut completed = 0;
    Hegel::new(|tc| {
        if let Some(seed) = seed.or_else(given_seed) {
            // Not kept back by the test, whose process may have to be ended.
            let out = &mut std::io::stderr();
            writeln!(out, "{name}: history {completed} of HEGEL_SEED={seed}").unwrap();
            OPENED.set(Some([seed, completed, 0]));
        }
        let mut trace = Trace::default();
        run(tc, &mut trace);
        for fact in trace.0 {
            *counts.entry(fact).or_default() += 1;
        }
        completed += 1;
    })
    .settings(settings)
    .run();
    OPENED.set(None);
    if stopped.load(Ordering::Relaxed) {
        return;
    }
    assert_eq!(completed, draws);
    emit(name, completed, counts);
}

fn given_seed() -> Option<u64> {
    std::env::var("HEGEL_SEED").ok().map(|s| s.parse().unwrap())
}

/// Say how rare something is. More batches are no failure by themselves: the
/// nodes never run twice in the same way, so correct code needs them at times.
#[allow(dead_code, reason = "not every test target draws more batches")]
pub fn batches(name: &str, used: u64, first_missed: &impl std::fmt::Debug) {
    eprintln!("batches {name}: {used} used, missing after the first: {first_missed:?}");
}

/// Histories that own rows must reach each of them. A rare row can be
/// missing by chance, so more batches are drawn before that is a failure.
#[allow(dead_code, reason = "not every test target owns rows this way")]
pub fn owning(
    name: &str,
    draws: u64,
    owned: &[Observation],
    mut run: impl FnMut(TestCase, &mut Trace),
) {
    let mut missing: BTreeSet<_> = owned.iter().copied().collect();
    let mut first = None;
    for number in 0..4 {
        // The same seed would draw the same histories again.
        let seed = given_seed().filter(|_| number > 0);
        let seed = seed.map(|s| s.wrapping_add(number));
        batch(name, draws, seed, &AtomicBool::default(), &mut |tc, t| {
            run(tc, t);
            t.0.iter().for_each(|row| {
                missing.remove(row);
            });
        });
        let first_missed = first.get_or_insert_with(|| missing.clone());
        if missing.is_empty() {
            batches(name, number + 1, first_missed);
            return;
        }
    }
    panic!("{name} never reached {missing:?}");
}

/// The same as `histories`, in batches that run side by side. Each batch has
/// its own seed and collects its own `S`. `LALIA_BATCH=n` repeats only one,
/// and `LALIA_BATCH=n,m` only these.
/// The first red history ends the run. To confirm a failure, Hegel would
/// repeat it many times, because nodes never run twice in the same way, and
/// each time takes about a minute.
#[allow(dead_code, reason = "only the main history is long enough")]
pub fn side_by_side<S: Default + Send, G>(
    name: &str,
    batches: std::ops::Range<u64>,
    draws: u64,
    begin: impl Fn(u64, u64, usize) -> G + Sync,
    run: impl Fn(TestCase, &mut Trace, &mut S) + Sync,
) -> Vec<S> {
    let only = std::env::var("LALIA_BATCH").ok();
    let only: Option<Vec<u64>> =
        only.map(|all| all.split(',').map(|n| n.parse().unwrap()).collect());
    let base = given_seed().unwrap_or_else(|| RandomState::new().hash_one(0));
    // A run that is killed names no failure, but it can still be repeated.
    eprintln!("{name}: HEGEL_SEED={base}");
    let red = AtomicBool::default();
    std::thread::scope(|scope| {
        let running: Vec<_> = batches
            .filter(|n| only.as_ref().is_none_or(|o| o.contains(n)))
            .map(|n| {
                let (begin, run, red) = (&begin, &run, &red);
                let work = move || {
                    let (mut own, mut failure) = (S::default(), None);
                    let seed = Some(base.wrapping_add(n));
                    batch(name, draws, seed, red, &mut |tc, t| {
                        if red.load(Ordering::Relaxed) {
                            return;
                        }
                        let ordinal = history();
                        let _case = begin(base, n, ordinal);
                        // Catch before Hegel retries: the ordinal selects both actions and node bytes.
                        let end = catch_unwind(AssertUnwindSafe(|| run(tc, t, &mut own)));
                        let Err(why) = end else { return };
                        // Hegel itself ends a draw with other payloads.
                        if !why.is::<String>() && !why.is::<&str>() {
                            resume_unwind(why);
                        }
                        red.store(true, Ordering::Relaxed);
                        // Print now, before waiting for any other batch to end.
                        writeln!(
                            std::io::stderr(),
                            "{name}: HEGEL_SEED={base} LALIA_BATCH={n} history {ordinal} failed"
                        )
                        .ok();
                        failure = Some(why);
                    });
                    // In a run that is killed, the batches without this line
                    // were still running.
                    eprintln!("{name}: LALIA_BATCH={n} ended");
                    failure.map_or(Ok(own), Err)
                };
                let thread = std::thread::Builder::new().name(format!("{name}-{n}"));
                (n, thread.spawn_scoped(scope, work).unwrap())
            })
            .collect();
        let ended: Vec<_> = running
            .into_iter()
            .map(|(n, t)| (n, t.join().flatten()))
            .collect();
        ended
            .into_iter()
            .map(|(n, end)| {
                end.unwrap_or_else(|why| {
                    // Hegel ends some runs without printing why.
                    let text = why.downcast_ref::<String>().map(String::as_str);
                    let text = text.or_else(|| why.downcast_ref::<&str>().copied());
                    let text = text.unwrap_or("?");
                    panic!("{name}: HEGEL_SEED={base} LALIA_BATCH={n} failed: {text}")
                })
            })
            .collect()
    })
}

fn emit(name: &str, completed: u64, counts: BTreeMap<Observation, u64>) {
    assert!(!counts.is_empty());
    let mut out = std::io::stderr().lock();
    for (fact, n) in counts {
        if let ["wiring", reducer, kind, operation, ""] = fact {
            writeln!(
                out,
                "3c-wire\t{name}\t{completed}\t{reducer}\t{kind}\t{operation}\t{n}"
            )
            .unwrap();
        } else {
            writeln!(out, "3c\t{name}\t{completed}\t{}\t{n}", fact.join("\t")).unwrap();
        }
    }
}
