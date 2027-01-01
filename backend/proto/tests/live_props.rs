//! Several devices in live sessions, against an independent model of what each
//! person clicked and who may be where. Checked after every step, while
//! messages are still under way, and again when all is delivered. A run fails
//! if a row of the state table never occurred.
#[path = "live/forward.rs"]
mod forwarding;
#[path = "../../test_common.rs"]
mod test_common;

use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_proto::chat::MessageRef;
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EventId, MemberId, NetworkId};
use lalia_proto::link::{Failure, Handle, Keeper, Path};
use lalia_proto::live::*;
use lalia_proto::note;
use lalia_proto::roster::{
    self, AudienceKind, DeviceKind, DeviceRecord, Role, RosterEvent, RosterState,
};
use lalia_proto::trust::{self, Trust};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::OnceLock;
use std::time::Duration;
use test_common::{TestRosterBuilder, seed_aud, seed_dev, seed_enc_pub, seed_member};

/// Devices 0 and 1 belong to one person, the others to one each.
const N: usize = 7;
const CHATS: usize = 2;
/// The voice of each chat, then the rooms of three films.
const PLACES: usize = 5;
const CHAT_OF: [usize; PLACES] = [0, 1, 0, 0, 1];
const ROWS: [&str; 104] = [
    "ask / leave for this join",
    "ask / mute for this join",
    "ask / of an earlier join",
    "claim / a size that no screen has",
    "claim / watches while the picker is open",
    "end / a free place was filled",
    "end / all in one place",
    "end / one film plays for several",
    "film / a waiting device answers",
    "film / answer of an earlier join",
    "film / answer on the way for too long",
    "film / answer to an earlier join of mine",
    "film / answers too old",
    "film / brought by a clock that had left",
    "film / brought by an answer after the departure",
    "film / brought, and given up",
    "film / brought, and the Link ends",
    "film / deleted",
    "film / deleted elsewhere",
    "film / left before my other device heard of it",
    "film / my place yields to a started film",
    "film / placed by a better answer than the newest",
    "film / placed by the nearest, whoever pressed has left",
    "film / placed by whoever pressed, another is nearer",
    "film / press",
    "film / press while a step waits",
    "film / press, then somebody comes",
    "film / sound broke off",
    "film / step taken, it plays",
    "film / step taken, it stands",
    "film / the wait ends with a step",
    "film / the wait ends, nobody tells it",
    "film / two pressed at once",
    "film / waits for a clock",
    "in / access lost",
    "in / connection lost",
    "in / join another film",
    "in / join another place",
    "in / join another place, muted",
    "in / join the same place",
    "in / leave",
    "in / my other device joined later",
    "in / sleep",
    "in / slept without a sign",
    "in / sound failed",
    "link / down, another remains",
    "link / down, its newer word stays",
    "link / down, the last",
    "link / older word, another mic",
    "link / older word, another offer",
    "link / older word, another place",
    "link / second",
    "media / heard over the other Link",
    "media / of an earlier join",
    "media / of this join",
    "media / sender may no longer",
    "mic / a held key outlives its speaker",
    "mic / answer for an earlier request",
    "mic / chosen after a failure",
    "mic / device changed",
    "mic / failed while on",
    "mic / failed while opening",
    "mic / key down",
    "mic / key in another way",
    "mic / key up",
    "mic / muted",
    "mic / opened",
    "mic / unmuted",
    "mic / way while muted",
    "mic / way while open",
    "out / join",
    "out / join without access",
    "path / back to normal",
    "path / own relay makes it light",
    "path / public relay stops pictures",
    "pictures / before the note that admits me",
    "pictures / of another stream",
    "run / late word of the last one",
    "run / word of the next one",
    "share / cancelled",
    "share / click",
    "share / failed",
    "share / late picker",
    "share / late picker, another share",
    "share / picked",
    "share / stopped",
    "share / window closed",
    "sound / another app",
    "sound / ended with the share",
    "sound / failed",
    "sound / failed before the next choice",
    "sound / heard by a viewer",
    "sound / no sound",
    "sound / same app again",
    "sound / while the picker is open",
    "sound / window after the choice",
    "sound / window of an earlier share",
    "sound / window, not chosen yet",
    "tile / full",
    "tile / no path",
    "tile / playing",
    "tile / stalled",
    "tile / undecodable",
    "tile / waiting",
];

/// Deriving a key takes long.
fn dev(i: usize) -> DeviceId {
    static IDS: OnceLock<[DeviceId; N]> = OnceLock::new();
    IDS.get_or_init(|| std::array::from_fn(|i| seed_dev(u8::try_from(i).unwrap() + 1)))[i]
}

fn index(d: DeviceId) -> usize {
    (0..N).find(|&i| dev(i) == d).unwrap()
}

fn owner(i: usize) -> usize {
    i.saturating_sub(1)
}

fn chat(c: usize) -> AudienceId {
    seed_aud(u8::try_from(c).unwrap() + 1)
}

fn is_film(p: usize) -> bool {
    p >= CHATS
}

fn place(p: usize) -> Place {
    let film = is_film(p).then(|| FilmId {
        message: MessageRef {
            device: dev(0),
            event_id: EventId::from_bytes([1; 16]),
        },
        part: 0,
        // One of them is the file of a message.
        file: (p > CHATS).then(|| BlobHash::from_bytes([p as u8; 32])),
    });
    let audience = chat(CHAT_OF[p]);
    Place { audience, film }
}

/// Who may be where: `[person][chat]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Members([[bool; CHATS]; N - 1]);

impl Clicked {
    /// The person wants to be heard.
    fn speak(&mut self) {
        (self.muted, self.failed) = (false, false);
    }
}

impl Members {
    fn ok(&self, i: usize, p: usize) -> bool {
        self.0[owner(i)][CHAT_OF[p]]
    }
}

impl Access for Members {
    fn may(&self, device: DeviceId, a: AudienceId) -> bool {
        let c = (0..CHATS).find(|&c| chat(c) == a).unwrap();
        self.0[owner(index(device))][c]
    }
    fn person(&self, device: DeviceId) -> Option<MemberId> {
        Some(seed_member(u8::try_from(owner(index(device))).unwrap()))
    }
}

/// What this person did since the start or the last wake.
#[derive(Clone, Default, Debug)]
struct Clicked {
    place: Option<usize>,
    /// The key is down.
    talk: bool,
    muted: bool,
    failed: bool,
    share: bool,
    /// The engine reported this microphone request as open.
    open: Option<u64>,
}

type Order = (u64, DeviceId, u64);

/// The highest counts. A later press of one person can have the same count.
fn rank(step: &Step) -> Order {
    (step.count, step.by, step.join)
}

/// What somebody pressed. The time is the true one.
#[derive(Clone, Copy)]
struct Pressed {
    playing: bool,
    position_ms: u64,
    at_us: i64,
    speed: u32,
}

/// A room begins with this.
const FIRST: Pressed = Pressed {
    playing: false,
    position_ms: 0,
    at_us: 0,
    speed: 1000,
};

/// An answer that a device got from the clock of another one.
#[derive(Clone, Copy)]
struct Got {
    /// On its own clock, as the way.
    came_us: i64,
    way_us: i64,
    /// So far off it can be, because the ways there and back differ.
    off_us: i64,
}

/// What a device can know of the film in its room, since it joined.
#[derive(Default)]
struct Watched {
    order: Option<Order>,
    waited: Option<Order>,
    /// By device and its join.
    got: BTreeMap<(usize, u64), Vec<Got>>,
    sign: Option<Sign>,
    /// In this second.
    asked: BTreeSet<(usize, u64)>,
    brought: Option<Brought>,
}

/// A film that plays, on another device of mine that I have not placed it
/// from yet. That device leaves for me, and still tells its clock.
#[derive(Clone, Copy)]
struct Brought {
    who: (usize, u64),
    step: Step,
    /// Without an answer since it left. After so many nobody waits any more.
    seconds: u8,
}
const PATIENCE: u8 = 5;

/// What a device left because its person joined the same room elsewhere.
struct Left {
    room: usize,
    number: u64,
    order: Order,
    /// The device and its join.
    to: (usize, u64),
}

/// A datagram on its way, with the true times of the question.
struct Flying {
    due_us: i64,
    raw: Vec<u8>,
    asked_us: i64,
    turned_us: i64,
}

struct Device {
    live: Live,
    run: u8,
    /// Its clock against the true one, and how much faster it runs, in a
    /// millionth.
    clock: (i64, i64),
    watched: Watched,
    left: Option<Left>,
    slept: Duration,
    members: Members,
    clicked: Clicked,
    way: Way,
    /// By the person, so it stays for the next join.
    own_mute: bool,
    mint: Keeper,
    links: BTreeMap<Handle, Path>,
    asked: Vec<u64>,
    /// Requests that are over, for whatever reason.
    ended: BTreeSet<u64>,
    streams: Vec<u64>,
    /// The apps that this device chose, with the number of each choice.
    sounds: Vec<(u64, App)>,
    /// What the app may offer for this stream. Each new one starts with nothing.
    offer: (u64, SoundOffer),
    /// The word of each device that was said last, of those that arrived.
    /// It goes with the last Link to the device.
    known: BTreeMap<DeviceId, Heard>,
    /// When the last word over each Link was said.
    heard: BTreeMap<Handle, u64>,
    /// By the watcher, of the stream that this device watches now.
    said: Pictures,
}

#[derive(Clone)]
struct Heard {
    said: u64,
    /// By which start of the app.
    run: u8,
    here: Option<Here>,
}

struct Note {
    said: u64,
    run: u8,
    raw: Vec<u8>,
}

struct Wire {
    ends: [(usize, Handle); 2],
    up: [bool; 2],
    /// One end has started again. The other one may not know yet.
    old: bool,
    /// Towards end 0 and end 1. Only the newest unsent state waits.
    way: [VecDeque<Note>; 2],
    /// So many of them are sent, and nothing takes them back.
    sent_off: [usize; 2],
    sent: [Option<Option<Here>>; 2],
    /// Towards end 0 and end 1.
    air: [Vec<Flying>; 2],
}

struct World {
    relayed: Relayed,
    /// The worst path that may carry pictures.
    least: Path,
    devices: Vec<Device>,
    truth: Members,
    wires: Vec<Wire>,
    now: u64,
    /// Every word and every start gets the next number. No device sees it.
    said: u64,
    runs: u8,
    /// The true time.
    time_us: i64,
    /// How long a datagram takes now, by its way. None: it is lost.
    delays: [Option<i64>; 8],
    pressed: BTreeMap<Order, Pressed>,
    /// Those of them that started a film which nobody had moved.
    started: BTreeSet<Order>,
    /// So far off the step of a device can be, by its join.
    off: BTreeMap<(usize, u64, Order), i64>,
    rows: BTreeSet<&'static str>,
}

const WAYS: [Way; 3] = [Way::Speak, Way::Hold, Way::Open];

fn way(tc: &TestCase) -> Way {
    WAYS[tc.draw(gs::integers::<usize>().max_value(2))]
}

fn delays(tc: &TestCase) -> [Option<i64>; 8] {
    std::array::from_fn(|_| {
        let ways = [(0, 2_000), (0, 60_000), (300_000, 900_000)];
        let (least, most) = ways[tc.draw(gs::integers::<usize>().max_value(2))];
        let delay = tc.draw(gs::integers::<i64>().min_value(least).max_value(most));
        (tc.draw(gs::integers::<u8>().max_value(4)) > 0).then_some(delay)
    })
}

fn network() -> NetworkId {
    NetworkId::from_bytes([4; 32])
}

fn roster() -> RosterState {
    let mut b = TestRosterBuilder::new(network(), 250);
    let mut all = Vec::new();
    for i in 0..N {
        let s = u8::try_from(i).unwrap() + 1;
        b = b.member(s, if i == 0 { Role::Founder } else { Role::Member }, true);
        b = b.device(s, s, true);
        all.push(s);
    }
    let signed = b.audience(seed_aud(1), AudienceKind::Channel, &all).sign();
    let mut roster = RosterState::new(network(), seed_dev(250));
    roster::step_mut(&mut roster, RosterEvent::IncomingRoster(signed));
    roster
}

/// Only it can make the handles of Links.
fn keeper(local: usize) -> Keeper {
    static ROSTER: OnceLock<RosterState> = OnceLock::new();
    let mut k = Keeper::new(dev(local), network(), [1; 16]);
    k.configure(ROSTER.get_or_init(roster), |_| true);
    k
}

impl Device {
    fn new(
        i: usize,
        members: Members,
        relayed: Relayed,
        way: Way,
        muted: bool,
        run: u8,
        clock: (i64, i64),
    ) -> Self {
        Self {
            live: Live::new(
                dev(i),
                relayed,
                Duration::ZERO,
                way,
                muted,
                1000 * u32::from(run),
            ),
            run,
            clock,
            watched: Watched::default(),
            left: None,
            slept: Duration::ZERO,
            members,
            clicked: Clicked::default(),
            way,
            own_mute: muted,
            mint: keeper(i),
            links: BTreeMap::new(),
            asked: Vec::new(),
            ended: BTreeSet::new(),
            streams: Vec::new(),
            sounds: Vec::new(),
            offer: (0, SoundOffer::No),
            known: BTreeMap::new(),
            heard: BTreeMap::new(),
            said: Pictures::Waiting,
        }
    }

    fn offered(&self, stream: u64) -> SoundOffer {
        match self.offer {
            (of, offer) if of == stream => offer,
            _ => SoundOffer::No,
        }
    }

    fn watching(&self) -> Option<(DeviceId, u64)> {
        self.live.mine().and_then(|m| m.watching)
    }

    fn number(&self) -> Option<u64> {
        self.live.mine().map(|m| m.number)
    }

    fn mic(&self) -> Mic {
        self.live.mine().map_or(Mic::Off, |m| m.mic)
    }

    /// Whether somebody in my place offers this, as far as I can know.
    fn offers(&self, (device, stream): (DeviceId, u64)) -> bool {
        let here = self.known.get(&device).and_then(|h| h.here.as_ref());
        here.is_some_and(|h| {
            let p = self.clicked.place;
            h.place() == p.map(place)
                && p.is_some_and(|p| self.members.ok(index(device), p))
                && h.offer.as_ref().is_some_and(|o| o.stream == stream)
        })
    }

    fn out(&mut self) {
        self.clicked = Clicked::default();
        self.watched = Watched::default();
    }

    fn reads_us(&self, true_us: i64) -> i64 {
        let (offset, fast) = self.clock;
        offset + true_us + true_us * fast / 1_000_000
    }

    fn true_us(&self, reads_us: i64) -> i64 {
        let (offset, fast) = self.clock;
        let since = i128::from(reads_us - offset) * 1_000_000 / i128::from(1_000_000 + fast);
        i64::try_from(since).unwrap()
    }

    fn step(&self) -> Option<Step> {
        Some(self.live.mine()?.film.as_ref()?.step)
    }

    fn here(&self, j: usize) -> Option<&Here> {
        self.known.get(&dev(j))?.here.as_ref()
    }

    /// Whether this one still tells the clock of the room that it left.
    fn answers(&self, i: usize, asked: u64) -> bool {
        let left = self.left.as_ref();
        left.is_some_and(|l| (l.to.0, l.number) == (i, asked) && self.members.ok(i, l.room))
    }

    /// Once nobody waits for it any more, it is over for good.
    fn is_waited_for(&self, left: &Left) -> bool {
        self.here(left.to.0).is_some_and(|here| {
            let film = here.film.as_ref().and_then(|film| film.step);
            here.number == left.to.1
                && here.place() == Some(place(left.room))
                && film.is_some_and(|step| rank(&step) < left.order)
        })
    }

    /// Of my own other device, while it tells more than I have, and then until
    /// its clock answers, its Link ends or it is somewhere else.
    fn brings(&mut self, i: usize) {
        let Some(p) = self.clicked.place.filter(|&p| is_film(p)) else {
            return;
        };
        let more = |step: &Step| step.playing && Some(rank(step)) > self.step().as_ref().map(rank);
        let there = (0..N).filter(|&j| j != i && owner(j) == owner(i));
        let now = there.filter_map(|j| {
            let here = self.here(j).filter(|h| h.place() == Some(place(p)))?;
            let step = here.film.as_ref()?.step.filter(more)?;
            let who = (j, here.number);
            Some(Brought {
                who,
                step,
                seconds: 0,
            })
        });
        let before = self.watched.brought.filter(|b| {
            let linked = self.links.keys().any(|h| h.peer == dev(b.who.0));
            linked && self.here(b.who.0).is_none() && more(&b.step) && b.seconds < PATIENCE
        });
        self.watched.brought = now.max_by_key(|b| b.who).or(before);
    }

    /// The others in my room with their joins and steps, as I know them, and
    /// what is on its way from my own other device.
    fn tellers(&self) -> BTreeMap<(usize, u64), Step> {
        let Some(p) = self.clicked.place.filter(|&p| is_film(p)) else {
            return BTreeMap::new();
        };
        let people = self.live.people(&self.members, place(p)).into_iter();
        let step = |here: &Here| here.film.as_ref().unwrap().step.unwrap();
        let brought = self.watched.brought.map(|b| (b.who, b.step));
        let people = people.map(|(d, here)| ((index(d), here.number), step(here)));
        // What it tells now is newer.
        brought.into_iter().chain(people).collect()
    }
}

impl World {
    fn new(tc: &TestCase, relayed: Relayed) -> Self {
        let truth = Members(std::array::from_fn(|_| {
            std::array::from_fn(|c| c == 0 || tc.draw(gs::booleans()))
        }));
        let between =
            |low: i64, high: i64| tc.draw(gs::integers::<i64>().min_value(low).max_value(high));
        // Mostly all run alike, so that nothing hides behind the drift.
        let drift = if between(0, 3) == 0 { 200 } else { 0 };
        Self {
            devices: (0..N)
                .map(|i| {
                    let run = u8::try_from(i).unwrap() + 1;
                    let clock = (between(0, 1 << 40), between(-drift, drift));
                    Device::new(
                        i,
                        truth,
                        relayed,
                        way(tc),
                        tc.draw(gs::booleans()),
                        run,
                        clock,
                    )
                })
                .collect(),
            time_us: 0,
            delays: delays(tc),
            pressed: BTreeMap::new(),
            started: BTreeSet::new(),
            off: BTreeMap::new(),
            truth,
            relayed,
            said: 0,
            runs: u8::try_from(N).unwrap(),
            least: match relayed {
                Relayed::Never => Path::Direct,
                Relayed::Light => Path::OwnRelay,
            },
            wires: Vec::new(),
            now: 1000,
            rows: BTreeSet::new(),
        }
    }

    fn row(&mut self, row: &'static str) {
        self.rows.insert(row);
    }

    /// One event on one device. Its new states go into the wires.
    fn step(&mut self, i: usize, event: Event) -> Vec<Effect> {
        let d = &mut self.devices[i];
        let members = d.members;
        let watched = d.watching();
        let watches = if let Event::Watch { device, stream } = event {
            Some((device, stream))
        } else {
            watched
        };
        let told = if let Event::Pictures {
            device,
            stream,
            state,
        } = event
        {
            Some(((device, stream), state))
        } else {
            None
        };
        let before = d.live.wanted(&members).mic;
        let film = d.clicked.place.zip(d.number()).zip(d.step());
        let slept = matches!(event, Event::Sleep) || d.live.woke(d.slept);
        let effects = d.live.step(&members, d.slept, event);
        let after = d.live.wanted(&members).mic;
        if before != after {
            d.ended.extend(before);
            d.asked.extend(after);
        }
        let watching = d.watching();
        if watching != watched {
            d.said = Pictures::Waiting;
        } else if let Some((stream, state)) = told {
            if watching == Some(stream) {
                d.said = state;
            } else {
                self.row("pictures / of another stream");
            }
        }
        if slept {
            self.devices[i].left = None;
        }
        let mut moved = false;
        for effect in &effects {
            match effect {
                Effect::Send(link, ask) => {
                    let raw = Message::Ask(*ask).encode().unwrap();
                    if let Some((w, side)) = self.end(i, *link) {
                        let (said, run) = (0, self.devices[i].run);
                        self.wires[w].way[1 - side].push_back(Note { said, run, raw });
                    }
                }
                Effect::AskTime(link, number) => {
                    let d = &mut self.devices[i];
                    let new = d.watched.asked.insert((index(link.peer), *number));
                    assert!(new, "asked twice in a second");
                    let now = d.reads_us(self.time_us);
                    let ask = d.live.time_ask(*number, now).unwrap();
                    self.fly(i, *link, ask.encode(), self.time_us, 0);
                }
                Effect::Tell(Notice::NoAccess) => {}
                Effect::Tell(Notice::MovedTo(other)) => {
                    assert_eq!(owner(index(*other)), owner(i));
                    let j = index(*other);
                    let d = &mut self.devices[i];
                    d.out();
                    let there = d.here(j).map(|here| (j, here.number)).unwrap();
                    d.left = film
                        .filter(|(_, step)| step.playing)
                        .map(|((room, number), step)| Left {
                            room,
                            number,
                            order: rank(&step),
                            to: there,
                        });
                    self.row("in / my other device joined later");
                    moved = true;
                }
                Effect::Tell(Notice::WatchEnded(device)) => {
                    let of = watches.unwrap();
                    assert_eq!(of.0, *device);
                    assert!(!self.devices[i].offers(of), "{of:?} goes on");
                }
                Effect::Tell(_) => {}
            }
        }
        let d = &mut self.devices[i];
        d.left = d.left.take().filter(|left| d.is_waited_for(left));
        let new = d.left.as_ref().filter(|_| moved);
        let new = new.map(|left| (left.to.0, left.order));
        self.flush(i);
        if let Some((to, order)) = new
            && !self.told_film(i, to, order)
        {
            self.row("film / left before my other device heard of it");
        }
        self.check(i);
        effects
    }

    /// Whether `to` has heard this step from `i`, or will.
    fn told_film(&self, i: usize, to: usize, order: Order) -> bool {
        let tells = |here: &Here| {
            let step = here.film.as_ref().and_then(|film| film.step);
            step.is_some_and(|step| rank(&step) == order)
        };
        let coming = |note: &Note| {
            let message = Message::decode(&note.raw[4..]).unwrap();
            matches!(message, Message::State(told) if told.here.as_ref().is_some_and(tells))
        };
        self.devices[to].here(i).is_some_and(tells)
            || self.wires.iter().any(|wire| {
                (0..2).any(|side| {
                    let ends = [wire.ends[1 - side].0, wire.ends[side].0];
                    ends == [i, to] && wire.up[side] && wire.way[side].iter().any(coming)
                })
            })
    }

    fn fly(&mut self, i: usize, link: Handle, raw: Vec<u8>, asked_us: i64, turned_us: i64) {
        assert!(Voice::decode(&raw).is_none(), "taken for a voice");
        let (Some((w, side)), Some(delay)) = (
            self.end(i, link),
            self.delays[(3 * i + index(link.peer)) % 8],
        ) else {
            return;
        };
        self.wires[w].air[1 - side].push(Flying {
            due_us: self.time_us + delay,
            raw,
            asked_us,
            turned_us,
        });
    }

    /// Time passes, and datagrams arrive in it, whichever comes first.
    fn pass(&mut self, us: i64) {
        let end = self.time_us + us;
        loop {
            let all = self.wires.iter().enumerate().flat_map(|(w, wire)| {
                let sides = wire.air.iter().enumerate();
                sides.flat_map(move |(side, air)| {
                    let air = air.iter().enumerate();
                    air.map(move |(at, flying)| (flying.due_us, w, side, at))
                })
            });
            let Some((due, w, side, at)) = all.min().filter(|&(due, ..)| due <= end) else {
                break;
            };
            self.time_us = due;
            let flying = self.wires[w].air[side].swap_remove(at);
            if self.wires[w].up[side] {
                self.land(self.wires[w].ends[side], flying);
            }
        }
        self.time_us = end;
    }

    fn land(&mut self, (i, link): (usize, Handle), flying: Flying) {
        let j = index(link.peer);
        let d = &self.devices[i];
        let now = d.reads_us(self.time_us);
        let room = d.clicked.place.filter(|&p| is_film(p));
        if let Some(ask) = TimeAsk::decode(&flying.raw) {
            let answer = d.live.time_answer(&d.members, link, ask, now);
            let mine = room.is_some_and(|p| d.members.ok(j, p)) && d.number() == Some(ask.asked);
            let left = !mine && d.answers(j, ask.asked);
            assert_eq!(answer.is_some(), mine || left, "who answers");
            if let Some(answer) = answer {
                if left {
                    self.row("film / brought by a clock that had left");
                } else if d.live.film_waits(&d.members).is_some() {
                    self.row("film / a waiting device answers");
                }
                let turned = self.time_us;
                self.fly(i, link, answer.encode(), flying.asked_us, turned);
            }
            return;
        }
        let answer = TimeAnswer::decode(&flying.raw).unwrap();
        let known = d.tellers().contains_key(&(j, answer.asked));
        if known && d.number() == Some(answer.asker) {
            let (there, back) = (
                flying.turned_us - flying.asked_us,
                self.time_us - flying.turned_us,
            );
            let way_us = now - d.reads_us(flying.asked_us);
            let watched = &mut self.devices[i].watched;
            let got = Got {
                came_us: now,
                way_us,
                off_us: (there - back).abs() / 2,
            };
            if got.way_us <= 1_000_000 {
                let all = watched.got.entry((j, answer.asked)).or_default();
                all.push(got);
            } else {
                self.row("film / answer on the way for too long");
            }
        } else if known && room.is_some() {
            self.row("film / answer to an earlier join of mine");
        } else {
            self.row("film / answer of an earlier join");
        }
        self.step(
            i,
            Event::TimeAnswer {
                from: link,
                answer,
                now_us: now,
            },
        );
    }

    /// This device, or the next one that is in the room of a film.
    fn watcher(&self, i: usize) -> usize {
        let watches = |i: &usize| self.devices[*i].step().is_some();
        (i..N).chain(0..i).find(watches).unwrap_or(i)
    }

    /// The sound of everybody who is in a room plays on for a second.
    fn second(&mut self) {
        self.pass(1_000_000);
        for i in 0..N {
            let now_us = self.devices[i].reads_us(self.time_us);
            let watched = &mut self.devices[i].watched;
            watched.asked.clear();
            let mut old = false;
            for got in watched.got.values_mut() {
                let before = got.len();
                got.retain(|g| now_us - g.came_us < 30_000_000);
                old |= before > 0 && got.is_empty();
            }
            if old {
                self.row("film / answers too old");
            }
            if let Some(brought) = &mut self.devices[i].watched.brought {
                brought.seconds += 1;
            }
            self.step(i, Event::SecondPlayed { now_us });
        }
    }

    fn press(&mut self, i: usize, press: Pressed) {
        let d = &self.devices[i];
        let event = Event::Press(Press {
            playing: press.playing,
            position_ms: press.position_ms,
            at_us: d.reads_us(press.at_us),
            speed_milli: press.speed,
        });
        let before = d.step();
        let highest = d.tellers().values().map(rank).max();
        let waits = highest > before.map(|step| rank(&step));
        let Some(step) = before else {
            self.step(i, event);
            return;
        };
        if waits {
            self.step(i, event);
            assert_eq!(
                self.devices[i].step(),
                before,
                "pressed over a waiting step"
            );
            return self.row("film / press while a step waits");
        }
        let number = d.number().unwrap();
        // A press that starts the film is above every one that does not.
        let starts = press.playing && step.count == 0;
        let count = if starts { 2 } else { step.count + 1 };
        let order = (count, dev(i), number);
        if starts {
            self.started.insert(order);
        }
        if self.pressed.keys().any(|o| o.0 == order.0) {
            self.row("film / two pressed at once");
        }
        self.pressed.insert(order, press);
        self.off.insert((i, number, order), 0);
        self.step(i, event);
        assert_eq!(rank(&self.devices[i].step().unwrap()), order);
        self.row("film / press");
    }

    /// The step of a device is one that somebody pressed, the highest that it
    /// can place, and lies where the clocks allow.
    fn check_film(&mut self, i: usize) {
        let d = &mut self.devices[i];
        let film = d.live.mine().and_then(|m| m.film.clone());
        let room = d.clicked.place.filter(|&p| is_film(p));
        assert_eq!(film.is_some(), room.is_some());
        let Some(film) = film else { return };
        let (number, step) = (d.number().unwrap(), film.step);
        // What this step placed was there until now.
        let was = d.watched.brought;
        d.brings(i);
        let now = d.watched.brought;
        let placed = was.filter(|b| rank(&b.step) <= rank(&step));
        d.watched.brought = placed.or(now);
        let tellers = d.tellers();
        d.watched.brought = now;
        let gone = was.filter(|b| d.here(b.who.0).is_none());
        let row = gone.and_then(|b| {
            if rank(&b.step) == rank(&step) {
                Some("film / brought by an answer after the departure")
            } else if d.links.keys().all(|h| h.peer != dev(b.who.0)) {
                Some("film / brought, and the Link ends")
            } else if b.seconds == PATIENCE {
                Some("film / brought, and given up")
            } else {
                None
            }
        });
        self.rows.extend(row);
        d.watched.got.retain(|who, _| tellers.contains_key(who));
        d.watched.asked.retain(|who| tellers.contains_key(who));
        assert!(tellers.keys().eq(&d.watched.asked), "asked at once");
        for here in d.live.wanted(&d.members).tell.into_values().flatten() {
            let told = *here.film.unwrap();
            assert_eq!(here.audience, None, "older versions see a chat's voice");
            assert_eq!(told.step, Some(step), "tells what it has not placed");
            let percent = |sign| match sign {
                Some(Sign::Loads(n)) => Some(Sign::Loads(n / 5 * 5)),
                sign => sign,
            };
            assert_eq!(told.sign(), percent(d.watched.sign));
        }
        let order = rank(&step);
        let mine = (step.by, step.join) == (dev(i), number);
        if order == (0, dev(i), number) {
            self.pressed.insert(order, FIRST);
            self.off.insert((i, number, order), 0);
        }
        let pressed = *self.pressed.get(&order).expect("nobody pressed it");
        assert_eq!(
            (step.playing, step.position_ms, step.speed_milli),
            (pressed.playing, pressed.position_ms, Some(pressed.speed))
        );
        assert!(!pressed.playing || order.0 >= 2, "a started film can tie");
        let before = d.watched.order.replace(order);
        let yields = before.is_some_and(|before| before.0 == 1) && self.started.contains(&order);
        // Whoever only joins moves nobody's film, also if they leave at once.
        let came = before.is_some_and(|before| before.0 > 0) && {
            assert!(order.0 > 0, "moved by a join");
            tellers.values().any(|step| step.count == 0)
        };
        assert!(before.is_none_or(|before| before <= order), "went back");
        let highest = tellers.values().map(rank).max();
        let waits = highest.filter(|&highest| highest > order);
        assert_eq!(
            d.live.film_waits(&d.members),
            waits.map(|_| Waits::Clock),
            "the buttons"
        );
        let answers = |who| d.watched.got.get(who).filter(|got| !got.is_empty());
        if let Some(waits) = waits {
            for (who, _) in tellers.iter().filter(|(_, step)| rank(step) == waits) {
                let step = tellers[who];
                assert!(step.playing && answers(who).is_none(), "could be placed");
            }
        }
        let waited = std::mem::replace(&mut d.watched.waited, waits);
        let taken = before != Some(order) && !mine;
        if taken {
            let drift = d.clock.1 != 0;
            let (mut off, mut better) = (None, false);
            let mut ways = Vec::new();
            for (who, _) in tellers.iter().filter(|(_, step)| rank(step) == order) {
                let Some(got) = answers(who) else { continue };
                let least = got.iter().map(|g| g.way_us).min();
                // A clock that runs faster can mistake the shortest way.
                let least = got.iter().filter(|g| drift || Some(g.way_us) == least);
                let least: Vec<_> = least.collect();
                let pressed_it = dev(who.0) == step.by;
                ways.extend(least.iter().map(|g| (pressed_it, g.way_us)));
                let own = least.iter().map(|g| g.off_us).max().unwrap();
                better |= !drift && got.last().unwrap().off_us > own + 20_000;
                off = off.max(Some(own + self.off[&(who.0, who.1, order)]));
            }
            let off = off.unwrap_or_else(|| {
                assert!(!step.playing, "placed without a clock");
                0
            });
            self.off.insert((i, number, order), off);
            let mut row = None;
            if step.playing {
                // Whoever pressed counts first, then the shortest way.
                let by_them = ways.iter().any(|&(pressed_it, _)| pressed_it);
                let nearest = ways.iter().map(|&(_, way)| way).min();
                ways.retain(|&(pressed_it, _)| pressed_it == by_them);
                let least = ways.iter().map(|&(_, way)| way).min();
                if !drift && by_them && nearest < least {
                    row = Some("film / placed by whoever pressed, another is nearer");
                } else if !drift && !by_them && least < ways.iter().map(|&(_, way)| way).max() {
                    row = Some("film / placed by the nearest, whoever pressed has left");
                }
                let mut ways = ways.iter().map(|&(_, way)| way);
                assert!(
                    ways.any(|way| (drift || Some(way) == least)
                        && film.within_us == way - way / 2),
                    "not half the way of the answer that places it"
                );
            } else {
                assert_eq!(film.within_us, 0, "a step that stands has no error");
            }
            self.rows.extend(row);
            if better && step.playing {
                self.row("film / placed by a better answer than the newest");
            }
        }
        if taken && yields {
            self.row("film / my place yields to a started film");
        }
        if came {
            self.row("film / press, then somebody comes");
        }
        if step.playing {
            let d = &self.devices[i];
            let at = d.true_us(film.began_us + step.at_us);
            let drift = self.devices.iter().any(|d| d.clock.1 != 0);
            // Each device on the way can add its own, and the film may start
            // only after now.
            let until = self.time_us.max(pressed.at_us);
            let more = if drift { until / 300 } else { 0 };
            let off = self.off[&(i, number, order)] + more + 20;
            let away = (at - pressed.at_us).abs();
            assert!(away <= off, "{away} us from the press, not {off}");
        }
        if mine {
            assert_eq!(film.within_us, 0, "my own press lies exactly");
        }
        if waits.is_some() {
            self.row("film / waits for a clock");
        }
        if let Some(waited) = waited.filter(|_| waits.is_none()) {
            self.row(if order >= waited {
                "film / the wait ends with a step"
            } else {
                "film / the wait ends, nobody tells it"
            });
        }
        if taken {
            self.row(if step.playing {
                "film / step taken, it plays"
            } else {
                "film / step taken, it stands"
            });
        }
    }

    fn end(&self, i: usize, link: Handle) -> Option<(usize, usize)> {
        self.wires.iter().enumerate().find_map(|(w, wire)| {
            let side = wire.ends.iter().position(|&e| e == (i, link))?;
            wire.up[side].then_some((w, side))
        })
    }

    fn flush(&mut self, i: usize) {
        let d = &self.devices[i];
        for (link, here) in d.live.wanted(&d.members).tell {
            let (w, side) = self.end(i, link).unwrap();
            let wire = &mut self.wires[w];
            if wire.sent[side].as_ref() != Some(&here) {
                let told = d.live.say(here.clone());
                let raw = Message::State(told).encode().unwrap();
                let way = &mut wire.way[1 - side];
                let waits = |note: &Note| {
                    matches!(Message::decode(&note.raw[4..]).unwrap(), Message::State(_))
                };
                if way.len() > wire.sent_off[1 - side] && way.back().is_some_and(waits) {
                    way.pop_back();
                }
                self.said += 1;
                let (said, run) = (self.said, d.run);
                way.push_back(Note { said, run, raw });
                wire.sent[side] = Some(here);
            }
        }
    }

    /// Must hold at any moment, also with messages under way.
    fn check(&mut self, i: usize) {
        self.check_film(i);
        let d = &self.devices[i];
        let (w, c, m) = (d.live.wanted(&d.members), &d.clicked, d.members);
        for p in 0..PLACES {
            let heard = d.known.iter();
            let heard = heard.filter_map(|(&j, h)| Some((j, h.here.as_ref()?)));
            let there = heard
                .filter(|(j, h)| h.place() == Some(place(p)) && m.ok(i, p) && m.ok(index(*j), p));
            let people = d.live.people(&m, place(p));
            assert_eq!(people, there.collect(), "not what was said last");
        }
        assert_eq!(w.engine.is_some(), c.place.is_some(), "device {i}: {c:?}");
        let Some(p) = c.place else {
            assert_eq!((w.mic, w.capture, w.quality), (None, None, None));
            assert!(w.voice.is_empty() && w.pictures.is_empty());
            assert!(w.tell.values().all(Option::is_none));
            return;
        };
        assert_eq!(d.live.mine().unwrap().place, place(p));
        assert!(m.ok(i, p));
        let speaks = if d.way == Way::Hold { c.talk } else { !c.muted };
        assert_eq!(w.mic.is_some(), speaks && !c.failed, "{c:?}");
        assert_eq!((d.live.way(), d.live.muted()), (d.way, d.own_mute));
        // Never the number of an earlier request that ended.
        assert!(w.mic.is_none_or(|n| !d.ended.contains(&n)));
        assert!(w.capture.is_none() || c.share, "no click");
        let on = matches!(d.mic(), Mic::On(_));
        assert_eq!(on, d.live.wanted(&m).mic.is_some() && c.open == w.mic);
        assert!(on || w.voice.is_empty());
        for (link, here) in &w.tell {
            let j = index(link.peer);
            assert_eq!(here.is_some(), m.ok(j, p), "told to a stranger");
            if let Some(here) = here {
                assert_eq!(here.mic, on, "told, shown and engine differ");
                // With a key the next press is enough.
                let muted = c.failed || c.muted && d.way != Way::Hold;
                assert_eq!(here.muted, muted, "{c:?}");
            }
        }
        // Media goes to people who are here as far as this device knows.
        let here = d.live.people(&m, place(p));
        for set in [&w.voice, &w.pictures] {
            let peers: BTreeSet<_> = set.iter().map(|h| h.peer).collect();
            assert_eq!(peers.len(), set.len(), "twice to one device");
            for peer in peers {
                assert!(m.ok(index(peer), p) && here.contains_key(&peer));
            }
        }
        let admits = |h: &Here| {
            h.offer
                .as_ref()
                .is_some_and(|o| o.viewers.contains(&dev(i)))
        };
        let admitted: BTreeSet<_> = here
            .iter()
            .filter(|(_, h)| admits(h))
            .map(|(&d, _)| d)
            .collect();
        assert!(w.pictures.len() <= MAX_VIEWERS);
        let share = d.live.mine().unwrap().share.as_ref();
        if let Some(share) = share {
            assert_eq!(share.offer, d.offered(share.stream), "offered");
        }
        if share.is_some_and(|s| s.size.is_none()) {
            assert!(w.pictures.is_empty(), "sent before the person picked");
            assert_eq!(w.sound, None, "recorded before the person picked");
        }
        let sound = share.and_then(|s| s.sound.as_ref());
        assert_eq!(w.sound, sound.map(|s| s.number));
        for here in w.tell.values().flatten() {
            let told = here.offer.as_ref().and_then(|o| o.sound);
            assert_eq!(told, w.sound, "told and recorded differ");
        }
        // Only from the one that I watch.
        if let Some((from, sound)) = d.live.heard_app(&m) {
            let tile = d.live.tile(&m, from);
            assert!(!matches!(tile, None | Some(Tile::Offered)), "{tile:?}");
            assert_eq!(here[&from].offer.as_ref().unwrap().sound, Some(sound));
        }
        for offer in here.values().filter_map(|h| h.offer.as_ref()) {
            let sides = [offer.width, offer.height];
            assert!(sides.iter().all(|&s| s == 720 || s == 1280), "{offer:?}");
        }
        let paths: BTreeSet<_> = w.pictures.iter().map(|h| d.links[h]).collect();
        assert!(paths.iter().all(|&path| path >= self.least));
        let light = paths.contains(&Path::OwnRelay);
        let quality = [Quality::Normal, Quality::Light][usize::from(light)];
        assert_eq!(w.quality, (!paths.is_empty()).then_some(quality));
        if light {
            self.row("path / own relay makes it light");
        }
        for j in 0..N {
            let d = &self.devices[i];
            if let Some(Tile::Watching(shown)) = d.live.tile(&m, dev(j)) {
                let admitted = admitted.contains(&dev(j));
                let said = if admitted { d.said } else { Pictures::Waiting };
                assert_eq!(shown, said, "not what the watcher said last");
                if !admitted && d.said == Pictures::Playing {
                    self.row("pictures / before the note that admits me");
                }
            }
            let d = &self.devices[i];
            let row = match d.live.tile(&m, dev(j)) {
                Some(Tile::Full) => "tile / full",
                Some(Tile::NoPath) => "tile / no path",
                Some(Tile::Watching(Pictures::Playing)) => "tile / playing",
                Some(Tile::Watching(Pictures::Stalled)) => "tile / stalled",
                Some(Tile::Watching(Pictures::Undecodable)) => "tile / undecodable",
                Some(Tile::Watching(Pictures::Waiting)) => "tile / waiting",
                Some(Tile::Offered) | None => continue,
            };
            self.row(row);
        }
    }

    fn connect(&mut self, a: usize, b: usize, path: Path) {
        let there = self.wires.iter().filter(|w| !w.old).filter(|w| {
            let ends = [w.ends[0].0, w.ends[1].0];
            ends == [a, b] || ends == [b, a]
        });
        let count = there.count();
        if a == b || count >= 2 {
            return;
        }
        if count == 1 {
            self.row("link / second");
        }
        let mut mint = |i: usize, peer: usize| {
            let k = &mut self.devices[i].mint;
            let h = k.incoming(dev(peer)).unwrap();
            k.ended(h, 0, 0, Failure::Transport);
            (i, h)
        };
        let ends = [mint(a, b), mint(b, a)];
        self.wires.push(Wire {
            ends,
            up: [true; 2],
            old: false,
            sent_off: [0; 2],
            way: Default::default(),
            sent: [None, None],
            air: Default::default(),
        });
        for (i, h) in ends {
            self.devices[i].links.insert(h, Path::Unknown);
            let run = self.devices[index(h.peer)].run;
            self.step(i, Event::LinkUp(h, run.into()));
            self.path(i, h, path);
        }
    }

    fn path(&mut self, i: usize, link: Handle, path: Path) {
        let d = &self.devices[i];
        let has_place = |d: &Device| {
            d.live
                .mine()
                .and_then(|m| m.share.as_ref())
                .is_some_and(|s| s.viewers.contains(&link.peer))
        };
        let held = has_place(d);
        let before = d.live.wanted(&d.members);
        self.devices[i].links.insert(link, path);
        self.step(i, Event::Path(link, path));
        let d = &self.devices[i];
        let after = d.live.wanted(&d.members);
        if d.links
            .iter()
            .filter(|(h, _)| h.peer == link.peer)
            .all(|(_, p)| *p == Path::Unknown)
        {
            assert_eq!(has_place(d), held);
            assert!(!after.pictures.iter().any(|h| h.peer == link.peer));
        }
        if before.pictures.contains(&link) && path == Path::PublicRelay {
            self.row("path / public relay stops pictures");
        }
        if before.quality == Some(Quality::Light) && after.quality == Some(Quality::Normal) {
            self.row("path / back to normal");
        }
    }

    /// The two ends notice the loss at different times.
    fn lose(&mut self, w: usize, side: usize) {
        if !std::mem::take(&mut self.wires[w].up[side]) {
            return;
        }
        let (i, link) = self.wires[w].ends[side];
        self.wires[w].way[side].clear();
        self.devices[i].links.remove(&link);
        let last = self.devices[i].links.keys().all(|h| h.peer != link.peer);
        self.row(if last {
            "link / down, the last"
        } else {
            "link / down, another remains"
        });
        let d = &mut self.devices[i];
        let said = d.heard.remove(&link);
        if last {
            d.known.remove(&link.peer);
        } else if said.is_some() && said == d.known.get(&link.peer).map(|h| h.said) {
            self.row("link / down, its newer word stays");
        }
        self.step(i, Event::LinkDown(link));
        self.wires.retain(|w| w.up != [false; 2]);
    }

    /// The app ends without a word and starts again. Whoever was linked to it
    /// notices later, and what it said may still arrive.
    fn restart(&mut self, i: usize) {
        for wire in &mut self.wires {
            if let Some(side) = wire.ends.iter().position(|e| e.0 == i) {
                wire.up[side] = false;
                wire.way[side].clear();
                wire.old = true;
            }
        }
        self.wires.retain(|w| w.up != [false; 2]);
        self.runs += 1;
        // How somebody talks and their own mute are saved.
        let old = &self.devices[i];
        let (relayed, run) = (self.relayed, self.runs);
        let new = Device::new(
            i,
            old.members,
            relayed,
            old.way,
            old.own_mute,
            run,
            old.clock,
        );
        let old = std::mem::replace(&mut self.devices[i], new);
        self.devices[i].mint = old.mint;
        self.check(i);
    }

    /// A word of a peer arrives, and the one said last counts.
    fn hear(&mut self, i: usize, link: Handle, new: Heard) {
        let d = &mut self.devices[i];
        d.heard.insert(link, new.said);
        let Some(old) = d.known.get(&link.peer).cloned() else {
            d.known.insert(link.peer, new);
            return;
        };
        if old.said < new.said {
            if old.run != new.run {
                self.row("run / word of the next one");
            }
            self.devices[i].known.insert(link.peer, new);
            return;
        }
        if old.run != new.run {
            self.row("run / late word of the last one");
        }
        if let (Some(old), Some(new)) = (&old.here, &new.here) {
            if old.place() != new.place() {
                self.row("link / older word, another place");
            } else if old.mic != new.mic {
                self.row("link / older word, another mic");
            } else if old.offer.is_some() != new.offer.is_some() {
                self.row("link / older word, another offer");
            }
        }
    }

    fn deliver(&mut self, w: usize, side: usize) {
        let wire = &mut self.wires[w];
        let (i, link) = wire.ends[side];
        if !wire.up[side] {
            return;
        }
        let Some(Note { said, run, raw }) = wire.way[side].pop_front() else {
            return;
        };
        wire.sent_off[side] = wire.sent_off[side].saturating_sub(1);
        let (prefix, body) = raw.split_first_chunk().unwrap();
        assert_eq!(note::body_length(*prefix).unwrap(), body.len());
        match Message::decode(body).unwrap() {
            Message::State(told) => {
                let here = told.here.clone();
                let before = self.devices[i].known.get(&link.peer).map(|h| h.run);
                self.hear(i, link, Heard { said, run, here });
                self.step(i, Event::Heard(link, told));
                let d = &self.devices[i];
                if before.is_some_and(|before| before != d.known[&link.peer].run) {
                    let watching = d.watching().map(|(device, _)| device);
                    assert_ne!(watching, Some(link.peer), "a stream that nobody clicked");
                }
            }
            Message::Ask(ask) => {
                let d = &self.devices[i];
                let here = d.live.mine().map(|m| m.place);
                let near =
                    here.is_some_and(|a| d.live.people(&d.members, a).contains_key(&link.peer));
                if near && d.number() == Some(ask.number) {
                    match ask.what {
                        What::Mute => {
                            let c = &mut self.devices[i].clicked;
                            (c.talk, c.muted) = (false, true);
                            self.row("ask / mute for this join");
                        }
                        What::Leave => {
                            self.devices[i].out();
                            self.row("ask / leave for this join");
                        }
                        What::Unknown(_) => {}
                    }
                } else {
                    self.row("ask / of an earlier join");
                }
                self.step(i, Event::Asked(link, ask));
            }
            Message::Unknown => unreachable!(),
        }
    }

    fn learn(&mut self, i: usize) {
        let truth = self.truth;
        let d = &mut self.devices[i];
        d.members = truth;
        if d.clicked.place.is_some_and(|p| !truth.ok(i, p)) {
            d.out();
            self.row("in / access lost");
        }
        self.step(i, Event::AccessChanged);
    }

    fn join(&mut self, i: usize, p: usize, now_ms: u64) {
        let d = &mut self.devices[i];
        let ok = d.members.ok(i, p);
        let row = match (ok, d.clicked.place) {
            (false, _) => "out / join without access",
            (true, None) => "out / join",
            (true, Some(old)) if old == p => "in / join the same place",
            (true, Some(old)) if is_film(old) && is_film(p) => "in / join another film",
            (true, Some(_)) => "in / join another place",
        };
        let before = d.clicked.clone();
        if ok && before.place != Some(p) {
            d.out();
            d.clicked = Clicked {
                place: Some(p),
                muted: d.own_mute || before.muted,
                failed: before.failed,
                ..Clicked::default()
            };
        }
        self.row(row);
        if row == "in / join another place" && (before.muted || before.failed) {
            self.row("in / join another place, muted");
        }
        let now_us = self.devices[i].reads_us(self.time_us);
        let place = place(p);
        self.step(
            i,
            Event::Join {
                place,
                now_ms,
                now_us,
            },
        );
        // A click is never overruled by a clock.
        assert_eq!(self.devices[i].clicked.place.is_some_and(|x| x == p), ok);
    }

    fn talk(&mut self, i: usize, down: bool) {
        let d = &mut self.devices[i];
        if d.clicked.place.is_some() {
            let row = match (d.way, down) {
                (Way::Hold, true) => "mic / key down",
                (Way::Hold, false) => "mic / key up",
                (Way::Speak | Way::Open, _) => "mic / key in another way",
            };
            if d.way == Way::Hold {
                if down && !d.clicked.talk {
                    d.clicked.failed = false;
                }
                d.clicked.talk = down;
            }
            self.row(row);
        }
        self.step(i, Event::Talk(down));
    }

    fn mute(&mut self, i: usize, muted: bool) {
        let d = &mut self.devices[i];
        if d.clicked.place.is_some() {
            d.own_mute = muted;
            if muted {
                (d.clicked.talk, d.clicked.muted) = (false, true);
            } else {
                d.clicked.speak();
            }
            self.row(if muted {
                "mic / muted"
            } else {
                "mic / unmuted"
            });
        }
        self.step(i, Event::Mute(muted));
    }

    fn way(&mut self, i: usize, way: Way) {
        let d = &mut self.devices[i];
        let before = d.live.wanted(&d.members).mic;
        if d.way != way && d.clicked.place.is_some() {
            d.clicked.talk = false;
            let muted = d.clicked.muted;
            if before.is_some() {
                self.row("mic / way while open");
            } else if muted {
                self.row("mic / way while muted");
            }
        }
        let changed = std::mem::replace(&mut self.devices[i].way, way) != way;
        self.step(i, Event::Way(way));
        let d = &self.devices[i];
        let after = d.live.wanted(&d.members).mic;
        assert!(before.is_none() || (before == after) != changed);
    }

    fn answer(&mut self, i: usize, request: u64, open: Result<(), Unheard>) {
        let d = &mut self.devices[i];
        let row = match (d.mic(), open) {
            (Mic::Opening(n), Ok(())) if n == request => {
                d.clicked.open = Some(n);
                "mic / opened"
            }
            (Mic::Opening(n), Err(_)) if n == request => "mic / failed while opening",
            (Mic::On(n), Err(_)) if n == request => "mic / failed while on",
            _ => "mic / answer for an earlier request",
        };
        if row.starts_with("mic / failed") {
            (d.clicked.talk, d.clicked.failed) = (false, true);
        }
        self.row(row);
        self.step(i, Event::MicAnswer { request, open });
        if let (true, Err(why)) = (row.starts_with("mic / failed"), open) {
            let mine = self.devices[i].live.mine().unwrap();
            assert_eq!(mine.unheard, Some(why));
        }
    }

    fn share(&mut self, i: usize) {
        let c = &mut self.devices[i].clicked;
        // A film is what its room looks at.
        c.share = c.place.is_some_and(|p| place(p).film.is_none());
        self.step(i, Event::Share);
        let d = &mut self.devices[i];
        if let Some(s) = d.live.mine().and_then(|m| m.share.as_ref()) {
            let stream = s.stream;
            if s.size.is_none() && !d.streams.contains(&stream) {
                d.streams.push(stream);
                self.row("share / click");
            }
        }
    }

    fn picked(&mut self, i: usize, stream: u64, size: Option<(u32, u32)>) {
        let d = &self.devices[i];
        let now = d.live.mine().and_then(|m| m.share.clone());
        let before = now.as_ref().map(|s| (s.stream, s.size));
        let row = match (now.filter(|s| s.stream == stream), size) {
            (None, _) if before.is_some() => "share / late picker, another share",
            (None, _) => "share / late picker",
            (Some(s), None) if s.size.is_none() => {
                self.devices[i].clicked.share = false;
                "share / cancelled"
            }
            (Some(_), _) => "share / picked",
        };
        self.row(row);
        self.step(i, Event::Picked { stream, size });
        if row.starts_with("share / late") {
            let after = self.devices[i].live.mine().and_then(|m| m.share.as_ref());
            assert_eq!(after.map(|s| (s.stream, s.size)), before);
        }
    }

    /// The desktop tells of a window, mostly the one that is shared now.
    fn window(&mut self, i: usize, back: usize, process: Option<u32>) {
        let d = &mut self.devices[i];
        let Some(&stream) = d.streams.iter().rev().nth(back) else {
            return;
        };
        let share = d.live.mine().and_then(|m| m.share.as_ref());
        let picked = share.is_some_and(|s| s.stream == stream && s.size.is_some());
        match d.offered(stream) {
            _ if !picked => {
                if share.is_some_and(|s| s.stream != stream) {
                    self.row("sound / window of an earlier share");
                }
            }
            SoundOffer::Chosen => self.row("sound / window after the choice"),
            SoundOffer::No => {
                d.offer = (stream, SoundOffer::Window(process));
                self.row("sound / window, not chosen yet");
            }
            // It is told once.
            SoundOffer::Window(_) => return,
        }
        self.step(i, Event::ShareWindow { stream, process });
    }

    fn choose_sound(&mut self, i: usize, app: Option<App>) {
        let share = |d: &Device| d.live.mine().and_then(|m| m.share.clone());
        let before = share(&self.devices[i]);
        if let Some(share) = before.as_ref().filter(|s| s.size.is_some()) {
            self.devices[i].offer = (share.stream, SoundOffer::Chosen);
        }
        self.step(i, Event::ShareSound(app.clone()));
        let after = share(&self.devices[i]);
        let Some((before, after)) = before.zip(after) else {
            return;
        };
        let (old, new) = (before.sound, after.sound);
        if before.size.is_none() {
            assert_eq!(new, None);
            return self.row("sound / while the picker is open");
        }
        assert_eq!(new.as_ref().map(|s| &s.app), app.as_ref());
        let row = match (old, new) {
            (old, Some(new)) if old.as_ref() == Some(&new) => "sound / same app again",
            (_, Some(new)) => {
                let sounds = &mut self.devices[i].sounds;
                assert!(sounds.iter().all(|&(n, _)| n < new.number), "an old number");
                sounds.push((new.number, new.app));
                "sound / another app"
            }
            (Some(_), None) => "sound / no sound",
            (None, None) => return,
        };
        self.row(row);
    }

    fn sound_failed(&mut self, i: usize, number: u64) {
        let now = |d: &Device| d.live.wanted(&d.members).sound;
        let before = now(&self.devices[i]);
        self.step(i, Event::ShareSoundFailed(number));
        let after = now(&self.devices[i]);
        if before == Some(number) {
            assert_eq!(after, None);
            assert!(self.devices[i].live.mine().unwrap().share.is_some());
            self.row("sound / failed");
        } else {
            assert_eq!(after, before);
            if before.is_some() {
                self.row("sound / failed before the next choice");
            }
        }
    }

    /// A packet that the sender was right to send, or one it sent earlier.
    fn media(&mut self, tc: &TestCase, w: usize, side: usize) {
        let wire = &self.wires[w];
        let ((from, _), (to, link)) = (wire.ends[1 - side], wire.ends[side]);
        if !wire.up[side] {
            return;
        }
        let (s, r) = (&self.devices[from], &self.devices[to]);
        let Some(number) = s.number() else { return };
        let old = tc.draw(gs::booleans());
        let number = if old { number - 1 } else { number };
        let accepted = r.live.accepts(&r.members, link, number);
        let known = r.clicked.place.and_then(|p| {
            let people = r.live.people(&r.members, place(p));
            Some((p, people.get(&dev(from))?.number))
        });
        assert_eq!(accepted, known.is_some_and(|(_, n)| n == number));
        if accepted {
            let (p, _) = known.unwrap();
            assert!(r.members.ok(from, p) && r.members.ok(to, p));
            let newest = r.links.keys().rfind(|h| h.peer == dev(from)).copied();
            self.row("media / of this join");
            if newest != Some(link) {
                self.row("media / heard over the other Link");
            }
        } else if old {
            self.row("media / of an earlier join");
        } else if r.clicked.place.is_some_and(|p| !r.members.ok(from, p)) {
            self.row("media / sender may no longer");
        }
    }

    /// A changed client says to `i` what its reducer never would. Its next
    /// true word replaces that.
    fn claim(&mut self, i: usize, below: &impl Fn(usize) -> usize) {
        let ends = self.wires.iter().enumerate().flat_map(|(w, wire)| {
            let here = |side: usize| wire.sent[1 - side].clone().flatten();
            [0, 1].map(|side| (w, side, wire.ends[side], here(side), wire.up == [true; 2]))
        });
        let ends: Vec<_> = ends
            .filter_map(|(w, side, end, here, up)| {
                let here = here?;
                (up && end.0 == i).then_some((w, side, end.1, here))
            })
            .collect();
        if ends.is_empty() {
            return;
        }
        let (w, side, link, mut here) = ends[below(ends.len())].clone();
        let share = self.devices[i].live.mine().and_then(|m| m.share.clone());
        if let Some(share) = share.filter(|_| below(4) > 0) {
            here.watching = Some((dev(i), share.stream));
            if share.size.is_none() {
                self.row("claim / watches while the picker is open");
            }
        } else {
            let side = || [0, 4097, u32::MAX][below(3)];
            here.offer = Some(Offer {
                stream: 1,
                width: side(),
                height: 720,
                viewers: Vec::new(),
                sound: None,
            });
            self.row("claim / a size that no screen has");
        }
        // The first step sends what is still unsent, the second one gives this
        // a higher number than all of that.
        let j = index(link.peer);
        for _ in 0..2 {
            self.step(j, Event::AccessChanged);
        }
        self.wires[w].sent[1 - side] = None;
        let told = self.devices[j].live.say(Some(here.clone()));
        self.said += 1;
        let (said, run) = (self.said, self.devices[j].run);
        here.offer.take_if(|o| !shows(o.width, o.height));
        let here = Some(here);
        self.hear(i, link, Heard { said, run, here });
        self.step(i, Event::Heard(link, told));
    }

    fn quiet(&mut self) {
        for i in 0..N {
            self.flush(i);
        }
        for i in 0..N {
            self.learn(i);
        }
        while let Some((w, side)) = (0..self.wires.len())
            .flat_map(|w| [(w, 0), (w, 1)])
            .find(|&(w, side)| self.wires[w].up[side] && !self.wires[w].way[side].is_empty())
        {
            self.deliver(w, side);
        }
    }

    /// With every device linked, all of them agree.
    fn agree(&mut self) {
        for w in (0..self.wires.len()).rev() {
            let up = self.wires[w].up;
            if up != [true; 2] {
                self.lose(w, usize::from(up[1]));
            }
        }
        for a in 0..N {
            for b in 0..a {
                if self.devices[a].links.keys().all(|h| h.peer != dev(b)) {
                    self.connect(a, b, Path::Direct);
                }
            }
        }
        self.quiet();
        let at: Vec<_> = self.devices.iter().map(|d| d.clicked.place).collect();
        assert!(at[0].is_none() || at[1].is_none(), "one person twice");
        self.same_film(&at);
        for i in 0..N {
            for p in 0..PLACES {
                let d = &self.devices[i];
                let seen: BTreeSet<_> = d.live.people(&d.members, place(p)).into_keys().collect();
                let real = (0..N).filter(|&j| j != i && at[j] == Some(p));
                let real: BTreeSet<_> = real.map(dev).collect();
                let want = if self.truth.ok(i, p) {
                    real
                } else {
                    BTreeSet::new()
                };
                assert_eq!(seen, want, "device {i} place {p}");
            }
        }
        for p in 0..PLACES {
            let together: Vec<_> = (0..N).filter(|&i| at[i] == Some(p)).collect();
            if together.len() >= N - 1 {
                self.row("end / all in one place");
            }
            for &i in &together {
                self.sound(i, &together);
                self.viewers(i, &together);
            }
        }
    }

    /// All in a room have the highest step that one of them had.
    fn same_film(&mut self, at: &[Option<usize>]) {
        // Afterwards no old answer is on its way any more.
        self.pass(1_000_000);
        let highest = |w: &Self, p: usize| {
            let there = (0..N).filter(|&i| at[i] == Some(p));
            there
                .filter_map(|i| Some(rank(&w.devices[i].step()?)))
                .max()
        };
        let mut before: Vec<_> = (CHATS..PLACES).map(|p| highest(self, p)).collect();
        // What one of them still brings counts too, if the other end knows. It
        // is given up in the next second if that is the last one without an
        // answer: only the question after that second would get one here.
        for (i, d) in self.devices.iter().enumerate() {
            let Some(b) = d.watched.brought else { continue };
            if b.seconds + 1 < PATIENCE && self.devices[b.who.0].answers(i, b.who.1) {
                let room = &mut before[d.clicked.place.unwrap() - CHATS];
                *room = (*room).max(Some(rank(&b.step)));
            }
        }
        self.delays = [Some(30_000); 8];
        for _ in 0..PATIENCE {
            self.second();
            self.quiet();
        }
        for (p, highest) in (CHATS..PLACES).zip(before) {
            let there: Vec<_> = (0..N).filter(|&i| at[i] == Some(p)).collect();
            for &i in &there {
                let step = self.devices[i].step().unwrap();
                assert_eq!(Some(rank(&step)), highest, "device {i} in room {p}");
                if there.len() > 2 && step.playing {
                    self.row("end / one film plays for several");
                }
            }
        }
    }

    fn sound(&self, i: usize, together: &[usize]) {
        let d = &self.devices[i];
        let w = d.live.wanted(&d.members);
        let on = matches!(d.mic(), Mic::On(_));
        let ears = together.iter().filter(|&&j| j != i && on);
        let sent: BTreeSet<_> = w.voice.iter().map(|h| h.peer).collect();
        assert_eq!(sent, ears.map(|&j| dev(j)).collect());
        for link in w.voice {
            let (at, side) = self.end(i, link).unwrap();
            let (j, theirs) = self.wires[at].ends[1 - side];
            let r = &self.devices[j];
            assert!(r.live.accepts(&r.members, theirs, d.number().unwrap()));
        }
    }

    /// Everyone who watches gets pictures, or the stream is full, or the
    /// path may not carry it.
    fn viewers(&mut self, i: usize, together: &[usize]) {
        let d = &self.devices[i];
        let Some(share) = d.live.mine().unwrap().share.clone() else {
            return;
        };
        let watch: BTreeSet<_> = together
            .iter()
            .filter(|&&j| {
                self.devices[j].live.mine().unwrap().watching == Some((dev(i), share.stream))
            })
            .filter(|&&j| {
                let paths = d.links.iter().filter(|(h, _)| h.peer == dev(j));
                paths.map(|(_, p)| *p).max() >= Some(self.least)
            })
            .map(|&j| dev(j))
            .collect();
        let got: BTreeSet<_> = d
            .live
            .wanted(&d.members)
            .pictures
            .iter()
            .map(|h| h.peer)
            .collect();
        let paused: BTreeSet<_> = share.viewers.difference(&got).copied().collect();
        for &peer in &paused {
            assert!(together.contains(&index(peer)));
            assert_eq!(
                self.devices[index(peer)].live.mine().unwrap().watching,
                Some((dev(i), share.stream))
            );
            let paths = d.links.iter().filter(|(h, _)| h.peer == peer);
            assert_eq!(paths.map(|(_, p)| *p).max(), Some(Path::Unknown));
        }
        assert!(got.is_subset(&share.viewers));
        for &j in &got {
            let r = &self.devices[index(j)];
            let sound = share.sound.as_ref().map(|s| (dev(i), s.number));
            assert_eq!(r.live.heard_app(&r.members), sound);
        }
        if let Some(sound) = &share.sound {
            let right = AppSound {
                number: d.number().unwrap(),
                stream: share.stream,
                sound: sound.number,
                sequence: 0,
                opus: &[],
            };
            // Of the app before, of the share before, of the join before.
            let wrong = [
                AppSound {
                    sound: right.sound.wrapping_sub(1),
                    ..right
                },
                AppSound {
                    stream: right.stream.wrapping_sub(1),
                    ..right
                },
                AppSound {
                    number: right.number.wrapping_sub(1),
                    ..right
                },
            ];
            for &j in together {
                let r = &self.devices[j];
                let watches = r.live.mine().unwrap().watching == Some((dev(i), share.stream));
                for &link in r.links.keys() {
                    let plays = |app| r.live.accepts_app(&r.members, link, app);
                    assert_eq!(plays(&right), watches && link.peer == dev(i));
                    for app in &wrong {
                        assert!(
                            !plays(app),
                            "a late piece is played: {app:?}, now {right:?}"
                        );
                    }
                }
            }
        }
        if share.sound.is_some() && !got.is_empty() {
            self.row("sound / heard by a viewer");
        }
        assert!(got.is_subset(&watch));
        let available = MAX_VIEWERS - paused.len();
        assert_eq!(got.len(), watch.len().min(available));
        if watch.len() <= available || got.is_empty() {
            return;
        }
        // One leaves, and the one who was left out follows.
        let gone = index(*got.first().unwrap());
        self.step(gone, Event::StopWatching);
        self.quiet();
        let d = &self.devices[i];
        assert_eq!(d.live.wanted(&d.members).pictures.len(), available);
        self.row("end / a free place was filled");
    }
}

fn pictures(d: &Device) -> Vec<Handle> {
    let wanted = d.live.wanted(&d.members);
    wanted.pictures.into_iter().collect()
}

/// The last two have one name, as two browsers from one maker can.
fn app(which: usize) -> App {
    let (name, program) = [("Game", "game"), ("Web", "web"), ("Web", "web-beta")][which];
    App {
        name: name.into(),
        program: program.into(),
    }
}

/// Several can place the same step at once: I got to know it while I waited
/// for the clock of somebody else, who then goes.
fn several_place_it(tc: &TestCase, w: &mut World) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let start = below(5);
    let [me, by, high, a, b] = std::array::from_fn(|n| 2 + (start + n) % 5);
    w.truth.0.iter_mut().for_each(|chats| chats[0] = true);
    w.quiet();
    for (one, two) in [(me, by), (me, a), (me, b), (by, a), (by, b), (me, high)] {
        w.connect(one, two, Path::Direct);
    }
    w.delays = std::array::from_fn(|_| Some(below(400_000) as i64));
    for i in [me, by, a, b, high] {
        if i == high {
            // By now everybody else has all clocks.
            w.quiet();
            w.second();
        }
        w.now += 1;
        w.join(i, CHATS, w.now);
    }
    w.quiet();
    let press = Pressed {
        playing: true,
        position_ms: 60_000,
        at_us: w.time_us + 300_000,
        speed: 1000,
    };
    // Twice, so that it is the higher step.
    w.press(high, press);
    w.press(high, press);
    w.quiet();
    w.press(by, press);
    w.quiet();
    for i in [by, high] {
        if i == high || below(2) == 0 {
            w.devices[i].out();
            w.step(i, Event::Leave);
            w.quiet();
        }
    }
}

fn history(tc: &TestCase) -> BTreeSet<&'static str> {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let path = || {
        [
            Path::Direct,
            Path::Direct,
            Path::OwnRelay,
            Path::PublicRelay,
        ][below(4)]
    };
    let relayed = [Relayed::Light, Relayed::Light, Relayed::Never][below(3)];
    let mut w = World::new(tc, relayed);
    if below(8) == 0 {
        several_place_it(tc, &mut w);
        w.agree();
        return w.rows;
    }
    for a in 0..N {
        for b in 0..a {
            if below(4) > 0 {
                w.connect(a, b, path());
            }
        }
    }
    // Most histories begin with a meeting, so that streams fill up.
    let film = CHATS + below(PLACES - CHATS);
    let meet = [0, 0, film][below(3)];
    if below(3) > 0 {
        for i in 0..N {
            if i != 1 {
                w.now += 1;
                w.join(i, meet, w.now);
            }
        }
        if !is_film(meet) && below(2) > 0 {
            let host = 2 + below(N - 2);
            w.share(host);
            let stream = *w.devices[host].streams.last().unwrap();
            w.picked(host, stream, Some((1280, 720)));
            if below(2) == 0 {
                w.choose_sound(host, Some(app(below(3))));
            }
            w.quiet();
            for i in 0..N {
                w.step(
                    i,
                    Event::Watch {
                        device: dev(host),
                        stream,
                    },
                );
            }
            if below(3) > 0 {
                w.quiet();
            }
        }
    }
    let pressed = |now_us: i64, playing| Pressed {
        playing,
        position_ms: below(7_200_000) as u64,
        at_us: if playing { now_us + 300_000 } else { 0 },
        speed: [250, 1000, 1000, 1500, 4000][below(5)],
    };
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(5).max_value(100)) {
        let i = below(N);
        w.now += 10;
        if below(2) == 0 {
            for wire in &mut w.wires {
                wire.sent_off = std::array::from_fn(|side| wire.way[side].len());
            }
        }
        w.pass([0, 1_000, 40_000, 300_000][below(4)]);
        let wires = w.wires.len();
        match below(69) {
            48..=51 => {
                let i = w.watcher(i);
                let press = pressed(w.time_us, below(4) > 0);
                w.press(i, press);
                if below(4) == 0 {
                    w.press(below(N), press);
                }
            }
            52..=54 => {
                for _ in 0..[1, 1, 2, 31][below(4)] {
                    w.second();
                }
            }
            55 => {
                // The way to the other clocks changes, and then a step comes.
                w.second();
                w.delays = delays(tc);
                w.second();
                let press = pressed(w.time_us, true);
                w.press(w.watcher(i), press);
                w.quiet();
            }
            56 => {
                let sign = [
                    None,
                    Some(Sign::Loads(below(101) as u8)),
                    Some(Sign::Paused),
                    Some(Sign::CannotPlay),
                ][below(4)];
                if w.devices[i].step().is_some() {
                    w.devices[i].watched.sign = sign;
                }
                w.step(i, Event::Sign(sign));
            }
            57 => {
                if w.devices[i].step().is_some() {
                    w.devices[i].out();
                    w.row("film / deleted");
                } else {
                    w.row("film / deleted elsewhere");
                }
                w.step(i, Event::FilmDeleted);
            }
            58 | 59 => {
                w.join(i, film, w.now);
                // Out and in again, while the first answers are on their way.
                if below(2) == 0 && w.devices[i].step().is_some() {
                    w.pass(below(60_000) as i64);
                    w.devices[i].out();
                    w.step(i, Event::Leave);
                    w.now += 1;
                    w.join(i, film, w.now);
                }
            }
            64 => {
                // One person takes a film that plays to their other device.
                // All words arrive, and the clock's answer is still on its way.
                let from = below(2);
                let to = 1 - from;
                if w.devices[from].links.keys().all(|h| h.peer != dev(to)) {
                    w.connect(from, to, path());
                }
                w.join(from, film, w.now);
                w.quiet();
                w.press(from, pressed(w.time_us, true));
                w.quiet();
                w.now += 1;
                w.join(to, film, w.now);
                w.quiet();
                let ours = |wire: &Wire| wire.ends.iter().all(|e| e.0 < 2);
                match below(3) {
                    0 => {
                        while let Some(at) =
                            w.wires.iter().position(|e| ours(e) && e.up == [true; 2])
                        {
                            w.lose(at, below(2));
                        }
                    }
                    1 => (0..PATIENCE).for_each(|_| w.second()),
                    _ => {}
                }
            }
            // Clocks differ by a lot.
            0..=2 => {
                let now = if below(4) == 0 {
                    below(5000) as u64
                } else {
                    w.now
                };
                w.join(i, [0, 0, 1, 1, film, below(PLACES)][below(6)], now);
            }
            3 => {
                if w.devices[i].clicked.place.is_some() {
                    w.row("in / leave");
                }
                w.devices[i].out();
                w.step(i, Event::Leave);
            }
            4 => {
                if w.devices[i].clicked.place.is_some() {
                    w.row("in / sleep");
                }
                w.devices[i].out();
                w.step(i, Event::Sleep);
            }
            5 => {
                // The next event of any kind tells.
                if w.devices[i].clicked.place.is_some() {
                    w.row("in / slept without a sign");
                }
                w.devices[i].out();
                w.devices[i].slept += Duration::from_secs(60);
                // A key press is no click to come back.
                let next = [
                    Event::Talk(true),
                    Event::Share,
                    Event::Mute(false),
                    Event::AccessChanged,
                ];
                w.step(i, next[below(4)].clone());
            }
            6..=8 => {
                let down = !w.devices[i].clicked.talk;
                w.talk(i, down);
            }
            9..=11 | 37 => {
                let last = w.devices[i].asked.len();
                if last > 0 {
                    let back = if below(4) == 0 { below(last) } else { 0 };
                    let request = w.devices[i].asked[last - 1 - back];
                    let bad = [Unheard::NoMicrophone, Unheard::Refused, Unheard::Failed];
                    let open = if below(4) > 0 {
                        Ok(())
                    } else {
                        Err(bad[below(3)])
                    };
                    w.answer(i, request, open);
                }
            }
            12 => {
                let muted = tc.draw(gs::booleans());
                w.mute(i, muted);
            }
            13 if below(3) == 0 => {
                let (event, notice, row) = if tc.draw(gs::booleans()) {
                    (
                        Event::Offline,
                        Notice::ConnectionLost,
                        "in / connection lost",
                    )
                } else {
                    (Event::SoundFailed, Notice::SoundFailed, "in / sound failed")
                };
                let inside = w.devices[i].clicked.place.is_some();
                if inside {
                    w.row(row);
                }
                w.devices[i].out();
                // Whoever was not in a call hears nothing of it.
                let told = w.step(i, event).contains(&Effect::Tell(notice));
                assert_eq!(told, inside);
            }
            13 => {
                // Mostly somebody whose microphone failed.
                let failed = |i: &usize| w.devices[*i].clicked.failed;
                let i = (i..N).chain(0..i).find(failed).unwrap_or(i);
                if w.devices[i].mic() != Mic::Off {
                    w.row("mic / device changed");
                }
                let chosen = tc.draw(gs::booleans());
                if w.devices[i].clicked.talk && w.devices[i].mic() != Mic::Off {
                    w.row("mic / a held key outlives its speaker");
                }
                if w.devices[i].step().is_some() {
                    w.row("film / sound broke off");
                }
                let c = &mut w.devices[i].clicked;
                if chosen && std::mem::take(&mut c.failed) {
                    w.row("mic / chosen after a failure");
                }
                w.step(i, Event::DeviceChanged { chosen });
            }
            40 | 41 => w.mute(i, tc.draw(gs::booleans())),
            42 | 43 => w.way(i, WAYS[below(3)]),
            14 | 15 | 38 => w.share(i),
            16 => {
                if let Some(&stream) = w.devices[i].streams.last() {
                    let live = w.devices[i].live.mine().and_then(|m| m.share.as_ref());
                    let live = live.is_some_and(|s| s.stream == stream);
                    let (event, row) = if below(2) == 0 {
                        if below(2) == 0 {
                            (Event::ShareEnded { stream }, "share / window closed")
                        } else {
                            (Event::ShareFailed { stream }, "share / failed")
                        }
                    } else {
                        (Event::StopShare, "share / stopped")
                    };
                    if live {
                        w.row(row);
                        if w.devices[i]
                            .live
                            .wanted(&w.devices[i].members)
                            .sound
                            .is_some()
                        {
                            w.row("sound / ended with the share");
                        }
                    }
                    w.devices[i].clicked.share = false;
                    w.step(i, event);
                    // Another try, and then the first picker answers.
                    if below(2) == 0 {
                        w.share(i);
                        w.picked(i, stream, Some((1280, 720)));
                        w.window(i, 1, Some(7));
                    }
                }
            }
            17..=19 => {
                let last = w.devices[i].streams.len();
                if last > 0 {
                    // Often the answer to a picker that was closed before.
                    let back = if below(3) == 0 { below(last) } else { 0 };
                    let stream = w.devices[i].streams[last - 1 - back];
                    w.picked(i, stream, (below(5) > 0).then_some((1280, 720)));
                }
            }
            20 | 21 => {
                let j = below(N);
                if let Some(&stream) = w.devices[j].streams.last() {
                    w.step(
                        i,
                        Event::Watch {
                            device: dev(j),
                            stream,
                        },
                    );
                }
            }
            22 | 31 | 32 => {
                // Mostly one that watches.
                let watches = |d: &Device| {
                    let mut shown = (0..N).filter_map(|j| d.live.tile(&d.members, dev(j)));
                    shown.any(|t| matches!(t, Tile::Watching(_)))
                };
                let i = (i..N)
                    .chain(0..i)
                    .find(|&i| watches(&w.devices[i]))
                    .unwrap_or(i);
                if below(6) == 0 {
                    w.step(i, Event::StopWatching);
                } else if let Some((device, stream)) =
                    w.devices[i].live.mine().and_then(|m| m.watching)
                {
                    // A group may be faster than the note that admits.
                    let stream = stream - u64::from(below(8) == 0);
                    let all = [Pictures::Playing, Pictures::Stalled, Pictures::Undecodable];
                    let state = all[below(3)];
                    w.step(
                        i,
                        Event::Pictures {
                            device,
                            stream,
                            state,
                        },
                    );
                }
            }
            23 | 24 => {
                let what = [What::Mute, What::Leave][below(2)];
                w.step(i, Event::AskPeer(dev(below(N)), what));
            }
            44 | 45 => {
                let picks = |d: &Device| {
                    let share = d.live.mine().and_then(|m| m.share.as_ref());
                    share.is_some_and(|s| s.size.is_none())
                };
                let i = w.devices.iter().position(picks).unwrap_or(i);
                w.claim(i, &below);
            }
            25 => {
                let (person, p) = (below(N - 1), below(CHATS));
                w.truth.0[person][p] ^= true;
            }
            26 => w.learn(i),
            27 => w.connect(i, below(N), path()),
            28 if wires > 0 => w.lose(below(wires), below(2)),
            29 | 35 | 36 => {
                // Mostly a path that carries pictures now.
                let d = &w.devices[i];
                let mut busy = (0..N).map(|i| (i, pictures(&w.devices[i])));
                let busy = busy.rfind(|(_, links)| !links.is_empty());
                let (i, links) = match busy {
                    Some(busy) if below(4) > 0 => busy,
                    _ => (i, d.links.keys().copied().collect()),
                };
                if !links.is_empty() {
                    let link = links[below(links.len())];
                    w.path(i, link, path());
                }
            }
            30 | 33 | 34 if wires > 0 => {
                // Mostly over one of two Links.
                let ends = |at: usize| w.wires[at].ends.map(|(i, _)| i);
                let twin = |at: usize| {
                    (0..wires).any(|o| {
                        let [a, b] = ends(o);
                        o != at && (ends(at) == [a, b] || ends(at) == [b, a])
                    })
                };
                let at = below(wires);
                let found = (at..wires).chain(0..at).find(|&at| twin(at));
                let at = found.filter(|_| below(3) > 0).unwrap_or(at);
                w.media(tc, at, below(2));
            }
            46 => {
                // Often right after a click, and there is a next one before
                // anybody is linked again.
                let peers: BTreeSet<_> = w.devices[i].links.keys().map(|h| h.peer).collect();
                let back = below(3) > 0;
                if back {
                    w.join(i, below(PLACES), w.now);
                }
                w.restart(i);
                if back {
                    w.join(i, 0, w.now);
                    w.share(i);
                    if let Some(&stream) = w.devices[i].streams.last() {
                        w.picked(i, stream, Some((1280, 720)));
                    }
                }
                let before = w.wires.len();
                for j in peers {
                    if below(3) > 0 {
                        w.connect(i, index(j), path());
                    }
                }
                // The first words of the new start overtake the last old ones.
                for at in (before..w.wires.len()).chain(0..before) {
                    if below(2) == 0 {
                        w.deliver(at, below(2));
                    }
                }
            }
            60..=62 => {
                // Mostly somebody who shares.
                let shares = |d: &Device| d.live.mine().is_some_and(|m| m.share.is_some());
                let i = (i..N).chain(0..i).find(|&i| shares(&w.devices[i]));
                let i = i.unwrap_or(0);
                let chosen = (below(4) > 0).then(|| app(below(3)));
                let windows = [None, Some(None), Some(Some(7))][below(3)];
                // Before the choice, and as an answer that came too late.
                if let Some(process) = windows {
                    w.window(i, usize::from(below(4) == 0), process);
                }
                if below(3) > 0 {
                    w.choose_sound(i, chosen);
                }
            }
            63 => {
                let sounds = |i: &usize| w.devices[*i].sounds.len();
                // Mostly one whose sound is on.
                let on = |i: &usize| {
                    let d = &w.devices[*i];
                    d.live.wanted(&d.members).sound.is_some()
                };
                let from = || (i..N).chain(0..i);
                let i = from().find(on).or(from().find(|i| sounds(i) > 0));
                let i = i.unwrap_or(0);
                let all = sounds(&i);
                if all > 0 {
                    let back = if below(3) == 0 { below(all) } else { 0 };
                    let number = w.devices[i].sounds[all - 1 - back].0;
                    // Another choice can come just before the failure.
                    if below(2) == 0 {
                        w.choose_sound(i, Some(app(below(3))));
                    }
                    w.sound_failed(i, number);
                }
            }
            47 if wires > 0 => {
                // A second Link, just before something changes.
                let [(a, _), (b, _)] = w.wires[below(wires)].ends;
                w.connect(a, b, path());
            }
            _ if wires > 0 => {
                for _ in 0..=below(6) {
                    let wires = w.wires.len();
                    w.deliver(below(wires), below(2));
                }
            }
            _ => {}
        }
    }
    let shared = |d: &Device| {
        let mine = d.live.mine()?;
        let share = mine.share.as_ref().filter(|s| s.size.is_some())?;
        Some((d.clicked.place?, share.stream))
    };
    let found = (0..N).find_map(|i| Some((i, shared(&w.devices[i])?)));
    if let Some((host, (p, stream))) = found.filter(|_| below(8) == 0) {
        // Everybody wants to see the screen.
        for i in (0..N).filter(|&i| owner(i) != owner(host)) {
            w.now += 1;
            w.join(i, p, w.now);
        }
        w.quiet();
        for i in 0..N {
            w.step(
                i,
                Event::Watch {
                    device: dev(host),
                    stream,
                },
            );
        }
    }
    w.agree();
    w.rows
}

#[test]
fn live_table() {
    let mut counts = BTreeMap::<_, u64>::new();
    Hegel::new(|tc| {
        for row in history(&tc) {
            *counts.entry(row).or_default() += 1;
        }
    })
    .settings(Settings::new().test_cases(4000))
    .run();
    for (row, n) in &counts {
        eprintln!("live\t{n}\t{row}");
    }
    assert_eq!(counts.into_keys().collect::<Vec<_>>(), ROWS);
}

/// I watched a film alone on one device and bring its place to the room, while
/// my other device is there with a film that plays. Neither has heard of the
/// other. Mine gives way, and the film stays where the others have it, also
/// when my other device has left before its clock is asked.
#[hegel::test(test_cases = 300)]
fn my_place_gives_way_to_the_film_that_comes_along(tc: TestCase) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let mut w = World::new(&tc, Relayed::Light);
    w.truth.0.iter_mut().for_each(|chats| chats[0] = true);
    w.quiet();
    let [here, there] = [[0, 1], [1, 0]][below(2)];
    // Every datagram arrives, or the film would rightly begin anew.
    w.delays = std::array::from_fn(|_| Some(below(400_000) as i64));
    let friend = (below(2) == 0).then_some(2);
    if let Some(friend) = friend {
        w.connect(there, friend, Path::Direct);
        w.connect(here, friend, Path::Direct);
    }
    // They can have a Link and not have heard of each other yet.
    let linked = below(2) == 0;
    if linked {
        w.connect(there, here, Path::Direct);
    }
    w.now += 1;
    w.join(there, CHATS, w.now);
    let film = Pressed {
        playing: true,
        position_ms: 60_000,
        at_us: w.time_us + 300_000,
        speed: 1500,
    };
    w.press(there, film);
    w.now += 1;
    w.join(here, CHATS, w.now);
    let mine = Pressed {
        playing: false,
        position_ms: 40_000,
        at_us: 0,
        speed: 1000,
    };
    w.press(here, mine);
    assert_eq!(w.devices[here].step().unwrap().count, 1);
    if !linked {
        w.connect(there, here, Path::Direct);
    }
    if let Some(friend) = friend {
        w.now += 1;
        w.join(friend, CHATS, w.now);
    }
    // Only the newest state of a device waits for a Link. If my other device
    // leaves before the one with its film is on its way, the film is lost.
    let comes = |w: &World| {
        let ends = (0..w.wires.len()).flat_map(|n| [(n, 0), (n, 1)]);
        let mut to_here = ends.filter(|&(n, side)| w.wires[n].ends[side].0 == here);
        to_here.find(|&(n, side)| !w.wires[n].way[side].is_empty())
    };
    while let Some((n, side)) = comes(&w) {
        w.deliver(n, side);
    }
    w.quiet();
    assert_eq!(w.devices[there].clicked.place, None, "I am in twice");
    w.second();
    w.quiet();
    for i in [here].into_iter().chain(friend) {
        let step = w.devices[i].step().unwrap();
        assert_eq!(
            (step.playing, step.position_ms, step.speed_milli),
            (true, 60_000, Some(1500)),
            "the film did not come along"
        );
    }
    assert!(w.rows.contains("film / my place yields to a started film"));
    if friend.is_none() {
        assert!(w.rows.contains("film / brought by a clock that had left"));
    }
    w.agree();
}

/// A bridge writes in its channels. It cannot join voice there, and nobody
/// shows or hears it if it says that it did.
#[test]
fn a_bridge_is_in_no_voice() {
    let (bridge, place) = (seed_dev(50), seed_aud(1));
    let mut roster = TestRosterBuilder::new(network(), 250)
        .member(1, Role::Founder, true)
        .member(2, Role::Member, true)
        .device(1, 1, true)
        .device(2, 2, true)
        .audience(place, AudienceKind::Channel, &[1, 2]);
    roster.audiences[0].bridged = Some(true);
    roster.devices.push(DeviceRecord {
        device_id: bridge,
        kind: DeviceKind::BridgeDevice {
            enc_key: seed_enc_pub(50),
        },
        active: true,
    });
    let signed = roster.sign();
    let trust = |local| {
        let mut trust = Trust::new(network(), seed_dev(250), local);
        trust::step_mut(&mut trust, trust::Event::Roster(signed.clone())).unwrap();
        trust
    };
    let live = |local| Live::new(local, Relayed::Never, Duration::ZERO, Way::Open, false, 1);
    let join = || Event::Join {
        place: place.into(),
        now_ms: 1,
        now_us: 0,
    };

    let mine = trust(bridge);
    assert!(mine.rights(bridge, place).writes);
    let mut own = live(bridge);
    let told = own.step(&mine, Duration::ZERO, join());
    assert!(told.contains(&Effect::Tell(Notice::NoAccess)));
    assert!(own.mine().is_none());

    let mine = trust(seed_dev(1));
    let mut member = live(seed_dev(1));
    member.step(&mine, Duration::ZERO, join());
    assert!(member.mine().is_some());
    let mut known = RosterState::new(network(), seed_dev(250));
    roster::step_mut(&mut known, RosterEvent::IncomingRoster(signed.clone()));
    let mut keeper = Keeper::new(seed_dev(1), network(), [1; 16]);
    keeper.configure(&known, |_| true);
    for (device, there) in [(seed_dev(2), true), (bridge, false)] {
        let link = keeper.incoming(device).unwrap();
        keeper.ended(link, 0, 0, Failure::Transport);
        member.step(&mine, Duration::ZERO, Event::LinkUp(link, 1));
        let here = Here {
            number: 7,
            audience: Some(place),
            mic: true,
            offer: None,
            watching: None,
            muted: false,
            film: None,
            forward: None,
            voices: None,
            speaking: None,
            ready: None,
            via: None,
            over: None,
        };
        let told = Told {
            here: Some(here),
            number: 1,
        };
        member.step(&mine, Duration::ZERO, Event::Heard(link, told));
        assert_eq!(
            member.people(&mine, place.into()).contains_key(&device),
            there
        );
        assert_eq!(member.accepts(&mine, link, 7), there);
        assert_eq!(member.wanted(&mine).tell[&link].is_some(), there);
    }
}

/// A later version adds fields, questions, kinds of places and speeds.
#[test]
fn later_versions_are_understood() {
    // {0: {0: {0: 7, 1: null, 2: false, 6: true, 9: 1}, 5: 1}}
    let state = [
        0xa1, 0x00, 0xa2, 0x00, 0xa5, 0x00, 0x07, 0x01, 0xf6, 0x02, 0xf4, 0x06, 0xf5, 0x09, 0x01,
        0x05, 0x01,
    ];
    // It came before the words had numbers.
    let Message::State(Told {
        here: Some(here),
        number: 0,
    }) = Message::decode(&state).unwrap()
    else {
        panic!("not a state");
    };
    assert_eq!((here.number, here.audience, here.muted), (7, None, true));
    // {1: {0: 7, 1: 9}} and {8: 1}
    let ask = Message::decode(&[0xa1, 0x01, 0xa2, 0x00, 0x07, 0x01, 0x09]).unwrap();
    let what = What::Unknown(9);
    assert_eq!(ask, Message::Ask(Ask { number: 7, what }));
    assert_eq!(
        Message::decode(&[0xa1, 0x08, 0x01]).unwrap(),
        Message::Unknown
    );
    // Its step cannot be followed, and nobody may press over it: here the
    // press would win, and there it would not.
    let members = Members([[true; CHATS]; N - 1]);
    let mut d = Device::new(2, members, Relayed::Never, Way::Hold, true, 1, (0, 0));
    let link = d.mint.incoming(dev(3)).unwrap();
    let mut step = |event| d.live.step(&members, Duration::ZERO, event);
    step(Event::LinkUp(link, 1));
    let place = place(CHATS);
    step(Event::Join {
        place,
        now_ms: 1,
        now_us: 0,
    });
    let theirs = Step {
        count: 1,
        by: dev(3),
        join: 7,
        playing: false,
        position_ms: 5,
        at_us: 0,
        speed_milli: Some(9000),
    };
    let film = Showing::new(place.audience, place.film.unwrap(), theirs, None);
    let film = Some(Box::new(film));
    let here = Here {
        film,
        audience: None,
        ..here
    };
    let here = Some(here);
    step(Event::Heard(link, Told { here, number: 1 }));
    step(Event::Press(Press {
        playing: true,
        position_ms: 9,
        at_us: 0,
        speed_milli: 1000,
    }));
    assert_eq!(d.live.film_waits(&members), Some(Waits::Newer));
    assert_eq!(d.step().unwrap().count, 0);
}

/// The kinds of sound are told apart, and neither is read from half a packet.
#[hegel::test(test_cases = 64)]
fn sound_of_an_app_is_never_taken_for_a_voice(tc: TestCase) {
    let any = || tc.draw(gs::integers::<u64>());
    let opus = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(320));
    let app = AppSound {
        number: any(),
        stream: any(),
        sound: any(),
        sequence: tc.draw(gs::integers::<u32>()),
        opus: &opus,
    };
    let raw = app.encode();
    assert_eq!(AppSound::decode(&raw), Some(app));
    assert_eq!(Voice::decode(&raw), None);
    let voice = Voice {
        number: app.number,
        sequence: app.sequence,
        opus: &opus,
    };
    assert_eq!(AppSound::decode(&voice.encode()), None);
    let head = raw.len() - opus.len();
    for size in 0..head {
        assert_eq!(AppSound::decode(&raw[..size]), None);
    }
}
