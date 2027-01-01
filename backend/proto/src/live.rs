//! Live sessions: voice and screen sharing (doc/design/live-sessions.md).
//!
//! Each device tells its whole live state over every Link. A place exists
//! while somebody's state names it. Nothing here is saved.
//!
//! `step` changes the state. `wanted` says from that state alone what must be
//! open and who gets what, so a missed effect cannot leave a microphone on.
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::ids::{AudienceId, DeviceId, MemberId};
use crate::link::{Handle, Path};
use crate::trust::Trust;

mod film;
pub mod forward;
mod wire;
pub use film::{Film, Press, Waits};
pub use wire::{
    AppSound, Ask, FilmId, Here, Message, Offer, Place, Progress, Showing, Sign, Step, TimeAnswer,
    TimeAsk, Told, Voice, What,
};

/// Copies sent over individual Links, including those awaiting handover.
pub const MAX_VIEWERS: usize = 3;
/// Of the width and the height of a stream. Ours are smaller, and a peer may
/// send any number.
pub const MAX_SIDE: u32 = 4096;

pub fn shows(width: u32, height: u32) -> bool {
    let side = 1..=MAX_SIDE;
    side.contains(&width) && side.contains(&height)
}

/// The questions about people that decide who may be where.
pub trait Access {
    /// Only a member's device. A bridge writes in its channels, but nobody
    /// speaks or listens there.
    fn may(&self, device: DeviceId, place: AudienceId) -> bool;
    fn person(&self, device: DeviceId) -> Option<MemberId>;
}

impl Access for Trust {
    fn may(&self, device: DeviceId, place: AudienceId) -> bool {
        self.person(device).is_some() && self.rights(device, place).writes
    }

    fn person(&self, device: DeviceId) -> Option<MemberId> {
        self.roster().device_owner(device)
    }
}

/// Pictures over a relay cost its owner traffic, so that is a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relayed {
    Never,
    Light,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Light,
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mic {
    Off,
    /// The engine was asked with this number, and no sound has come yet.
    /// The device may be open already, so this is never shown as off.
    Opening(u64),
    /// Sound leaves this computer.
    On(u64),
}

/// How this person talks. Kept on this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Way {
    /// The microphone runs. The sound worker sends only while it hears them.
    #[default]
    Speak,
    /// The microphone is open while a key is down.
    Hold,
    /// All that the microphone hears is sent.
    Open,
}

/// Why the microphone could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unheard {
    NoMicrophone,
    Refused,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pictures {
    Waiting,
    Playing,
    /// None for a while, since the last one or since the click.
    Stalled,
    /// They come, but this device cannot decode them.
    Undecodable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Share {
    pub stream: u64,
    /// None while the person still picks a source.
    pub size: Option<(u32, u32)>,
    /// Admitted viewers, including those between paths. Only the Links
    /// in `Wanted::pictures` receive pictures and app sound.
    pub viewers: BTreeSet<DeviceId>,
    pub sound: Option<ShareSound>,
    pub offer: SoundOffer,
}

/// What the app may do about the sound of a share before the person asks for
/// one. Nobody else is told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoundOffer {
    /// The source is a screen, or not known to be a window yet.
    #[default]
    No,
    /// A window, with the process that has it if the desktop says so.
    Window(Option<u32>),
    /// The person has chosen, also if it was no sound.
    Chosen,
}

/// An app of this computer, which can have several streams of sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    /// The file name of the program.
    pub program: String,
}

/// The app that is heard with my pictures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareSound {
    /// Of this choice.
    pub number: u64,
    pub app: App,
}

/// I am in a place. Only a click makes one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mine {
    pub number: u64,
    pub place: Place,
    /// Exactly in the room of a film.
    pub film: Option<Film>,
    pub mic: Mic,
    /// The key is down, for `Way::Hold`.
    pressed: bool,
    /// By me or by somebody else, until I speak again.
    pub muted: bool,
    /// Until I try again.
    pub unheard: Option<Unheard>,
    pub share: Option<Share>,
    pub watching: Option<(DeviceId, u64)>,
    /// What the watcher said last about that stream. Its pictures may come
    /// before the note that admits me.
    pub pictures: Pictures,
}

impl Mine {
    /// I want to be heard.
    fn speak(&mut self) {
        self.muted = false;
        self.unheard = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `now_ms` only orders my own devices, see `settle`. `now_us` is a clock
    /// of this computer that is never set and runs only while it is awake.
    Join {
        place: Place,
        now_ms: u64,
        now_us: i64,
    },
    Leave,
    /// The computer goes to sleep.
    Sleep,
    Way(Way),
    /// Talk key pressed or released. Only for `Way::Hold`.
    Talk(bool),
    Mute(bool),
    /// The microphone or the speaker is another one now.
    DeviceChanged {
        /// This person chose it. Else the system did.
        chosen: bool,
    },
    /// The first sound after `Mic::Opening`, silence included, or a failure.
    MicAnswer {
        request: u64,
        open: Result<(), Unheard>,
    },
    SoundFailed,
    /// The endpoint of this device closed by itself.
    Offline,
    Share,
    /// None: the person closed the picker.
    Picked {
        stream: u64,
        size: Option<(u32, u32)>,
    },
    /// The source is a window.
    ShareWindow {
        stream: u64,
        process: Option<u32>,
    },
    /// The window was closed, or the person stopped it at the desktop.
    ShareEnded {
        stream: u64,
    },
    ShareFailed {
        stream: u64,
    },
    StopShare,
    /// None: no sound. It means nothing while the picker is open.
    ShareSound(Option<App>),
    /// The recording with this number broke.
    ShareSoundFailed(u64),
    Watch {
        device: DeviceId,
        stream: u64,
    },
    StopWatching,
    Pictures {
        device: DeviceId,
        stream: u64,
        state: Pictures,
    },
    /// With `Keeper::run`.
    LinkUp(Handle, u64),
    LinkDown(Handle),
    Path(Handle, Path),
    Forward(forward::Change),
    Heard(Handle, Told),
    Asked(Handle, Ask),
    /// On top of what is known, unless something higher waits.
    Press(Press),
    Sign(Option<Sign>),
    /// Another second of sound has left this computer.
    SecondPlayed {
        now_us: i64,
    },
    TimeAnswer {
        from: Handle,
        answer: TimeAnswer,
        now_us: i64,
    },
    /// The message with the film is gone, or its shared folder.
    FilmDeleted,
    /// I ask somebody in my place.
    AskPeer(DeviceId, What),
    /// A new roster, or a private chat gained or lost somebody.
    AccessChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    MutedBy(DeviceId),
    RemovedBy(DeviceId),
    MovedTo(DeviceId),
    NoAccess,
    MicFailed,
    SoundFailed,
    /// The network connection of the node closed by itself.
    ConnectionLost,
    ShareEnded,
    ShareFailed,
    /// The share goes on without it.
    ShareSoundFailed,
    WatchEnded(DeviceId),
    FilmDeleted,
    /// It was a film of a folder that is no longer shared.
    FilmUnshared,
}

/// The only things that happen once and are not part of the state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Send(Handle, Ask),
    /// Send `Live::time_ask` with this number at once.
    AskTime(Handle, u64),
    Tell(Notice),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Peer {
    path: Path,
    house: bool,
    /// See `Keeper::run`.
    run: u64,
}

/// The newest word of a device, whichever Link brought it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Known {
    told: Told,
    run: u64,
}

/// What must be true outside, computed anew after every event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// The sound engine runs for this join.
    pub engine: Option<u64>,
    /// The microphone is open for this request.
    pub mic: Option<u64>,
    /// The picker or the capture of this stream is open.
    pub capture: Option<u64>,
    /// The newest state for each Link.
    pub tell: BTreeMap<Handle, Option<Here>>,
    /// My voice goes here, one Link per device.
    pub voice: BTreeSet<Handle>,
    /// My pictures go here, one Link per viewer.
    pub pictures: BTreeSet<Handle>,
    pub forward: forward::Plan,
    pub quality: Option<Quality>,
    /// The recording of my app with this number is open. It goes where the
    /// pictures go.
    pub sound: Option<u64>,
}

/// One stream as the screen shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tile {
    Offered,
    Full,
    /// No path that may carry pictures.
    NoPath,
    Watching(Pictures),
}

#[derive(Debug)]
pub struct Live {
    local: DeviceId,
    relayed: Relayed,
    slept: Duration,
    way: Way,
    /// By me. The next join starts with it.
    muted: bool,
    mine: Option<Mine>,
    left: Option<film::Left>,
    /// Of my last join.
    number: u64,
    /// Counts microphone requests and streams.
    serial: u64,
    links: BTreeMap<Handle, Peer>,
    /// Kept while any Link to the device is there.
    known: BTreeMap<DeviceId, Known>,
    /// They number what I tell.
    steps: u64,
    forwarding: Option<forward::Config>,
    sharing: forward::Sharing,
    watching: Option<forward::Watching>,
}

/// Whether the computer slept between two readings of how long it has slept
/// since it started.
pub fn slept_between(before: Duration, after: Duration) -> bool {
    // Each is the difference of two clocks, which are not read at once. With
    // less than a second, a pause between the two reads would end a call.
    after > before + Duration::from_secs(1)
}

impl Live {
    /// Streams count from `first`, which is drawn anew at each start of the
    /// app: who watched one of the last run must not get one of this.
    pub fn new(
        local: DeviceId,
        relayed: Relayed,
        slept: Duration,
        way: Way,
        muted: bool,
        first: u32,
    ) -> Self {
        Self {
            local,
            relayed,
            slept,
            way,
            muted,
            mine: None,
            left: None,
            number: 0,
            serial: first.into(),
            links: BTreeMap::new(),
            known: BTreeMap::new(),
            steps: 0,
            forwarding: None,
            sharing: forward::Sharing::default(),
            watching: None,
        }
    }

    /// Only for a driver with a forwarder. Older drivers send no new fields.
    pub fn with_forwarder(mut self, preferred: u8, spare: forward::Keys) -> Self {
        self.enable_forwarder(preferred, spare);
        self
    }

    pub fn enable_forwarder(&mut self, preferred: u8, spare: forward::Keys) {
        assert!(preferred < 2);
        assert!(self.forwarding.is_none());
        self.forwarding = Some(forward::Config {
            preferred,
            spare: Some(spare),
        });
    }

    /// The driver must retire an upload before processing another event,
    /// even if it coalesces several steps into one publication.
    pub fn forward_plan(&self) -> forward::Plan {
        let mut plan = self.sharing.plan();
        plan.need_keys = self.forwarding.as_ref().is_some_and(|c| c.spare.is_none());
        if let Some(watch) = &self.watching {
            plan.take = Some((watch.source, watch.via.clone()));
        }
        plan
    }

    /// Supply fresh randomness whenever `Wanted::forward.need_keys` is
    /// true, before the next step. No note or effect depends on the spare.
    pub fn refill(&mut self, spare: forward::Keys) {
        let config = self.forwarding.as_mut().expect("forwarding enabled");
        assert!(config.spare.is_none());
        config.spare = Some(spare);
    }

    /// If fresh randomness fails, the next step must withdraw the
    /// capability and retire the share without consuming another key.
    pub fn forwarder_failed(&mut self) {
        self.forwarding = None;
        self.sharing = forward::Sharing::default();
        self.watching = None;
    }

    pub fn mine(&self) -> Option<&Mine> {
        self.mine.as_ref()
    }

    pub fn way(&self) -> Way {
        self.way
    }

    /// How the next join starts.
    pub fn muted(&self) -> bool {
        self.muted
    }

    fn heard(&self, device: DeviceId) -> Option<&Here> {
        self.known.get(&device)?.told.here.as_ref()
    }

    fn hear(&mut self, link: Handle, told: Told) {
        let Some(&Peer { run, .. }) = self.links.get(&link) else {
            return;
        };
        let known = self.known.get(&link.peer);
        if known.is_none_or(|k| (run, told.number) >= (k.run, k.told.number)) {
            self.known.insert(link.peer, Known { told, run });
        }
    }

    /// What goes over a Link that `wanted` tells this.
    pub fn say(&self, here: Option<Here>) -> Told {
        Told {
            here,
            number: self.steps,
        }
    }

    fn devices(&self) -> BTreeSet<DeviceId> {
        self.links.keys().map(|h| h.peer).collect()
    }

    /// Every place that somebody told of. `people` judges who may see it.
    pub fn places(&self) -> BTreeSet<Place> {
        let told = self.devices().into_iter();
        told.filter_map(|d| self.heard(d)?.place()).collect()
    }

    /// The path that carries sound to a device now.
    pub fn path(&self, device: DeviceId) -> Option<Path> {
        Some(self.best(device)?.1)
    }

    /// The other devices that are in a place, with their states.
    pub fn people(&self, access: &impl Access, place: Place) -> BTreeMap<DeviceId, &Here> {
        if !access.may(self.local, place.audience) {
            return BTreeMap::new();
        }
        self.devices()
            .into_iter()
            .filter(|&d| access.may(d, place.audience))
            .filter_map(|d| Some((d, self.heard(d)?)))
            .filter(|(_, here)| here.place() == Some(place))
            .collect()
    }

    /// Those in my own place.
    fn together(&self, access: &impl Access) -> BTreeMap<DeviceId, &Here> {
        self.mine
            .as_ref()
            .map_or_else(BTreeMap::new, |m| self.people(access, m.place))
    }

    /// Whether sound or pictures that arrive on a Link belong to the join
    /// that its device told. Any Link of the device will do.
    pub fn accepts(&self, access: &impl Access, link: Handle, number: u64) -> bool {
        self.links.contains_key(&link)
            && self
                .together(access)
                .get(&link.peer)
                .is_some_and(|here| here.number == number)
    }

    fn quality(&self, path: Path) -> Option<Quality> {
        match path {
            Path::Direct => Some(Quality::Normal),
            Path::OwnRelay => match self.relayed {
                Relayed::Never => None,
                Relayed::Light => Some(Quality::Light),
            },
            Path::PublicRelay | Path::Unknown => None,
        }
    }

    /// Media goes over the best path, and over the newest Link of equals.
    pub fn best(&self, device: DeviceId) -> Option<(Handle, Path)> {
        let links = self.links.iter().filter(|(h, _)| h.peer == device);
        links
            .map(|(&h, p)| (h, p.path))
            .max_by_key(|&(h, path)| (path, h))
    }

    fn told(&self, access: &impl Access, device: DeviceId) -> Option<Here> {
        let mine = self.mine.as_ref()?;
        if !access.may(device, mine.place.audience) {
            return None;
        }
        let offer = mine.share.as_ref().and_then(|share| {
            let (width, height) = share.size?;
            Some(Offer {
                stream: share.stream,
                width,
                height,
                viewers: share.viewers.iter().copied().collect(),
                sound: share.sound.as_ref().map(|s| s.number),
            })
        });
        let film = mine.film.as_ref().zip(mine.place.film);
        let film =
            film.map(|(f, id)| Box::new(Showing::new(mine.place.audience, id, f.step, f.sign)));
        Some(Here {
            number: mine.number,
            audience: film.is_none().then_some(mine.place.audience),
            mic: matches!(mine.mic, Mic::On(_)),
            muted: self.muted_here(),
            offer,
            watching: mine.watching,
            film,
            forward: self.forwarding.is_some().then_some(true),
            voices: None,
            speaking: None,
            ready: None,
            via: self.sharing.tell(device),
            over: self
                .watching
                .as_ref()
                .and_then(|w| w.over(device))
                .map(Box::new),
        })
    }

    pub fn wanted(&self, access: &impl Access) -> Wanted {
        let tell = self
            .links
            .keys()
            .map(|&h| (h, self.told(access, h.peer)))
            .collect();
        let Some(mine) = &self.mine else {
            return Wanted {
                tell,
                ..Wanted::default()
            };
        };
        let mut wanted = Wanted {
            engine: Some(mine.number),
            capture: mine.share.as_ref().map(|s| s.stream),
            tell,
            ..Wanted::default()
        };
        match mine.mic {
            Mic::Off => {}
            Mic::Opening(request) => wanted.mic = Some(request),
            Mic::On(request) => {
                wanted.mic = Some(request);
                let listening = self.together(access).into_keys();
                wanted.voice = listening.filter_map(|d| Some(self.best(d)?.0)).collect();
            }
        }
        wanted.forward = self.forward_plan();
        if let Some(share) = &mine.share {
            wanted.sound = share.sound.as_ref().map(|s| s.number);
            if wanted.forward.upload.is_some() {
                wanted.quality = Some(Quality::Normal);
            }
            for (link, path) in self.sharing.links.iter().filter_map(|&d| self.best(d)) {
                let Some(quality) = self.quality(path) else {
                    continue;
                };
                wanted.pictures.insert(link);
                // There is one encoder, so the weakest path decides for all.
                wanted.quality = Some(wanted.quality.map_or(quality, |q| q.min(quality)));
            }
        }
        wanted
    }

    /// The sound of the stream that I watch, with its number. It comes only
    /// with the pictures.
    pub fn heard_app(&self, access: &impl Access) -> Option<(DeviceId, u64)> {
        let (device, stream) = self.mine.as_ref()?.watching?;
        let together = self.together(access);
        let offer = together.get(&device)?.offer.as_ref()?;
        (offer.stream == stream).then_some((device, offer.sound?))
    }

    /// Whether this piece of sound is of the app that I hear. One of the app
    /// before it can come late.
    pub fn accepts_app(&self, access: &impl Access, link: Handle, app: &AppSound) -> bool {
        self.accepts(access, link, app.number)
            && self.heard_app(access) == Some((link.peer, app.sound))
            && self.mine.as_ref().and_then(|mine| mine.watching) == Some((link.peer, app.stream))
    }

    pub fn tile(&self, access: &impl Access, device: DeviceId) -> Option<Tile> {
        let mine = self.mine.as_ref()?;
        let together = self.together(access);
        let offer = together.get(&device)?.offer.as_ref()?;
        if mine.watching != Some((device, offer.stream)) {
            return Some(Tile::Offered);
        }
        if offer.viewers.contains(&self.local) {
            return Some(Tile::Watching(mine.pictures));
        }
        // The streamer judges its own end of the path. Ours says why it may
        // have left us out.
        let path = self.best(device).map(|(_, path)| path);
        Some(if path.and_then(|p| self.quality(p)).is_none() {
            Tile::NoPath
        } else if offer.viewers.len() >= MAX_VIEWERS {
            Tile::Full
        } else {
            Tile::Watching(Pictures::Waiting)
        })
    }

    /// The last join that another device of mine told, in any place.
    fn last_of_mine(&self, access: &impl Access) -> Option<(u64, DeviceId)> {
        let me = access.person(self.local)?;
        self.devices()
            .into_iter()
            .filter(|&d| access.person(d) == Some(me))
            .filter_map(|d| Some((self.heard(d)?.number, d)))
            .max()
    }

    /// Nobody in my place hears me until I do something about it: I am
    /// muted, or the microphone failed. A talk key opens it in spite of a
    /// mute, so that does not count there.
    pub fn muted_here(&self) -> bool {
        let muted = |m: &Mine| m.unheard.is_some() || self.way != Way::Hold && m.muted;
        self.mine.as_ref().is_some_and(muted)
    }

    /// The one rule for the microphone, in every way to talk.
    fn microphone(&mut self) {
        let Some(mine) = &mut self.mine else { return };
        let speaks = match self.way {
            Way::Hold => mine.pressed,
            Way::Speak | Way::Open => !mine.muted,
        };
        if !speaks || mine.unheard.is_some() {
            mine.mic = Mic::Off;
        } else if mine.mic == Mic::Off {
            self.serial += 1;
            mine.mic = Mic::Opening(self.serial);
        }
    }

    /// Bring my own state in line with what is known now. Every event ends
    /// here, so a rule holds however its cause arrived.
    fn settle(&mut self, access: &impl Access, effects: &mut Vec<Effect>) {
        if self.left.as_ref().is_some_and(|l| !self.is_waited_for(l)) {
            self.left = None;
        }
        let Some(mine) = &self.mine else { return };
        if !access.may(self.local, mine.place.audience) {
            self.mine = None;
            effects.push(Effect::Tell(Notice::NoAccess));
            return;
        }
        // One person is in one place. The device that joined last stays,
        // also when both joined while they could not reach each other.
        if let Some((number, device)) = self.last_of_mine(access)
            && (number, device) > (mine.number, self.local)
        {
            self.left = self.leave_film(device);
            self.mine = None;
            effects.push(Effect::Tell(Notice::MovedTo(device)));
            return;
        }
        let together = self.together(access);
        let watching = mine.watching;
        let ended = watching.filter(|(device, stream)| {
            let offer = together.get(device).and_then(|here| here.offer.as_ref());
            offer.is_none_or(|o| o.stream != *stream)
        });
        let incoming = watching
            .filter(|_| ended.is_none())
            .and_then(|(giver, stream)| {
                let here = together.get(&giver)?;
                let via = here.via.as_deref()?;
                (self.forwarding.is_some()
                    && here.forward == Some(true)
                    && via.route.server < 2
                    && via.route.join == here.number
                    && via.route.stream == stream
                    && via.keys.is_some()
                    && here.offer.as_ref()?.viewers.contains(&self.local))
                .then(|| {
                    (
                        forward::Source {
                            giver,
                            route: via.route,
                        },
                        via.clone(),
                    )
                })
            });
        let watches = mine.share.as_ref().map(|share| {
            together
                .iter()
                // A client may claim to watch before anything is offered.
                .filter(|_| share.size.is_some())
                .filter(|(_, here)| here.watching == Some((self.local, share.stream)))
                .filter_map(|(&d, here)| {
                    let (handle, path) = self.best(d)?;
                    // iroh can momentarily select no path on any Link
                    // during a handover. Keep the place, not the traffic.
                    let link = self.quality(path).is_some()
                        || path == Path::Unknown && self.sharing.links.contains(&d);
                    let capable = self.forwarding.is_some() && here.forward == Some(true);
                    (link || capable).then_some((
                        d,
                        forward::Viewer {
                            link,
                            capable,
                            direct: path == Path::Direct,
                            house: path == Path::Direct && self.links[&handle].house,
                            over: here.over.as_deref().copied(),
                        },
                    ))
                })
                .collect()
        });
        if let Some((source, via)) = incoming {
            forward::Watching::settle(&mut self.watching, source, via);
        } else {
            self.watching = None;
        }
        let mine = self.mine.as_mut().expect("still in a place");
        if let Some((device, _)) = ended {
            mine.watching = None;
            effects.push(Effect::Tell(Notice::WatchEnded(device)));
        }
        if let (Some(share), Some(watches)) = (&mut mine.share, watches) {
            share.viewers = self.sharing.settle(
                mine.number,
                share.stream,
                share.sound.as_ref().map(|s| s.number),
                watches,
                self.steps,
                self.forwarding.as_mut(),
            );
        }
        self.follow(access, effects);
    }

    /// Whoever was not in voice is told nothing.
    fn fail(&mut self, why: Notice, effects: &mut Vec<Effect>) {
        if self.mine.take().is_some() {
            effects.push(Effect::Tell(why));
        }
    }

    /// Whether the computer slept since the last step that noticed one.
    pub fn woke(&self, slept: Duration) -> bool {
        slept_between(self.slept, slept)
    }

    /// `slept` is how long the computer has slept since it started. If that
    /// grew, this is a wake, also when no `Sleep` came before it.
    pub fn step(&mut self, access: &impl Access, slept: Duration, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.steps += 1;
        if self.woke(slept) {
            self.slept = slept;
            self.mine = None;
            self.left = None;
        }
        match event {
            Event::Join {
                place,
                now_ms,
                now_us,
            } => self.join(access, place, now_ms, now_us, &mut effects),
            Event::Leave => self.mine = None,
            // My clock may stand from now on.
            Event::Sleep => {
                self.mine = None;
                self.left = None;
            }
            Event::SoundFailed => self.fail(Notice::SoundFailed, &mut effects),
            Event::Offline => self.fail(Notice::ConnectionLost, &mut effects),
            Event::LinkUp(link, run) => {
                self.links.entry(link).or_default().run = run;
            }
            Event::LinkDown(link) => {
                self.links.remove(&link);
                if self.links.keys().all(|h| h.peer != link.peer) {
                    self.known.remove(&link.peer);
                }
            }
            Event::Path(link, path) => {
                if let Some(peer) = self.links.get_mut(&link) {
                    peer.path = path;
                    peer.house = false;
                }
            }
            Event::Forward(change) => {
                if let forward::Change::Path(link, path, house) = change
                    && let Some(peer) = self.links.get_mut(&link)
                {
                    peer.path = path;
                    peer.house = house;
                }
                if self.forwarding.is_some() {
                    self.sharing.change(&change);
                    if let Some(watch) = &mut self.watching {
                        watch.change(&change);
                    }
                }
            }
            Event::Heard(link, mut told) => {
                if let Some(here) = &mut told.here {
                    here.offer.take_if(|o| !shows(o.width, o.height));
                }
                self.hear(link, told);
            }
            Event::Asked(link, ask) => self.asked(access, link, ask, &mut effects),
            Event::AskPeer(device, what) => {
                let number = self.together(access).get(&device).map(|here| here.number);
                if let (Some(number), Some((link, _))) = (number, self.best(device)) {
                    effects.push(Effect::Send(link, Ask { number, what }));
                }
            }
            Event::Press(press) => {
                if self.film_waits(access).is_none()
                    && let Some(mine) = &mut self.mine
                    && let Some(film) = &mut mine.film
                {
                    film.press((self.local, mine.number), press);
                }
            }
            Event::TimeAnswer {
                from,
                answer,
                now_us,
            } => self.time_answered(access, from, answer, now_us),
            Event::AccessChanged => {}
            Event::Way(way) => {
                if self.way != way {
                    self.way = way;
                    if let Some(mine) = &mut self.mine {
                        // A new request, so nothing of the old way counts.
                        mine.mic = Mic::Off;
                        mine.pressed = false;
                    }
                }
            }
            Event::Talk(_)
            | Event::Mute(_)
            | Event::DeviceChanged { .. }
            | Event::MicAnswer { .. }
            | Event::Share
            | Event::Picked { .. }
            | Event::ShareWindow { .. }
            | Event::ShareEnded { .. }
            | Event::ShareFailed { .. }
            | Event::StopShare
            | Event::ShareSound(_)
            | Event::ShareSoundFailed(_)
            | Event::Watch { .. }
            | Event::StopWatching
            | Event::Pictures { .. }
            | Event::Sign(_)
            | Event::SecondPlayed { .. }
            | Event::FilmDeleted => self.inside(event, &mut effects),
        }
        self.settle(access, &mut effects);
        if self.mine.as_ref().is_none_or(|m| m.share.is_none()) {
            self.sharing = forward::Sharing::default();
        }
        if self.mine.is_none() {
            self.watching = None;
        }
        self.microphone();
        effects
    }

    fn join(
        &mut self,
        access: &impl Access,
        place: Place,
        now_ms: u64,
        now_us: i64,
        effects: &mut Vec<Effect>,
    ) {
        if !access.may(self.local, place.audience) {
            effects.push(Effect::Tell(Notice::NoAccess));
            return;
        }
        if self.mine.as_ref().is_some_and(|m| m.place == place) {
            return;
        }
        // Later than every join of mine, also when a clock is wrong.
        let last = self.last_of_mine(access).map_or(0, |(number, _)| number);
        self.number = now_ms.max(self.number.max(last).saturating_add(1));
        // Moving is no way around a mute.
        let before = self.mine.take();
        self.mine = Some(Mine {
            number: self.number,
            place,
            film: place
                .film
                .map(|_| Film::new(self.local, self.number, now_us)),
            mic: Mic::Off,
            pressed: false,
            muted: self.muted || before.as_ref().is_some_and(|m| m.muted),
            unheard: before.and_then(|m| m.unheard),
            share: None,
            watching: None,
            pictures: Pictures::Waiting,
        });
    }

    fn asked(&mut self, access: &impl Access, link: Handle, ask: Ask, effects: &mut Vec<Effect>) {
        let near = self.links.contains_key(&link) && self.together(access).contains_key(&link.peer);
        let Some(mine) = self
            .mine
            .as_mut()
            .filter(|m| near && m.number == ask.number)
        else {
            return;
        };
        match ask.what {
            What::Mute => {
                mine.pressed = false;
                mine.muted = true;
                effects.push(Effect::Tell(Notice::MutedBy(link.peer)));
            }
            What::Leave => {
                self.mine = None;
                effects.push(Effect::Tell(Notice::RemovedBy(link.peer)));
            }
            What::Unknown(_) => {}
        }
    }

    /// Events that mean something only while I am in a place.
    fn inside(&mut self, event: Event, effects: &mut Vec<Effect>) {
        let Some(mine) = &mut self.mine else { return };
        match event {
            Event::Talk(true) => {
                if self.way == Way::Hold && !mine.pressed {
                    // A mute waits here for the two other ways.
                    mine.pressed = true;
                    mine.unheard = None;
                }
            }
            Event::Talk(false) => mine.pressed = false,
            Event::Mute(muted) => {
                self.muted = muted;
                if muted {
                    mine.pressed = false;
                    mine.muted = true;
                } else {
                    mine.speak();
                }
            }
            Event::DeviceChanged { chosen } => {
                // A held key goes on with a new number: the microphone of a
                // headset can take its speaker away for a moment.
                mine.mic = Mic::Off;
                if chosen {
                    mine.unheard = None;
                }
            }
            Event::MicAnswer { request, open } => match (mine.mic, open) {
                (Mic::Opening(asked), Ok(())) if asked == request => mine.mic = Mic::On(request),
                (Mic::Opening(asked) | Mic::On(asked), Err(why)) if asked == request => {
                    mine.pressed = false;
                    mine.unheard = Some(why);
                    effects.push(Effect::Tell(Notice::MicFailed));
                }
                (Mic::Off | Mic::Opening(_) | Mic::On(_), _) => {}
            },
            Event::Share => {
                // A film is what this room looks at.
                if mine.share.is_none() && mine.film.is_none() {
                    self.serial += 1;
                    mine.share = Some(Share {
                        stream: self.serial,
                        size: None,
                        viewers: BTreeSet::new(),
                        sound: None,
                        offer: SoundOffer::No,
                    });
                }
            }
            Event::Picked { stream, size } => {
                if size.is_none() {
                    mine.share
                        .take_if(|s| s.stream == stream && s.size.is_none());
                } else if let Some(share) = mine.share.as_mut().filter(|s| s.stream == stream) {
                    share.size = size;
                }
            }
            Event::ShareWindow { stream, process } => {
                let share = mine.share.as_mut().filter(|s| s.stream == stream);
                let share = share.filter(|s| s.size.is_some() && s.offer == SoundOffer::No);
                if let Some(share) = share {
                    share.offer = SoundOffer::Window(process);
                }
            }
            Event::ShareEnded { stream } => {
                if mine.share.take_if(|s| s.stream == stream).is_some() {
                    effects.push(Effect::Tell(Notice::ShareEnded));
                }
            }
            Event::ShareFailed { stream } => {
                if mine.share.take_if(|s| s.stream == stream).is_some() {
                    effects.push(Effect::Tell(Notice::ShareFailed));
                }
            }
            Event::StopShare => mine.share = None,
            Event::ShareSound(app) => {
                let share = mine.share.as_mut().filter(|s| s.size.is_some());
                if let Some(share) = share {
                    share.offer = SoundOffer::Chosen;
                    if share.sound.as_ref().map(|s| &s.app) != app.as_ref() {
                        self.serial += 1;
                        let number = self.serial;
                        share.sound = app.map(|app| ShareSound { number, app });
                    }
                }
            }
            Event::ShareSoundFailed(number) => {
                let share = mine.share.as_mut();
                let sound = share.and_then(|s| s.sound.take_if(|s| s.number == number));
                if sound.is_some() {
                    effects.push(Effect::Tell(Notice::ShareSoundFailed));
                }
            }
            Event::Watch { device, stream } => {
                if mine.watching != Some((device, stream)) {
                    mine.watching = Some((device, stream));
                    mine.pictures = Pictures::Waiting;
                }
            }
            Event::StopWatching => mine.watching = None,
            Event::Pictures {
                device,
                stream,
                state,
            } => {
                if mine.watching == Some((device, stream)) {
                    mine.pictures = state;
                }
            }
            Event::Sign(sign) => {
                if let Some(film) = &mut mine.film {
                    film.sign = sign;
                }
            }
            Event::SecondPlayed { now_us } => {
                if let Some(film) = &mut mine.film {
                    film.second_played(now_us);
                }
            }
            Event::FilmDeleted => {
                let mine = self.mine.take_if(|m| m.film.is_some());
                if let Some(film) = mine.and_then(|m| m.place.film) {
                    effects.push(Effect::Tell(match film.file {
                        Some(_) => Notice::FilmUnshared,
                        None => Notice::FilmDeleted,
                    }));
                }
            }
            Event::Join { .. }
            | Event::Leave
            | Event::Sleep
            | Event::SoundFailed
            | Event::Offline
            | Event::Way(_)
            | Event::LinkUp(..)
            | Event::LinkDown(_)
            | Event::Path(..)
            | Event::Forward(..)
            | Event::Heard(..)
            | Event::Asked(..)
            | Event::AskPeer(..)
            | Event::Press(_)
            | Event::TimeAnswer { .. }
            | Event::AccessChanged => {}
        }
    }
}
