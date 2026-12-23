//! Each schedule publishes only after every assertion in every draw passed.
//! Keep the frozen requirements out of the input generator and the oracles.
use hegel::{HealthCheck, Hegel, Settings, TestCase};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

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
    batch(name, draws, 0, &mut run);
}

fn batch(name: &str, draws: u64, number: u64, run: &mut impl FnMut(TestCase, &mut Trace)) {
    // A draw runs whole nodes, so its time says nothing about generation.
    // The check would fail correct code on a slow or busy machine.
    let mut settings = Settings::new()
        .test_cases(draws)
        .suppress_health_check([HealthCheck::TooSlow]);
    if number > 0 {
        // The same seed would draw the same histories again.
        let seed = std::env::var("HEGEL_SEED").ok();
        settings = settings.seed(seed.map(|s| s.parse::<u64>().unwrap().wrapping_add(number)));
    }
    let mut counts = BTreeMap::<Observation, u64>::new();
    let mut completed = 0;
    Hegel::new(|tc| {
        let mut trace = Trace::default();
        run(tc, &mut trace);
        for fact in trace.0 {
            *counts.entry(fact).or_default() += 1;
        }
        completed += 1;
    })
    .settings(settings)
    .run();
    assert_eq!(completed, draws);
    emit(name, completed, counts);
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
    for number in 0..4 {
        batch(name, draws, number, &mut |tc, t: &mut Trace| {
            run(tc, t);
            t.0.iter().for_each(|row| {
                missing.remove(row);
            });
        });
        if missing.is_empty() {
            return;
        }
    }
    panic!("{name} never reached {missing:?}");
}

/// The same as `histories`, in batches that run side by side. Each batch has
/// its own seed and collects its own `S`. `LALIA_BATCH=n` repeats only one.
#[allow(dead_code, reason = "only the main history is long enough")]
pub fn side_by_side<S: Default + Send>(
    name: &str,
    batches: std::ops::Range<u64>,
    draws: u64,
    run: impl Fn(TestCase, &mut Trace, &mut S) + Sync,
) -> Vec<S> {
    let only = std::env::var("LALIA_BATCH").ok();
    let only = only.map(|n| n.parse::<u64>().unwrap());
    std::thread::scope(|scope| {
        let running: Vec<_> = batches
            .filter(|n| only.is_none_or(|o| o == *n))
            .map(|n| {
                let run = &run;
                let work = move || {
                    let mut own = S::default();
                    batch(name, draws, n, &mut |tc, t: &mut Trace| {
                        run(tc, t, &mut own);
                    });
                    own
                };
                let thread = std::thread::Builder::new().name(format!("{name}-{n}"));
                (n, thread.spawn_scoped(scope, work).unwrap())
            })
            .collect();
        let ended: Vec<_> = running.into_iter().map(|(n, t)| (n, t.join())).collect();
        ended
            .into_iter()
            .map(|(n, end)| {
                end.unwrap_or_else(|why| {
                    // Hegel ends some runs without printing why.
                    let text = why.downcast_ref::<String>().map(String::as_str);
                    let text = text.or_else(|| why.downcast_ref::<&str>().copied());
                    panic!("{name}: LALIA_BATCH={n} failed: {}", text.unwrap_or("?"))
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
