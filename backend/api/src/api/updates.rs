//! The desktop app alone opens this handle. Devices hands over the signed
//! bytes of a successful read. A click gets a separate connection and pass.

use super::{Node, get_session, runtime};
use flutter_rust_bridge::frb;
use lalia_node::service_client::{Body, Download, PATIENCE, ServiceClient, read_folder};
use lalia_node::{Clock, SystemClock};
use lalia_release::update::{Offer, Problem, Request, Update};
use lalia_release::{
    Address, Answer, Built, Choice, Damaged, Failed, Forget, Keys, Trust, Versions,
};
use std::io::{self, Read};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use tokio::sync::watch;

const KEY_CHANGED: &str = "The release key was changed. This version is not started.";

const SYSTEM: &str = if cfg!(windows) {
    "windows-x64"
} else if cfg!(target_os = "macos") {
    "macos-universal"
} else {
    "linux-x64"
};

/// For Settings. A key is named by its `SHA256:…`, never by the name that its maker gave it.
#[derive(Clone)]
pub struct ReleaseKeys {
    /// Of the keys that came with this version.
    pub built: Vec<String>,
    /// Of the key that the person chose instead.
    pub own: Option<String>,
    /// That key as it was pasted, to change the rest of the choice.
    pub own_line: Option<String>,
    /// Where releases are asked for, if not at the sign-in service.
    pub address: Option<String>,
    /// The saved choice cannot be read, so no version is believed.
    pub damaged: bool,
}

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
    pub keys: ReleaseKeys,
}

struct State {
    number: u64,
    update: Update,
    answer: String,
    last_answer_ms: Option<i64>,
    restart_problem: Option<String>,
    voice: bool,
    media: bool,
    removed: bool,
    looking: bool,
    /// The same for a question of its own.
    asking: bool,
    failed: Option<u64>,
    keys: ReleaseKeys,
}

impl State {
    fn busy(&self) -> bool {
        self.voice || self.media
    }

    fn media_changed(&mut self) {
        let busy = self.busy();
        self.change(|update| update.busy(busy));
    }

    fn offer(&mut self, offer: Offer) {
        if !self.removed {
            self.change(|update| update.offer(offer));
        }
    }

    fn change<T>(&mut self, f: impl FnOnce(&mut Update) -> T) -> T {
        self.number += 1;
        f(&mut self.update)
    }
}

#[frb(opaque)]
pub struct Updates {
    built: Built,
    versions: Versions,
    /// Held from the look into the file to the end of what depends on it, so that a save in
    /// this window comes before or after, never between. Never across a question.
    trust: Mutex<Trust>,
    _running: std::fs::File,
    node: Weak<Node>,
    service: ServiceClient,
    /// A trial: the service is on this computer, so an address can be too.
    local: bool,
    state: Arc<watch::Sender<State>>,
    closed: watch::Receiver<bool>,
}

fn release_keys(built: &Built, trust: &Trust) -> ReleaseKeys {
    let saved = trust.saved();
    let own = saved.ok().and_then(|choice| choice.key.as_ref());
    ReleaseKeys {
        built: built.keys.fingerprints().collect(),
        own: own.and_then(|key| key.fingerprints().next()),
        own_line: own.and_then(|key| key.public().next()),
        address: saved
            .ok()
            .and_then(|choice| Some(choice.address.as_ref()?.as_str().to_owned())),
        damaged: saved.is_err(),
    }
}

/// No handle in a developer build, or for a program outside the download.
pub fn open_updates(session_id: u64, service: String) -> Option<Updates> {
    let built = Built::this()?;
    let versions = Versions::of(&std::env::current_exe().ok()?)?;
    if versions.number() != built.number {
        return None;
    }
    let session = get_session(session_id).ok()?;
    let local = Address::read(&service).is_some_and(|a| a.is_local());
    let service = ServiceClient::new(&service, PATIENCE).ok()?;
    let running = versions.tidy().ok()?;
    let (trust, ready) = Trust::start(built.clone(), versions.clone(), SYSTEM).ok()?;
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
        asking: false,
        failed: None,
        answer: String::new(),
        last_answer_ms: None,
        restart_problem: None,
        keys: release_keys(&built, &trust),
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
        built,
        versions,
        trust: Mutex::new(trust),
        _running: running,
        node: Arc::downgrade(&session.node),
        service,
        local,
        state,
        closed: session.closed_tx.subscribe(),
    })
}

impl Updates {
    fn trust(&self) -> MutexGuard<'_, Trust> {
        self.trust.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Each step that believes a signature begins here. True if another window has changed
    /// the release key: then this one has forgotten everything from before.
    fn follow(&self) -> (MutexGuard<'_, Trust>, bool) {
        let mut trust = self.trust();
        let changed = trust.follow();
        let forgotten = changed.is_some();
        if let Some(forget) = changed {
            self.forget(&trust, forget);
        }
        (trust, forgotten)
    }

    fn forget(&self, trust: &Trust, forget: Forget) {
        crate::log::line("updates", "other release key");
        let keys = release_keys(&self.built, trust);
        self.state.send_modify(|s| {
            s.change(|update| update.forget(forget));
            s.keys = keys;
            s.failed = None;
            s.answer.clear();
            s.restart_problem = None;
        });
    }

    /// The last answer is safe to display: no text of the service, only
    /// fixed sentences and version names from checked manifests.
    fn check<T>(&self, bytes: Vec<u8>, then: impl FnOnce(&mut State, Offer) -> T) -> Option<T> {
        let (trust, _) = self.follow();
        let result = trust.check(bytes)?;
        let own = trust.saved().is_ok_and(|choice| choice.key.is_some());
        let failed = result
            .as_ref()
            .ok()
            .filter(|o| self.versions.failed(o.number()));
        let unchecked = if own {
            "The newest version cannot be checked with your own release key."
        } else {
            "The newest version cannot be checked."
        };
        let (line, log) = match &result {
            Ok(offer) if failed.is_some() => (
                format!("Version {} did not start here.", offer.version()),
                "failed here",
            ),
            Ok(_) => (String::new(), "newer"),
            Err(answer) => match **answer {
                Answer::Newer { .. } => unreachable!(),
                Answer::SameOrOlder => ("This is the newest version.".into(), "same or older"),
                Answer::Below {
                    ref version,
                    number,
                } => (
                    format!(
                        "Version {version} of this key has number {number}, below this app's \
                         {}. Lalia never goes down. Unpack its download into a new folder.",
                        self.built.number
                    ),
                    "below",
                ),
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
        if failed.is_some() {
            return None;
        }
        let offer = result.ok()?;
        let mut done = None;
        self.state.send_modify(|s| done = Some(then(s, offer)));
        done
    }

    /// The one that counts now, also if another window has just set it.
    /// With a damaged choice nothing is asked, and nothing that arrives counts.
    fn address(&self) -> Result<Option<Address>, Damaged> {
        Ok(self.follow().0.saved()?.address.clone())
    }

    /// What the service says. With an address of its own, its word about versions is nothing.
    pub fn answer(&self, release: Vec<u8>) {
        if self.address() == Ok(None) {
            self.check(release, State::offer);
        }
    }

    pub fn removed(&self) {
        self.state.send_modify(|s| {
            s.removed = true;
            s.change(Update::removed);
        });
    }

    /// The roster read is also the manual check in Settings. An interrupted
    /// question leaves the previous answer in place. An address is asked when the
    /// service is.
    pub fn looking(&self, now: bool) {
        self.state.send_modify(|s| {
            s.number += 1;
            s.looking = now;
        });
        if now && matches!(self.address(), Ok(Some(_))) {
            self.look();
        }
    }

    pub fn no_release(&self, reached: bool) {
        if self.address() == Ok(None) {
            self.no_answer(reached, "The sign-in service did not answer.");
        }
    }

    fn no_answer(&self, reached: bool, unreached: &str) {
        crate::log::line("updates", if reached { "no release" } else { "no answer" });
        self.state.send_modify(|s| {
            s.number += 1;
            s.failed = None;
            s.answer = if reached {
                s.last_answer_ms = Some(SystemClock.now_ms());
                "There is no news about versions right now."
            } else {
                unreached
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
            looking: state.looking || state.asking,
            removed: state.removed,
            failed: state.failed,
            received: u.received(),
            size,
            busy: state.busy(),
            closing: u.closing(),
            last_answer_ms: state.last_answer_ms,
            answer: if state.looking || state.asking {
                "Looking for a new version …".into()
            } else {
                state.answer.clone()
            },
            restart_problem: state.restart_problem.clone(),
            keys: state.keys.clone(),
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

    fn key(&self, line: &str) -> Result<Keys, &'static str> {
        let key = Keys::one(line).ok_or("This is not a release key.")?;
        if self.built.keys.hold(&key) {
            return Err("This key came with Lalia already.");
        }
        Ok(key)
    }

    /// The `SHA256:…` of a pasted line, or what is wrong with it.
    #[frb(sync)]
    pub fn read_key(&self, line: String) -> Result<String, String> {
        let key = self.key(&line)?;
        Ok(key.fingerprints().collect())
    }

    /// An address as it will be asked, or what is wrong with it.
    #[frb(sync)]
    pub fn read_address(&self, line: String) -> Result<String, String> {
        Ok(folder(&line, self.local)?.as_str().to_owned())
    }

    /// Whoever can call this decides which program runs here next. So only the form in
    /// Settings does, and no message, command, link, extension or answer leads to it.
    ///
    /// Without a line the keys that came with Lalia count again, and without an address the
    /// sign-in service. True if something has changed: then call [`Self::look`].
    pub fn choose_key(
        &self,
        line: Option<String>,
        address: Option<String>,
    ) -> Result<bool, String> {
        let key = line.map(|line| self.key(&line)).transpose()?;
        let address = address.map(|line| folder(&line, self.local)).transpose()?;
        let choice = Choice { key, address };
        let mut trust = self.trust();
        let (forget, saved) = trust.choose(&choice);
        let changed = forget.is_some();
        if let Some(forget) = forget {
            self.forget(&trust, forget);
        }
        if let Err(why) = saved {
            crate::log::line(
                "updates",
                &format!("release key not saved {:?}", why.kind()),
            );
        }
        if trust.saved() == Ok(&choice) {
            Ok(changed)
        } else {
            let folder = self.versions.folder().display();
            Err(format!("Lalia cannot write to {folder}."))
        }
    }

    /// Asks at once, on a connection of its own: the one for devices may be busy.
    pub fn look(&self) {
        let Ok(address) = self.address() else {
            return;
        };
        if self.state.borrow().removed {
            return;
        }
        let asking = |now| {
            self.state.send_modify(|s| {
                s.number += 1;
                s.asking = now;
            });
        };
        asking(true);
        let answer = self.read(None, address.as_ref());
        // What comes from a place that no longer counts is no news.
        if self.address().as_ref() == Ok(&address) {
            match answer {
                Ok(Some(download)) => {
                    self.check(download.release, State::offer);
                }
                Ok(None) | Err(Problem::Stopped) => {}
                Err(_) if address.is_some() => {
                    self.no_answer(false, "The address did not answer.");
                }
                Err(_) => self.no_release(false),
            }
        }
        asking(false);
    }

    /// Runs on a bridge worker, away from both the window and the network
    /// runtime. Only one response chunk at a time crosses into the reader.
    pub fn load(&self) {
        if !self.idle() {
            return;
        }
        let (trust, forgotten) = self.follow();
        let mut request = None;
        self.state.send_modify(|s| {
            request = s.change(|u| Some((u.load()?, u.offered()?.number())));
            if request.is_some() {
                s.restart_problem = None;
            }
        });
        drop(trust);
        if let Some((id, offered)) = request {
            let result = self.download(id, offered);
            self.state
                .send_modify(|s| s.change(|u| u.finish(id, result)));
        } else if forgotten {
            self.look();
        }
    }

    /// Until the session ends and, for a click, until that is over.
    fn during<T>(&self, id: Option<Request>, work: impl Future<Output = T>) -> Option<T> {
        let mut state = self.state.subscribe();
        let mut closed = self.closed.clone();
        runtime().block_on(async {
            tokio::select! {
                biased;
                _ = closed.wait_for(|v| *v) => None,
                _ = state.wait_for(|s| id.is_some() && s.update.loading() != id) => None,
                answer = work => Some(answer),
            }
        })
    }

    /// A new answer, from the service with a fresh pass. None if it has no release.
    fn read(
        &self,
        id: Option<Request>,
        address: Option<&Address>,
    ) -> Result<Option<Download>, Problem> {
        if let Some(address) = address {
            // The file can hold what the form would not take.
            folder(address.as_str(), self.local).map_err(|_| Problem::Offline)?;
            return self
                .during(id, read_folder(address.as_str(), PATIENCE))
                .ok_or(Problem::Stopped)?
                .map(Some)
                .map_err(|_| Problem::Offline);
        }
        let node = self.node.upgrade().ok_or(Problem::Offline)?;
        let (refusal, download) = self
            .during(id, node.read_update(&self.service))
            .ok_or(Problem::Stopped)?
            .map_err(|_| Problem::Offline)?;
        if matches!(
            refusal.as_deref(),
            Some("device_removed" | "person_removed" | "device_unknown")
        ) {
            self.removed();
            return Err(Problem::Stopped);
        }
        if download.is_none() {
            self.no_release(true);
        }
        Ok(download)
    }

    fn download(&self, id: Request, offered: u64) -> Result<(), Problem> {
        let address = self.address().map_err(|_| Problem::Stopped)?;
        let mut download = self.read(Some(id), address.as_ref())?;
        let target = download.as_mut().and_then(|d| {
            self.check(std::mem::take(&mut d.release), |s, next| {
                let target = s.change(|u| u.fresh(id, next.clone()));
                if target.is_none() {
                    // The click is over, perhaps because of another key. It loads nothing.
                    s.offer(next);
                }
                target
            })
        });
        let (Some(download), Some(target)) = (download, target) else {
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
        let target = target.ok_or(Problem::Stopped)?;
        let body = self
            .during(Some(id), download.get(target.file().sha256))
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

    fn disk_sentence(&self, error: io::Error) -> String {
        match disk_problem(error) {
            Problem::Full => "Not enough space to save the choice.".into(),
            Problem::Permission => format!(
                "Lalia cannot write to {}.",
                self.versions.place_folder().display()
            ),
            Problem::Disk(reason) => format!("The disk reports an error: {reason}."),
            Problem::Offline | Problem::Stopped | Problem::Damaged | Problem::AnotherCopy => {
                unreachable!()
            }
        }
    }

    /// The last look at the keys before a start. If they are others now and did not sign it,
    /// it is forgotten and the window says so.
    fn may_start(&self, trust: &mut Trust, ready: &Offer) -> bool {
        if let Some(forget) = trust.follow_ready(ready) {
            self.forget(trust, forget);
        }
        let same = self.state.borrow().update.ready() == Some(ready);
        if !same {
            self.state.send_modify(|s| {
                s.number += 1;
                s.restart_problem = Some(KEY_CHANGED.into());
            });
        }
        same
    }

    /// If true, ask the window for the ordinary, cancellable close.
    pub fn restart(&self) -> bool {
        if !self.idle() {
            return false;
        }
        let Some(ready) = self.state.borrow().update.ready().cloned() else {
            return false;
        };
        let mut trust = self.trust();
        if !self.may_start(&mut trust, &ready) {
            drop(trust);
            self.look();
            return false;
        }
        let mut number = None;
        self.state.send_modify(|s| {
            if s.update.ready() == Some(&ready) && s.change(Update::restart) {
                s.restart_problem = None;
                number = Some(ready.number());
            }
        });
        let Some(n) = number else { return false };
        if let Err(error) = self.versions.try_choice(n) {
            let why = self.disk_sentence(error);
            self.state.send_modify(|s| {
                if s.update.closing() {
                    s.change(|u| u.closed(false));
                    s.restart_problem = Some(why);
                }
            });
            return false;
        }
        self.state.borrow().update.closing()
    }

    /// Keep this handle through the end of the session. No click, or a
    /// refusal because something was unsaved, leaves no mark.
    pub fn closed(&self, accepted: bool) -> Result<(), String> {
        // The profile is closed by now, so the window that comes back has only these words.
        let sentence = |why: &str| format!("{why} Close this window and open Lalia again.");
        let mut trust = self.trust();
        let mut accepted_one = None;
        self.state.send_modify(|s| {
            let ready = s.update.ready().cloned();
            accepted_one = s.change(|u| u.closed(accepted)).and(ready);
        });
        let Some(ready) = accepted_one else {
            return Ok(());
        };
        if !self.may_start(&mut trust, &ready) {
            return Err(sentence(KEY_CHANGED));
        }
        let start = || {
            self.versions.choose(ready.number())?;
            self.versions.restart()
        };
        start().map_err(|_| sentence("Lalia could not restart."))
    }
}

/// Only a trial, whose service is on this computer too, goes without HTTPS.
fn folder(line: &str, local: bool) -> Result<Address, &'static str> {
    Address::read(line)
        .filter(|address| local || !address.is_local())
        .ok_or("An address is https:// and a name, without user name, ? or #.")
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
                .during(Some(self.id), self.body.next())
                .ok_or(io::ErrorKind::ConnectionAborted)??;
            let Some(bytes) = next else { return Ok(0) };
            self.part = io::Cursor::new(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::folder;

    #[test]
    fn only_a_trial_loads_without_https() {
        let here = "http://127.0.0.1:80/fork";
        assert!(folder(here, false).is_err());
        assert!(folder(here, true).is_ok());
        for local in [false, true] {
            assert!(folder("https://fork.example", local).is_ok());
            assert!(folder("http://fork.example", local).is_err());
        }
    }
}
