//! Connects offline sessions for tests.

#[cfg(feature = "installed-extensions")]
compile_error!("Build the installed extension host without test support.");

use super::*;
use lalia_node::{Clock, SystemClock};
use std::ffi::{CStr, CString, c_char};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::pin::{Pin, pin};
use std::sync::atomic::AtomicI64;
use std::task::Poll;

/// Whether a call for a frame has its answer as soon as no work runs. Only
/// one piece can be in front of it: this asks behind it in the same line, and
/// counts.
fn answered<F: Future>(rt: &SessionRuntime, mut call: Pin<&mut F>) -> Option<F::Output> {
    let mut answer = None;
    let mut quiet = pin!(rt.node.pause_work());
    let mut before = None;
    runtime().block_on(std::future::poll_fn(|cx| {
        if answer.is_none()
            && let Poll::Ready(frame) = call.as_mut().poll(cx)
        {
            answer = Some(frame);
        }
        let quiet = quiet.as_mut().poll(cx);
        let before = *before.get_or_insert_with(|| rt.node.rebuild_turns());
        quiet.map(|_quiet| {
            let turns = rt.node.rebuild_turns() - before;
            assert!(turns <= 1, "a frame waited for {turns} pieces of work");
        })
    }));
    if answer.is_some() {
        return answer;
    }
    // A change can wake the call while we wait for our turn. Then it stands
    // in the queue behind us, and once the test leaves it alone, nobody takes
    // its turn and all others wait for ever. So go on until it left the queue:
    // each time it moved, we queue again behind it.
    let mut quiet = pin!(rt.node.pause_work());
    let mut before = rt.node.rebuild_turns();
    runtime().block_on(std::future::poll_fn(|cx| {
        if quiet.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        if let Poll::Ready(frame) = call.as_mut().poll(cx) {
            let turns = rt.node.rebuild_turns() - before;
            assert!(turns <= 1, "a frame waited for {turns} pieces of work");
            return Poll::Ready(Some(frame));
        }
        before = rt.node.rebuild_turns();
        quiet.set(rt.node.pause_work());
        quiet.as_mut().poll(cx).map(|_quiet| None)
    }))
}

/// The app's reading loop: it keeps the rows that it is not sent again, and
/// checks what holds for every frame and every wait.
#[frb(ignore)]
pub struct App {
    id: u64,
    last: Option<SessionFrameDto>,
    lost: bool,
}

impl App {
    /// Supply the result directly so an older peer can read it without
    /// either program having an installed package.
    pub fn command_answer(
        session: u64,
        chat: &str,
        client: &str,
        text: &str,
    ) -> Result<AnswerDto, ApiError> {
        let post = commands::answer_command(text.into(), &[b'x'; 36]).unwrap();
        run::<ChatFeature>(session, chat, client.into(), post)
    }

    /// Change access after the saved file was read, before publishing a review.
    #[cfg(all(
        feature = "highlight-trial",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    pub fn inspect_during_read(
        panel: &extensions::Panel,
        index: usize,
        file: &FileDto,
        changed: i64,
        act: impl FnOnce(),
    ) -> std::io::Result<packages::dialog::Proposal> {
        panel.read_saved(index, file, changed, |path| {
            let review = packages::Review::read(path)?;
            act();
            Ok(review)
        })
    }

    /// Exact outcome tests need the worker's reply, even on a busy host.
    /// Keep one shared deadline per post, with the guest tests' allowance.
    #[cfg(all(
        feature = "highlight-trial",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    pub fn compare_highlights(
        session_id: u64,
        worker: &std::path::Path,
        bindings: &[(highlight::Grant, &[u8])],
    ) -> Result<(), String> {
        highlight::start_with_budget(
            session_id,
            worker,
            bindings,
            std::time::Duration::from_secs(5),
        )
    }

    /// The same allowance for exact counts in the installed comparison.
    /// `ready` runs during prewarm; it must not wait for teardown.
    #[cfg(all(
        feature = "highlight-trial",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    pub fn compare_installed(
        panel: &extensions::Panel,
        approval: &packages::dialog::Approval,
        ready: impl FnOnce(),
    ) -> std::io::Result<()> {
        panel.enable_with_budget(approval, std::time::Duration::from_secs(5), ready)
    }

    pub fn open(id: u64) -> Self {
        Self {
            id,
            last: None,
            lost: false,
        }
    }

    /// The number of the last frame, and the show and state it covers.
    fn covers(&self) -> (u64, Option<(u64, u64)>) {
        self.last.as_ref().map_or((0, None), |last| {
            (last.number, Some((last.show_number, last.state_rev)))
        })
    }

    /// The next frame with all its rows, or nothing once the session closed.
    pub fn next(&mut self) -> Option<SessionFrameDto> {
        let rt = get_session(self.id).ok()?;
        let mut state = rt.node.watch_state();
        let newest = (rt.show_tx.borrow().number, *state.borrow_and_update());
        let (number, before) = self.covers();
        let mut call = pin!(asked(self.id, number));
        let mut frame = match answered(&rt, call.as_mut()) {
            Some(frame) => frame,
            None => {
                let last = before.expect("the first frame does not wait");
                assert!(
                    last.0 == newest.0 && last.1 >= newest.1,
                    "a change was lost"
                );
                // A commit during the wait must end it. The writer wakes the
                // call before it gives the lock back.
                let early = runtime().block_on(async {
                    tokio::select! {
                        frame = call.as_mut() => Some(frame),
                        _ = state.changed() => None,
                    }
                });
                early.unwrap_or_else(|| {
                    rt.node.while_locked(|| {});
                    answered(&rt, call).expect("a change was lost")
                })
            }
        }?;
        let covers = (frame.show_number, frame.state_rev);
        assert!(covers.0 >= newest.0 && covers.1 >= newest.1, "an old frame");
        let lost = std::mem::take(&mut self.lost);
        let parts = [
            frame.files.is_some(),
            frame.writer_names.is_some(),
            frame.folders.is_some(),
            self.last
                .as_ref()
                .is_some_and(|f| f.reading != frame.reading),
            frame.folder_views.iter().any(|view| view.answer.is_some()),
        ];
        let news = Some(covers) != before || parts.contains(&true);
        assert!(lost || news, "a frame without news");
        let held = self.last.as_ref().and_then(|f| f.writer_names.as_ref());
        if let Some(names) = &frame.writer_names {
            assert!(lost || Some(names) != held, "writer names sent again");
        } else {
            assert!(!lost, "writer names missing after a lost frame");
            frame.writer_names = Some(held.expect("first frame gives writer names").clone());
        }
        for window in &mut frame.windows {
            let same = |w: &&WindowDto| {
                (&w.chat_id_hex, w.feature, &w.item)
                    == (&window.chat_id_hex, window.feature, &window.item)
            };
            let held = self.last.iter().flat_map(|f| &f.windows).find(same);
            let held = held.and_then(|w| w.rows.as_ref());
            let again = window.rows.is_some() && window.rows.as_ref() == held;
            assert!(lost || !again, "rows sent again");
            window.rows = window.rows.take().or_else(|| held.cloned());
            assert!(window.rows.is_some(), "rows the app never had");
        }
        self.last = Some(frame.clone());
        Some(frame)
    }

    /// Ask once. An answer never arrives.
    pub fn lose(&mut self) -> bool {
        let rt = get_session(self.id).expect("an open session");
        let answer = answered(&rt, pin!(asked(self.id, self.covers().0)));
        self.lost |= answer.is_some();
        answer.is_some()
    }

    /// The frame of a moment in which `node.pause_work()` is held. The app does
    /// not take it.
    pub fn paused(&mut self) -> SessionFrameDto {
        let rt = get_session(self.id).expect("an open session");
        self.lost = true;
        let frame = rt.frame(&mut rt.reader.lock().unwrap(), 0);
        frame.ok().flatten().expect("the first frame does not wait")
    }

    /// Take frames until there is no news, and answer with the newest. Only
    /// commits make news, so it ends.
    pub fn settle(&mut self) -> Option<SessionFrameDto> {
        for _ in 0..1_000 {
            if !self.lose() {
                return self.last.clone();
            }
            self.next();
        }
        panic!("frames without an end");
    }

    /// What a waiting call answers right after `act`: a frame, that it is over,
    /// or, when it still waits, nothing. The app does not take this answer.
    pub fn during(&mut self, act: impl FnOnce()) -> Option<Option<SessionFrameDto>> {
        let rt = get_session(self.id).expect("an open session");
        loop {
            self.settle();
            let mut call = pin!(asked(self.id, self.covers().0));
            if answered(&rt, call.as_mut()).is_none() {
                act();
                let answer = answered(&rt, call);
                self.lost |= answer.is_some();
                return answer;
            }
            self.lost = true;
        }
    }

    /// Close the session while the app waits. A newer call ends an older one.
    pub fn close(&mut self) -> Result<(), String> {
        let rt = get_session(self.id)?;
        loop {
            self.settle();
            let number = self.covers().0;
            let mut old = pin!(asked(self.id, number));
            let mut new = pin!(asked(self.id, number));
            if answered(&rt, old.as_mut()).is_some() || answered(&rt, new.as_mut()).is_some() {
                self.lost = true;
                continue;
            }
            assert!(matches!(answered(&rt, old), Some(None)), "two calls wait");
            close_session(self.id)?;
            assert!(
                matches!(answered(&rt, new), Some(None)),
                "a call outlives the session"
            );
            return Ok(());
        }
    }
}

/// A frame, or nothing once the session closed.
async fn asked(id: u64, number: u64) -> Option<SessionFrameDto> {
    next_frame(id, number).await.expect("the node has ended")
}

/// The rows of a window that the app holds.
#[frb(ignore)]
pub fn rows(window: &WindowDto) -> &[ItemRowDto] {
    window.rows.as_deref().unwrap()
}

/// Windows that can be shown.
#[frb(ignore)]
pub fn cached_windows(id: u64) -> Result<usize, String> {
    let rt = get_session(id)?;
    let reader = rt.reader.lock().unwrap();
    let ready = |w: &&WatchedWindow| w.window.status.state == StateDto::Ready;
    Ok(reader.windows.values().filter(ready).count())
}

/// Peers without a relay cannot look each other up.
#[frb(ignore)]
pub fn connect_sessions(a: u64, b: u64) -> Result<(), String> {
    let (a, b) = (get_session(a)?, get_session(b)?);
    for (from, to) in [(&a, &b), (&b, &a)] {
        from.node
            .add_address(to.node.endpoint().addr())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The Flutter tests call this directly: the bridge has no test functions.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_test_connect_sessions(a: u64, b: u64) -> bool {
    connect_sessions(a, b).is_ok()
}

/// Sets the clock of every session in this process.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_test_clock(ms: i64) {
    NOW_MS.store(ms, Ordering::Relaxed);
}

static NOW_MS: AtomicI64 = AtomicI64::new(0);

/// The clock that the app opens its sessions with: the time that a test has
/// set, or else the time of the system.
struct TestClock;

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        match NOW_MS.load(Ordering::Relaxed) {
            0 => SystemClock.now_ms(),
            ms => ms,
        }
    }
}

pub(super) fn clock() -> Arc<dyn Clock> {
    Arc::new(TestClock)
}

/// How far the node of a session has come. A test waits until its app has
/// shown that much.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_test_state(id: u64) -> u64 {
    get_session(id).map_or(0, |rt| *rt.node.watch_state().borrow())
}

/// How many entries of the member's settings no other device has yet. The app
/// is told this only of the chats that it lists.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_test_unsent_settings(id: u64) -> u64 {
    let rt = get_session(id).unwrap();
    rt.node
        .unconfirmed(derive_personal_replica_id(rt.network_id, rt.member_id))
        .unwrap()
}

/// The roster that a session holds, as a number to compare.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_test_roster(id: u64) -> u64 {
    let mut hash = DefaultHasher::new();
    let roster = get_session(id).unwrap().node.export_roster().unwrap();
    roster.hash(&mut hash);
    hash.finish()
}

/// [`lalia_node::run_sql`] for the store of a profile, or -1 if it fails.
///
/// # Safety
/// Both are C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lalia_test_sql(path: *const c_char, sql: *const c_char) -> i64 {
    let [path, sql] = [path, sql].map(|s| unsafe { CStr::from_ptr(s) }.to_str().unwrap());
    lalia_node::run_sql(path.as_ref(), sql).unwrap_or(-1)
}

/// [`lalia_node::sync::folders::observe::try_view`]. The answer stands until the next
/// call.
///
/// # Safety
/// The question is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lalia_test_folder_view(question: *const c_char) -> *const c_char {
    static LAST: Mutex<Option<CString>> = Mutex::new(None);
    let question = unsafe { CStr::from_ptr(question) }.to_str().unwrap();
    let answer = lalia_node::sync::folders::observe::try_view(question);
    let mut last = LAST.lock().unwrap();
    last.insert(CString::new(answer).unwrap()).as_ptr()
}

/// The node behind a session, for entries that the app cannot write.
#[frb(ignore)]
pub fn session_node(id: u64) -> Result<Arc<Node>, String> {
    Ok(Arc::clone(&get_session(id)?.node))
}

/// What the app awaits.
#[frb(ignore)]
pub fn wait<T>(work: impl Future<Output = T>) -> T {
    runtime().block_on(work)
}

/// What the app asks before it sends these files.
#[frb(ignore)]
pub fn looked(id: u64, files: Vec<DraftFileDto>) -> Result<Vec<files::LookedFileDto>, ApiError> {
    wait(files::do_look_before_send(id, files))
}

/// A person chooses this file.
#[frb(ignore)]
pub fn choose_file(
    id: u64,
    chat: String,
    path: String,
    original: bool,
) -> Result<Option<DraftFileDto>, ApiError> {
    let number = files::do_next_draft_file(id)?;
    wait(files::do_add_draft_file(id, number, chat, path, original))
}

#[frb(ignore)]
pub fn choose_picture(
    id: u64,
    chat: String,
    name: String,
    bytes: Vec<u8>,
) -> Result<DraftFileDto, ApiError> {
    let number = files::do_next_draft_file(id)?;
    files::do_add_draft_picture(id, number, chat, name, bytes)
}

/// One window, read as a frame reads it.
#[frb(ignore)]
pub fn read_window(id: u64, request: &WindowRequestDto) -> Result<WindowDto, String> {
    let rt = get_session(id)?;
    let address = request.parse().map_err(|e| format!("{e:?}"))?;
    let read = rt.read_window(request, &address);
    read.map_err(|e| e.to_string())
}

/// The files of one chat, as a frame has them.
#[frb(ignore)]
pub fn read_files(id: u64, chat_id_hex: &str) -> Result<Vec<FileDto>, String> {
    let (rt, chat) = session_and_aud(id, "chat_id", chat_id_hex)?;
    let names = rt.node.directory().map_err(|e| e.to_string())?;
    let files = rt.node.files(&[chat]).into_iter();
    let files = files.filter(|(row, _)| row.key.chat == chat);
    Ok(files.map(|(row, state)| file(row, state, &names)).collect())
}

/// Change the roster from the founder's session.
#[frb(ignore)]
pub fn administer_session(
    id: u64,
    request: lalia_node::TypedRosterRequest,
) -> Result<(), ApiError> {
    let rt = get_session(id)?;
    runtime().block_on(rt.administer(Admin::Wish(Box::new(Wish::Request(request)))))?;
    Ok(())
}
