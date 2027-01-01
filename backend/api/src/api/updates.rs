//! The desktop app alone opens this handle. Devices hands over the signed
//! bytes of a successful read. A click gets a separate connection and pass.

use super::{Node, get_session, runtime};
use flutter_rust_bridge::frb;
use lalia_node::service_client::{Body, PATIENCE, ServiceClient};
use lalia_node::{Clock, SystemClock};
use lalia_release::update::{Offer, Problem, Request, Update};
use lalia_release::{Answer, Built, Failed, Manifest, Versions};
use std::io::{self, Read};
use std::sync::{Arc, Weak};
use tokio::sync::watch;

const SYSTEM: &str = if cfg!(windows) {
    "windows-x64"
} else if cfg!(target_os = "macos") {
    "macos-universal"
} else {
    "linux-x64"
};

pub struct UpdateView {
    pub number: u64,
    pub running: String,
    pub offered: Option<String>,
    pub ready: Option<String>,
    pub loading: bool,
    pub asking: bool,
    pub looking: bool,
    pub removed: bool,
    pub failed: Option<u64>,
    pub received: u64,
    pub size: u64,
    pub busy: bool,
    pub closing: bool,
    pub answer: String,
    pub last_answer_ms: Option<i64>,
    pub problem: Option<String>,
    pub restart_problem: Option<String>,
}

struct State {
    number: u64,
    update: Update,
    answer: String,
    last_answer_ms: Option<i64>,
    restart_problem: Option<Problem>,
    voice: bool,
    media: bool,
    removed: bool,
    looking: bool,
    failed: Option<u64>,
}

impl State {
    fn busy(&self) -> bool {
        self.voice || self.media
    }

    fn media_changed(&mut self) {
        let busy = self.busy();
        self.change(|update| update.busy(busy));
    }

    fn change<T>(&mut self, f: impl FnOnce(&mut Update) -> T) -> T {
        self.number += 1;
        f(&mut self.update)
    }
}

#[frb(opaque)]
pub struct Updates {
    built: Built,
    installed: Option<Manifest>,
    versions: Versions,
    _running: std::fs::File,
    node: Weak<Node>,
    service: ServiceClient,
    state: Arc<watch::Sender<State>>,
    closed: watch::Receiver<bool>,
}

/// No handle in a developer build, or for a program outside the download.
pub fn open_updates(session_id: u64, service: String) -> Option<Updates> {
    let built = Built::this()?;
    let versions = Versions::of(&std::env::current_exe().ok()?)?;
    if versions.number() != built.number {
        return None;
    }
    let session = get_session(session_id).ok()?;
    let service = ServiceClient::new(&service, PATIENCE).ok()?;
    let running = versions.tidy().ok()?;
    let ready = versions.waiting(&built, SYSTEM).ok()?;
    let mut voice = session.node.voice().view();
    let busy = voice.borrow_and_update().mine.is_some();
    let mut update = Update::start(ready);
    update.busy(busy);
    let state = Arc::new(watch::Sender::new(State {
        number: 1,
        update,
        voice: busy,
        media: false,
        removed: false,
        looking: false,
        failed: None,
        answer: String::new(),
        last_answer_ms: None,
        restart_problem: None,
    }));
    let weak = Arc::downgrade(&state);
    let mut closed = session.closed_tx.subscribe();
    runtime().spawn(async move {
        let mut before = busy;
        loop {
            let now = tokio::select! {
                _ = closed.wait_for(|v| *v) => return,
                view = voice.wait_for(|v| v.mine.is_some() != before) => match view {
                    Ok(v) => v.mine.is_some(),
                    Err(_) => return,
                },
            };
            let Some(state) = weak.upgrade() else { return };
            state.send_modify(|s| {
                s.voice = now;
                s.media_changed();
            });
            before = now;
        }
    });
    Some(Updates {
        installed: versions.installed(&built),
        built,
        versions,
        _running: running,
        node: Arc::downgrade(&session.node),
        service,
        state,
        closed: session.closed_tx.subscribe(),
    })
}

impl Updates {
    /// The last answer is safe to display: no text of the service, only
    /// fixed sentences and version names from checked manifests.
    fn check(&self, bytes: Vec<u8>) -> Option<Offer> {
        let result = Offer::check(&self.built, self.installed.as_ref(), SYSTEM, bytes);
        let failed = result
            .as_ref()
            .ok()
            .filter(|o| self.versions.failed(o.number()));
        let unchecked = "The newest version cannot be checked.";
        let (line, log) = match &result {
            Ok(offer) if failed.is_some() => (
                format!("Version {} did not start here.", offer.version()),
                "failed here",
            ),
            Ok(_) => (String::new(), "newer"),
            Err(answer) => match **answer {
                Answer::Newer { .. } => unreachable!(),
                Answer::SameOrOlder => ("This is the newest version.".into(), "same or older"),
                Answer::NotForThisSystem { ref version } => (
                    format!("Version {version} is not there for this system yet."),
                    "not for this system",
                ),
                Answer::UnknownKey => (unchecked.into(), "unknown key"),
                Answer::OtherContent => (unchecked.into(), "same number, other content"),
                Answer::BadSignature => (unchecked.into(), "bad signature"),
                Answer::Unreadable => (unchecked.into(), "unreadable"),
            },
        };
        crate::log::line("updates", log);
        self.state.send_modify(|s| {
            s.number += 1;
            s.failed = failed.map(Offer::number);
            s.last_answer_ms = Some(SystemClock.now_ms());
            if let Some(number) = s.failed {
                s.update.put_aside(number);
            }
            s.answer = line;
        });
        if failed.is_some() { None } else { result.ok() }
    }

    pub fn answer(&self, release: Vec<u8>) {
        if let Some(offer) = self.check(release) {
            self.state.send_modify(|s| {
                if !s.removed {
                    s.change(|update| update.offer(offer));
                }
            });
        }
    }

    pub fn removed(&self) {
        self.state.send_modify(|s| {
            s.removed = true;
            s.change(Update::removed);
        });
    }

    /// The roster read is also the manual check in Settings. An interrupted
    /// question leaves the previous answer in place.
    pub fn looking(&self, now: bool) {
        self.state.send_modify(|s| {
            s.number += 1;
            s.looking = now;
        });
    }

    pub fn no_release(&self, reached: bool) {
        crate::log::line("updates", if reached { "no release" } else { "no answer" });
        self.state.send_modify(|s| {
            s.number += 1;
            s.failed = None;
            s.answer = if reached {
                s.last_answer_ms = Some(SystemClock.now_ms());
                "There is no news about versions right now."
            } else {
                "The sign-in service did not answer."
            }
            .into();
        });
    }

    pub fn cancel(&self) {
        self.state.send_modify(|s| s.change(Update::cancel));
    }

    /// Includes streams and joins which the node has not seen yet. Apply
    /// these in window order, so a quick leave cannot overtake a join.
    #[frb(sync)]
    pub fn busy(&self, media: bool) {
        self.state.send_modify(|s| {
            s.media = media;
            s.media_changed();
        });
    }

    pub async fn next(&self, last_number: u64) -> Option<UpdateView> {
        let mut view = self.state.subscribe();
        let mut closed = self.closed.clone();
        tokio::select! {
            biased;
            _ = closed.wait_for(|v| *v) => None,
            state = view.wait_for(|s| s.number != last_number) => state.ok().map(|s| self.view(&s)),
        }
    }

    fn view(&self, state: &State) -> UpdateView {
        let u = &state.update;
        let file = u.target().or_else(|| u.offered());
        let size = file.map_or(0, |o| o.file().size);
        UpdateView {
            number: state.number,
            running: self.built.version.clone(),
            offered: file.map(|o| o.version().to_owned()),
            ready: u.ready().map(|o| o.version().to_owned()),
            loading: u.loading().is_some(),
            asking: u.loading().is_some() && u.target().is_none(),
            looking: state.looking,
            removed: state.removed,
            failed: state.failed,
            received: u.received(),
            size,
            busy: state.busy(),
            closing: u.closing(),
            last_answer_ms: state.last_answer_ms,
            answer: if state.looking {
                "Looking for a new version …".into()
            } else {
                state.answer.clone()
            },
            restart_problem: state.restart_problem.map(|why| match why {
                Problem::Full => "Not enough space to save the choice.".into(),
                Problem::Permission => format!(
                    "Lalia cannot write to {}.",
                    self.versions.place_folder().display()
                ),
                Problem::Disk(reason) => format!("The disk reports an error: {reason}."),
                Problem::Offline | Problem::Stopped | Problem::Damaged | Problem::AnotherCopy => {
                    unreachable!()
                }
            }),
            problem: u.problem().map(|why| match why {
                Problem::Offline => "No connection. The new version is not loaded.".into(),
                Problem::Stopped => "The download stopped. Load again.".into(),
                Problem::Damaged => "The download was damaged. Load again.".into(),
                Problem::Full => {
                    // The same decimal units as the app's file limit.
                    let amount = if size >= 1_000_000_000 {
                        let tenths = size.saturating_add(50_000_000) / 100_000_000;
                        format!("{}.{} GB", tenths / 10, tenths % 10)
                    } else {
                        format!("{} MB", size.div_ceil(1_000_000))
                    };
                    format!("Not enough space, {amount} are needed.")
                }
                Problem::Permission => format!(
                    "Lalia cannot write to {}.",
                    self.versions.folder().display()
                ),
                Problem::Disk(reason) => format!("The disk reports an error: {reason}."),
                Problem::AnotherCopy => {
                    "Another Lalia on this computer is loading it already.".into()
                }
            }),
        }
    }

    fn idle(&self) -> bool {
        !*self.closed.borrow()
            && self
                .node
                .upgrade()
                .is_some_and(|n| n.voice().view().borrow().mine.is_none())
    }

    /// Runs on a bridge worker, away from both the window and the network
    /// runtime. Only one response chunk at a time crosses into the reader.
    pub fn load(&self) {
        if !self.idle() {
            return;
        }
        let mut request = None;
        self.state.send_modify(|s| {
            request = s.change(|u| Some((u.load()?, u.offered()?.number())));
            if request.is_some() {
                s.restart_problem = None;
            }
        });
        if let Some((id, offered)) = request {
            let result = self.download(id, offered);
            self.state
                .send_modify(|s| s.change(|u| u.finish(id, result)));
        }
    }

    fn during<T>(&self, id: Request, work: impl Future<Output = T>) -> Option<T> {
        let mut state = self.state.subscribe();
        let mut closed = self.closed.clone();
        runtime().block_on(async {
            tokio::select! {
                biased;
                _ = closed.wait_for(|v| *v) => None,
                _ = state.wait_for(|s| s.update.loading() != Some(id)) => None,
                answer = work => Some(answer),
            }
        })
    }

    fn download(&self, id: Request, offered: u64) -> Result<(), Problem> {
        let node = self.node.upgrade().ok_or(Problem::Offline)?;
        let (refusal, mut download) = self
            .during(id, node.read_update(&self.service))
            .ok_or(Problem::Stopped)?
            .map_err(|_| Problem::Offline)?;
        drop(node);
        if matches!(
            refusal.as_deref(),
            Some("device_removed" | "person_removed" | "device_unknown")
        ) {
            self.removed();
            return Err(Problem::Stopped);
        }
        let next = match &mut download {
            Some(d) => self.check(std::mem::take(&mut d.release)),
            None => {
                self.no_release(true);
                None
            }
        };
        let (Some(download), Some(next)) = (download, next) else {
            // The fresh read contradicted the offer. Leave its answer in
            // Settings; there was no file to be damaged. Another window or
            // a later read may already have supplied a different offer.
            self.state.send_modify(|s| {
                if s.update.loading() == Some(id) {
                    s.change(|u| {
                        u.cancel();
                        u.put_aside(offered);
                    });
                }
            });
            return Ok(());
        };
        let mut target = None;
        self.state
            .send_modify(|s| target = s.change(|u| u.fresh(id, next)));
        let target = target.ok_or(Problem::Stopped)?;
        let body = self
            .during(id, download.get(target.file().sha256))
            .ok_or(Problem::Stopped)?
            .map_err(|_| Problem::Offline)?;
        let source = Source {
            driver: self,
            id,
            body,
            part: io::Cursor::default(),
        };
        let mut received = 0;
        let progress = |n| {
            received = n;
            self.state.send_modify(|s| s.change(|u| u.progress(id, n)));
        };
        let wanted = || self.state.borrow().update.loading() == Some(id) && self.idle();
        self.versions
            .load_offer(&target, source, progress, wanted)
            .map_err(|why| match why {
                Failed::Source(_) if received == 0 => Problem::Offline,
                Failed::Source(_) => Problem::Stopped,
                Failed::Damaged if received < target.file().size => Problem::Stopped,
                Failed::Damaged => Problem::Damaged,
                Failed::Busy => Problem::AnotherCopy,
                Failed::Disk(e) => disk_problem(e),
            })
    }

    /// If true, ask the window for the ordinary, cancellable close.
    pub fn restart(&self) -> bool {
        if !self.idle() {
            return false;
        }
        let mut number = None;
        self.state.send_modify(|s| {
            if s.change(Update::restart) {
                s.restart_problem = None;
                number = s.update.ready().map(Offer::number);
            }
        });
        let Some(n) = number else { return false };
        if let Err(error) = self.versions.try_choice(n) {
            self.state.send_modify(|s| {
                if s.update.closing() {
                    s.change(|u| u.closed(false));
                    s.restart_problem = Some(disk_problem(error));
                }
            });
            return false;
        }
        self.state.borrow().update.closing()
    }

    /// Keep this handle through the end of the session. No click, or a
    /// refusal because something was unsaved, leaves no mark.
    pub fn closed(&self, accepted: bool) -> Result<(), String> {
        let mut choose = None;
        self.state
            .send_modify(|s| choose = s.change(|u| u.closed(accepted)));
        if let Some(n) = choose {
            const FAILED: &str = "Lalia could not restart. Close this window and open Lalia again.";
            self.versions.choose(n).map_err(|_| FAILED.to_owned())?;
            self.versions.restart().map_err(|_| FAILED.to_owned())?;
        }
        Ok(())
    }
}

fn disk_problem(error: io::Error) -> Problem {
    use io::ErrorKind::{PermissionDenied, QuotaExceeded, ReadOnlyFilesystem, StorageFull};
    let kind = error.kind();
    if matches!(kind, PermissionDenied | ReadOnlyFilesystem) {
        Problem::Permission
    } else if matches!(kind, StorageFull | QuotaExceeded) {
        Problem::Full
    } else {
        Problem::Disk(kind)
    }
}

struct Source<'a> {
    driver: &'a Updates,
    id: Request,
    body: Body,
    part: io::Cursor<Vec<u8>>,
}

impl Read for Source<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.part.read(out)?;
            if count > 0 || out.is_empty() {
                return Ok(count);
            }
            let next = self
                .driver
                .during(self.id, self.body.next())
                .ok_or(io::ErrorKind::ConnectionAborted)??;
            let Some(bytes) = next else { return Ok(0) };
            self.part = io::Cursor::new(bytes);
        }
    }
}
