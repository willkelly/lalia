//! Voice in a channel or a private chat (doc/design/live-sessions.md).
//!
//! One task holds the live state. The rest of the program sends it clicks
//! and reads the newest `View`.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use lalia_core::Clock;
use lalia_core::window::VoiceChoices;
use lalia_proto::ids::{DeviceId, MemberId};
use lalia_proto::link::{Handle, Path};
use lalia_proto::live::{Access, AppSound, Effect, Event, Live, Message, Relayed, slept_between};
pub use lalia_proto::live::{
    App, FilmId, Mic, Notice, Pictures, Place, Press, Sign, SoundOffer, Step, Tile, Unheard, Waits,
    Way,
};
use lalia_proto::live::{TimeAnswer, TimeAsk};
use lalia_proto::trust::Trust;
use lalia_screen::{Feed, PickedPcm, PickedSound, Screen};
pub use lalia_voice::line::{End, Line as SoundLine};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::LinkClock;
use crate::sync::Node;
use crate::tasks::NodeTasks;

#[cfg(test)]
#[path = "../../test_common.rs"]
mod common;
mod forward;
mod hold;
#[cfg(test)]
mod hold_tests;
mod line;
mod near;
mod observe;
#[cfg(test)]
mod picked_tests;
mod places;
mod progress;
mod recording;
mod screen;
mod worker;

pub use hold::{Hold, Source};
pub use near::Near;
#[cfg(feature = "test-support")]
pub use observe::Trial;
use observe::{Input, Probe};
pub use progress::Outgoing;
pub use screen::Stream;
use screen::{FromScreen, Screens, Watched};

pub(crate) use line::Lines;
use line::{FromLink, Line, Packet};
use places::Places;
use recording::{Recording, Recordings};
use worker::{Heard, HeardApp, Said, Worker};

pub const MAX_VOLUME: u8 = 200;

/// The sound of a shared app is sent if no more than this waits: two packets
/// of it and some of voice. So voice always comes first.
const BEHIND: usize = 1024;

/// The sound worker of my join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// The app has not taken the lines yet, or the devices still open.
    Starting,
    Running,
    /// There is no microphone that could be opened.
    ListenOnly,
}

/// The film of my room, as I follow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Film {
    /// Its time is on the clock of this computer (`LinkClock::micros`).
    pub step: Step,
    /// So far from where its teller has it can the step lie here.
    pub within_us: i64,
    /// Then nobody can press here.
    pub waits: Option<Waits>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mine {
    /// Of this join. A later one has another number.
    pub number: u64,
    pub place: Place,
    /// Exactly in the room of a film.
    pub film: Option<Film>,
    pub mic: Mic,
    pub outgoing: Outgoing,
    /// What the others are told: nobody hears me until I do something.
    pub muted: bool,
    /// The microphone did not open.
    pub unheard: Option<Unheard>,
    pub sound: Sound,
    pub share: Option<MyShare>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MyShare {
    /// The picker is still open, and nobody was told.
    pub picking: bool,
    /// Those with a place, even during a path change.
    pub viewers: Vec<DeviceId>,
    pub relay_limited: bool,
    pub sound: Option<MySound>,
    pub offer: SoundOffer,
    /// The current picker owner, also after a choice. `program` is the
    /// key of this selection, even when the same window is picked again.
    pub picked: Option<App>,
}

/// The app that is heard with my screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MySound {
    /// Of this choice, for `Voice::take_recording`.
    pub number: u64,
    pub app: App,
    /// It has a stream now.
    pub plays: bool,
}

/// Somebody shares a screen in my place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shared {
    /// Its number, for `Command::Watch`.
    pub stream: u64,
    pub width: u32,
    pub height: u32,
    pub tile: Tile,
    /// How loud I hear the app that is shared with it. None: there is none.
    pub sound: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub device: DeviceId,
    /// Their computer says that sound leaves it.
    pub mic: bool,
    /// Nobody hears them until they do something about it.
    pub muted: bool,
    /// Their sound comes through a relay.
    pub relayed: bool,
    /// What they say about their film.
    pub sign: Option<Sign>,
    /// Where I hear them, in degrees: -90 is left, 90 is right. Only in the
    /// place that I have joined, 0 elsewhere.
    pub place: i8,
    /// I chose it.
    pub own_place: bool,
    pub shared: Option<Shared>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    /// Grows with every change. The first one is 1.
    pub number: u64,
    pub mine: Option<Mine>,
    pub way: Way,
    /// I join muted.
    pub muted: bool,
    /// The other devices in each place that has any, and that I may see.
    pub places: BTreeMap<Place, Vec<Person>>,
    /// In percent, only for people who are not at 100.
    pub volumes: BTreeMap<MemberId, u8>,
    /// As I chose them, also of people who are not here.
    pub own_places: BTreeMap<MemberId, i8>,
    /// The last thing that needs words, with a number of its own.
    pub notice: Option<(u64, Notice)>,
    /// Why the share of that notice failed.
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Command {
    Join(Place),
    Leave,
    Way(Way),
    /// The original down on `Voice::micros`. Ignored for a local source.
    Talk(Hold, i64),
    Hush(Hold),
    /// In this join.
    Mute(u64, bool),
    Volume(MemberId, u8),
    /// None gives them an automatic place again.
    Place(MemberId, Option<i8>),
    ResetPlaces,
    /// Opens the picker of the desktop.
    Share,
    StopShare,
    /// None: no sound with my screen. A picker key also binds that choice.
    ShareSound(Option<App>, Option<String>),
    Watch(Stream),
    StopWatching,
    /// Of the app that this device shares.
    AppVolume(DeviceId, u8),
    /// For everybody in the room of this join.
    Press(u64, Press),
    /// What the player of this join has to say.
    Sign(u64, Option<Sign>),
    /// The message with the film of this join is gone.
    FilmDeleted(u64),
}

impl Command {
    /// A stop for a particular picker key, or for the whole share.
    fn stops_sound(&self) -> Option<Option<&str>> {
        if let Self::ShareSound(None, Some(key)) = self {
            Some(Some(key))
        } else if matches!(self, Self::Leave | Self::StopShare) {
            Some(None)
        } else {
            None
        }
    }

    /// Whether it opens something. If the computer slept since the click,
    /// nobody may expect that any more. What only closes something, or is a
    /// setting, still counts.
    fn opens(&self) -> bool {
        match self {
            Self::Join(_)
            | Self::Talk(..)
            | Self::Mute(_, false)
            | Self::Share
            | Self::ShareSound(Some(_), _)
            | Self::Watch(_)
            | Self::Press(..) => true,
            Self::Leave
            | Self::Way(_)
            | Self::Hush(_)
            | Self::Mute(_, true)
            | Self::Volume(..)
            | Self::Place(..)
            | Self::ResetPlaces
            | Self::StopShare
            | Self::ShareSound(None, _)
            | Self::AppVolume(..)
            | Self::StopWatching
            | Self::Sign(..)
            | Self::FilmDeleted(_) => false,
        }
    }
}

/// With how long the computer had slept when it was clicked.
type Click = Input<(Duration, Command)>;

/// What waits until the app takes it, and the number that it is for.
type Offer<S> = Arc<Mutex<Option<(u64, S)>>>;

fn take<S>(offer: &Offer<S>, number: u64) -> Option<S> {
    let mut offer = offer.lock().unwrap();
    Some(offer.take_if(|(of, _)| *of == number)?.1)
}

#[test]
fn only_the_matching_offer_transfers_the_line_and_only_once() {
    let [near, far] = lalia_voice::line::pair();
    let offer = Arc::new(Mutex::new(Some((7, far))));
    assert!(take(&offer, 8).is_none());
    let line = SoundLine::from(take(&offer, 7).unwrap());
    assert!(take(&offer, 7).is_none());
    assert!(!near.ready(false));
    // SAFETY: the successful take gave this test sole ownership.
    unsafe { line.drop() };
    assert_eq!(std::io::Read::read(&mut &near, &mut [0]).unwrap(), 0);
}

pub struct Voice {
    probe: Probe,
    view: watch::Receiver<Arc<View>>,
    commands: Mutex<Option<mpsc::UnboundedSender<Click>>>,
    offer: Offer<[End; 2]>,
    recordings: Recordings,
    watched: Watched,
    deadlines: Arc<dyn LinkClock>,
    /// No choice will come any more, and none is on its way to the store.
    kept: CancellationToken,
    pub(crate) lines: Lines,
}

pub(crate) struct Setup {
    pub local: DeviceId,
    pub relays: Option<Arc<crate::sync::profile::Relays>>,
    pub clock: Arc<dyn Clock>,
    pub deadlines: Arc<dyn LinkClock>,
    pub trust: watch::Receiver<Arc<Trust>>,
    pub choices: VoiceChoices,
    pub screen: Arc<dyn Screen>,
    /// See `Live::new`.
    pub first: u32,
}

fn choices(view: &View) -> VoiceChoices {
    VoiceChoices {
        volumes: view.volumes.clone(),
        places: view.own_places.clone(),
        way: view.way,
        muted: view.muted,
    }
}

/// Save each change of a choice, until the driver has ended. A slider moves
/// faster than the disk, so only the newest state counts.
pub(crate) fn keep_choices(
    node: Weak<Node>,
    mut view: watch::Receiver<Arc<View>>,
    kept: DropGuard,
) -> impl Future<Output = ()> {
    // Read here, since a click may come before the task runs.
    let mut saved = choices(&view.borrow_and_update());
    async move {
        let _kept = kept;
        while view.changed().await.is_ok() {
            let (number, now) = {
                let current = view.borrow_and_update();
                (current.number, choices(&current))
            };
            if now == saved {
                continue;
            }
            let Some(node) = node.upgrade() else { return };
            match node.save_voice_choices(now.clone()).await {
                Ok(()) => {
                    node.voice().probe.saved(number);
                    saved = now;
                }
                // `Node::stop` saves the last ones.
                Err(_) if node.voice().closed() => {}
                Err(error) => tracing::warn!(%error, "a choice for voice was not saved"),
            }
        }
    }
}

impl Voice {
    pub(crate) fn start(tasks: &NodeTasks, setup: Setup, owner: Option<Weak<Node>>) -> Self {
        let (commands, clicks) = mpsc::unbounded_channel();
        let (lines, links, packets) = Lines::new();
        let first = View {
            number: 1,
            way: setup.choices.way,
            muted: setup.choices.muted,
            volumes: setup.choices.volumes.clone(),
            own_places: setup.choices.places.clone(),
            ..View::default()
        };
        let (tx, view) = watch::channel(Arc::new(first));
        let offer = Offer::default();
        let recordings = Recordings::default();
        let watched = Watched::default();
        let (screens, pictures) = Screens::new(setup.screen, watched.clone());
        let mut trust = setup.trust;
        let deadlines = setup.deadlines.clone();
        let probe = Probe::default();
        let driver = Driver {
            forward: forward::Network::new(setup.local, owner),
            relays: setup.relays,
            probe: probe.clone(),
            live: Live::new(
                setup.local,
                Relayed::Light,
                setup.deadlines.slept(),
                setup.choices.way,
                setup.choices.muted,
                setup.first,
            ),
            clock: setup.clock,
            deadlines: setup.deadlines,
            trust: trust.borrow_and_update().clone(),
            links: BTreeMap::new(),
            holds: hold::Holds::default(),
            progress: progress::Progress::default(),
            worker: None,
            listeners: BTreeSet::new(),
            volumes: setup.choices.volumes,
            seats: Places::new(setup.choices.places),
            notice: None,
            reason: None,
            screens,
            view: tx,
            offer: offer.clone(),
            recording: None,
            recordings: recordings.clone(),
            viewers: BTreeSet::new(),
            app_volumes: BTreeMap::new(),
        };
        // It passes on every packet of a call, so it must never wait.
        let job = driver.run(deadlines.clone(), clicks, links, packets, pictures, trust);
        let job = tasks.network(job);
        tasks.spawn(async move {
            job.await.ok();
        });
        Self {
            probe,
            view,
            commands: Mutex::new(Some(commands)),
            offer,
            recordings,
            watched,
            deadlines,
            kept: CancellationToken::new(),
            lines,
        }
    }

    /// For `keep_choices`.
    pub(crate) fn kept(&self) -> DropGuard {
        self.kept.clone().drop_guard()
    }

    /// Take no more clicks. Those that came before are finished, then it
    /// leaves.
    pub(crate) fn close(&self) {
        *self.commands.lock().unwrap() = None;
        self.recordings.stop(None);
    }

    fn closed(&self) -> bool {
        self.commands.lock().unwrap().is_none()
    }

    /// After `close`.
    pub(crate) async fn ended(&self) {
        self.kept.cancelled().await;
    }

    pub(crate) fn choices(&self) -> VoiceChoices {
        choices(&self.view.borrow())
    }

    /// The clock of [`Step::at_us`] and [`Press::at_us`].
    pub fn micros(&self) -> i64 {
        self.deadlines.micros()
    }

    pub fn view(&self) -> watch::Receiver<Arc<View>> {
        self.view.clone()
    }

    /// Nothing happens after the node has stopped.
    pub fn send(&self, command: Command) {
        self.try_send(command);
    }

    /// Whether the driver accepted delivery, including of a stop.
    pub fn try_send(&self, mut command: Command) -> bool {
        // A future stamp must not become valid while waiting in the queue.
        if let Command::Talk(hold, down_us) = &mut command
            && hold.source == Source::Global
            && *down_us > self.micros()
        {
            *down_us = -1;
        }
        if let Some(commands) = &*self.commands.lock().unwrap() {
            if let Some(key) = command.stops_sound() {
                self.recordings.stop(key);
            }
            let click = Click::Event((self.deadlines.slept(), command));
            return commands.send(click).is_ok();
        }
        false
    }

    /// The lines to its sound worker, controls first. They are given once for
    /// each join. Voice stops when the worker drops them.
    pub fn take_lines(&self, join: u64) -> Option<[End; 2]> {
        take(&self.offer, join)
    }

    /// Whoever takes it records the app of `MySound` with this number, until
    /// the line ends. It is given once. The sound ends when they drop it.
    pub fn take_recording(&self, number: u64) -> Option<End> {
        self.recordings.take(number)
    }

    /// A picked recording can only leave together with its PCM reader.
    pub fn take_picked_recording(&self, number: u64) -> Option<(End, PickedPcm)> {
        self.recordings
            .take_picked(number, || self.deadlines.slept())
    }

    pub fn refuse_recording(&self, number: u64) {
        self.recordings.refuse(number);
    }

    /// The pictures of a stream while I watch it.
    pub fn pictures(&self, stream: Stream) -> Option<Arc<Feed>> {
        let watched = self.watched.lock().unwrap();
        let (_, feed) = watched.as_ref().filter(|(of, _)| *of == stream)?;
        Some(feed.clone())
    }
}

fn app_volume(trust: &Trust, volumes: &BTreeMap<MemberId, u8>, device: DeviceId) -> u8 {
    let volume = trust.person(device).and_then(|m| volumes.get(&m));
    volume.copied().unwrap_or(100)
}

fn picked_app(picker: &PickedSound) -> Option<App> {
    let owner = picker.current()?;
    Some(App {
        name: owner.name,
        program: owner.key,
    })
}

fn accepts_choice(picker: Option<&PickedSound>, app: Option<&App>, key: Option<&str>) -> bool {
    match (picker, key) {
        (None, None) => true,
        (Some(picker), Some(key)) => match app {
            Some(app) => app.program == key && picked_app(picker).as_ref() == Some(app),
            None => picker.disable(key),
        },
        _ => false,
    }
}

struct Driver {
    forward: forward::Network,
    relays: Option<Arc<crate::sync::profile::Relays>>,
    probe: Probe,
    live: Live,
    clock: Arc<dyn Clock>,
    deadlines: Arc<dyn LinkClock>,
    trust: Arc<Trust>,
    links: BTreeMap<Handle, Line>,
    holds: hold::Holds,
    progress: progress::Progress,
    worker: Option<Worker>,
    /// My voice goes to these.
    listeners: BTreeSet<Handle>,
    volumes: BTreeMap<MemberId, u8>,
    seats: Places,
    notice: Option<(u64, Notice)>,
    /// Belongs to the notice with this number.
    reason: Option<(u64, String)>,
    screens: Screens,
    view: watch::Sender<Arc<View>>,
    offer: Offer<[End; 2]>,
    recording: Option<Recording>,
    recordings: Recordings,
    /// My pictures and the sound with them go to these.
    viewers: BTreeSet<Handle>,
    /// In percent, until the app ends.
    app_volumes: BTreeMap<MemberId, u8>,
}

impl Driver {
    async fn run(
        mut self,
        deadlines: Arc<dyn LinkClock>,
        mut clicks: mpsc::UnboundedReceiver<Click>,
        mut links: mpsc::UnboundedReceiver<Input<FromLink>>,
        mut packets: mpsc::Receiver<Packet>,
        mut pictures: mpsc::UnboundedReceiver<FromScreen>,
        mut trust: watch::Receiver<Arc<Trust>>,
    ) {
        let mut woken = deadlines.woken();
        loop {
            let expiry = hold::alarm(&*deadlines, self.holds.deadline());
            let ready = async {
                match &self.worker {
                    Some(worker) => worker.ready().await,
                    None => std::future::pending().await,
                }
            };
            let records = async {
                match &self.recording {
                    Some(recording) => recording.ready().await,
                    None => std::future::pending().await,
                }
            };
            let mut changed = true;
            tokio::select! {
                () = expiry => {}
                click = clicks.recv() => match click {
                    Some(click) => {
                        let Some((slept, command)) = click.take() else { continue };
                        // A click right after a new roster counts on it.
                        if trust.has_changed().unwrap_or(false) {
                            self.learn(&mut trust);
                        }
                        self.command(slept, command);
                    }
                    None => {
                        self.step(Event::Leave);
                        return self.settle();
                    }
                },
                Some(input) = links.recv() => match input.take() {
                    Some(event) => self.link(event),
                    None => continue,
                },
                Some((link, raw)) = packets.recv() => changed = self.hear(link, &raw),
                Some(said) = pictures.recv() => self.screen(said),
                event=self.forward.next(&*deadlines)=>changed=self.forwarded(event),
                () = self.screens.changed() => {
                    self.woke();
                }
                roster = trust.changed() => {
                    if roster.is_err() {
                        self.step(Event::Leave);
                        return self.settle();
                    }
                    self.learn(&mut trust);
                }
                () = &mut woken => {
                    // The new wait comes first, so no sleep is missed.
                    woken = deadlines.woken();
                    changed = self.woke();
                }
                () = ready => changed = self.listen(&clicks),
                () = records => changed = self.record(),
            }
            // Even a wake for an unrelated packet can be the first sign
            // that an open microphone has made no progress for a second.
            if changed || self.outgoing_changed() {
                self.settle();
            }
        }
    }

    fn learn(&mut self, trust: &mut watch::Receiver<Arc<Trust>>) {
        self.trust = trust.borrow_and_update().clone();
        self.step(Event::AccessChanged);
    }

    fn step(&mut self, event: Event) {
        self.step_at(self.deadlines.slept(), event);
    }

    fn step_at(&mut self, slept: Duration, event: Event) {
        let effects = self
            .forward
            .step(&mut self.live, &*self.trust, slept, event);
        for effect in effects {
            match effect {
                Effect::Send(link, ask) => {
                    if let Some(line) = self.links.get(&link) {
                        line.asks.send(ask).ok();
                    }
                }
                Effect::AskTime(link, number) => {
                    let ask = self.live.time_ask(number, self.deadlines.micros());
                    let socket = self.links.get(&link).and_then(|line| line.socket.upgrade());
                    if let (Some(socket), Some(ask)) = (socket, ask) {
                        socket.send_datagram(ask.encode());
                    }
                }
                Effect::Tell(what) => {
                    self.notice = Some((self.notice.map_or(1, |(n, _)| n + 1), what));
                }
            }
        }
        self.holds
            .follow(self.live.way(), self.live.mine().map(|m| (m.number, m.mic)));
    }

    fn expire(&mut self) -> bool {
        let expired = self.holds.expire(&*self.deadlines);
        if expired {
            self.step(Event::Talk(false));
        }
        expired
    }

    fn command(&mut self, clicked: Duration, command: Command) {
        if command.stops_sound().is_some() {
            self.recordings.stopped();
        }
        self.woke();
        self.expire();
        if let Command::Talk(Hold { join, .. }, _)
        | Command::Hush(Hold { join, .. })
        | Command::Mute(join, _)
        | Command::Press(join, _)
        | Command::Sign(join, _)
        | Command::FilmDeleted(join) = command
            && self.live.mine().is_none_or(|m| m.number != join)
        {
            return;
        }
        // Read once: the computer may also fall asleep in here.
        let slept = self.deadlines.slept();
        if command.opens() && slept_between(clicked, slept) {
            return;
        }
        let event = match command {
            Command::Join(place) => {
                self.forward
                    .join(self.relays.as_deref(), self.probe.forwarder());
                let now_ms = u64::try_from(self.clock.now_ms()).unwrap_or(0);
                Event::Join {
                    place,
                    now_ms,
                    now_us: self.deadlines.micros(),
                }
            }
            Command::Leave => Event::Leave,
            Command::Way(way) => Event::Way(way),
            Command::Talk(hold, down_us) => {
                let now = self.deadlines.micros();
                if !self.holds.down(hold, down_us, now, self.live.way()) {
                    return;
                }
                Event::Talk(true)
            }
            Command::Hush(hold) => {
                if !self.holds.up(hold) {
                    return;
                }
                Event::Talk(false)
            }
            Command::Mute(_, muted) => Event::Mute(muted),
            Command::Press(_, press) => Event::Press(press),
            Command::Sign(_, sign) => Event::Sign(sign),
            Command::FilmDeleted(_) => Event::FilmDeleted,
            Command::Volume(member, percent) => {
                self.volumes.insert(member, percent.min(MAX_VOLUME));
                self.volumes.retain(|_, percent| *percent != 100);
                return;
            }
            Command::Place(member, place) => return self.seats.choose(member, place),
            Command::ResetPlaces => return self.seats.reset(),
            Command::Share => Event::Share,
            Command::StopShare => Event::StopShare,
            Command::Watch((device, stream)) => Event::Watch { device, stream },
            Command::StopWatching => Event::StopWatching,
            Command::ShareSound(app, key) => {
                let picker = self.screens.picker();
                if !accepts_choice(picker.as_ref(), app.as_ref(), key.as_deref()) {
                    return;
                }
                Event::ShareSound(app)
            }
            Command::AppVolume(device, percent) => {
                if let Some(member) = self.trust.person(device) {
                    self.app_volumes.insert(member, percent.min(MAX_VOLUME));
                }
                return;
            }
        };
        self.step_at(slept, event);
    }

    fn link(&mut self, input: FromLink) {
        match input {
            FromLink::Up(link, run, line) => {
                self.links.insert(link, line);
                self.step(Event::LinkUp(link, run));
            }
            FromLink::Down(link) => {
                // A listener can return in the middle of the same press.
                self.links.remove(&link);
                self.step(Event::LinkDown(link));
            }
            FromLink::Offline => self.step(Event::Offline),
            FromLink::Path(link, route) => {
                if let Some(line) = self.links.get_mut(&link) {
                    let path = line.select(route, self.relays.as_deref());
                    let event = if self.forward.enabled() {
                        Event::Forward(line.forward_path(link))
                    } else {
                        Event::Path(link, path)
                    };
                    self.step(event);
                }
            }
            FromLink::Note(link, message, seen) => {
                match message {
                    Message::State(told) => {
                        if self.forward.enabled()
                            && told
                                .here
                                .as_ref()
                                .is_some_and(|h| h.watching.is_some() || h.voices == Some(true))
                            && let Some(line) = self.links.get_mut(&link)
                        {
                            let change = line.forward_path(link);
                            self.step(Event::Forward(change));
                        }
                        self.step(Event::Heard(link, told));
                    }
                    Message::Ask(ask) => self.step(Event::Asked(link, ask)),
                    Message::Unknown => {}
                }
                drop(seen);
            }
            FromLink::Pictures(link, header, recv) => {
                if !self.woke() && self.live.accepts(&*self.trust, link, header.number) {
                    self.screens.arrive(link.peer, header, recv);
                }
            }
        }
    }

    fn screen(&mut self, said: FromScreen) {
        let before = self.notice;
        let (event, reason) = said.event();
        self.step(event);
        if let Some((number, _)) = self.notice.filter(|_| self.notice != before) {
            self.reason = reason.map(|reason| (number, reason));
        }
    }

    /// Nothing of a call may go on after a sleep that nobody announced. Any
    /// event ends it, so this only has to find one. Whether it did.
    fn woke(&mut self) -> bool {
        let woke = self.live.woke(self.deadlines.slept());
        if woke {
            self.step(Event::Sleep);
        }
        woke
    }

    /// Whether the state may have changed.
    fn hear(&mut self, link: Handle, raw: &[u8]) -> bool {
        if self.woke() {
            return true;
        }
        if let Some(v) = &mut self.forward.voices
            && let Some(p) = lalia_proto::live::Progress::decode(raw)
            && self.links.contains_key(&link)
        {
            v.progress(link, p);
            self.probe.voices(v);
            return false;
        }
        if let Some(ask) = TimeAsk::decode(raw) {
            let now = self.deadlines.micros();
            let answer = self.live.time_answer(&*self.trust, link, ask, now);
            let socket = self.links.get(&link).and_then(|line| line.socket.upgrade());
            if let (Some(socket), Some(answer)) = (socket, answer) {
                socket.send_datagram(answer.encode());
            }
            return false;
        }
        if let Some(answer) = TimeAnswer::decode(raw) {
            let now_us = self.deadlines.micros();
            self.step(Event::TimeAnswer {
                from: link,
                answer,
                now_us,
            });
            return true;
        }
        let Some(worker) = &mut self.worker else {
            return false;
        };
        let accepts = |number| self.live.accepts(&*self.trust, link, number);
        let played = if let Some(voice) = lalia_proto::live::Voice::decode(raw) {
            if !accepts(voice.number) {
                return false;
            }
            worker.play(link.peer, voice.sequence, voice.opus)
        } else if let Some(app) = AppSound::decode(raw) {
            if !self.live.accepts_app(&*self.trust, link, &app) {
                return false;
            }
            worker.play_app(app.sequence, app.opus)
        } else {
            return false;
        };
        let Err(error) = played else {
            return false;
        };
        tracing::warn!(%error, "the sound worker is gone");
        self.step(Event::SoundFailed);
        true
    }

    /// Whether the state may have changed.
    fn listen(&mut self, clicks: &mpsc::UnboundedReceiver<Click>) -> bool {
        while clicks.is_empty() && !clicks.is_closed() {
            if self.expire() {
                return true;
            }
            let Some(worker) = &mut self.worker else {
                break;
            };
            let allowed = || !self.holds.expired(&*self.deadlines);
            match worker.pump(allowed) {
                Ok(None) => return false,
                Ok(Some(Said::Voice {
                    request,
                    first_us,
                    packet,
                })) => {
                    if self.woke() || self.expire() {
                        return true;
                    }
                    // Its answer comes through the other line, and can be
                    // later than its first packet.
                    if self.live.mine().map(|m| m.mic) == Some(Mic::Opening(request)) {
                        let open = Ok(());
                        self.step(Event::MicAnswer { request, open });
                        self.settle();
                    }
                    self.speak(request, first_us, packet.sequence(), packet.opus());
                    if let Some(route) = self.forward.voices.as_ref().and_then(|v| v.stalled()) {
                        self.step(Event::Forward(lalia_proto::live::forward::Change::Failed {
                            route,
                            now_ms: self.deadlines.now(),
                            jitter: self.deadlines.jitter(),
                        }));
                        return true;
                    }
                    continue;
                }
                Ok(Some(Said::Playback)) => {}
                Ok(Some(Said::Stale(request))) => {
                    if self.live.mine().is_some_and(|m| m.mic == Mic::On(request)) {
                        self.progress.expired();
                    }
                    continue;
                }
                Ok(Some(Said::Second)) => {
                    // Only the clocks of a room are asked then.
                    if self.live.mine().is_none_or(|m| m.film.is_none()) {
                        continue;
                    }
                    let now_us = self.deadlines.micros();
                    self.step(Event::SecondPlayed { now_us });
                }
                Ok(Some(Said::DeviceChanged { chosen })) => {
                    self.step(Event::DeviceChanged { chosen });
                }
                // A device that was opened can still be asleep. That sound
                // comes is the one sign that it is on.
                Ok(Some(Said::Mic(request, open))) => {
                    if !self.expire() {
                        self.step(Event::MicAnswer { request, open });
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "the sound worker is gone");
                    self.step(Event::SoundFailed);
                }
            }
            return true;
        }
        false
    }

    /// Whether the state may have changed.
    fn record(&mut self) -> bool {
        while let Some(recording) = &mut self.recording {
            let number = recording.number;
            match recording.next() {
                Ok(None) => return false,
                Ok(Some(recording::Said::Sound(packet))) => {
                    if self.woke() {
                        return true;
                    }
                    self.pass_on(&packet);
                    continue;
                }
                Ok(Some(recording::Said::Plays)) => {}
                Err(error) => {
                    let ended = recording.ended().unwrap_or_else(|| {
                        tracing::warn!(%error, "the recording of the shared app is gone");
                        Event::ShareSoundFailed(number)
                    });
                    self.step(ended);
                }
            }
            return true;
        }
        false
    }

    /// The sound of my app, to those who get my pictures.
    fn pass_on(&self, packet: &lalia_voice::wire::Packet) {
        let mine = self.live.mine();
        let Some((mine, share)) = mine.and_then(|m| Some((m, m.share.as_ref()?))) else {
            return;
        };
        let Some(recording) = &self.recording else {
            return;
        };
        recording.pass_on(mine.number, share.stream, packet, |raw| {
            if !self.live.woke(self.deadlines.slept()) {
                self.forward.sound(&raw);
            }
            for link in &self.viewers {
                if let Some(socket) = self.links.get(link).and_then(|l| l.socket.upgrade())
                    && !self.live.woke(self.deadlines.slept())
                {
                    socket.send_datagram_behind(raw.clone(), BEHIND);
                }
            }
        });
    }

    fn speak(&mut self, request: u64, first_us: i64, sequence: u32, opus: &[u8]) {
        let Some(mine) = self.live.mine().filter(|m| m.mic == Mic::On(request)) else {
            return;
        };
        let number = mine.number;
        let voice = lalia_proto::live::Voice {
            number,
            sequence,
            opus,
        };
        let raw = voice.encode();
        let mut forwarded = false;
        let mut stale = false;
        if self.forward.voices.is_some()
            && !self.live.woke(self.deadlines.slept())
            && !self.holds.expired(&*self.deadlines)
        {
            stale = !lalia_voice::wire::fresh(first_us, self.deadlines.micros());
            if !stale {
                forwarded = self.forward.speak(self.deadlines.now(), &raw);
            }
        }
        // A failed datagram can precede the connection's Down event.
        // A successful Link send only covers that particular listener.
        let mut accepted = forwarded;
        let mut copies = 0;
        for link in &self.listeners {
            if forwarded
                && self
                    .forward
                    .voices
                    .as_ref()
                    .is_some_and(|v| !v.on_link(link.peer))
            {
                continue;
            }
            let line = self.links.get(link);
            if let Some(socket) = line.and_then(|line| line.socket.upgrade()) {
                if self.live.woke(self.deadlines.slept()) || self.holds.expired(&*self.deadlines) {
                    break;
                }
                if !lalia_voice::wire::fresh(first_us, self.deadlines.micros()) {
                    stale = true;
                    break;
                }
                accepted |= socket.send_datagram(raw.clone());
                copies += 1;
            }
        }
        self.probe.speaking(
            self.forward
                .voices
                .as_ref()
                .and_then(|v| v.sending())
                .map(|r| r.server),
            copies,
        );
        self.progress
            .packet(self.deadlines.micros(), accepted, stale);
    }

    fn outgoing(&self) -> Outgoing {
        self.progress
            .shown(self.deadlines.micros(), self.live.way())
    }

    fn outgoing_changed(&self) -> bool {
        self.view
            .borrow()
            .mine
            .as_ref()
            .is_some_and(|mine| mine.outgoing != self.outgoing())
    }

    /// Make everything outside as the state wants it.
    fn settle(&mut self) {
        self.expire();
        while let Err(error) = self.sound() {
            tracing::warn!(%error, "the sound worker failed");
            self.worker = None;
            self.step(Event::SoundFailed);
        }
        let picker = self.screens.picker();
        let picked = picker.as_ref().and_then(picked_app);
        self.settle_recording(picker.as_ref());
        // Use one instant for both decisions so a retry falling due between
        // them cannot miss both the connection and its wakeup.
        let now = self.deadlines.now();
        for change in self
            .forward
            .connect(&self.live, self.screens.group(), now)
            .into_iter()
            .flatten()
        {
            self.step(Event::Forward(change));
        }
        let wanted = self.live.wanted(&*self.trust);
        // The direct copy may have won this group and stopped its twin
        // at the decoder. Give the server a fresh group on handover.
        let handover = self.viewers.difference(&wanted.pictures).any(|link| {
            wanted
                .forward
                .upload
                .as_ref()
                .is_some_and(|(give, _)| give.viewers.contains(&link.peer))
        });
        let upload = self.forward.settle(&wanted.forward, handover, now);
        if let Some(v) = &self.forward.voices {
            self.probe.voices(v);
        }
        self.probe
            .routes(self.forward.status(), wanted.pictures.len());
        line::windows(&mut self.links, &self.viewers, &wanted.pictures);
        self.screens.settle(&self.live, &wanted, upload, |link| {
            Some(screen::Path(self.links.get(&link)?.pictures.clone()))
        });
        for (link, mut here) in wanted.tell {
            if let (Some(v), Some(h)) = (&self.forward.voices, &mut here) {
                v.tell(link.peer, h);
            }
            if let Some(line) = self.links.get(&link) {
                line.told.send_if_modified(|told| {
                    let new = told.as_ref().is_none_or(|t| t.here != here);
                    if new {
                        *told = Some(self.live.say(here));
                    }
                    new
                });
            }
        }
        self.listeners = wanted.voice;
        let open = self.live.mine().and_then(|m| match m.mic {
            Mic::On(request) => Some((m.number, request)),
            Mic::Opening(_) | Mic::Off => None,
        });
        self.progress
            .follow(open, self.listeners.is_empty(), self.deadlines.micros());
        self.viewers = wanted.pictures;
        self.publish(picked);
    }

    fn settle_recording(&mut self, picker: Option<&PickedSound>) {
        let share = self.live.mine().and_then(|m| m.share.as_ref());
        let wanted = share.and_then(|s| s.sound.as_ref());
        let same = self.recording.as_ref().map(|r| r.number) == wanted.map(|s| s.number);
        let ended = self.recording.as_ref().and_then(Recording::ended);
        if same && ended.is_none() {
            return;
        }
        self.recording = None;
        self.recordings.clear();
        if let Some(ended) = ended.filter(|_| same) {
            self.step(ended);
        } else if let Some(sound) = wanted {
            let slept = self.deadlines.slept();
            if self.live.woke(slept) {
                self.step(Event::Sleep);
                return;
            }
            self.recording = self.recordings.open(sound, picker, slept);
            if self.recording.is_none() {
                // The picker moved on, or Off overtook this enable.
                self.step(Event::ShareSound(None));
            }
        }
    }

    fn sound(&mut self) -> std::io::Result<()> {
        let wanted = self.live.wanted(&*self.trust);
        if self.worker.as_ref().map(Worker::join) != wanted.engine {
            self.worker = None;
            *self.offer.lock().unwrap() = None;
        }
        let Some(mine) = self.live.mine() else {
            self.seats.clear();
            return Ok(());
        };
        let worker = match &mut self.worker {
            Some(worker) => worker,
            empty @ None => {
                self.seats.clear();
                let (worker, lines) = Worker::open(mine.number)?;
                *self.offer.lock().unwrap() = Some((mine.number, lines));
                empty.insert(worker)
            }
        };
        let people = self.live.people(&*self.trust, mine.place);
        let here = people.keys().filter_map(|d| self.trust.person(*d));
        self.seats.seat(here.collect());
        let people = people.into_iter().map(|(device, here)| {
            let person = self.trust.person(device);
            let volume = person.and_then(|m| self.volumes.get(&m));
            let heard = Heard {
                number: here.number,
                volume: volume.copied().unwrap_or(100),
                place: person.map_or(0, |m| self.seats.of(m).0),
            };
            (device, heard)
        });
        let app = self.live.heard_app(&*self.trust);
        let app = app.map(|(from, number)| HeardApp {
            from,
            number,
            volume: app_volume(&self.trust, &self.app_volumes, from),
        });
        worker.settle(&worker::Wanted {
            mic: wanted.mic,
            way: self.live.way(),
            deadline_us: self.holds.deadline(),
            people: people.collect(),
            app,
        })
    }

    /// Only for people in my own place.
    fn shared(&self, place: Place, device: DeviceId) -> Option<Shared> {
        self.live.mine().filter(|mine| mine.place == place)?;
        let people = self.live.people(&*self.trust, place);
        let offer = people.get(&device)?.offer.as_ref()?;
        Some(Shared {
            stream: offer.stream,
            width: offer.width,
            height: offer.height,
            tile: self.live.tile(&*self.trust, device)?,
            sound: (offer.sound).map(|_| app_volume(&self.trust, &self.app_volumes, device)),
        })
    }

    fn publish(&self, picked: Option<App>) {
        let places = self.live.places().into_iter().map(|place| {
            let people = self.live.people(&*self.trust, place).into_iter();
            let joined = self.live.mine().is_some_and(|m| m.place == place);
            let people = people.map(|(device, here)| {
                let shared = self.shared(place, device);
                let person = self.trust.person(device).filter(|_| joined);
                let (place, own_place) = person.map_or((0, false), |m| self.seats.of(m));
                Person {
                    device,
                    mic: here.mic,
                    muted: here.muted,
                    relayed: matches!(
                        self.live.path(device),
                        Some(Path::OwnRelay | Path::PublicRelay)
                    ),
                    place,
                    own_place,
                    shared,
                    sign: here.film.as_ref().and_then(|film| film.sign()),
                }
            });
            (place, people.collect::<Vec<_>>())
        });
        let mut next = View {
            number: self.view.borrow().number,
            mine: self.live.mine().map(|m| Mine {
                number: m.number,
                place: m.place,
                film: m.film.as_ref().map(|film| Film {
                    step: film.here(),
                    within_us: film.within_us,
                    waits: self.live.film_waits(&*self.trust),
                }),
                mic: m.mic,
                outgoing: self.outgoing(),
                muted: self.live.muted_here(),
                unheard: m.unheard,
                sound: self.worker.as_ref().map_or(Sound::Starting, Worker::sound),
                share: m.share.as_ref().map(|share| MyShare {
                    picking: share.size.is_none(),
                    viewers: share.viewers.iter().copied().collect(),
                    relay_limited: self.screens.relay_limited()
                        && share
                            .viewers
                            .iter()
                            .any(|&d| self.live.path(d) == Some(Path::OwnRelay)),
                    sound: share.sound.as_ref().map(|sound| MySound {
                        number: sound.number,
                        app: sound.app.clone(),
                        plays: self.recording.as_ref().is_some_and(|r| r.plays),
                    }),
                    offer: share.offer,
                    picked: share.size.and(picked),
                }),
            }),
            way: self.live.way(),
            muted: self.live.muted(),
            places: places.filter(|(_, people)| !people.is_empty()).collect(),
            volumes: self.volumes.clone(),
            own_places: self.seats.own().clone(),
            notice: self.notice,
            reason: (self.reason.as_ref())
                .filter(|(of, _)| self.notice.is_some_and(|(n, _)| n == *of))
                .map(|(_, reason)| reason.clone()),
        };
        if **self.view.borrow() != next {
            next.number += 1;
            self.probe.publishing(&self.view, &next);
            self.view.send_replace(Arc::new(next));
        }
    }
}
