//! Developer-only comparison on disposable sessions. The frame offers keys,
//! never waits for a result and has no path to consume one.
pub use super::extension_points::ProviderReport;
use super::extension_points::{Decision, Provider, Vote, decide};
use super::{Channels, SessionRuntime, ShowSpec, get_session};
use crate::alerts::{announces, level};
use crate::api::RowStatusDto;
use crate::view::item_row;
use lalia_node::sync::AccessWatch;
use lalia_node::sync::alerts::{Facts, NewItem};
use lalia_node::{AlertLevel, AudienceId, ChatFeature, ChatStatus, WindowPart};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// Starting a trial grants text (excluding posts with spoiler marks) and
/// mention/reply facts in this one chat, from the current arrival onward.
#[derive(Clone, Copy)]
pub struct Grant {
    pub chat: AudienceId,
    pub raise: bool,
    pub suppress: bool,
}

#[derive(Debug, Default)]
pub struct Report {
    pub native_alerts: usize,
    pub compared: usize,
    pub raised: usize,
    pub suppressed: usize,
    pub highlighted: usize,
    pub skipped: usize,
    pub failed: usize,
    pub paused: bool,
    /// Binding order, never message contents or guest diagnostics.
    pub providers: Vec<ProviderReport>,
}

struct Candidate {
    revision: u64,
    show: u64,
    nr: i64,
    item: Vec<u8>,
    facts: Facts,
    normal: bool,
    deadline: Instant,
}

impl Candidate {
    // Conservatively cancel on *any* intervening accepted show or state
    // change, including a brief visit between frames. Never retry an item.
    fn current(&self, rt: &SessionRuntime) -> bool {
        !*rt.closed_tx.borrow()
            && rt.node.ended().is_none()
            && rt.show_tx.borrow().number == self.show
            && *rt.node.watch_state().borrow() == self.revision
    }

    fn text(&self, rt: &SessionRuntime, chat: AudienceId) -> Option<String> {
        if Instant::now() >= self.deadline || !self.current(rt) {
            return None;
        }
        let mut window = rt
            .node
            .window_with_names::<ChatFeature>(chat, Some(&self.item), WindowPart::Newest, 1)
            .ok()?;
        let row = item_row::<ChatFeature>(
            window.page.rows.pop()?,
            window.page.places.last()?,
            &window,
            rt.network_id,
            rt.member_id,
            false,
        );
        if row.status != RowStatusDto::Shown
            || row.mine
            || row.unread != self.nr
            || row.id != hex::encode(&self.item)
        {
            return None;
        }
        let text = row.body.chat?.text;
        (text.len() <= (256 << 10) - 5
            && !text.contains("||")
            && self.current(rt)
            && Instant::now() < self.deadline)
            .then_some(text)
    }
}

pub(super) struct Trial {
    chat: AudienceId,
    after: i64,
    queue: Option<Queue>,
    lanes: Vec<Arc<Lane>>,
    live: Arc<Run>,
    task: Task,
    watcher: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Trial {
    fn drop(&mut self) {
        if let Some(watcher) = &self.watcher {
            watcher.abort();
        }
    }
}

/// A dialog can cancel its own generation even before attach reserves
/// the reader. Raw comparisons do not belong to any dialog.
pub(super) struct Run {
    cancelled: AtomicBool,
    // One bit per original binding, never reused by a smaller set.
    retired: AtomicUsize,
    access: Option<AccessWatch>,
}

impl Run {
    pub(super) fn new(access: Option<AccessWatch>) -> Arc<Self> {
        Arc::new(Self {
            cancelled: AtomicBool::new(false),
            retired: AtomicUsize::new(0),
            access,
        })
    }

    fn current(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
            && self.access.as_ref().is_none_or(AccessWatch::current)
    }

    pub(super) fn stop(self: &Arc<Self>, rt: &SessionRuntime) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(task) = cancel(rt, Some(self)) {
            join(rt, task);
        }
    }

    fn active(&self, index: usize) -> bool {
        self.retired.load(Ordering::Acquire) & (1 << index) == 0
    }

    /// The caller has at least one other approved copy. A change before
    /// attachment cancels startup instead of launching a partial set.
    pub(super) fn stop_one(self: &Arc<Self>, rt: &SessionRuntime, index: usize) -> bool {
        if let Some(lane) = self.retire(rt, index) {
            lane.stop();
            true
        } else {
            self.stop(rt);
            false
        }
    }

    fn retire(self: &Arc<Self>, rt: &SessionRuntime, index: usize) -> Option<Arc<Lane>> {
        let reader = rt.reader.lock().unwrap();
        let lane = reader
            .highlight
            .as_ref()
            .filter(|t| Arc::ptr_eq(self, &t.live))
            .and_then(|t| t.lanes.get(index))
            .cloned();
        if lane.is_some() {
            self.retired.fetch_or(1 << index, Ordering::AcqRel);
        } else {
            // Also excludes a reservation racing this decision.
            self.cancelled.store(true, Ordering::Release);
        }
        lane
    }

    fn watch(self: &Arc<Self>, rt: &Arc<SessionRuntime>) -> Option<tokio::task::JoinHandle<()>> {
        let access = self.access.clone()?;
        let session = Arc::downgrade(rt);
        let run = self.clone();
        Some(super::runtime().spawn(async move {
            access.invalidated().await;
            // A worker can still be compiling. Never join on the executor.
            tokio::task::spawn_blocking(move || {
                if let Some(rt) = session.upgrade() {
                    run.stop(&rt);
                }
            })
            .await
            .ok();
        }))
    }
}

// A fresh identity per activation. Held across prewarm and teardown,
// never acquired under the frame reader lock.
type Task = Arc<Mutex<Option<thread::JoinHandle<Report>>>>;

const LIMIT: usize = 64;
pub(super) const BUDGET: Duration = Duration::from_millis(50);
pub const MAX_FILTERS: usize = 4;

struct Queue {
    budget: Duration,
    send: mpsc::SyncSender<Candidate>,
    // Reserve through the deadline even on early completion. No guest
    // can buy additional input by answering quickly.
    slots: Vec<Instant>,
    offered: usize,
}

impl Trial {
    pub(super) fn observe(&mut self, channels: &Channels, show: &ShowSpec) {
        let Some(queue) = &mut self.queue else { return };
        let Some(c) = channels
            .list
            .channels
            .iter()
            .find(|c| c.audience_id == self.chat)
        else {
            return;
        };
        let (Some(unread), Some(default)) = (&c.unread, channels.list.channel_alert) else {
            return;
        };
        let level = level(self.chat, c.summary.alert, default);
        if !matches!(c.status, ChatStatus::Ready { .. })
            || show.looking_at.contains(&self.chat)
            || level == AlertLevel::Nothing
            || (self.live.access.is_some()
                && (!self.chat.is_channel_id() || level != AlertLevel::Mentions))
            || !self.live.current()
        {
            return;
        }
        let first = unread.new.partition_point(|i| i.nr <= self.after);
        queue.offer(channels.revision, show.number, level, &unread.new[first..]);
    }
}

impl Queue {
    fn new(budget: Duration) -> (Self, mpsc::Receiver<Candidate>) {
        let (send, receive) = mpsc::sync_channel(LIMIT);
        (
            Self {
                budget,
                send,
                slots: Vec::new(),
                offered: 0,
            },
            receive,
        )
    }

    fn offer(&mut self, revision: u64, show: u64, level: AlertLevel, new: &[NewItem]) {
        self.offer_at(Instant::now(), revision, show, level, new);
    }

    fn offer_at(
        &mut self,
        now: Instant,
        revision: u64,
        show: u64,
        level: AlertLevel,
        new: &[NewItem],
    ) {
        let deadline = now + self.budget;
        self.slots.retain(|until| now < *until);
        self.offered += new.len();
        for item in new.iter().take(LIMIT - self.slots.len()) {
            let candidate = Candidate {
                show,
                revision,
                item: item.at.1.clone(),
                nr: item.nr,
                facts: item.facts,
                normal: announces(item.facts, level),
                deadline,
            };
            if self.send.try_send(candidate).is_err() {
                break;
            }
            self.slots.push(deadline);
        }
    }
}

/// `worker` is a trusted local executable. Only `component` is untrusted.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub fn start(
    id: u64,
    grant: Grant,
    worker: &std::path::Path,
    component: &[u8],
) -> Result<(), String> {
    start_many(id, worker, &[(grant, component)])
}

/// Prewarm the whole set before attaching. Each binding gets its own
/// process. A new activation requires a new arrival boundary.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub fn start_many(
    id: u64,
    worker: &std::path::Path,
    bindings: &[(Grant, &[u8])],
) -> Result<(), String> {
    start_with_budget(id, worker, bindings, BUDGET)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn start_with_budget(
    id: u64,
    worker: &std::path::Path,
    bindings: &[(Grant, &[u8])],
    budget: Duration,
) -> Result<(), String> {
    start_filters(id, worker, bindings, budget, Run::new(None), || Ok(()))
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn start_installed(
    id: u64,
    worker: &std::path::Path,
    chat: AudienceId,
    copies: &[super::packages::dialog::Installed],
    run: Arc<Run>,
    budget: Duration,
    ready: impl FnOnce(),
) -> Result<(), String> {
    if run.access.is_none() {
        return Err("missing authority watch".into());
    }
    let grant = Grant {
        chat,
        raise: true,
        suppress: false,
    };
    let bindings: Vec<_> = copies
        .iter()
        .map(|copy| (grant, copy.component()))
        .collect();
    start_filters(id, worker, &bindings, budget, run, || {
        ready();
        for copy in copies {
            copy.unchanged().map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn start_filters(
    id: u64,
    worker: &std::path::Path,
    bindings: &[(Grant, &[u8])],
    budget: Duration,
    run: Arc<Run>,
    recheck: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let chat = bindings.first().ok_or("empty filter set")?.0.chat;
    if bindings.len() > MAX_FILTERS || bindings.iter().any(|(g, _)| g.chat != chat) {
        return Err("too many filters or mixed chat scopes".into());
    }
    attach(id, chat, budget, run, |live| {
        let mut filters = Vec::new();
        for &(grant, component) in bindings {
            if !live.current() {
                return Err("revoked".into());
            }
            let mut worker = lalia_highlight_desktop::Worker::start(worker, component)
                .map_err(|e| e.to_string())?;
            let marks_only = live.access.is_some();
            let run: Filter = Box::new(move |text, facts, deadline| {
                let code = worker.filter(text, facts.names_me, facts.answers_me, deadline)?;
                // Installed filters may only abstain or suggest a mark.
                Ok(if marks_only && !matches!(code, 0 | 3) {
                    255
                } else {
                    code
                })
            });
            filters.push((grant, run));
        }
        recheck()?;
        Ok(filters)
    })
}

// A platform runner gets only authorized fields and a deadline.
type Filter = Box<dyn FnMut(String, Facts, Instant) -> io::Result<u8> + Send>;

fn attach(
    id: u64,
    chat: AudienceId,
    budget: Duration,
    live: Arc<Run>,
    prewarm: impl FnOnce(&Run) -> Result<Vec<(Grant, Filter)>, String>,
) -> Result<(), String> {
    let rt = get_session(id)?;
    let task: Task = Arc::default();
    let mut guard = task.lock().unwrap();
    {
        let mut reader = rt.reader.lock().unwrap();
        if reader.highlight.is_some() || *rt.closed_tx.borrow() || !live.current() {
            return Err("trial already running or session closed".into());
        }
        // Reserve the session before launching the first worker. No
        // admission until the entire set is ready and still authorized.
        reader.highlight = Some(Trial {
            chat,
            after: 0,
            queue: None,
            lanes: Vec::new(),
            live: live.clone(),
            task: task.clone(),
            watcher: live.watch(&rt),
        });
    }
    let result = prewarm(&live).and_then(|filters| {
        // Start the dispatcher before publishing any lanes. If spawning
        // fails, dropping the captured filters may synchronously reap
        // their processes. Never do this with the frame reader locked.
        let (queue, receive) = Queue::new(budget);
        let session = Arc::downgrade(&rt);
        let workers: Vec<_> = filters
            .into_iter()
            .map(|(grant, filter)| Lane::pair(grant, filter))
            .collect();
        let lanes = workers.iter().map(|(out, _)| out.0.clone()).collect();
        let run = live.clone();
        let (ready, started) = mpsc::channel();
        *guard = Some(
            thread::Builder::new()
                .spawn(move || compare(workers, session, chat, receive, run, ready))
                .map_err(|e| e.to_string())?,
        );
        started.recv().map_err(|_| "dispatcher stopped")??;
        let mut reader = rt.reader.lock().unwrap();
        if !live.current() || *rt.closed_tx.borrow() {
            return Err("revoked".into());
        }
        let trial = reader.highlight.as_mut().ok_or("revoked")?;
        trial.after = rt
            .node
            .window::<ChatFeature>(chat, None, 1)
            .map_err(|e| e.to_string())?
            .arrival;
        if !live.current() || *rt.closed_tx.borrow() {
            return Err("revoked".into());
        }
        trial.lanes = lanes;
        trial.queue = Some(queue);
        Ok(())
    });
    if result.is_err() {
        if let Some(handle) = guard.take() {
            drop(handle.join());
        }
        remove(&rt, &task);
    }
    result
}

// Only the still-authorized generation may return a report.
fn remove(rt: &SessionRuntime, task: &Task) -> bool {
    let mut reader = rt.reader.lock().unwrap();
    reader
        .highlight
        .take_if(|t| Arc::ptr_eq(&t.task, task))
        .is_some_and(|t| t.live.current() && !*rt.closed_tx.borrow())
}

/// Stop admission, drain work already offered and return counts only.
pub fn finish(id: u64) -> Result<Report, String> {
    let rt = get_session(id)?;
    // Keep the binding visible to close/revoke while draining. Never
    // join with the reader locked or remove a replacement binding.
    let (queue, task) = {
        let mut reader = rt.reader.lock().unwrap();
        let trial = reader.highlight.as_mut().ok_or("no trial")?;
        (
            trial.queue.take().ok_or("trial not accepting work")?,
            trial.task.clone(),
        )
    };
    drop(queue.send);
    let result = {
        let mut guard = task.lock().unwrap();
        guard.take().ok_or("revoked")?.join()
    };
    if !remove(&rt, &task) {
        return Err("revoked".into());
    }
    let mut report = result.map_err(|_| "comparison failed")?;
    // Includes the rest of a full queue when the worker was retired.
    report.skipped = queue.offered - report.compared - report.failed;
    Ok(report)
}

fn cancel(rt: &SessionRuntime, expected: Option<&Arc<Run>>) -> Option<Task> {
    let mut reader = rt.reader.lock().unwrap();
    let trial = reader.highlight.as_mut()?;
    if expected.is_some_and(|run| !Arc::ptr_eq(run, &trial.live)) {
        return None;
    }
    trial.live.cancelled.store(true, Ordering::Release);
    trial.queue = None;
    Some(trial.task.clone())
}

pub(super) fn shutdown(rt: &SessionRuntime) {
    if let Some(task) = cancel(rt, None) {
        join(rt, task);
    }
}

fn join(rt: &SessionRuntime, task: Task) {
    let mut guard = task.lock().unwrap();
    if let Some(handle) = guard.take() {
        drop(handle.join());
    }
    remove(rt, &task);
}

/// Cancel queued work and wait for every old binding to stop.
pub fn revoke(id: u64) -> Result<(), String> {
    let rt = get_session(id)?;
    // This session-wide control must invalidate the approval too. A
    // later library change cannot turn a revoked run into a fresh Start.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let mut panel = rt.extensions.as_ref().map(|c| c.dialog.lock().unwrap());
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if let Some(dialog) = panel.as_deref_mut().and_then(Option::as_mut) {
        dialog.revoke();
    }
    shutdown(&rt);
    Ok(())
}

struct Round {
    key: Candidate,
    text: String,
    votes: Mutex<Vec<(usize, Vote)>>,
    count: usize,
}

impl Round {
    // Every lane accounts for its slot, including a full FIFO or a
    // request that expired before dispatch. Neither faults the guest.
    fn complete(
        &self,
        index: usize,
        vote: Vote,
        live: &Run,
        report: &Mutex<Report>,
        current: impl FnOnce() -> bool,
    ) {
        let mut votes = self.votes.lock().unwrap();
        votes.push((index, vote));
        if votes.len() == self.count {
            // A worker may have answered before its removal while another
            // answer was outstanding. Decide against one snapshot of the set.
            let retired = live.retired.load(Ordering::Acquire);
            let eligible: Vec<_> = votes
                .iter()
                .filter(|(i, _)| retired & (1 << i) == 0)
                .map(|(_, vote)| *vote)
                .collect();
            if live.current() && current() {
                report.lock().unwrap().resolve(self.key.normal, &eligible);
            }
        }
    }
}

impl Provider {
    fn dispatch(
        &mut self,
        grant: Grant,
        run: &mut Filter,
        round: &Round,
        current: impl Fn() -> bool,
    ) -> Option<Vote> {
        let key = &round.key;
        let text = round.text.clone();
        if !current() {
            return None;
        }
        if Instant::now() >= key.deadline {
            return Some(Vote::Skipped {
                suppress: grant.suppress,
            });
        }
        let reply = run(text, key.facts, key.deadline);
        if !current() {
            // The connection may be gone, but cancellation is not a fault.
            self.report.paused = reply.is_err();
            return None;
        }
        Some(self.record(grant.raise, grant.suppress, reply))
    }
}

impl Report {
    fn resolve(&mut self, normal: bool, votes: &[Vote]) {
        if votes
            .iter()
            .all(|v| matches!(v, Vote::Paused | Vote::Skipped { .. }))
        {
            return;
        }
        if votes.iter().all(|v| {
            matches!(
                v,
                Vote::Missing { .. } | Vote::Paused | Vote::Skipped { .. }
            )
        }) {
            self.failed += 1;
            return;
        }
        let decision = decide(normal, votes);
        self.compared += 1;
        self.native_alerts += usize::from(normal);
        self.raised += usize::from(!normal && decision != Decision::Silent);
        self.suppressed += usize::from(normal && decision == Decision::Silent);
        self.highlighted += usize::from(decision == Decision::Friends);
    }
}

struct Lane {
    send: Mutex<Option<mpsc::SyncSender<Arc<Round>>>>,
    exited: Mutex<mpsc::Receiver<()>>,
}

// Dropping the dispatcher closes even an idle queue. A concurrent
// removal may already have closed it and be waiting for worker exit.
struct Output(Arc<Lane>);

impl Drop for Output {
    fn drop(&mut self) {
        self.0.send.lock().unwrap().take();
    }
}

struct Worker {
    grant: Grant,
    filter: Filter,
    input: mpsc::Receiver<Arc<Round>>,
    // Drop last, including on unwind.
    _done: mpsc::Sender<()>,
}

impl Worker {
    fn serve(
        self,
        index: usize,
        live: &Run,
        report: &Mutex<Report>,
        current: impl Fn(&Candidate) -> bool,
    ) -> ProviderReport {
        let mut provider = Provider::default();
        let mut run = Some(self.filter);
        for round in self.input {
            if !live.current() {
                break;
            }
            let authorized = || live.current() && current(&round.key);
            let vote = match run.as_mut() {
                Some(filter) if live.active(index) => {
                    provider.dispatch(self.grant, filter, &round, || {
                        authorized() && live.active(index)
                    })
                }
                _ => Some(Vote::Paused),
            };
            if provider.report.paused {
                run = None;
            }
            // Removal drains queued slots without dispatch. Even a
            // cancelled in-flight call must account for its slot.
            if authorized() {
                round.complete(
                    index,
                    vote.unwrap_or(Vote::Paused),
                    live,
                    report,
                    authorized,
                );
            }
        }
        provider.report
    }
}

impl Lane {
    fn pair(grant: Grant, filter: Filter) -> (Output, Worker) {
        let (send, input) = mpsc::sync_channel(LIMIT);
        let (done, exited) = mpsc::channel();
        let lane = Arc::new(Self {
            send: Mutex::new(Some(send)),
            exited: Mutex::new(exited),
        });
        let worker = Worker {
            grant,
            filter,
            input,
            _done: done,
        };
        (Output(lane), worker)
    }

    fn stop(&self) {
        self.send.lock().unwrap().take();
        // The worker owns the only sender until it has dropped the
        // process. Session shutdown still joins the entire thread scope.
        assert!(self.exited.lock().unwrap().recv().is_err());
    }

    fn offer(&self, round: &Arc<Round>) -> bool {
        self.send
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|send| send.try_send(round.clone()).is_ok())
    }
}

// One FIFO per provider. Never wait for A's reply before offering B
// this post or the next one. No guest sees the tally.
fn compare(
    workers: Vec<(Output, Worker)>,
    session: Weak<SessionRuntime>,
    chat: AudienceId,
    receive: mpsc::Receiver<Candidate>,
    live: Arc<Run>,
    ready: mpsc::Sender<Result<(), String>>,
) -> Report {
    let report = Mutex::new(Report::default());
    let count = workers.len();
    let providers = thread::scope(|scope| {
        let mut queues = Vec::new();
        let mut tasks = Vec::new();
        for (index, (output, worker)) in workers.into_iter().enumerate() {
            queues.push((worker.grant, output));
            let (live, session, report) = (&live, &session, &report);
            let task = thread::Builder::new().spawn_scoped(scope, move || {
                worker.serve(index, live, report, |key| {
                    session.upgrade().is_some_and(|rt| key.current(&rt))
                })
            });
            match task {
                Ok(handle) => tasks.push(handle),
                Err(error) => {
                    // Drop all outputs before the scope joins earlier
                    // workers. No queue has been published yet.
                    let _sent = ready.send(Err(error.to_string()));
                    return Vec::new();
                }
            }
        }
        if ready.send(Ok(())).is_err() {
            return Vec::new();
        }
        for key in receive {
            if !live.current() {
                break;
            }
            if live.access.is_some() && key.normal {
                continue;
            }
            let Some(rt) = session.upgrade() else { break };
            let Some(text) = key.text(&rt, chat) else {
                continue;
            };
            let round = Arc::new(Round {
                key,
                text,
                votes: Mutex::new(Vec::with_capacity(count)),
                count,
            });
            for (index, (grant, output)) in queues.iter().enumerate() {
                // Expired work in one lane cannot hold another lane's
                // admission slots. Keep each FIFO bounded independently.
                if !output.0.offer(&round) && round.key.current(&rt) {
                    round.complete(
                        index,
                        Vote::Skipped {
                            suppress: grant.suppress,
                        },
                        &live,
                        &report,
                        || round.key.current(&rt),
                    );
                }
            }
        }
        drop(queues);
        tasks
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut report = report.into_inner().unwrap();
    report.paused = providers.iter().any(|p| p.paused);
    report.providers = providers;
    report
}

#[cfg(test)]
mod stopping_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_during_prewarm_cannot_enable_a_filter() {
        use crate::api::{close_session, create_profile};
        let dir = tempfile::tempdir().unwrap();
        let session = create_profile(
            dir.path().join("reader").to_str().unwrap().into(),
            "Reader".into(),
            true,
        )
        .unwrap();
        let chat = AudienceId::from_bytes(
            hex::decode(session.default_chat_id_hex)
                .unwrap()
                .try_into()
                .unwrap(),
        );
        let id = session.session_id;
        let rt = get_session(id).unwrap();
        let mut cancelled = None;
        let result = attach(id, chat, BUDGET, Run::new(None), |live| {
            assert!(
                attach(id, chat, BUDGET, Run::new(None), |_| panic!(
                    "second launch"
                ))
                .is_err()
            );
            assert!(finish(id).is_err());
            // Interleave the invalidation half of shutdown with startup.
            // Its join half waits until the prewarm closure has returned.
            cancelled = cancel(&rt, None);
            assert!(!live.current());
            Ok(vec![])
        });
        assert_eq!(result.unwrap_err(), "revoked");
        assert!(finish(id).is_err());
        let old = cancelled.unwrap();
        assert!(old.lock().unwrap().is_none());
        let grant = Grant {
            chat,
            raise: false,
            suppress: false,
        };
        attach(id, chat, BUDGET, Run::new(None), |_| {
            Ok(vec![(grant, Box::new(|_, _, _| Ok(0)))])
        })
        .unwrap();
        assert!(!remove(&rt, &old));
        assert_eq!(finish(id).unwrap().providers.len(), 1);

        let member = lalia_node::MemberId::from_bytes(
            super::super::parse_hex32("member", &session.member_id_hex).unwrap(),
        );
        let restore = move || {
            for members in [vec![], vec![member]] {
                super::super::administer_session(
                    id,
                    lalia_node::TypedRosterRequest::SetChannelMembers {
                        audience_id: chat,
                        members,
                    },
                )
                .unwrap();
            }
        };
        let startup = Run::new(Some(rt.node.watch_access().unwrap()));
        let result = attach(id, chat, BUDGET, startup, |_| {
            restore();
            Ok(vec![(grant, Box::new(|_, _, _| panic!("expired startup")))])
        });
        assert!(result.is_err(), "authority restored during prewarm");
        assert!(rt.reader.lock().unwrap().highlight.is_none());

        let in_flight = Run::new(Some(rt.node.watch_access().unwrap()));
        let mut provider = Provider::default();
        let round = Round {
            key: Candidate {
                revision: 1,
                show: 1,
                nr: 1,
                item: vec![],
                facts: Facts {
                    names_me: false,
                    answers_me: false,
                },
                normal: false,
                deadline: Instant::now() + Duration::from_secs(5),
            },
            text: "film".into(),
            votes: Mutex::new(Vec::new()),
            count: 1,
        };
        let mut during: Filter = Box::new(move |_, _, _| {
            restore();
            Ok(3)
        });
        assert_eq!(
            provider.dispatch(grant, &mut during, &round, || in_flight.current()),
            None
        );
        assert_eq!(provider.report.failed, 0);

        let cancelled = Run::new(Some(rt.node.watch_access().unwrap()));
        cancelled.stop(&rt);
        assert!(
            attach(id, chat, BUDGET, cancelled.clone(), |_| panic!(
                "late launch"
            ))
            .is_err()
        );
        let installed = Run::new(Some(rt.node.watch_access().unwrap()));
        let (held, mut dropped) = tokio::sync::oneshot::channel::<()>();
        attach(id, chat, BUDGET, installed.clone(), move |_| {
            Ok(vec![(
                grant,
                Box::new(move |_, _, _| {
                    assert!(!held.is_closed());
                    Ok(0)
                }),
            )])
        })
        .unwrap();
        cancelled.stop(&rt);
        let watcher = rt
            .reader
            .lock()
            .unwrap()
            .highlight
            .as_mut()
            .unwrap()
            .watcher
            .take()
            .unwrap();
        // No frame, dispatch or foreground status check to notice access loss.
        super::super::runtime().block_on(async {
            rt.node.stop().await.unwrap();
            watcher.await.unwrap();
        });
        assert!(!installed.current());
        assert_eq!(
            dropped.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
        assert!(
            rt.reader.lock().unwrap().highlight.is_none(),
            "idle worker survived stop"
        );
        close_session(id).unwrap();
    }

    #[test]
    fn expiry_and_cancellation_do_not_discard_other_providers_or_count_as_traps() {
        let grant = Grant {
            chat: AudienceId::from_bytes([1; 32]),
            raise: true,
            suppress: true,
        };
        let mut provider = Provider::default();
        let mut round = Round {
            key: Candidate {
                revision: 1,
                show: 1,
                nr: 1,
                item: vec![],
                facts: Facts {
                    names_me: false,
                    answers_me: false,
                },
                normal: false,
                deadline: Instant::now(),
            },
            text: "film".into(),
            votes: Mutex::new(Vec::new()),
            count: 2,
        };
        let mut never: Filter = Box::new(|_, _, _| panic!("expired input dispatched"));
        let missed = provider
            .dispatch(grant, &mut never, &round, || true)
            .unwrap();
        assert_eq!(decide(false, &[Vote::Friends, missed]), Decision::Silent);
        assert_eq!(decide(true, &[Vote::Suppress, missed]), Decision::Silent);
        let raise_only = Grant {
            suppress: false,
            ..grant
        };
        let missed = provider
            .dispatch(raise_only, &mut never, &round, || true)
            .unwrap();
        assert_eq!(decide(false, &[Vote::Friends, missed]), Decision::Friends);
        round.key.deadline += Duration::from_secs(60);
        let valid = Arc::new(AtomicBool::new(true));
        let revoke = valid.clone();
        let mut cancel: Filter = Box::new(move |_, _, _| {
            revoke.store(false, Ordering::Release);
            Ok(255)
        });
        assert_eq!(
            provider.dispatch(grant, &mut cancel, &round, || valid.load(Ordering::Acquire)),
            None
        );
        assert!(!valid.load(Ordering::Acquire));
        assert_eq!(provider.report.failed, 0);
        assert!(!provider.report.paused);
        // An expired queued request never reached the worker. A timeout
        // after dispatch loses the connection, even on the first call.
        let mut late: Filter = Box::new(|_, _, _| Err(io::ErrorKind::TimedOut.into()));
        assert_eq!(
            provider.dispatch(grant, &mut late, &round, || true),
            Some(Vote::Missing { suppress: true })
        );
        assert_eq!(provider.report.failed, 1);
        assert!(provider.report.paused);
        assert!(provider.report.timed_out);
    }

    #[test]
    fn blocked_worker_during_catch_up() {
        let (mut queue, receive) = Queue::new(BUDGET);
        let items: Vec<_> = (1..=10_000)
            .map(|nr| NewItem {
                nr,
                linked: None,
                at: (nr, vec![0; 64]),
                facts: Facts {
                    names_me: false,
                    answers_me: nr % 3 == 0,
                },
                caught_up: Some(1),
            })
            .collect();
        let now = Instant::now();
        for count in 63..=65 {
            for ms in 49..=51 {
                let (mut trial, rx) = Queue::new(BUDGET);
                trial.offer_at(now, 1, 1, AlertLevel::Mentions, &items[..count]);
                assert_eq!(rx.try_iter().count(), count.min(64));
                let later = now + Duration::from_millis(ms);
                trial.offer_at(later, 2, 1, AlertLevel::Mentions, &items[..64]);
                let remaining = if ms < 50 { 64 - count.min(64) } else { 64 };
                assert_eq!(rx.try_iter().count(), remaining);
            }
        }
        queue.offer_at(now, 1, 1, AlertLevel::Mentions, &items[..1]);
        let first = receive.recv().unwrap();
        assert_eq!(first.nr, 1);
        assert_eq!(first.deadline, now + Duration::from_millis(50));
        queue.offer_at(now, 1, 1, AlertLevel::Mentions, &items[1..]);
        assert_eq!(queue.offered, 10_000);
        let pending: Vec<_> = receive.try_iter().map(|c| (c.nr, c.normal)).collect();
        assert_eq!(
            pending,
            (2..=64).map(|n| (n, n % 3 == 0)).collect::<Vec<_>>()
        );
        // 63 answers have completed early; one provider retains the
        // first key across the deadline. Neither changes admission.
        queue.offer_at(now, 1, 1, AlertLevel::Mentions, &items[..LIMIT]);
        assert!(receive.try_recv().is_err());
        queue.offer_at(first.deadline, 1, 1, AlertLevel::Mentions, &items[..LIMIT]);
        assert_eq!(receive.try_iter().count(), LIMIT);
    }
}
