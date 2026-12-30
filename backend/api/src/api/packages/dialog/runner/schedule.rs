//! One scheduler across sessions. It never joins a thread or holds the
//! registry while consulting a grant. Physical admission is the launcher's.
use super::{Arc, Mutex, Owner, Page, Phase, Reason, Runner, Startup, instance, runtime};
use lalia_highlight_desktop::STARTUP;
use std::sync::{Once, Weak};
use std::time::Instant;
use tokio::sync::Notify;

#[path = "startup_timer.rs"]
mod startup_timer;

static RUNS: Mutex<Vec<Weak<Runner>>> = Mutex::new(Vec::new());
static READY: Notify = Notify::const_new();

pub(super) fn wake() {
    READY.notify_one();
}

/// Assignment skips a grant whose switch owns the task lock. Even a
/// refused switch must hand back that turn, after releasing the lock.
pub(super) struct AfterSwitch;

impl Drop for AfterSwitch {
    fn drop(&mut self) {
        wake();
    }
}

pub(super) fn register(run: &Arc<Runner>) {
    static START: Once = Once::new();
    START.call_once(|| {
        runtime().spawn(async {
            READY.notified().await;
            loop {
                match tokio::task::spawn_blocking(assign).await {
                    Ok(Some(at)) => tokio::select! {
                        _ = READY.notified() => (),
                        _ = startup_timer::due(at) => (),
                    },
                    Ok(None) => READY.notified().await,
                    Err(_) => {
                        eprintln!("Lalia: extension scheduling failed");
                        READY.notified().await;
                    }
                };
            }
        });
    });
    let mut runs = RUNS.lock().unwrap();
    runs.retain(|weak| weak.strong_count() != 0);
    runs.push(Arc::downgrade(run));
}

pub(super) struct Work {
    pub(super) active: bool,
    exposure: u64,
    visible: bool,
    since: Instant,
    // Cold starts can run hidden. A start requested by a visible page
    // or a submission must go away when its last requester leaves.
    demand: bool,
    start: Start,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Idle,
    Waiting,
    Granted(Instant),
}

pub(super) struct Turn<'a> {
    run: &'a Runner,
    pub(super) began: Instant,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.run.page.lock().unwrap().work.release();
    }
}

impl Default for Work {
    fn default() -> Self {
        Self {
            active: false,
            exposure: 0,
            visible: false,
            since: Instant::now(),
            demand: false,
            start: Start::Idle,
        }
    }
}

impl Work {
    pub(super) fn show(&mut self, visible: bool) -> bool {
        if self.visible == visible {
            return false;
        }
        self.visible = visible;
        self.demand |= visible;
        self.since = Instant::now();
        true
    }

    pub(super) fn release(&mut self) {
        if self.start != Start::Idle {
            self.start = Start::Idle;
            wake();
        }
    }

    pub(super) fn waiting(&self) -> bool {
        self.start == Start::Waiting
    }

    fn grant(&mut self, turns: &mut Vec<Instant>) {
        let limit = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        if turns.len() < limit {
            let began = Instant::now();
            self.start = Start::Granted(began);
            turns.push(began + STARTUP);
        } else {
            self.start = Start::Waiting;
        }
    }
}

impl Runner {
    // Initial starts and pure retries use the same registry, ordering and
    // page wake. Never wait for a turn while holding the task lock.
    pub(super) fn turn(&self) -> Result<Turn<'_>, Reason> {
        let mut page = self.page.lock().unwrap();
        if !matches!(page.phase, Phase::Starting | Phase::On) || !self.current(&page) {
            return Err(Reason::Unavailable);
        }
        // A retry already has a place; request only a new turn.
        if page.phase == Phase::On {
            page.work.start = Start::Waiting;
            wake();
            (self.wake)();
        }
        loop {
            match page.work.start {
                Start::Waiting if self.current(&page) => page = self.next.wait(page).unwrap(),
                Start::Idle | Start::Waiting => return Err(Reason::Unavailable),
                Start::Granted(began) => {
                    if page.phase == Phase::On {
                        (self.wake)();
                    }
                    return Ok(Turn { run: self, began });
                }
            }
        }
    }
}

impl Owner {
    pub(crate) fn exposed(&self, (exposure, keys): &(u64, Vec<String>)) {
        let (runs, _) = self.snapshot();
        let mut panes: Vec<_> = runs
            .iter()
            .filter_map(|run| {
                let key = run.copy.pane.as_ref()?;
                Some((keys.iter().position(|k| k == key), run))
            })
            .collect();
        // Protect all newly visible panes before making any former pane
        // available for displacement. Send one wake for the whole report.
        panes.sort_by_key(|(position, _)| position.unwrap_or(usize::MAX));
        let mut changed = false;
        for (position, run) in panes {
            let mut page = run.page.lock().unwrap();
            if *exposure > page.work.exposure {
                page.work.exposure = *exposure;
                changed |= page.work.show(position.is_some());
            }
        }
        if changed {
            wake();
        }
    }
}

impl Page {
    fn eligible(&self) -> bool {
        !self.revoked
            && !self.work.active
            && (self.phase == Phase::Starting
                || matches!(self.phase, Phase::WaitingOpen | Phase::WaitingCapacity)
                    && self.work.visible)
    }

    fn displaceable(&self) -> bool {
        self.work.active
            && !self.work.visible
            && !self.revoked
            && matches!(self.phase, Phase::Starting | Phase::On)
            && !self.pane.saving
            && !self.calendar.saving
    }
}

fn assign() -> Option<Instant> {
    let runs: Vec<_> = RUNS
        .lock()
        .unwrap()
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    let mut pending = Vec::new();
    let mut hidden = Vec::new();
    let mut stopping = 0;
    // Count only live turns. A blocking OS call can outlast its deadline.
    // Its worker still owns its place, and its eventual return can only
    // clear its own page, never a turn since granted to another worker.
    let mut turns = Vec::new();
    for run in &runs {
        let mut page = run.page.lock().unwrap();
        if page.work.start != Start::Idle && page.work.demand && !page.work.visible {
            page.startup.cancel();
            run.phase(&mut page, Phase::WaitingOpen);
        }
        if let Start::Granted(began) = page.work.start
            && began + STARTUP > Instant::now()
        {
            turns.push(began + STARTUP);
        }
        if page.eligible() || page.work.waiting() {
            pending.push((!page.work.visible, page.work.since, run));
        }
        if page.displaceable() {
            hidden.push((page.work.since, run));
        } else if page.work.active && !matches!(page.phase, Phase::Starting | Phase::On) {
            stopping += 1;
        } else if !page.work.visible && page.phase == Phase::WaitingCapacity {
            run.phase(&mut page, Phase::WaitingOpen);
        }
    }
    pending.sort_by_key(|(hidden, since, _)| (*hidden, *since));
    hidden.sort_by_key(|(since, _)| *since);
    let mut victims = hidden.into_iter();
    for (_, _, run) in pending {
        // A switch holding this lock either cancels or wakes us on release.
        let Ok(mut task) = run.task.try_lock() else {
            continue;
        };
        let mut page = run.page.lock().unwrap();
        if page.work.waiting() {
            if !run.current(&page) {
                run.phase(&mut page, Phase::Failed(Reason::Unavailable));
            } else if page.work.visible || !page.work.demand {
                page.work.grant(&mut turns);
                if !page.work.waiting() {
                    run.next.notify_one();
                }
            }
            continue;
        }
        if !page.eligible() {
            continue;
        }
        if !run.current(&page) {
            run.phase(&mut page, Phase::Failed(Reason::Unavailable));
            continue;
        }
        if let Some(place) = run.worker_owner.place(wake) {
            if page.phase != Phase::Starting {
                let Ok(id) = instance() else {
                    run.phase(&mut page, Phase::Failed(Reason::Unavailable));
                    continue;
                };
                page.instance = id;
                page.startup = Startup::default();
                run.phase(&mut page, Phase::Starting);
            }
            page.work.active = true;
            page.work.demand = page.work.visible;
            page.work.grant(&mut turns);
            drop(page);
            // Failure is published on this grant.
            drop(run.start(&mut task, place));
            continue;
        }
        if !page.work.visible {
            run.phase(&mut page, Phase::WaitingOpen);
            continue;
        }
        // Count a place that is already being reaped once. A wake before
        // its exit must not displace a second worker for the same pane.
        if stopping > 0 {
            stopping -= 1;
            continue;
        }
        let displaced = victims.any(|(_, victim)| {
            let mut old = victim.page.lock().unwrap();
            if !old.displaceable() {
                return false;
            }
            old.startup.cancel();
            victim.phase(&mut old, Phase::WaitingOpen);
            true
        });
        if !displaced && page.phase != Phase::WaitingCapacity {
            run.phase(&mut page, Phase::WaitingCapacity);
        }
    }
    turns.into_iter().min()
}
