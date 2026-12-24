//! Connects offline sessions for tests.
use super::*;
use lalia_node::{Clock, SystemClock};
use std::ffi::{CStr, c_char};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::pin::{Pin, pin};
use std::sync::atomic::AtomicI64;
use std::task::{Context, Poll, Waker};

/// Look once whether a call for a frame has its answer.
fn poll<F: Future>(call: Pin<&mut F>) -> Option<F::Output> {
    match call.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(answer) => Some(answer),
        Poll::Pending => None,
    }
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
        let mut frame = match poll(call.as_mut()) {
            Some(frame) => frame,
            None => {
                let last = before.expect("the first frame does not wait");
                assert!(
                    last.0 == newest.0 && last.1 >= newest.1,
                    "a change was lost"
                );
                // A commit during the wait must end it. The writer wakes the
                // call before it gives the lock back.
                runtime().block_on(async {
                    tokio::select! {
                        frame = call.as_mut() => return frame,
                        _ = state.changed() => {}
                    }
                    rt.node.while_locked(|| {});
                    poll(call).expect("a change was lost")
                })
            }
        }?;
        let covers = (frame.show_number, frame.state_rev);
        assert!(covers.0 >= newest.0 && covers.1 >= newest.1, "an old frame");
        let lost = std::mem::take(&mut self.lost);
        let news = Some(covers) != before || frame.files.is_some();
        assert!(lost || news, "a frame without news");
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
        let answer = poll(pin!(asked(self.id, self.covers().0)));
        self.lost |= answer.is_some();
        answer.is_some()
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
        loop {
            self.settle();
            let mut call = pin!(asked(self.id, self.covers().0));
            if poll(call.as_mut()).is_none() {
                act();
                let answer = poll(call);
                self.lost |= answer.is_some();
                return answer;
            }
            self.lost = true;
        }
    }

    /// Close the session while the app waits. A newer call ends an older one.
    pub fn close(&mut self) -> Result<(), String> {
        loop {
            self.settle();
            let number = self.covers().0;
            let mut old = pin!(asked(self.id, number));
            let mut new = pin!(asked(self.id, number));
            if poll(old.as_mut()).is_some() || poll(new.as_mut()).is_some() {
                self.lost = true;
                continue;
            }
            assert!(matches!(poll(old), Some(None)), "two calls wait");
            close_session(self.id)?;
            assert!(
                matches!(poll(new), Some(None)),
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

/// The node behind a session, for entries that the app cannot write.
#[frb(ignore)]
pub fn session_node(id: u64) -> Result<Arc<Node>, String> {
    Ok(Arc::clone(&get_session(id)?.node))
}

/// One window, read as a frame reads it.
#[frb(ignore)]
pub fn read_window(id: u64, request: &WindowRequestDto) -> Result<WindowDto, String> {
    let (rt, address) = (get_session(id)?, request.parse()?);
    let read = rt.read_window(request, &address);
    read.map_err(|e| e.to_string())
}

/// The files of one chat, as a frame has them.
#[frb(ignore)]
pub fn read_files(id: u64, chat_id_hex: &str) -> Result<Vec<FileDto>, String> {
    let (rt, chat) = session_and_aud(id, "chat_id", chat_id_hex)?;
    let names = rt.node.directory().map_err(|e| e.to_string())?;
    let files = rt.node.files(&[chat]).into_iter();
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
