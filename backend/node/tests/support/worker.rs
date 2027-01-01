//! One watch over every wait of a test. It has a thread of its own, because
//! the thread of the test can be the one that is stuck. While nothing moves it
//! asks each device for a sign of life, and it ends a test that gets nowhere
//! with one of three words:
//!
//! - LOCKED: a device gives no sign of life.
//! - WAITS IN VAIN: every device answers, and nothing moves any more.
//! - STILL BUSY: things move, and it never ends.
//!
//! A detached worker panic ends the test too. It can otherwise leave it waiting
//! for a state change, or let it pass after a failed shutdown.
use lalia_node::ChatStatus;
use lalia_node::sync::{Node, Pulse, SignOfLife};
use std::backtrace::Backtrace;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::panic::{AssertUnwindSafe, Location, catch_unwind};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, Once, Weak, mpsc};
use std::task::Poll;
use std::time::Duration;
use tokio::sync::watch;

#[path = "sync_first.rs"]
#[allow(dead_code, reason = "only the peer history records its actions")]
pub mod first;

/// Limits count beats and not time, so a computer that slept breaks none.
const BEAT: Duration = Duration::from_secs(1);
/// A device that has not moved for so long is asked.
const ASK: u64 = 10;
/// Far more than any commit takes, also on a full machine.
const SILENT: u64 = 120;
/// Far more than any single step takes.
const QUIET: u64 = 300;
/// Far more than any test needs.
const LAST: u64 = 1800;
/// So long a test may take to fail once it was told to.
const FAILS: u64 = 60;

thread_local! {
    // The test that this thread works for.
    static OWNER: RefCell<Option<Arc<Watch>>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Word {
    Locked,
    InVain,
    Busy,
}

#[derive(Clone, Debug)]
struct Verdict {
    word: Word,
    why: String,
}

impl Verdict {
    fn new(word: Word, why: String) -> Self {
        Self { word, why }
    }

    /// The first line says all that tells one failure from another.
    fn says(&self, wait: &str) -> String {
        let word = match self.word {
            Word::Locked => "LOCKED",
            Word::InVain => "WAITS IN VAIN",
            Word::Busy => "STILL BUSY",
        };
        format!("{word}: waits for {wait}; {}", self.why)
    }
}

/// It keeps no device open.
struct Device {
    node: Weak<Node>,
    name: String,
    watches: (
        watch::Receiver<()>,
        [(&'static str, watch::Receiver<u64>); 2],
    ),
    pulse: Pulse,
    opened: u64,
    /// What moved here last, and at which beat.
    last: Option<(&'static str, u64)>,
    asked: Option<(SignOfLife, u64)>,
    answered: u64,
}

impl Device {
    /// False once it is closed.
    fn look(&mut self, beat: u64) -> bool {
        fn moved<T>(watch: &mut watch::Receiver<T>) -> Option<bool> {
            let moved = watch.has_changed().ok()?;
            // A change just after a quiet look belongs to the next beat.
            if moved {
                watch.mark_unchanged();
            }
            Some(moved)
        }
        let Some(ran) = moved(&mut self.watches.0) else {
            return false;
        };
        if ran {
            self.last = Some(("a step", beat));
        }
        for (what, watch) in &mut self.watches.1 {
            match moved(watch) {
                Some(true) => self.last = Some((what, beat)),
                Some(false) => {}
                None => return false,
            }
        }
        if let Some((question, _)) = &self.asked
            && question.open_at().is_none()
        {
            (self.asked, self.answered) = (None, beat);
        }
        let moved = self.last.map_or(self.opened, |(_, at)| at);
        let quiet = beat - moved.max(self.answered);
        if self.asked.is_none() && quiet >= ASK {
            self.asked = Some((self.pulse.ask(), beat));
        }
        true
    }

    fn silent(&self, beat: u64) -> Option<String> {
        let (question, asked) = self.asked.as_ref()?;
        let at = question.open_at().filter(|_| beat - asked >= SILENT)?;
        let last = match self.last {
            Some((what, moved)) => format!("{what}, {} beats ago", beat - moved),
            None => "its start".into(),
        };
        let name = &self.name;
        Some(format!("{name} gives no answer: {at}; last seen: {last}"))
    }
}

struct Watch {
    case: Option<Mutex<first::Case>>,
    history: Option<History>,
    panics: watch::Sender<()>,
    beats: watch::Sender<u64>,
    verdict: watch::Sender<Option<Verdict>>,
    /// Counts each poll of the test at its begin and at its end. Whatever the
    /// test waited for, it is polled after that.
    polls: AtomicU64,
    devices: Mutex<Vec<Device>>,
    /// What it waits for, by the order in which that began.
    waits: Mutex<BTreeMap<u64, String>>,
}

/// During shrinking the next history runs in the same process. Keep the
/// current nodes through unwinding so their stores can be closed first.
struct History {
    nodes: Mutex<BTreeMap<lalia_node::DeviceId, Arc<Node>>>,
    reported: Once,
}

impl Watch {
    fn new() -> Self {
        Self {
            case: None,
            history: None,
            panics: watch::Sender::new(()),
            beats: watch::Sender::new(0),
            verdict: watch::Sender::new(None),
            polls: AtomicU64::new(0),
            devices: Mutex::default(),
            waits: Mutex::default(),
        }
    }

    fn beat(&self, beat: u64, test: &mut (u64, u64)) -> Option<Verdict> {
        let polls = self.polls.load(SeqCst);
        if polls != test.0 {
            *test = (polls, beat);
        }
        let mut devices = self.devices.lock().unwrap();
        devices.retain_mut(|d| d.look(beat));
        if let Some(why) = devices.iter().find_map(|d| d.silent(beat)) {
            // One loop serves all devices of the process, so the one that gives
            // no answer need not be the one that is stuck.
            let nodes = devices
                .iter()
                .filter_map(|d| Some((d.node.upgrade()?, &d.name)));
            let held: Vec<_> = nodes.filter(|(n, _)| n.is_held()).map(|(_, d)| d).collect();
            let why = format!("{why}; of this test the state is held at {held:?}");
            return Some(Verdict::new(Word::Locked, why));
        }
        let moved = devices.iter().filter_map(|d| Some((d, d.last?)));
        let last = moved.clone().map(|(_, (_, at))| at).max();
        let quiet = beat - last.unwrap_or(0).max(test.1);
        // The test computes something itself, however long that takes.
        let inside = polls % 2 == 1;
        let answered = |d: &Device| d.asked.is_none() && d.answered + QUIET > beat;
        if quiet >= QUIET && !inside && !devices.is_empty() && devices.iter().all(answered) {
            let why = format!("all devices answer, and no node moved for {quiet} beats");
            return Some(Verdict::new(Word::InVain, why));
        }
        if beat < LAST {
            return None;
        }
        let stands = beat - test.1;
        Some(if inside && stands >= QUIET {
            let why = format!("the test itself is in one step for {stands} beats");
            Verdict::new(Word::Locked, why)
        } else if quiet >= QUIET {
            let why = format!("no node moved for {quiet} beats");
            Verdict::new(Word::InVain, why)
        } else {
            let mut why = format!("no end after {beat} beats, and there still move:");
            for (d, (what, at)) in moved.filter(|(_, (_, at))| at + QUIET > beat) {
                write!(why, " {} ({what}, {} beats ago)", d.name, beat - at).unwrap();
            }
            write!(why, " the test ({stands} beats ago)").unwrap();
            Verdict::new(Word::Busy, why)
        })
    }

    /// Until `over` says that the test has ended.
    fn run(&self, every: Duration, over: &mpsc::Receiver<()>, test: &str) {
        let (mut polls, mut told) = ((0, 0), None);
        for beat in 1.. {
            if over.recv_timeout(every) != Err(mpsc::RecvTimeoutError::Timeout) {
                return;
            }
            self.beats.send_replace(beat);
            match &told {
                None => {
                    if let Some(verdict) = self.beat(beat, &mut polls) {
                        self.verdict.send_replace(Some(verdict.clone()));
                        told = Some((verdict, beat));
                    }
                }
                Some((verdict, at)) if beat - at >= FAILS => {
                    // Its thread is stuck, so only the process can end. What
                    // the tests print would be lost with it.
                    self.record(&format!("{:?}", verdict.word), None);
                    let says = verdict.says(&self.waits_for());
                    let seed = std::env::var("HEGEL_SEED").unwrap_or("not given".into());
                    let text = format!(
                        "\n{says}\nthe test cannot fail by itself: {test}, HEGEL_SEED {seed}\n{}\n",
                        threads()
                    );
                    std::io::Write::write_all(&mut std::io::stderr(), text.as_bytes()).ok();
                    std::process::abort();
                }
                Some(_) => {}
            }
        }
    }

    /// The last one is the innermost one.
    fn waits_for(&self) -> String {
        let waits = self.waits.lock().unwrap();
        let last = waits.last_key_value();
        last.map_or("something without a name".into(), |(_, what)| what.clone())
    }

    fn owed(&self) -> String {
        let devices = self.devices.lock().unwrap();
        let nodes: Vec<_> = devices.iter().map(|d| d.node.clone()).collect();
        drop(devices);
        let mut text = String::new();
        for node in nodes.iter().filter_map(Weak::upgrade) {
            // One that has closed has no answer.
            let owes = catch_unwind(AssertUnwindSafe(|| owes(&node)));
            let owes = owes.unwrap_or_else(|_| format!("{:?} has closed", node.device_id()));
            write!(text, "\n{owes}").unwrap();
        }
        text
    }

    /// Ends the test with the verdict, in the words of the wait that it ends.
    fn fail(&self, verdict: &Verdict, wait: &str, missing: impl FnOnce() -> String) -> ! {
        self.record(&format!("{:?}", verdict.word), None);
        // Whatever holds a device would hold these questions too.
        let locked = verdict.word == Word::Locked;
        let mut text = verdict.says(wait);
        if !locked {
            let missing = catch_unwind(AssertUnwindSafe(missing));
            write!(text, "\n{}", missing.unwrap_or_default()).unwrap();
        }
        for what in self.waits.lock().unwrap().values() {
            write!(text, "\n  inside: {what}").unwrap();
        }
        text += &if locked {
            format!("\n{}", threads())
        } else {
            self.owed()
        };
        panic!("{text}")
    }
}

/// What each thread of this process does. The stack of another thread cannot be
/// read without stopping it.
#[cfg(target_os = "linux")]
fn threads() -> String {
    let mut text = String::from("threads, their state and what they wait for in the system:");
    for thread in std::fs::read_dir("/proc/self/task")
        .into_iter()
        .flatten()
        .flatten()
    {
        let read = |name| std::fs::read_to_string(thread.path().join(name)).unwrap_or_default();
        let (stat, name) = (read("stat"), read("comm"));
        let state = stat.rsplit(") ").next().and_then(|s| s.chars().next());
        let state = state.unwrap_or('?');
        write!(text, "\n  {} {state} {}", name.trim(), read("wchan")).unwrap();
    }
    text
}

#[cfg(not(target_os = "linux"))]
fn threads() -> String {
    "Thread information is unavailable on this system.".into()
}

/// What a device still has to do, for the text of a failure.
fn owes(node: &Node) -> String {
    let streams = node.live_streams();
    let mut out = format!(
        "{:?} jobs {:?}, files {:?}, due: store {:?}, files {:?}, folders {:?}, stopped {:?}",
        node.device_id(),
        node.jobs(0),
        node.files_move(),
        node.store_due(),
        node.files_due(),
        node.folders_due(),
        node.stalled_work(),
    );
    // A rebuild can take many turns with an empty job queue and idle Links.
    if let Ok(trust) = node.trust() {
        let rooms = trust.roster().audience_ids();
        for chat in rooms.into_iter().chain(trust.dm_ids()) {
            if let Ok((status, _)) = node.chat_state(chat)
                && matches!(
                    status,
                    ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. }
                )
            {
                write!(out, "\n  Rebuild {chat:?}: {status:?}").unwrap();
            }
        }
    }
    node.inspect_sync(|keeper, trust, _, pairs| {
        for (&(peer, a), pair) in pairs {
            let (scope, synced) = (trust.session(peer, a), pair.in_sync(keeper, trust));
            let dirty = streams.get(&(peer, a)).map(|s| s.1);
            let (state, demand) = (pair.state(), pair.demand());
            write!(
                out,
                "\n  {peer:?} {a:?} {scope:?} in_sync={synced} dirty={dirty:?} {demand:?} {state:?}"
            )
            .unwrap();
        }
    });
    out
}

/// What every open device of this test still has to do.
pub fn owed() -> String {
    owner().owed()
}

/// The watch of the test that this thread works for.
fn owner() -> Arc<Watch> {
    let owner = OWNER.with_borrow(Clone::clone);
    owner.expect("the thread of a test")
}

/// From now on the watch of this test asks the device too.
pub fn watch(node: &Arc<Node>) {
    let owner = owner();
    if let Some(history) = &owner.history {
        let mut nodes = history.nodes.lock().unwrap();
        nodes.insert(node.device_id(), node.clone());
    }
    let device = Device {
        node: Arc::downgrade(node),
        name: format!("device {:?}", node.device_id()),
        watches: (
            node.watch_progress().unwrap(),
            [
                ("its state", node.watch_state()),
                ("its files", node.watch_files()),
            ],
        ),
        pulse: node.pulse(),
        opened: *owner.beats.borrow(),
        last: None,
        asked: None,
        answered: 0,
    };
    owner.devices.lock().unwrap().push(device);
}

pub async fn shutdown(node: &Node, role: &str) {
    eprintln!("{role}: shutdown begins");
    waits(&format!("the end of {role}"), node.shutdown())
        .await
        .unwrap();
    eprintln!("{role}: shutdown returned");
}

/// Names what a wait is for. Every wait of a test has the same limits, also
/// without a name.
#[track_caller]
pub fn waits<F: Future>(what: &str, future: F) -> impl Future<Output = F::Output> + use<F> {
    waits_or(what, String::new, future)
}

/// `missing` says what the wait still lacks once it has failed.
#[track_caller]
pub fn waits_or<F: Future, M: FnOnce() -> String>(
    what: &str,
    missing: M,
    future: F,
) -> impl Future<Output = F::Output> + use<F, M> {
    let wait = format!("{what} ({})", Location::caller());
    async move {
        let owner = owner();
        let _named = Named::new(&owner, wait.clone());
        let mut verdict = owner.verdict.subscribe();
        tokio::select! {
            biased;
            done = future => done,
            verdict = told(&mut verdict) => owner.fail(&verdict, &wait, missing),
        }
    }
}

/// Those who wait for the verdict are woken one after the other. So each looks
/// for it at every step, also if something else woke it.
async fn told(verdict: &mut watch::Receiver<Option<Verdict>>) -> Verdict {
    let now = verdict.clone();
    let mut comes = pin!(async {
        let told = verdict.wait_for(Option::is_some).await;
        drop(told.expect("the watch of this test"));
    });
    std::future::poll_fn(|cx| {
        loop {
            if let Some(verdict) = now.borrow().clone() {
                return Poll::Ready(verdict);
            }
            if comes.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
        }
    })
    .await
}

/// The verdict that comes when nothing moves any more, but at this moment.
#[allow(dead_code, reason = "only a test of the watch itself needs it")]
pub fn give_up() {
    let verdict = Verdict::new(Word::InVain, "the test gives up".into());
    owner().verdict.send_replace(Some(verdict));
}

struct Named<'a>(&'a Watch, u64);

impl<'a> Named<'a> {
    fn new(owner: &'a Watch, wait: String) -> Self {
        let mut waits = owner.waits.lock().unwrap();
        let number = waits.last_key_value().map_or(0, |(last, _)| last + 1);
        waits.insert(number, wait);
        Self(owner, number)
    }
}

impl Drop for Named<'_> {
    fn drop(&mut self) {
        self.0.waits.lock().unwrap().remove(&self.1);
    }
}

/// Tests run side by side, so a panic must reach only the test whose runtime
/// owns the thread. No thread outside a runtime may do work for a test.
pub fn run(test: impl Future<Output = ()>) {
    run_at(BEAT, test);
}

/// The number of beats of this test, for a test of the watch itself.
pub fn beats() -> watch::Receiver<u64> {
    owner().beats.subscribe()
}

/// Whether every open device has given a sign of life since this beat.
pub fn all_answered(since: u64) -> bool {
    let owner = owner();
    let devices = owner.devices.lock().unwrap();
    devices.iter().all(|d| d.answered > since)
}

fn install_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Some(message) = info.payload_as_str() {
                first::panic_at(info.location(), message);
            }
            previous(info);
            // Hegel keeps the message of a panic on its own thread to itself.
            eprintln!("{info}\n{}", Backtrace::force_capture());
            let owned = OWNER.try_with(|o| {
                let owner = o.try_borrow().ok()?;
                let owner = owner.as_ref()?;
                if let Some(history) = &owner.history {
                    // Even an abort during shutdown must leave this in the log.
                    history.reported.call_once(|| {
                        use std::io::Write;
                        writeln!(std::io::stderr(), "first panic of this history: {info}").ok();
                    });
                }
                owner.panics.send_replace(());
                Some(())
            });
            if !matches!(owned, Ok(Some(()))) && std::thread::current().name().is_none() {
                eprintln!("a thread without an owner panicked");
                std::process::abort();
            }
        }));
    });
}

/// The tests of the watch itself have shorter beats.
pub fn run_at(every: Duration, test: impl Future<Output = ()>) {
    let owner = OWNER.with_borrow(|owner| owner.as_ref().filter(|w| w.case.is_some()).cloned());
    let owner = owner.unwrap_or_else(|| Arc::new(Watch::new()));
    run_with(every, test, owner);
}

#[allow(dead_code, reason = "only folder histories keep nodes through a panic")]
pub fn run_history(test: impl Future<Output = ()>) {
    let mut owner = Watch::new();
    owner.history = Some(History {
        nodes: Mutex::default(),
        reported: Once::new(),
    });
    run_with(BEAT, test, Arc::new(owner));
}

fn run_with(every: Duration, test: impl Future<Output = ()>, owner: Arc<Watch>) {
    install_hook();
    let mut panics = owner.panics.subscribe();
    OWNER.set(Some(owner.clone()));
    // The watch ends when this is dropped, last of all.
    let (_runs, over) = mpsc::channel();
    let name = std::thread::current().name().unwrap_or("?").to_owned();
    let watch = owner.clone();
    std::thread::Builder::new()
        .name("lalia-watch".into())
        .spawn(move || watch.run(every, &over, &name))
        .unwrap();
    let threads = owner.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .on_thread_start(move || OWNER.set(Some(threads.clone())))
        .build()
        .unwrap();
    let watched = async {
        let mut test = pin!(test);
        let test = std::future::poll_fn(|cx| {
            owner.polls.fetch_add(1, SeqCst);
            let ready = test.as_mut().poll(cx);
            owner.polls.fetch_add(1, SeqCst);
            ready
        });
        let mut verdict = owner.verdict.subscribe();
        tokio::select! {
            biased;
            _ = panics.changed() => match &*owner.verdict.borrow() {
                Some(verdict) => owner.fail(verdict, &owner.waits_for(), String::new),
                None => panic!("worker panicked; see backtrace above"),
            },
            () = test => {}
            verdict = async {
                let verdict = told(&mut verdict).await;
                // The wait inside goes first: it knows what it lacks.
                tokio::task::yield_now().await;
                verdict
            } => owner.fail(&verdict, &owner.waits_for(), String::new),
        }
    };
    if let Some(history) = &owner.history {
        let result = catch_unwind(AssertUnwindSafe(|| runtime.block_on(watched)));
        let nodes = std::mem::take(&mut *history.nodes.lock().unwrap());
        if let Err(first) = result {
            // The failed future has dropped its gates. The watch stays awake
            // through shutdown; a second panic must not replace the first.
            for node in nodes.into_values() {
                match catch_unwind(AssertUnwindSafe(|| runtime.block_on(node.shutdown()))) {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => eprintln!("shutdown after panic: {error:#}"),
                    Err(_) => eprintln!("shutdown also panicked"),
                }
            }
            std::panic::resume_unwind(first);
        }
    } else {
        runtime.block_on(watched);
    }
    drop(runtime);
    assert!(
        !panics.has_changed().unwrap(),
        "worker panicked during teardown"
    );
}
