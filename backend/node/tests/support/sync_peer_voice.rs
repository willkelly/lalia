//! Voice beside everything else that the histories do: people join, speak
//! and leave while Links, rights and nodes come and go. What must be true
//! follows from the clicks, the Links and the rosters alone.
use super::screen::{self, Screens};
use super::voice_recorder::Recorder;
use super::voice_screen::{Desktop, Open};
use super::voice_worker::{self, Heard, Played, Worker};
use super::*;
use lalia_core::window::VoiceChoices;
use lalia_node::voice::{
    Command, FilmId, Hold, Mic, Notice, Press, Sign, Sound, Source, Unheard, View, Way,
};
use lalia_proto::ids::BlobHash;
use lalia_voice::wire::{Microphone, Route};
use std::task::Poll;
use tokio::sync::{oneshot, watch};

/// The voice of a chat, or the room of one of its films.
pub(super) type Spot = (Room, Option<u32>);
const FILMS: [Option<u32>; 3] = [None, Some(1), Some(2)];

fn place((room, film): Spot) -> lalia_node::voice::Place {
    let film = film.map(|part| FilmId {
        message: MessageRef {
            device: id(1),
            event_id: EventId::from_bytes([1; 16]),
        },
        part: 1,
        // One of them lies in a shared folder.
        file: (part > 1).then(|| BlobHash::from_bytes([1; 32])),
    });
    let audience = room.a();
    lalia_node::voice::Place { audience, film }
}

/// The clock of this computer, at the only moment there is.
pub(super) fn micros(seed: u8) -> i64 {
    i64::from(seed).pow(3) * 1_000_000_007
}

/// What somebody pressed. At a time of its own, so that a step that keeps the
/// clock of another computer shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    /// The highest counts.
    order: (u64, DeviceId, u64),
    playing: bool,
    position_ms: u64,
    at_us: i64,
    speed_milli: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Act {
    Join(Spot),
    Leave,
    Way(Way),
    Mute(bool),
    Talk(bool),
    /// Pressed and released before anybody could answer.
    Tap,
    /// Pressed while the join before this one was still on the screen.
    LatePress,
    /// Of this member.
    Volume(u8, u8),
    Place(u8, Option<i8>),
    ResetPlaces,
    Speak,
    /// The microphone runs, and nobody says a word.
    Quiet,
    MicFails(Unheard),
    LoseSpeaker {
        chosen: bool,
        input: bool,
    },
    Crash,
    /// For everybody at the film: whether it plays, from where, how fast.
    Press(bool, u64, u32),
    Sign(Option<Sign>),
    FilmDeleted,
    /// Then what is still said, or a press of the key, must not get out.
    Sleep,
    Screen(screen::Act),
    /// The computer sleeps after these clicks. Whether all of them are heard
    /// before it, and whether the node is told that it woke.
    SleepOn([Click; 3], bool, bool),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Click {
    Join(Spot),
    Leave,
    Talk,
    Unmute,
    Hush,
    Share,
    StopShare,
    /// Any stream that is offered.
    Watch,
    StopWatching,
}

/// What the histories must have shown together.
pub(super) const CELLS: [&str; 49] = [
    "joined",
    "refused",
    "lost access",
    "moved",
    "heard",
    "spoke alone",
    "heard by speaking",
    "heard by the key",
    "heard by an open microphone",
    "on in silence",
    "moved while muted",
    "way kept after a start",
    "muted after a start",
    "microphone failed",
    "microphone cured by another device",
    "other volume",
    "own place",
    "back to a free place",
    "speaker lost",
    "crashed",
    "connection lost",
    "slept",
    "key released before any sound",
    "click for an earlier join",
    "step taken, it stands",
    "step taken, it plays",
    "sign seen",
    "film deleted",
    "film no longer shared",
    "slept while a join waited",
    "slept while a move waited",
    "desktop asked",
    "picker cancelled",
    "share failed",
    "shared window closed",
    "share stopped",
    "watch ended",
    "picture stood still",
    "picture not decodable",
    "watched",
    "slept while a share waited",
    "slept while a watch waited",
    "sound chosen",
    "no sound chosen",
    "another app chosen",
    "app ended",
    "recording broke",
    "app heard",
    "app heard with another volume",
];

/// A long history rarely has a bridge that tries to join a call. The short
/// ones with a bridge all do.
pub(super) const BRIDGE_REFUSED: &str = "voice: a bridge refused";

pub(super) fn cell(name: &str) -> String {
    format!("voice {name}")
}

pub(super) fn saw(seen: &Seen, name: &str) {
    assert!(CELLS.contains(&name), "{name}");
    seen.count(cell(name));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Off,
    /// Pressed, and the open device gave no sound yet.
    Starting,
    On,
}

/// Where one device is, by its clicks.
#[derive(Clone, Debug)]
pub(super) struct Place {
    number: u64,
    pub(super) room: Room,
    mic: Shown,
    pressed: bool,
    press: u64,
    muted: bool,
    failed: Option<Unheard>,
    pub(super) screens: Screens,
    /// Exactly in the room of a film.
    film: Option<u32>,
    step: Option<Step>,
    sign: Option<Sign>,
}

impl Place {
    fn key(&mut self, down: bool) -> Command {
        if down && !self.pressed {
            self.press += 1;
        }
        key(self.number, self.press, down)
    }

    pub(super) fn spot(&self) -> Spot {
        (self.room, self.film)
    }

    fn order(&self) -> Option<(u64, DeviceId, u64)> {
        Some(self.step?.order)
    }

    fn unmute(&mut self) {
        self.muted = false;
        self.failed = None;
    }

    /// A key opens the microphone in spite of a mute.
    fn muted_with(&self, way: Way) -> bool {
        self.failed.is_some() || self.muted && way != Way::Hold
    }

    /// Whether the microphone may be open follows from the clicks alone.
    /// It is a new one after `again`.
    fn open(&mut self, way: Way, again: bool) {
        let wanted = match way {
            Way::Hold => self.pressed,
            Way::Speak | Way::Open => !self.muted,
        };
        if !wanted || self.failed.is_some() {
            self.mic = Shown::Off;
        } else if again || self.mic == Shown::Off {
            self.mic = Shown::Starting;
        }
    }
}

fn key(join: u64, press: u64, down: bool) -> Command {
    let hold = Hold {
        join,
        binding: 1,
        source: Source::Key,
        press,
    };
    if down {
        Command::Talk(hold, 0)
    } else {
        Command::Hush(hold)
    }
}

/// Steps that came to a device, or did not: whoever told them was gone at
/// once. Until all of it was heard, only the screen says so.
pub(super) struct Contact {
    may: May,
    /// First the device that was told, then those who were linked to it.
    reached: Vec<Reached>,
}

enum May {
    /// Any of these.
    Steps(Vec<Step>),
    /// This device came into the room and slept at once. A join that is none
    /// of these, with a step that nobody had touched.
    Slept(DeviceId, BTreeSet<u64>),
}

/// One end of a Link.
struct Wire {
    cut: CancellationToken,
    /// The node let go of the line, so it handled all that came through it.
    over: CancellationToken,
}

struct Reached {
    peer: usize,
    /// Its place then. In the next one nothing of this counts.
    join: u64,
    /// The way that it came. None once all of that was heard.
    link: Option<Wire>,
}

impl Contact {
    fn at(&self, peer: usize, place: &Place) -> bool {
        let mut reached = self.reached.iter();
        reached.any(|r| (r.peer, r.join) == (peer, place.number))
    }

    fn told(&self, step: Step) -> bool {
        match &self.may {
            May::Steps(steps) => steps.contains(&step),
            May::Slept(by, known) => {
                let join = step.order.2;
                step == untouched((0, *by, join)) && !known.contains(&join)
            }
        }
    }

    fn settled(&self) -> bool {
        self.reached[0].link.is_none()
    }

    /// Every screen was compared since, and nothing is left on a lost Link.
    fn ended(&self) -> bool {
        let lost = |link: &Wire| link.cut.is_cancelled();
        self.settled()
            && !self
                .reached
                .iter()
                .filter_map(|r| r.link.as_ref())
                .any(lost)
    }
}

/// Even at shutdown the last click is heard. Only a saved choice comes
/// back (HEGEL_SEED=682398836752, LALIA_BATCH=3).
#[test]
fn heard_clicks_on_a_broken_disk() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let saved = BTreeMap::from([(2, 60)]);
            h.act_voice(0, Act::Volume(2, 60), &mut Seen::default())
                .await;
            h.restart(0, &mut Trace::default()).await;
            let p = &h.peers[0];
            assert_eq!(p.voice.volumes, saved);
            h.files_rest_at(&[p]).await;
            let view = p.voice.view.clone();
            let voice = p.node.voice();
            p.fail(0, disk::BROKEN);
            let failures = p.failures();
            // Neither a receipt nor a stale click may use up a refusal.
            let before = view.borrow().volumes.clone();
            voice.send(Command::Sign(0, None));
            worker::waits("a stale click", voice.clicks_heard())
                .await
                .unwrap();
            assert_eq!(view.borrow().volumes, before);
            assert_eq!(p.failures(), failures);
            h.act_voice(0, Act::Volume(2, 160), &mut Seen::default())
                .await;
            h.restart(0, &mut Trace::default()).await;
            assert_eq!(view.borrow().volumes[&seed_member(2)], 160);
            assert!(h.retired.last().unwrap().disk.failures() > failures);
            assert_eq!(h.peers[0].voice.volumes, saved);
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

#[test]
fn a_stale_click_still_notices_sleep() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut seen = Seen::default();
            for act in [Act::Join((Channel, None)), Act::Mute(true)] {
                h.act_voice(0, act, &mut seen).await;
                h.voices(&mut seen, true).await;
            }
            assert!(h.peers[0].voice.view.borrow().mine.is_some());
            h.sleep_on(0, [Click::StopWatching; 3], true, false, &mut seen)
                .await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// The app of one node.
pub(super) struct App {
    pub(super) view: watch::Receiver<Arc<View>>,
    pub(super) desktop: Arc<Desktop>,
    pub(super) open: watch::Receiver<Open>,
    pub(super) mine: Option<Place>,
    /// Every join so far, the newest last.
    joins: Vec<u64>,
    /// Also those of earlier programs.
    known: BTreeSet<u64>,
    pub(super) worker: Option<Worker>,
    /// Of the app that I chose last.
    pub(super) recorder: Option<Recorder>,
    /// Its end, for whoever waits.
    records: Option<watch::Receiver<bool>>,
    pub(super) app_volumes: BTreeMap<u8, u8>,
    played: Vec<Played>,
    pub(super) notices: u64,
    /// The last one is any of these.
    notice: Vec<Notice>,
    /// Why the share failed, if the last one says that.
    pub(super) reason: Option<String>,
    /// The end of a watch came just before the end of voice, or with it.
    one_more: bool,
    pub(super) volumes: BTreeMap<u8, u8>,
    /// One answer covers all earlier clicks in the same queue.
    pending: Option<oneshot::Receiver<()>>,
    /// A repeated app choice can overlap everything up to a break.
    pub(super) same_app: Option<oneshot::Receiver<()>>,
    /// Model choices, indexed by the view that first showed them.
    choices: BTreeMap<u64, VoiceChoices>,
    pub(super) places: BTreeMap<u8, i8>,
    pub(super) way: Way,
    /// How the next join starts.
    pub(super) muted: bool,
    /// In this program.
    freed: BTreeSet<u8>,
}

impl App {
    pub(super) fn new(node: &Node, desktop: Arc<Desktop>) -> Self {
        let view = node.voice().view();
        let member = |m| (1..=3).find(|&p| seed_member(p) == m).unwrap();
        let volumes = view.borrow().volumes.clone();
        let volumes = volumes.into_iter().map(|(m, v)| (member(m), v)).collect();
        let places = view.borrow().own_places.clone();
        let places = places.into_iter().map(|(m, p)| (member(m), p)).collect();
        let (way, muted) = (view.borrow().way, view.borrow().muted);
        let mut app = Self {
            way,
            muted,
            view,
            open: desktop.open.subscribe(),
            desktop,
            mine: None,
            joins: Vec::new(),
            known: BTreeSet::new(),
            worker: None,
            recorder: None,
            records: None,
            app_volumes: BTreeMap::new(),
            played: Vec::new(),
            notices: 0,
            notice: Vec::new(),
            reason: None,
            one_more: false,
            volumes,
            pending: None,
            same_app: None,
            choices: BTreeMap::new(),
            places,
            freed: BTreeSet::new(),
        };
        app.choices.insert(0, app.chosen());
        app
    }

    fn chosen(&self) -> VoiceChoices {
        VoiceChoices {
            volumes: self
                .volumes
                .iter()
                .map(|(&m, &v)| (seed_member(m), v))
                .collect(),
            places: self
                .places
                .iter()
                .map(|(&m, &p)| (seed_member(m), p))
                .collect(),
            way: self.way,
            muted: self.muted,
        }
    }

    pub(super) fn check_restart(&self, before: &Peer) {
        let (changed, refused) = before.node.voice().choice_views();
        let app = &before.voice;
        let last = app.chosen();
        let view = app.view.borrow();
        assert_eq!(view.volumes, last.volumes, "shutdown dropped a click");
        assert_eq!(view.own_places, last.places);
        assert_eq!((view.way, view.muted), (last.way, last.muted));
        let expected = if let Some(saved) = refused {
            assert!(saved < changed && before.failures() > 0);
            let prior = app.choices.range(..=saved).next_back().unwrap().1;
            eprintln!("peer-voice: refused {changed} {last:?}; kept {saved} {prior:?}");
            prior.clone()
        } else {
            last
        };
        assert_eq!(self.chosen(), expected);
    }

    /// The number of a join is the time, or one more than the last one. A
    /// start forgets the last one, so on a clock that stands it comes again.
    pub(super) fn starts_after(&mut self, before: &Self, now_ms: i64) {
        let now_ms = u64::try_from(now_ms).unwrap_or(0);
        self.known = before
            .known
            .iter()
            .copied()
            .filter(|&n| n < now_ms)
            .collect();
    }

    pub(super) fn told(&mut self, any: Vec<Notice>) {
        self.notices += 1;
        self.notice = any;
        self.reason = None;
    }

    /// Without a click of mine.
    pub(super) fn thrown_out(&mut self, any: Vec<Notice>) {
        let mine = self.mine.take().expect("in a place");
        self.one_more = mine.screens.watches();
        self.told(any);
    }

    /// What comes next is compared only once every click so far was heard.
    fn hears_clicks(&mut self, node: &Node) {
        self.pending = Some(node.voice().clicks_heard());
    }

    async fn heard_clicks(&mut self) {
        if let Some(answer) = self.pending.take() {
            worker::waits("every click to be heard", answer)
                .await
                .unwrap();
        }
    }
}

/// Some people join one place, and one of them talks through all of it.
pub(super) fn call(tc: &hegel::TestCase) -> Vec<(usize, Act)> {
    let up_to = |max| tc.draw(gs::integers::<usize>().max_value(max));
    let coin = || tc.draw(gs::booleans());
    let room = SHARED[up_to(3)];
    if up_to(3) == 0 {
        return screen::watched(room, &up_to);
    }
    let film = || FILMS[up_to(3).saturating_sub(1)];
    let spot = || (SHARED[up_to(3)], film());
    let room = (room, film());
    // Only the first device has a Link to both others.
    let a = [0, 0, 1, 2][up_to(3)];
    let click = || match up_to(13) {
        0 | 1 => Click::Join(room),
        2 | 3 => Click::Join(spot()),
        4 | 5 => Click::Talk,
        6 => Click::Leave,
        7 => Click::Hush,
        8 | 9 => Click::Share,
        10 => Click::Watch,
        11 => [Click::StopShare, Click::StopWatching][up_to(1)],
        12 => Click::Unmute,
        _ => Click::Hush,
    };
    // The two other devices, each with everybody that it can hear.
    let both = [1, 2].map(|d| (a + d) % 3);
    let both = [(both[0], 1), (both[0], 2), (both[1], 1), (both[1], 2)];
    let mut acts = Vec::new();
    for i in 0..3 {
        if i == a || up_to(3) > 0 {
            acts.push((i, Act::Join(room)));
        }
    }
    let way = || [Way::Speak, Way::Hold, Way::Open][up_to(2)];
    acts.push((a, Act::Way(way())));
    acts.push((a, Act::Mute(false)));
    acts.push((a, Act::Talk(true)));
    for _ in 0..4 + up_to(6) {
        let here = up_to(2);
        let act = match up_to(37) {
            0 => Act::Join(spot()),
            1 => Act::Leave,
            2 | 3 => Act::Talk(true),
            4 => {
                // Released before any sound came.
                if coin() {
                    acts.push((here, Act::Way(Way::Hold)));
                    acts.push((here, Act::Talk(true)));
                }
                Act::Talk(false)
            }
            5 => Act::Tap,
            8 => Act::Volume([1, 2][up_to(1)], [0, 100, 160][up_to(2)]),
            9 => {
                // Whoever hears the next word hears it louder or not at all.
                let percent = [0, 160][up_to(1)];
                acts.extend(both.map(|(i, who)| (i, Act::Volume(who, percent))));
                Act::Speak
            }
            loss @ (10 | 21) => Act::LoseSpeaker {
                chosen: coin(),
                input: loss == 10,
            },
            22 | 23 => Act::Way(way()),
            6 | 7 | 24 | 25 => Act::Mute(coin()),
            26 => Act::Quiet,
            27 => {
                let why = [Unheard::NoMicrophone, Unheard::Refused, Unheard::Failed];
                acts.push((here, Act::MicFails(why[up_to(2)])));
                match up_to(2) {
                    0 => Act::LoseSpeaker {
                        chosen: true,
                        input: true,
                    },
                    1 => Act::Mute(false),
                    _ => Act::Join(spot()),
                }
            }
            11 => Act::Crash,
            12 => Act::Sleep,
            13 | 14 => Act::LatePress,
            15 | 16 => Act::SleepOn([click(), click(), click()], coin(), coin()),
            17 | 18 => {
                let degrees = tc.draw(gs::integers::<i8>());
                Act::Place([1, 2][up_to(1)], Some(degrees))
            }
            19 => {
                // There is always something to go back from.
                acts.extend(both.map(|(i, who)| (i, Act::Place(who, Some(-50)))));
                acts.extend(both.map(|(i, who)| (i, Act::Place(who, None))));
                Act::Speak
            }
            20 => Act::ResetPlaces,
            31..=34 => {
                let speed = [250, 1000, 1500, 4000][up_to(3)];
                Act::Press(up_to(3) > 0, up_to(7_200_000) as u64, speed)
            }
            35 | 36 => {
                let signs = [Sign::Loads(40), Sign::Paused, Sign::CannotPlay];
                Act::Sign(signs.get(up_to(3)).copied())
            }
            37 => Act::FilmDeleted,
            _ => Act::Speak,
        };
        acts.push((here, act));
        acts.push((a, Act::Speak));
    }
    if !coin() {
        return acts;
    }
    let mut own = screen::draw(a, &up_to).into_iter();
    let step = |(i, act)| (i, Act::Screen(act));
    // Joins first, then both kinds mixed.
    let joins = acts
        .iter()
        .take_while(|(_, act)| matches!(act, Act::Join(_)));
    let mut all: Vec<_> = joins.copied().collect();
    for act in acts.split_off(all.len()) {
        all.extend(own.by_ref().take(up_to(3)).map(step));
        all.push(act);
    }
    all.extend(own.map(step));
    if coin() {
        // A click on Watch waits while the computer sleeps.
        let other = [Click::Talk, Click::Hush, Click::Share][up_to(2)];
        let asleep = Act::SleepOn([Click::Watch, other, click()], coin(), coin());
        let at = all.len() - up_to(all.len().min(8));
        all.insert(at, ((a + 1 + up_to(1)) % 3, asleep));
    }
    all
}

/// The same for a history whose third device is a bridge. It only tries to
/// join, and the first device does the rest.
pub(super) fn beside_a_bridge((i, act): (usize, Act)) -> (usize, Act) {
    match (i, act) {
        (2, Act::Join((_, film))) => (2, Act::Join((Room::Bridged, film))),
        (2, act) => (0, act),
        other => other,
    }
}

pub(super) fn draw(steps: &mut Vec<Change>, tc: &hegel::TestCase) {
    let up_to = |max| tc.draw(gs::integers::<usize>().max_value(max));
    for _ in 0..up_to(3) {
        // Calls change no record, so they fit between any two steps but the
        // first, which must stay the first, and a Link with its check.
        let mut at = 1 + up_to(steps.len() - 1);
        for (i, act) in call(tc) {
            if let Some(Change::AwaitKey(..)) = steps.get(at) {
                at += 1;
            }
            steps.insert(at, Change::Voice(i, act));
            at += 1;
            if up_to(3) == 0 {
                at += up_to((steps.len() - at).min(3));
            }
        }
    }
    // What I chose in one chat holds in another one after a restart.
    let mut found = Vec::new();
    for (at, step) in steps.iter().enumerate().skip(1) {
        if let Change::Restart(i) = step {
            found.push((at, *i));
        }
    }
    if let Some(last) = found.len().checked_sub(1) {
        let (at, i) = found[up_to(last)];
        let way = [Way::Hold, Way::Open, Way::Open][up_to(2)];
        let (first, next) = (SHARED[up_to(3)], SHARED[up_to(3)]);
        let after = at + 1;
        let after = after + usize::from(matches!(steps.get(after), Some(Change::AwaitKey(..))));
        let acts = [
            Act::Join((next, None)),
            Act::Speak,
            Act::Mute(false),
            Act::Speak,
        ];
        steps.splice(after..after, acts.map(|act| Change::Voice(i, act)));
        let acts = [
            Act::Join((first, None)),
            Act::Way(way),
            Act::Mute(true),
            Act::Leave,
        ];
        steps.splice(at..at, acts.map(|act| Change::Voice(i, act)));
    }
}

fn shown_step(view: &View, seed: u8) -> Option<Step> {
    let step = view.mine.as_ref()?.film?.step;
    Some(Step {
        order: (step.count, step.by, step.join),
        playing: step.playing,
        position_ms: step.position_ms,
        at_us: if step.playing {
            step.at_us - micros(seed)
        } else {
            step.at_us
        },
        speed_milli: step.speed_milli.unwrap(),
    })
}

/// The step of somebody who comes into the room of a film.
fn untouched(order: (u64, DeviceId, u64)) -> Step {
    Step {
        order,
        playing: false,
        position_ms: 0,
        at_us: 0,
        speed_milli: 1000,
    }
}

/// Somebody tells a step that this node cannot place yet.
fn waits(view: &View) -> bool {
    let film = view.mine.as_ref().and_then(|m| m.film);
    film.is_some_and(|film| film.waits.is_some())
}

impl History {
    /// The Link of these two.
    fn link(&self, i: usize, j: usize) -> Option<&CancellationToken> {
        let cut = match (i.min(j), i.max(j)) {
            (0, 1) => &self.connected,
            (0, 2) => &self.secondary,
            _ => return None,
        };
        cut.as_ref().filter(|cut| !cut.is_cancelled())
    }

    fn wire(&self, i: usize, j: usize) -> bool {
        self.link(i, j).is_some()
    }

    fn may(&self, i: usize, d: u8, r: Room) -> bool {
        let model = &self.peers[i].model;
        // A bridge writes, but it is nobody who could talk.
        model.writes(r, d) && model.head.kind(d).member().is_some()
    }

    /// Linked, `to` follows what `from` does in this room.
    fn hears(&self, to: usize, from: usize, r: Room) -> bool {
        let [me, them] = [to, from].map(|i| self.peers[i].seed);
        self.may(from, me, r) && self.may(to, me, r) && self.may(to, them, r)
    }

    /// Where `j` is, as far as it tells `i`.
    fn told(&self, i: usize, j: usize) -> Option<&Place> {
        let place = self.peers[j].voice.mine.as_ref()?;
        (self.wire(i, j) && self.may(j, self.peers[i].seed, place.room)).then_some(place)
    }

    /// Those whom `i` sees in a place.
    pub(super) fn in_room(&self, i: usize, spot: Spot) -> Vec<(usize, &Place)> {
        let r = spot.0;
        if !self.may(i, self.peers[i].seed, r) {
            return Vec::new();
        }
        (0..self.peers.len())
            .filter_map(|j| Some((j, self.told(i, j)?)))
            .filter(|&(j, place)| place.spot() == spot && self.may(i, self.peers[j].seed, r))
            .collect()
    }

    /// The joins that other devices of the same person told.
    fn own(&self, i: usize) -> Vec<(u64, DeviceId)> {
        let owner = |j: usize| self.peers[i].model.head.kind(self.peers[j].seed).member();
        let own = (0..self.peers.len()).filter(|&j| owner(j).is_some() && owner(j) == owner(i));
        own.filter_map(|j| Some((self.told(i, j)?.number, id(self.peers[j].seed))))
            .collect()
    }

    pub(super) async fn act_voice(&mut self, i: usize, act: Act, seen: &mut Seen) {
        if i >= self.peers.len() {
            first::note(format_args!("skipped: no peer {i}"));
            return;
        }
        let node = self.peers[i].node.clone();
        let send = |command| node.voice().send(command);
        if let Act::Join(r) = act {
            // A person cannot join a DM that is still unknown here.
            if !self.learned(&self.peers[i], r.0) {
                first::note(format_args!("skipped: unknown chat"));
                return;
            }
            send(Command::Join(place(r)));
            if !self.may(i, self.peers[i].seed, r.0) {
                saw(seen, "refused");
                if self.peers[i].seed == profile::BRIDGE {
                    seen.count(BRIDGE_REFUSED);
                }
                self.peers[i].voice.told(vec![Notice::NoAccess]);
            } else if (self.peers[i].voice.mine.as_ref()).is_none_or(|m| m.spot() != r) {
                saw(seen, "joined");
                let before = self.peers[i].voice.mine.as_ref();
                if before.is_some_and(|m| m.muted || m.failed.is_some()) {
                    saw(seen, "moved while muted");
                }
                let voice = &self.peers[i].voice;
                if voice.joins.is_empty() && voice.way != Way::Speak {
                    saw(seen, "way kept after a start");
                }
                if voice.joins.is_empty() && voice.muted && voice.way != Way::Hold {
                    saw(seen, "muted after a start");
                }
                self.joined(i, r).await;
            }
            return;
        }
        if let Act::Speak = act {
            return self.speak(i, seen).await;
        }
        if let Act::SleepOn(clicks, before, told) = act {
            return self.sleep_on(i, clicks, before, told, seen).await;
        }
        if let Act::Screen(act) = act {
            return self.act_screen(i, act, seen).await;
        }
        if let Act::Press(..) = act {
            // What it is on top of must be the same here and there.
            self.voices(seen, true).await;
        }
        let Peer {
            voice, route, seed, ..
        } = &mut self.peers[i];
        let mut idle = Place {
            number: 0,
            room: Channel,
            mic: Shown::Off,
            pressed: false,
            press: 0,
            muted: false,
            failed: None,
            screens: Screens::default(),
            film: None,
            step: None,
            sign: None,
        };
        let inside = voice.mine.is_some();
        let number = voice.mine.as_ref().map_or(0, |m| m.number);
        let mine = voice.mine.as_mut().unwrap_or(&mut idle);
        let mut again = false;
        match act {
            Act::Join(_) | Act::Speak | Act::SleepOn(..) | Act::Screen(_) => unreachable!(),
            Act::Leave => {
                send(Command::Leave);
                voice.mine = None;
            }
            Act::Talk(on) => {
                send(mine.key(on));
                if !on && voice.way == Way::Hold && mine.mic == Shown::Starting {
                    saw(seen, "key released before any sound");
                }
                if on && inside && voice.way == Way::Hold && !mine.pressed {
                    mine.failed = None;
                }
                mine.pressed = on && voice.way == Way::Hold;
            }
            Act::Way(way) => {
                send(Command::Way(way));
                again = voice.way != way;
                mine.pressed &= !again;
                voice.way = way;
            }
            Act::Mute(on) => {
                send(Command::Mute(number, on));
                if inside {
                    voice.muted = on;
                }
                if on {
                    mine.muted = true;
                    mine.pressed = false;
                } else {
                    mine.unmute();
                }
            }
            Act::Tap => {
                send(mine.key(true));
                send(mine.key(false));
                if voice.way == Way::Hold {
                    if inside && !mine.pressed {
                        mine.failed = None;
                    }
                    mine.pressed = false;
                }
            }
            Act::LatePress => {
                let old = voice.joins.iter().rev().find(|&&n| n != number);
                if let Some(&old) = old {
                    send(key(old, 1, true));
                    send(Command::Mute(old, false));
                    send(Command::Sign(old, Some(Sign::CannotPlay)));
                    send(Command::FilmDeleted(old));
                    let press = Press {
                        playing: true,
                        position_ms: 1,
                        at_us: 1,
                        speed_milli: 1000,
                    };
                    send(Command::Press(old, press));
                    if inside && mine.mic == Shown::Off {
                        saw(seen, "click for an earlier join");
                    }
                }
            }
            Act::Volume(member, percent) => {
                send(Command::Volume(seed_member(member), percent));
                voice.volumes.insert(member, percent);
                voice.volumes.retain(|_, v| *v != 100);
            }
            Act::Place(member, place) => {
                send(Command::Place(seed_member(member), place));
                match place {
                    Some(p) => {
                        voice.places.insert(member, p.clamp(-90, 90));
                        voice.freed.remove(&member);
                    }
                    None => voice
                        .freed
                        .extend(voice.places.remove_entry(&member).map(|(m, _)| m)),
                }
            }
            Act::ResetPlaces => {
                send(Command::ResetPlaces);
                let places = std::mem::take(&mut voice.places);
                voice.freed.extend(places.into_keys());
            }
            Act::Quiet | Act::MicFails(_) if mine.mic != Shown::Off => {
                let state = if let Act::MicFails(why) = act {
                    match why {
                        Unheard::NoMicrophone => Microphone::Missing,
                        Unheard::Refused => Microphone::Refused,
                        Unheard::Failed => Microphone::Failed,
                    }
                } else {
                    Microphone::Runs
                };
                let worker = voice.worker.as_mut().expect("one for each join");
                worker.act(voice_worker::Act::Mic(state)).await;
                if let Act::MicFails(why) = act {
                    mine.failed = Some(why);
                    mine.pressed = false;
                    mine.open(voice.way, false);
                    voice.told(vec![Notice::MicFailed]);
                    saw(seen, "microphone failed");
                } else {
                    if mine.mic == Shown::Starting {
                        saw(seen, "on in silence");
                    }
                    mine.mic = Shown::On;
                }
                return voice.hears_clicks(&node);
            }
            Act::LoseSpeaker { chosen, input } if inside => {
                again = input;
                if input && chosen && mine.failed.take().is_some() {
                    saw(seen, "microphone cured by another device");
                }
                let worker = voice.worker.as_mut().expect("one for each join");
                let before = worker.heard.borrow().mic;
                let loss = voice_worker::Act::LoseSpeaker { chosen, input };
                worker.act(loss).await;
                saw(seen, "speaker lost");
                if !input {
                    assert_eq!(worker.heard.borrow().mic, before);
                    // The clicks decide who must hear the next word.
                    return self.speak(i, seen).await;
                }
            }
            Act::Crash if inside => {
                voice.mine = None;
                voice.worker = None;
                voice.told(vec![Notice::SoundFailed]);
                saw(seen, "crashed");
            }
            Act::Press(playing, position_ms, speed_milli) => {
                self.said += 1;
                let at_us = i64::from(self.said) * 1_000_003;
                let press = Press {
                    playing,
                    position_ms,
                    at_us: micros(*seed) + at_us,
                    speed_milli,
                };
                send(Command::Press(number, press));
                // One that starts the film is at least 2.
                let on = |step: Step| Step {
                    order: (step.order.0.max(playing.into()) + 1, id(*seed), number),
                    playing,
                    position_ms,
                    at_us: if playing { at_us } else { 0 },
                    speed_milli,
                };
                mine.step = mine.step.map(on);
                // What may have come can still be on its way, or be below
                // this press.
                for contact in self.contacts.iter_mut().filter(|c| c.at(i, mine)) {
                    if let May::Steps(steps) = &mut contact.may {
                        for step in steps.clone().into_iter().map(on) {
                            if !steps.contains(&step) {
                                steps.push(step);
                            }
                        }
                    }
                }
            }
            Act::Sign(sign) => {
                send(Command::Sign(number, sign));
                if mine.film.is_some() {
                    mine.sign = sign;
                }
            }
            Act::FilmDeleted => {
                send(Command::FilmDeleted(number));
                if let Some(film) = mine.film {
                    voice.mine = None;
                    let (notice, event) = match film {
                        1 => (Notice::FilmDeleted, "film deleted"),
                        _ => (Notice::FilmUnshared, "film no longer shared"),
                    };
                    voice.told(vec![notice]);
                    saw(seen, event);
                }
            }
            Act::Sleep if inside => {
                route.sleep(false);
                if mine.mic != Shown::Off {
                    let worker = voice.worker.as_mut().expect("one for each join");
                    let late = voice_worker::Act::Speak(u32::MAX - 1, vec![0; 40], micros(*seed));
                    worker.act(late).await;
                } else {
                    send(mine.key(true));
                    send(Command::Mute(number, false));
                }
                voice.mine = None;
                saw(seen, "slept");
                // The next click would show the sleep as well.
                return;
            }
            Act::Quiet | Act::MicFails(_) | Act::LoseSpeaker { .. } | Act::Crash | Act::Sleep => {}
        }
        if let Some(mine) = &mut voice.mine {
            mine.open(voice.way, again);
        }
        voice.hears_clicks(&node);
    }

    /// Clicks that are not heard `before` the sleep race with it. Either way
    /// nobody is in a call then. After the others only the word of the system
    /// is left to end one.
    async fn sleep_on(
        &mut self,
        i: usize,
        clicks: [Click; 3],
        before: bool,
        told: bool,
        seen: &mut Seen,
    ) {
        // A join that is told before the sleep would end that of another
        // device of the same person.
        let alone = self
            .own(i)
            .iter()
            .all(|&(_, d)| d == id(self.peers[i].seed));
        let may = |r| alone && self.may(i, self.peers[i].seed, r);
        let clicks: Vec<_> = clicks
            .into_iter()
            .filter(|c| !matches!(c, Click::Join((r, _)) if !may(*r)))
            .collect();
        // In another place it would say at once that the stream is gone.
        let stays = |c: &Click| !matches!(c, Click::Join(_) | Click::Leave);
        let offered = self.offered(i).filter(|_| clicks.iter().all(stays));
        // Whoever is linked there may hear of the join before the sleep.
        let slept = id(self.peers[i].seed);
        let known = self.peers[i].voice.known.clone();
        for j in 0..self.peers.len() {
            let place = self.peers[j].voice.mine.as_ref();
            let Some(spot) = place.map(Place::spot) else {
                continue;
            };
            let comes = |c: &Click| matches!(c, Click::Join(to) if *to == spot);
            if let Some(cut) = self.link(i, j).cloned()
                && self.hears(j, i, spot.0)
                && clicks.iter().any(comes)
            {
                self.came(May::Slept(slept, known.clone()), j, i.max(j), &cut);
            }
        }
        let Peer {
            voice, route, node, ..
        } = &mut self.peers[i];
        let number = voice.mine.as_ref().map(|m| m.number);
        for click in &clicks {
            node.voice().send(match *click {
                Click::Join(r) => Command::Join(place(r)),
                Click::Leave => Command::Leave,
                Click::Talk => key(number.unwrap_or(0), u64::MAX, true),
                Click::Unmute => Command::Mute(number.unwrap_or(0), false),
                Click::Hush => key(number.unwrap_or(0), u64::MAX, false),
                Click::Share => Command::Share,
                Click::StopShare => Command::StopShare,
                Click::Watch => match offered {
                    Some(stream) => Command::Watch(stream),
                    None => continue,
                },
                Click::StopWatching => Command::StopWatching,
            });
        }
        if before {
            voice.hears_clicks(node);
            voice.heard_clicks().await;
        }
        route.sleep(told);
        if clicks.iter().any(|c| matches!(c, Click::Join(_))) {
            let waited = match number {
                None => "slept while a join waited",
                Some(_) => "slept while a move waited",
            };
            saw(seen, waited);
        }
        if clicks.iter().any(|c| matches!(c, Click::Share)) && number.is_some() {
            saw(seen, "slept while a share waited");
        }
        if clicks.iter().any(|c| matches!(c, Click::Watch)) && offered.is_some() {
            saw(seen, "slept while a watch waited");
        }
        voice.mine = None;
        if told {
            let out = voice.view.wait_for(|v| v.mine.is_none());
            worker::waits("the end of a call at waking", out)
                .await
                .unwrap();
        }
        // A sleep the system did not announce needs a real stimulus.
        // Join numbers start at one. The driver checks for sleep even
        // before discarding a click for an old join.
        if !told {
            node.voice().send(Command::Sign(0, None));
        }
        voice.hears_clicks(node);
        voice.heard_clicks().await;
        let view = voice.view.borrow();
        assert!(view.mine.is_none(), "{clicks:?} counted after a sleep");
        // One that came before the sleep counts.
        let unmuted = |c: &Click| matches!(c, Click::Unmute);
        if number.is_some() && clicks.iter().any(unmuted) {
            voice.muted &= view.muted;
        }
    }

    /// Only the number comes from the node, and it must be the latest.
    async fn joined(&mut self, i: usize, (room, film): Spot) {
        let own = self.own(i);
        let Peer {
            voice, node, seed, ..
        } = &mut self.peers[i];
        let before = voice.mine.as_ref().map_or(0, |m| m.number);
        let new = |v: &Arc<View>| Some(v.mine.as_ref()?.number).filter(|&n| n != before);
        let view = voice.view.wait_for(|v| new(v).is_some()).await.unwrap();
        let number = new(&view).unwrap();
        drop(view);
        assert!(number > before && own.iter().all(|&(n, _)| n < number));
        let lines = node.voice().take_lines(number).expect("a new join");
        assert!(node.voice().take_lines(number).is_none());
        voice.worker = Some(Worker::start(lines, Route::Duplex));
        voice.played.clear();
        voice.joins.push(number);
        voice.known.insert(number);
        // Moving is no way around a mute.
        let before = voice.mine.take();
        let mut mine = Place {
            number,
            room,
            mic: Shown::Off,
            pressed: false,
            press: 0,
            muted: voice.muted || before.as_ref().is_some_and(|m| m.muted),
            failed: before.and_then(|m| m.failed),
            screens: Screens::default(),
            film,
            step: film.map(|_| untouched((0, id(*seed), number))),
            sign: None,
        };
        mine.open(voice.way, true);
        voice.mine = Some(mine);
        let me = id(*seed);
        for contact in &mut self.contacts {
            if let May::Slept(by, known) = &mut contact.may
                && *by == me
            {
                known.insert(number);
            }
        }
    }

    /// Two devices of one person just met, for a moment perhaps. The one that
    /// joined earlier leaves, whatever comes after.
    pub(super) async fn met(&mut self, leaf: usize, cut: &CancellationToken) {
        let owner = |i: usize| self.peers[i].model.head.kind(self.peers[i].seed).member();
        let place = |i: usize| {
            let Peer { voice, seed, .. } = &self.peers[i];
            voice
                .mine
                .as_ref()
                .map(|m| (m.number, id(*seed), m.room, i))
        };
        let (Some(a), Some(b)) = (place(0), place(leaf)) else {
            return;
        };
        let (later, early) = if a > b { (a, b) } else { (b, a) };
        let told = self.may(later.3, self.peers[early.3].seed, later.2);
        if owner(0) != owner(leaf) || !told {
            return;
        }
        let allowed = self.may(early.3, self.peers[early.3].seed, early.2);
        self.told_on(early.3, later.3, cut);
        let voice = &mut self.peers[early.3].voice;
        let left = voice.view.wait_for(|v| v.mine.is_none());
        let what = "one of two devices of a person to leave voice";
        worker::waits(what, left).await.unwrap();
        // The newer roster and the other's join arrive in any order.
        let lost = (!allowed).then_some(Notice::NoAccess);
        let moved = Notice::MovedTo(later.1);
        voice.thrown_out(lost.into_iter().chain([moved]).collect());
        self.moved += 1;
    }

    /// `early` leaves, because the same person joined with `later`.
    fn told_on(&mut self, early: usize, later: usize, cut: &CancellationToken) {
        let leaf = early.max(later);
        self.spread(Some((leaf, cut)));
        let place = |i: usize| self.peers[i].voice.mine.as_ref();
        let (Some(from), Some(to)) = (place(early), place(later)) else {
            return;
        };
        if from.spot() == to.spot() && from.order() > to.order() {
            let steps = from.step.into_iter().collect();
            self.came(May::Steps(steps), later, leaf, cut);
        }
    }

    /// Nobody can say yet whether it came to this end of the Link.
    fn came(&mut self, may: May, to: usize, leaf: usize, cut: &CancellationToken) {
        let place = self.peers[to].voice.mine.as_ref().unwrap();
        let reached = vec![Reached {
            peer: to,
            join: place.number,
            link: Some(self.end_of(to, leaf, cut)),
        }];
        self.contacts.push(Contact { may, reached });
        self.spread(Some((leaf, cut)));
    }

    /// Of the Link between `leaf` and the hub, the end at `i`.
    fn end_of(&self, i: usize, leaf: usize, cut: &CancellationToken) -> Wire {
        let traffic = if leaf == 1 {
            &self.traffic
        } else {
            &self.secondary_traffic
        };
        let me = id(self.peers[i].seed);
        let over = traffic.lock().unwrap().over[&me].clone();
        let cut = cut.clone();
        Wire { cut, over }
    }

    /// What may have come to one device goes on to all who are linked there,
    /// also through the `newest` Link, which may be cut already.
    fn spread(&mut self, newest: Option<(usize, &CancellationToken)>) {
        let links = (1..self.peers.len()).filter_map(|leaf| Some((leaf, self.link(0, leaf)?)));
        let links: Vec<_> = links
            .chain(newest)
            .map(|(l, cut)| (l, cut.clone()))
            .collect();
        let mut contacts = std::mem::take(&mut self.contacts);
        let ways = links
            .iter()
            .flat_map(|(l, cut)| [(0, *l, *l, cut), (*l, 0, *l, cut)]);
        // To the hub, and from there.
        for (to, from, leaf, cut) in ways.clone().chain(ways) {
            let [mine, other] = [to, from].map(|i| self.peers[i].voice.mine.as_ref());
            let (Some(mine), Some(other)) = (mine, other) else {
                continue;
            };
            if mine.spot() != other.spot() || !self.hears(to, from, mine.room) {
                continue;
            }
            for contact in &mut contacts {
                if !contact.settled() && contact.at(from, other) && !contact.at(to, mine) {
                    contact.reached.push(Reached {
                        peer: to,
                        join: mine.number,
                        link: Some(self.end_of(to, leaf, cut)),
                    });
                }
            }
        }
        self.contacts = contacts;
    }

    /// What may have come is known once it is on the screen.
    fn look_at_step(&mut self, i: usize) -> Option<Step> {
        let Peer { voice, seed, .. } = &mut self.peers[i];
        let shown = shown_step(&voice.view.borrow(), *seed);
        if let (Some(mine), Some(step)) = (&mut voice.mine, shown)
            && mine.order() < Some(step.order)
            && let Some(contact) = self.contacts.iter().find(|c| c.at(i, mine) && c.told(step))
        {
            let told = (contact.reached[0].peer, contact.reached[0].join) == (i, mine.number);
            let way = if told { "" } else { " through the hub" };
            println!("peer-voice: took a step that may have come{way}");
            mine.step = Some(step);
        }
        shown
    }

    /// `leaf` and the hub just met, for a moment perhaps. The lower step of the
    /// two gives way, whatever comes after, and so does that of a third who is
    /// linked to the hub. A contact that breaks off may have come so far.
    pub(super) async fn passed_on(&mut self, leaf: usize, cut: &CancellationToken, breaks: bool) {
        self.end_broken().await;
        let mut pairs = vec![(0, leaf), (leaf, 0)];
        let third = 3 - leaf;
        if third < self.peers.len() && self.wire(0, third) {
            pairs.extend([(0, third), (third, 0)]);
        }
        // To the hub, and from there. Of a broken contact `spread` knows that.
        if !breaks {
            pairs = pairs.repeat(2);
        }
        let mut took = BTreeSet::new();
        for (to, from) in pairs {
            let [mine, other] = [to, from].map(|i| self.peers[i].voice.mine.as_ref());
            let (Some(mine), Some(other)) = (mine, other) else {
                continue;
            };
            let told = self.hears(to, from, mine.room);
            if mine.spot() == other.spot() && told && mine.order() < other.order() {
                let step = other.step;
                if breaks {
                    let steps = step.into_iter().collect();
                    self.came(May::Steps(steps), to, leaf, cut);
                } else {
                    self.peers[to].voice.mine.as_mut().unwrap().step = step;
                    took.insert(to);
                }
            }
        }
        self.spread(Some((leaf, cut)));
        for i in took {
            let step = self.peers[i].voice.mine.as_ref().unwrap().step;
            loop {
                let view = self.peers[i].voice.view.borrow_and_update().clone();
                let shown = self.look_at_step(i);
                let voice = &mut self.peers[i].voice;
                if shown == voice.mine.as_ref().unwrap().step {
                    break;
                }
                if waits(&view)
                    && let Some(worker) = &mut voice.worker
                {
                    worker.act(voice_worker::Act::Second).await;
                }
                let what = format!("peer {i} to take {step:?}");
                let missing = || format!("{view:?}");
                worker::waits_or(&what, missing, voice.view.changed())
                    .await
                    .unwrap();
            }
        }
    }

    /// Once all that came through a lost Link was heard, the screens say
    /// whether a step had crossed. `voices` then compares them.
    async fn end_broken(&mut self) {
        for Reached { peer, join, link } in self.contacts.iter_mut().flat_map(|c| &mut c.reached) {
            let Peer { voice, node, .. } = &mut self.peers[*peer];
            if voice.mine.as_ref().is_none_or(|m| m.number != *join) {
                *link = None;
            }
            let lost = link.take_if(|link| link.cut.is_cancelled());
            let Some(Wire { over, .. }) = lost else {
                continue;
            };
            let what = format!("peer {peer} to let go of a lost Link");
            worker::waits(&what, over.cancelled()).await;
            // Dropping the socket ends the sender. Its last note can still
            // be in the Link queue, independently of any clicks.
            worker::waits("the last note", node.voice().notes_heard())
                .await
                .unwrap();
        }
        for i in 0..self.peers.len() {
            self.look_at_step(i);
        }
    }

    /// The highest step in a room counts for all who are linked there.
    fn follow(&mut self, seen: &mut Seen) {
        self.spread(None);
        for i in 0..self.peers.len() {
            self.look_at_step(i);
        }
        // Through everybody, one after the other.
        for _ in 0..self.peers.len() {
            for i in 0..self.peers.len() {
                let Some(mine) = &self.peers[i].voice.mine else {
                    continue;
                };
                let there = self.in_room(i, mine.spot());
                let steps = there.into_iter().filter_map(|(_, there)| there.step);
                let highest = steps.max_by_key(|step| step.order);
                let mine = self.peers[i].voice.mine.as_mut().unwrap();
                if let Some(step) = highest.filter(|step| Some(step.order) > mine.order()) {
                    mine.step = Some(step);
                    let kind = ["step taken, it stands", "step taken, it plays"];
                    saw(seen, kind[usize::from(step.playing)]);
                }
            }
        }
    }

    async fn speak(&mut self, i: usize, seen: &mut Seen) {
        self.said += 1;
        let (sequence, opus) = (self.said, self.said.to_be_bytes().repeat(10));
        let first_us = micros(self.peers[i].seed);
        let voice = &mut self.peers[i].voice;
        if let Some(worker) = &mut voice.worker {
            let act = voice_worker::Act::Speak(sequence, opus.clone(), first_us);
            worker.act(act).await;
        }
        match &mut voice.mine {
            Some(mine) if mine.mic != Shown::Off => mine.mic = Shown::On,
            _ => return,
        }
        let peer = &self.peers[i];
        let mine = peer.voice.mine.as_ref().unwrap();
        let from = id(peer.seed);
        // A bridge is nobody. So it has no volume or place of its own.
        let speaker = peer.model.head.kind(peer.seed).member();
        let there = self.in_room(i, mine.spot());
        let hears: Vec<_> = there.iter().map(|&(j, _)| j).collect();
        // Two of the three devices are of one person, so nobody has two
        // listeners here. The processes of `lalia-voice` do.
        if hears.is_empty() {
            saw(seen, "spoke alone");
            self.into_nothing.insert(sequence, mine.spot());
        } else {
            saw(seen, "heard");
            let how = match peer.voice.way {
                Way::Speak => "heard by speaking",
                Way::Hold => "heard by the key",
                Way::Open => "heard by an open microphone",
            };
            saw(seen, how);
        }
        for j in hears {
            let voice = &mut self.peers[j].voice;
            let volume = speaker
                .and_then(|s| voice.volumes.get(&s))
                .copied()
                .unwrap_or(100);
            if volume != 100 {
                saw(seen, "other volume");
            }
            let place = match speaker.and_then(|s| voice.places.get(&s)) {
                Some(&place) => {
                    saw(seen, "own place");
                    place
                }
                None => {
                    if speaker.is_some_and(|s| voice.freed.contains(&s)) {
                        saw(seen, "back to a free place");
                    }
                    // Which free one it is, only the screen tells.
                    let view = voice.view.borrow();
                    let mut people = view.places.values().flatten();
                    let place = people.find(|p| p.device == from).expect("shown").place;
                    assert!(speaker.is_some() || place == 0, "a bridge has a place");
                    place
                }
            };
            let played = (*from.as_bytes(), volume, place, sequence, opus.clone());
            voice.played.push(played);
        }
    }

    /// Wait until every app shows and plays what follows from the clicks.
    pub(super) async fn voices(&mut self, seen: &mut Seen, clicks: bool) {
        for p in &mut self.peers {
            p.voice.heard_clicks().await;
        }
        self.end_broken().await;
        (0..std::mem::take(&mut self.moved)).for_each(|_| saw(seen, "moved"));
        for i in 0..self.peers.len() {
            let own = self.own(i).into_iter().max();
            let mine = self.peers[i].voice.mine.as_ref();
            let me = mine.map(|m| (m.number, id(self.peers[i].seed)));
            if let Some((_, device)) = own.filter(|&other| me.is_some_and(|me| other > me)) {
                let peers = 0..self.peers.len();
                let later = peers
                    .into_iter()
                    .find(|&j| id(self.peers[j].seed) == device);
                let later = later.unwrap();
                let cut = self.link(i, later).unwrap().clone();
                self.told_on(i, later, &cut);
            }
            let Peer {
                voice, model, seed, ..
            } = &mut self.peers[i];
            let Some(mine) = &voice.mine else { continue };
            // A newer roster and the other's join arrive in any order.
            let mut why = Vec::new();
            if !model.writes(mine.room, *seed) {
                why.push(Notice::NoAccess);
                saw(seen, "lost access");
            }
            if let Some(later) = own.filter(|&other| other > (mine.number, id(*seed))) {
                why.push(Notice::MovedTo(later.1));
                saw(seen, "moved");
            }
            if !why.is_empty() {
                voice.thrown_out(why);
            }
        }
        self.end_watches(seen);
        loop {
            // What is compared below is at least as new as this, so a change
            // after it is never missed.
            let mut running = Vec::new();
            for Peer { voice, .. } in &mut self.peers {
                voice.view.borrow_and_update();
                voice.open.borrow_and_update();
                let heard = voice.worker.as_mut().map(|w| w.heard.borrow_and_update());
                running.push(heard.is_some_and(|heard| !heard.ended));
                voice.records = voice.recorder.as_ref().map(|r| r.ended.subscribe());
            }
            // A device can learn a private chat at any moment, also after the
            // last look: a failed disk delays it until a later try.
            self.learn_chats();
            if !clicks {
                self.lost_for_a_moment(seen);
            }
            self.follow(seen);
            let peers = 0..self.peers.len();
            let wrong: Vec<_> = peers.filter_map(|i| self.wrong(i)).collect();
            if wrong.is_empty() {
                break;
            }
            // An answer can be lost with a Link, or with a roster that comes
            // later. Then the next second asks again.
            for Peer { voice, .. } in &mut self.peers {
                let asks = waits(&voice.view.borrow());
                if asks && let Some(worker) = &mut voice.worker {
                    worker.act(voice_worker::Act::Second).await;
                }
            }
            let mut waits: Vec<std::pin::Pin<Box<dyn Future<Output = ()> + '_>>> = Vec::new();
            for (Peer { voice, .. }, running) in self.peers.iter_mut().zip(running) {
                waits.push(Box::pin(async { voice.view.changed().await.unwrap() }));
                waits.push(Box::pin(async { voice.open.changed().await.unwrap() }));
                if let Some(records) = &mut voice.records {
                    waits.push(Box::pin(async { records.changed().await.unwrap() }));
                }
                // The last word of a worker is that it ended.
                if let Some(worker) = &mut voice.worker
                    && running
                {
                    waits.push(Box::pin(async { worker.heard.changed().await.unwrap() }));
                }
            }
            let any = std::future::poll_fn(|cx| {
                let ready = waits.iter_mut().any(|w| w.as_mut().poll(cx).is_ready());
                if ready {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            });
            let missing = || wrong.join("\n");
            worker::waits_or("voice to come right", missing, any).await;
        }
        self.contacts.retain(|contact| !contact.ended());
        self.count_screens(seen);
        for i in 0..self.peers.len() {
            let mine = self.peers[i].voice.mine.as_ref();
            let there = mine.map_or(Vec::new(), |m| self.in_room(i, m.spot()));
            if there.iter().any(|(_, place)| place.sign.is_some()) {
                saw(seen, "sign seen");
            }
        }
        for Peer { voice, node, .. } in &mut self.peers {
            if voice.mine.is_none() {
                voice.worker = None;
            }
            let (changed, _) = node.voice().choice_views();
            if voice.choices.last_key_value().unwrap().0 < &changed {
                voice.choices.insert(changed, voice.chosen());
            }
            voice.notices = voice.view.borrow().notice.map_or(0, |(n, _)| n);
            voice.one_more = false;
        }
    }

    fn wrong(&self, i: usize) -> Option<String> {
        let voice = &self.peers[i].voice;
        let view = voice.view.borrow();
        let shown = view.mine.as_ref().map(|m| {
            let mic = match m.mic {
                Mic::Off => Shown::Off,
                Mic::Opening(_) => Shown::Starting,
                Mic::On(_) => Shown::On,
            };
            let step = shown_step(&view, self.peers[i].seed);
            let film = (step, m.film.is_some_and(|film| film.waits.is_some()));
            (m.number, m.place, film, mic, m.muted, m.unheard, m.sound)
        });
        let request = view.mine.as_ref().and_then(|m| match m.mic {
            Mic::Off => None,
            Mic::Opening(request) | Mic::On(request) => Some(request),
        });
        let mine = voice.mine.as_ref();
        let clicked = mine.map(|m| {
            let muted = m.muted_with(voice.way);
            let film = (m.step, false);
            let sound = Sound::Running;
            (
                m.number,
                place(m.spot()),
                film,
                m.mic,
                muted,
                m.failed,
                sound,
            )
        });
        let people = view.places.iter().flat_map(|(&a, people)| {
            let person = |p: &lalia_node::voice::Person| {
                // Without a choice they are somewhere in front of me.
                let own = p.own_place.then_some(p.place);
                assert!(own.is_some() || p.place.abs() <= 36);
                (a, p.device, p.mic, p.muted, p.relayed, p.sign, own)
            };
            people.iter().map(person).collect::<Vec<_>>()
        });
        let people: BTreeSet<_> = people.collect();
        let spots = SHARED.into_iter().flat_map(|r| FILMS.map(|film| (r, film)));
        let there = spots.flat_map(|r| {
            let person = |(j, p): (usize, &Place)| {
                let on = p.mic == Shown::On;
                let seed = self.peers[j].seed;
                let member = self.peers[i].model.head.kind(seed).member();
                let own = member.and_then(|m| voice.places.get(&m)).copied();
                let own = own.filter(|_| mine.is_some_and(|m| m.spot() == r));
                let muted = p.muted_with(self.peers[j].voice.way);
                (place(r), id(seed), on, muted, false, p.sign, own)
            };
            self.in_room(i, r)
                .into_iter()
                .map(person)
                .collect::<Vec<_>>()
        });
        let there: BTreeSet<_> = there.collect();
        let choices = voice.chosen();
        let notice = match view.notice {
            None => voice.notices == 0,
            Some((n, what)) => {
                let more = u64::from(voice.one_more);
                (voice.notices..=voice.notices + more).contains(&n) && voice.notice.contains(&what)
            }
        };
        let heard = voice.worker.as_ref().map(|w| w.heard.borrow().clone());
        let Heard {
            played, mic, ended, ..
        } = heard.unwrap_or_default();
        // It may still have been on its way when somebody came and heard it.
        let mut played = played;
        played.retain(|(.., said, _)| {
            let room = self.into_nothing.get(said);
            !room.is_some_and(|&room| mine.is_none_or(|m| m.spot() == room))
        });
        let sound = match mine {
            Some(m) => {
                let open = mic.is_some() == (m.mic != Shown::Off);
                !ended && open && mic == request && played == voice.played
            }
            None => voice.worker.is_none() || (ended && played == voice.played),
        };
        let right = shown == clicked && people == there;
        let right = right && (view.way, view.muted) == (voice.way, voice.muted);
        let right = right && view.volumes == choices.volumes && view.own_places == choices.places;
        let screens = self.screens_wrong(i, &view);
        (!(right && notice && sound && screens.is_none())).then(|| {
            format!(
                "{screens:?}\npeer {i} shows {view:?}\nclicked {clicked:?} {choices:?}\n\
                 there {there:?}\nnotice {} {:?}\n\
                 mic {mic:?} ended {ended} played {played:?}\nshould have {:?}",
                voice.notices, voice.notice, voice.played
            )
        })
    }
}
