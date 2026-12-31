//! Screen sharing beside voice: the picker and its answers, viewers who come
//! and go, and what all of them see. Only the number of a stream comes from
//! the node.
use super::voice_recorder::Recorder;
use super::voice_screen::{Answer, Open, WINDOW};
use super::*;
use lalia_node::voice::{Command, Notice, Pictures, SoundOffer, Tile, View};

#[derive(Clone, Copy, Debug)]
pub(super) enum Act {
    Share,
    /// The person or the desktop answers the picker.
    Pick,
    Cancel,
    Refuse,
    Paint,
    /// The source sends nothing until the next Paint.
    StandStill,
    /// Whether this computer can decode.
    Decodes(bool),
    /// The source breaks.
    Gone,
    /// The window is closed.
    Closed,
    Stop,
    Watch(usize),
    StopWatching,
    /// Of my app with this number, or none.
    Sound(Option<u8>),
    /// The app that I chose starts to say something else, or it ends.
    Plays(bool),
    /// The recording ends by itself.
    Breaks,
    /// How loud I hear the app of this device.
    Volume(usize, u8),
}

/// Of one join, so it ends with that.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Screens {
    share: Option<Share>,
    /// Whose stream, and its number.
    watching: Option<(usize, u64)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Share {
    /// None: the picker is open.
    painted: Option<u32>,
    still: bool,
    sound: Option<Sound>,
    /// The person has chosen a sound, or none.
    chosen: bool,
}

#[derive(Clone, Copy, Debug)]
struct Sound {
    number: u64,
    app: u8,
    says: Option<u32>,
}

/// Two of them have one name.
fn program(app: u8) -> lalia_node::voice::App {
    lalia_node::voice::App {
        name: format!("Game {}", app / 2),
        program: format!("game-{app}"),
    }
}

impl Screens {
    pub(super) fn watches(self) -> bool {
        self.watching.is_some()
    }
}

/// One round of sharing: `a` shares, and some of the others watch.
pub(super) fn draw(a: usize, up_to: &impl Fn(usize) -> usize) -> Vec<(usize, Act)> {
    let mut acts = vec![(a, Act::Share)];
    acts.push((
        a,
        [Act::Cancel, Act::Refuse, Act::Pick, Act::Pick][up_to(3)],
    ));
    // After a refusal the first may go through.
    acts.extend([(a, Act::Share), (a, Act::Pick)]);
    if up_to(1) == 0 {
        acts.extend([(a, Act::Sound(Some(0))), (a, Act::Plays(true))]);
    }
    for i in (0..3).filter(|&i| i != a) {
        if up_to(3) > 0 {
            acts.push((i, Act::Watch(a)));
        }
    }
    for _ in 0..4 + up_to(8) {
        let act = match up_to(24) {
            0 => Act::Stop,
            1 => Act::Gone,
            2 => Act::StopWatching,
            3 => Act::Share,
            4 => Act::Pick,
            5..=8 => Act::Watch(a),
            9 => Act::Watch(up_to(2)),
            10 => Act::StandStill,
            13 => Act::Closed,
            11 | 12 => Act::Decodes(up_to(2) == 0),
            16..=18 => Act::Sound([None, None, Some(0), Some(1), Some(2)][up_to(4)]),
            19..=21 => Act::Plays(up_to(2) > 0),
            22 => Act::Breaks,
            23 | 24 => Act::Volume(a, [0, 60, 100, 200][up_to(3)]),
            _ => Act::Paint,
        };
        let who = match act {
            Act::Paint
            | Act::StandStill
            | Act::Gone
            | Act::Closed
            | Act::Stop
            | Act::Sound(_)
            | Act::Plays(_)
            | Act::Breaks => a,
            // Rarely the one who shares, for whom it changes nothing to hear.
            Act::Volume(..) => (a + [1, 1, 1, 2, 2, 2, 0][up_to(6)]) % 3,
            Act::Share
            | Act::Pick
            | Act::Cancel
            | Act::Refuse
            | Act::Decodes(_)
            | Act::Watch(_)
            | Act::StopWatching => up_to(2),
        };
        acts.push((who, act));
    }
    acts
}

/// The second device watches the first without anybody leaving before. The third
/// stays away: it is the same person's as the first, so its join ends the other.
pub(super) fn watched(room: Room, up_to: &impl Fn(usize) -> usize) -> Vec<(usize, voice::Act)> {
    use voice::{Act as Voice, Click};
    let mut acts: Vec<_> = (0..2).map(|i| (i, Voice::Join((room, None)))).collect();
    for (i, act) in [
        (0, Act::Stop),
        (0, Act::Share),
        (0, Act::Pick),
        (0, Act::Sound(Some(0))),
        (0, Act::Plays(true)),
        (1, Act::Decodes(up_to(1) == 0)),
        (1, Act::Watch(0)),
        (0, [Act::Paint, Act::StandStill][up_to(1)]),
    ] {
        acts.push((i, Voice::Screen(act)));
    }
    if up_to(1) == 0 {
        let volume = [0, 60, 200][up_to(2)];
        acts.push((1, Voice::Screen(Act::Volume(0, volume))));
    }
    if up_to(1) == 0 {
        acts.push((1, Voice::Screen(Act::StopWatching)));
        let clicks = [Click::Watch, Click::Talk, Click::Hush];
        let (before, told) = (up_to(1) == 0, up_to(1) == 0);
        acts.push((1, Voice::SleepOn(clicks, before, told)));
    }
    acts
}

impl History {
    pub(super) async fn act_screen(&mut self, i: usize, act: Act, seen: &mut Seen) {
        if i >= self.peers.len() {
            return;
        }
        let room = self.peers[i].voice.mine.as_ref().map(voice::Place::spot);
        // What a click on a tile would name. Without one, a wrong stream.
        let aim = if let Act::Watch(j) = act {
            let there = room.map_or_else(Vec::new, |r| self.in_room(i, r));
            let offered = there.iter().any(|&(k, place)| k == j && offers(place));
            let device = self.peers.get(j).map(|p| id(p.seed));
            let view = self.peers[i].voice.view.borrow();
            offered.then(|| {
                let stream = tile(&view, device.unwrap()).expect("settled before").0;
                (j, stream)
            })
        } else {
            None
        };
        if let Act::Sound(app) = act {
            return self.choose(i, app, seen).await;
        }
        self.said += 1;
        let number = self.said;
        let target = |j: usize| id(self.peers.get(j).map_or(9, |p| p.seed));
        let watch = match (act, aim) {
            (Act::Watch(_), Some((j, stream))) => Some((target(j), stream)),
            (Act::Watch(j), None) => Some((target(j), 0)),
            _ => None,
        };
        let aimed = target(if let Act::Volume(j, _) = act { j } else { 0 });
        let member = self.owner(i, aimed);
        let Peer { voice, node, .. } = &mut self.peers[i];
        let send = |command| node.voice().send(command);
        let mut idle = Screens::default();
        let mine = voice.mine.as_mut();
        let inside = mine.is_some();
        // A film is what its room looks at.
        let shares = mine.as_ref().is_some_and(|mine| mine.spot().1.is_none());
        let screens = mine.map_or(&mut idle, |mine| &mut mine.screens);
        let desktop = voice.desktop.clone();
        let app = |screens: &mut Screens| screens.share.as_mut().and_then(|s| s.sound.take());
        let answer = |answer| desktop.answer.send_replace(answer);
        let (mut failed, mut ended) = (None, None);
        match act {
            Act::Share => {
                send(Command::Share);
                if shares && screens.share.is_none() {
                    screens.share = Some(Share::default());
                    voice::saw(seen, "desktop asked");
                }
            }
            Act::Stop => {
                send(Command::StopShare);
                if screens.share.take().is_some() {
                    voice::saw(seen, "share stopped");
                }
            }
            Act::StopWatching => {
                send(Command::StopWatching);
                screens.watching = None;
            }
            Act::Watch(_) => {
                let watch = watch.expect("made above");
                send(Command::Watch(watch));
                screens.watching = aim;
                if inside && aim.is_none() {
                    ended = Some(watch.0);
                }
            }
            Act::Pick | Act::Cancel | Act::Refuse => {
                let Some(share) = screens.share.as_mut().filter(|s| s.painted.is_none()) else {
                    return;
                };
                if let Act::Pick = act {
                    share.painted = Some(number);
                    answer(Answer::Shows(number));
                } else if let Act::Cancel = act {
                    screens.share = None;
                    answer(Answer::Cancels);
                    voice::saw(seen, "picker cancelled");
                } else {
                    failed = Some("the desktop refused");
                }
            }
            Act::Paint | Act::StandStill | Act::Gone | Act::Closed => {
                let share = screens.share.as_mut().filter(|s| s.painted.is_some());
                let Some(share) = share else { return };
                share.still = matches!(act, Act::StandStill);
                if let Act::Paint = act {
                    share.painted = Some(number);
                    answer(Answer::Shows(number));
                } else if let Act::StandStill = act {
                    answer(Answer::StandsStill);
                } else if let Act::Closed = act {
                    screens.share = None;
                    answer(Answer::Closes);
                    voice.told(vec![Notice::ShareEnded]);
                    voice::saw(seen, "shared window closed");
                    return;
                } else {
                    failed = Some("the screen is gone");
                }
            }
            Act::Sound(_) => unreachable!("done above"),
            Act::Plays(on) => {
                let Some(mut sound) = app(screens) else {
                    return;
                };
                sound.says = on.then_some(number);
                let recorder = voice.recorder.as_ref().expect("one for each choice");
                recorder.word.send_replace(sound.says);
                screens.share.as_mut().unwrap().sound = Some(sound);
                if !on {
                    voice::saw(seen, "app ended");
                }
            }
            Act::Breaks => {
                if app(screens).is_some() {
                    // A click on the same app changes nothing. If it is heard
                    // after the break, it starts the recording again.
                    if let Some(heard) = voice.same_app.take() {
                        worker::waits("the same app choice", heard).await.unwrap();
                    }
                    voice.recorder = None;
                    voice.told(vec![Notice::ShareSoundFailed]);
                    voice::saw(seen, "recording broke");
                }
                return;
            }
            Act::Volume(_, percent) => {
                send(Command::AppVolume(aimed, percent));
                if let Some(member) = member {
                    voice.app_volumes.insert(member, percent);
                }
            }
            Act::Decodes(decodes) => {
                desktop.refuses.send_replace(!decodes);
            }
        }
        if failed.is_some() {
            screens.share = None;
        }
        if let Some(device) = ended {
            voice.told(vec![Notice::WatchEnded(device)]);
        }
        if let Some(why) = failed {
            answer(Answer::Fails(why.into()));
            voice.told(vec![Notice::ShareFailed]);
            voice.reason = Some(why.into());
            voice::saw(seen, "share failed");
        }
    }

    fn owner(&self, i: usize, device: DeviceId) -> Option<u8> {
        let mut peers = self.peers.iter();
        let seed = peers.find(|p| id(p.seed) == device)?.seed;
        self.peers[i].model.head.kind(seed).member()
    }

    /// Only the number comes from the node, and nothing of an earlier choice
    /// is given out again.
    async fn choose(&mut self, i: usize, app: Option<u8>, seen: &mut Seen) {
        let Peer { voice, node, .. } = &mut self.peers[i];
        let send = |app: Option<u8>| {
            node.voice()
                .send(Command::ShareSound(app.map(program), None))
        };
        let mine = voice.mine.as_mut();
        let share = mine.and_then(|m| m.screens.share.as_mut());
        let Some(share) = share.filter(|s| s.painted.is_some()) else {
            return send(app);
        };
        // The answer to the picker may still be under way.
        let mine = |v: &View| v.mine.as_ref().and_then(|m| m.share.clone());
        let picked = |v: &Arc<View>| mine(v).is_none_or(|s| !s.picking);
        let before = mine(&voice.view.wait_for(picked).await.unwrap());
        send(app);
        share.chosen = true;
        let old = share.sound.map(|s| s.app);
        if old == app || before.is_none() {
            voice.same_app = Some(node.voice().clicks_heard());
            return;
        }
        voice::saw(
            seen,
            ["sound chosen", "no sound chosen"][usize::from(app.is_none())],
        );
        if old.is_some() && app.is_some() {
            voice::saw(seen, "another app chosen");
        }
        let last = share.sound.take().map_or(0, |s| s.number);
        let Some(app) = app else { return };
        let new = |v: &Arc<View>| {
            let number = mine(v).map(|s| s.sound.map_or(0, |s| s.number));
            number.is_none_or(|n| n > last)
        };
        let view = voice.view.wait_for(new).await.unwrap().clone();
        let Some(number) = mine(&view).map(|s| s.sound.unwrap().number) else {
            return;
        };
        let line = node.voice().take_recording(number).expect("a new choice");
        assert!(node.voice().take_recording(number).is_none());
        voice.recorder = Some(Recorder::start(number, line));
        share.sound = Some(Sound {
            number,
            app,
            says: None,
        });
    }

    /// Whose app `i` could hear, how loud and what it says. The last only if
    /// it gets there.
    fn heard_app(&self, i: usize) -> Option<([u8; 32], u8, Option<u32>)> {
        let mine = self.peers[i].voice.mine.as_ref()?;
        let (j, _) = mine.screens.watching?;
        let sound = self.share_of(j)?.sound?;
        let device = id(self.peers[j].seed);
        let says = sound.says.filter(|_| self.viewers(j).contains(&i));
        Some((*device.as_bytes(), self.app_volume(i, device), says))
    }

    fn app_volume(&self, i: usize, device: DeviceId) -> u8 {
        let volumes = &self.peers[i].voice.app_volumes;
        let volume = self.owner(i, device).and_then(|m| volumes.get(&m));
        volume.copied().unwrap_or(100)
    }

    /// A stream that `i` could click on.
    pub(super) fn offered(&self, i: usize) -> Option<lalia_node::voice::Stream> {
        let room = self.peers[i].voice.mine.as_ref()?.spot();
        let there = self.in_room(i, room);
        let (j, _) = there.into_iter().find(|(_, place)| offers(place))?;
        let device = id(self.peers[j].seed);
        let view = self.peers[i].voice.view.borrow();
        Some((device, tile(&view, device)?.0))
    }

    fn share_of(&self, j: usize) -> Option<Share> {
        self.peers[j].voice.mine.as_ref()?.screens.share
    }

    /// What the tile says to `i`, who gets the pictures of `j`.
    fn plays(&self, i: usize, j: usize) -> Pictures {
        if self.share_of(j).is_some_and(|share| share.still) {
            Pictures::Stalled
        } else if *self.peers[i].voice.desktop.refuses.borrow() {
            Pictures::Undecodable
        } else {
            Pictures::Playing
        }
    }

    /// Those who get the pictures of `i`.
    fn viewers(&self, i: usize) -> BTreeSet<usize> {
        let mine = self.peers[i].voice.mine.as_ref();
        let Some(mine) = mine.filter(|mine| offers(mine)) else {
            return BTreeSet::new();
        };
        let there = self.in_room(i, mine.spot()).into_iter();
        let watch = there.filter(|(_, p)| p.screens.watching.is_some_and(|(j, _)| j == i));
        watch.map(|(j, _)| j).collect()
    }

    /// After everybody's place is known: a stream that is gone for a viewer
    /// ends their watch.
    pub(super) fn end_watches(&mut self, seen: &mut Seen) {
        for i in 0..self.peers.len() {
            let Some(mine) = &self.peers[i].voice.mine else {
                continue;
            };
            let Some((j, _)) = mine.screens.watching else {
                continue;
            };
            let there = self.in_room(i, mine.spot());
            if !there.iter().any(|&(k, place)| k == j && offers(place)) {
                self.watch_ended(i, seen);
            }
        }
    }

    fn watch_ended(&mut self, i: usize, seen: &mut Seen) {
        let mine = self.peers[i].voice.mine.as_mut().unwrap();
        let (j, _) = mine.screens.watching.take().unwrap();
        let device = id(self.peers[j].seed);
        self.peers[i].voice.told(vec![Notice::WatchEnded(device)]);
        voice::saw(seen, "watch ended");
    }

    /// Links and rosters may have been away for a moment within one step.
    /// Then a watch has ended although the stream is there again.
    pub(super) fn lost_for_a_moment(&mut self, seen: &mut Seen) {
        for i in 0..self.peers.len() {
            let voice = &self.peers[i].voice;
            let watching = voice.mine.as_ref().and_then(|m| m.screens.watching);
            let Some((j, _)) = watching else { continue };
            let ended = Notice::WatchEnded(id(self.peers[j].seed));
            let notice = voice.view.borrow().notice;
            if notice == Some((voice.notices + 1, ended)) {
                self.watch_ended(i, seen);
            }
        }
    }

    pub(super) fn screens_wrong(&self, i: usize, view: &View) -> Option<String> {
        let voice = &self.peers[i].voice;
        let mine = voice.mine.as_ref();
        let screens = mine.map_or_else(Screens::default, |mine| mine.screens);
        let device = |j: usize| id(self.peers[j].seed);

        let share = screens.share.map(|share| {
            let viewers: BTreeSet<_> = self.viewers(i).into_iter().map(device).collect();
            let sound = share
                .sound
                .map(|s| (s.number, program(s.app), s.says.is_some()));
            let offer = match (share.painted, share.chosen) {
                (None, _) => SoundOffer::No,
                (Some(_), false) => SoundOffer::Window(WINDOW),
                (Some(_), true) => SoundOffer::Chosen,
            };
            (share.painted.is_none(), viewers, sound, offer)
        });
        let shown = view.mine.as_ref().and_then(|m| m.share.as_ref());
        let shown = shown.map(|s| {
            let sound = s.sound.as_ref();
            let sound = sound.map(|s| (s.number, s.app.clone(), s.plays));
            let viewers = s.viewers.iter().copied().collect();
            (s.picking, viewers, sound, s.offer)
        });

        let there = mine.map_or_else(Vec::new, |mine| self.in_room(i, mine.spot()));
        let admitted = |j: usize| self.viewers(j).contains(&i);
        let tiles = there.iter().filter(|(_, place)| offers(place));
        let tiles: BTreeMap<_, _> = tiles
            .map(|&(j, _)| {
                let tile = match screens.watching {
                    Some((k, _)) if k == j && admitted(j) => Tile::Watching(self.plays(i, j)),
                    Some((k, _)) if k == j => Tile::Watching(Pictures::Waiting),
                    _ => Tile::Offered,
                };
                let sound = self.share_of(j).and_then(|s| s.sound);
                let sound = sound.map(|_| self.app_volume(i, device(j)));
                (device(j), (tile, sound))
            })
            .collect();
        let people = view.places.values().flatten();
        let on_screen: BTreeMap<_, _> = people
            .filter_map(|p| {
                let shared = p.shared.as_ref()?;
                Some((p.device, (shared.tile, shared.sound)))
            })
            .collect();

        let painted = screens
            .watching
            .filter(|(j, _)| admitted(*j) && self.plays(i, *j) == Pictures::Playing)
            .map(|(j, _)| {
                let share = self.share_of(j);
                share.and_then(|s| s.painted).expect("offered")
            });
        let open = *voice.open.borrow();
        let wanted = Open {
            shares: usize::from(screens.share.is_some()),
            decoders: usize::from(screens.watching.is_some()),
            // Else the last one may still be there.
            shown: painted.or(open.shown),
        };
        let stream = screens.watching.map(|(j, stream)| (device(j), stream));
        let feed = stream.is_none_or(|s| self.peers[i].node.voice().pictures(s).is_some());
        let heard = voice.worker.as_ref().map(|w| {
            let heard = w.heard.borrow();
            (heard.app, heard.word)
        });
        let app = self.heard_app(i);
        // After the end of a call nothing is compared but that it ended.
        let hears = mine.is_none()
            || heard.is_some_and(|(from, word)| {
                let said = app.and_then(|(.., says)| says);
                from == app.map(|(from, volume, _)| (from, volume))
                    && said.is_none_or(|said| word == Some(said))
            });
        let recorder = voice.recorder.as_ref();
        let number = screens.share.and_then(|s| s.sound).map(|s| s.number);
        let records = recorder.is_none_or(|r| *r.ended.borrow() != (number == Some(r.number)));
        let right = hears
            && records
            && share == shown
            && tiles == on_screen
            && open == wanted
            && view.reason == voice.reason
            && feed;
        (!right).then(|| {
            format!(
                "share {share:?} shown {shown:?}\ntiles {tiles:?} shown {on_screen:?}\n\
                 wanted {wanted:?} is {open:?} reason {:?} feed {feed}\n\
                 app {app:?} heard {heard:?} {hears} records {number:?} {records}",
                voice.reason
            )
        })
    }

    /// Who saw what, once everything is right.
    pub(super) fn count_screens(&self, seen: &mut Seen) {
        for i in 0..self.peers.len() {
            for j in self.viewers(i) {
                match self.plays(j, i) {
                    Pictures::Stalled => voice::saw(seen, "picture stood still"),
                    Pictures::Undecodable => voice::saw(seen, "picture not decodable"),
                    Pictures::Playing | Pictures::Waiting => {}
                }
            }
            if !self.viewers(i).is_empty() {
                voice::saw(seen, "watched");
            }
            if let Some((_, volume, Some(_))) = self.heard_app(i) {
                voice::saw(seen, "app heard");
                if volume != 100 {
                    voice::saw(seen, "app heard with another volume");
                }
            }
        }
    }
}

fn offers(place: &voice::Place) -> bool {
    place.screens.share.is_some_and(|s| s.painted.is_some())
}

fn tile(view: &View, device: DeviceId) -> Option<(u64, Tile)> {
    let mut people = view.places.values().flatten();
    let shared = people.find_map(|p| p.shared.as_ref().filter(|_| p.device == device))?;
    Some((shared.stream, shared.tile))
}

impl voice::App {
    /// The node has stopped, so nothing of it may capture or decode.
    pub(super) async fn closed(&mut self) {
        let none = |open: &Open| open.shares + open.decoders == 0;
        let left = self.open.wait_for(none);
        super::worker::waits("a closed node to let go of its screen", left)
            .await
            .unwrap();
    }
}

#[test]
fn a_click_on_the_same_app_starts_a_recording_only_after_a_break() {
    use std::task::{Context, Waker};
    use voice::Act::{Join, Screen};

    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut seen = Seen::default();
            let click = Screen(Act::Sound(Some(0)));
            let join = Join((Channel, None));
            for act in [join, Screen(Act::Share), Screen(Act::Pick), click] {
                h.act_voice(0, act, &mut seen).await;
                h.voices(&mut seen, true).await;
            }
            let recorder = h.peers[0].voice.recorder.as_ref().unwrap();
            let old = recorder.number;
            let word = recorder.word.subscribe();
            let shown = |v: &View| {
                let share = v.mine.as_ref().unwrap().share.as_ref().unwrap();
                (share.sound.as_ref().map(|s| s.number), v.notice)
            };
            let playing = (Some(old), None);

            // Withhold the answer even if the driver already heard the click.
            h.act_voice(0, click, &mut seen).await;
            {
                let voice = &mut h.peers[0].voice;
                let view = voice.view.clone();
                let (release, held) = tokio::sync::oneshot::channel();
                let answer = voice.same_app.replace(held).expect("same app click");
                let mut breaks = Box::pin(h.act_screen(0, Act::Breaks, &mut seen));
                let mut cx = Context::from_waker(Waker::noop());
                let waiting = breaks.as_mut().poll(&mut cx).is_pending();
                assert!(waiting, "break passed the click");
                assert!(word.has_changed().is_ok(), "recorder dropped before click");
                worker::waits("same app click", answer).await.unwrap();
                assert_eq!(shown(&view.borrow()), playing, "click before break");
                release.send(()).unwrap();
                breaks.await;
            }

            let failed = Some((1, Notice::ShareSoundFailed));
            {
                let view = &mut h.peers[0].voice.view;
                let change = view.wait_for(|v| shown(v) != playing);
                let after = worker::waits("click then break", change).await.unwrap();
                assert_eq!(shown(&after), (None, failed), "click then break");
            }
            h.voices(&mut seen, true).await;

            // Now the same click must give the app a new recording line.
            h.act_voice(0, click, &mut seen).await;
            let voice = &h.peers[0].voice;
            let new = voice.recorder.as_ref().expect("break then click").number;
            assert!(new > old, "break then click: {old} followed by {new}");
            let now = shown(&voice.view.borrow());
            assert_eq!(now, (Some(new), failed), "break then click");
            h.voices(&mut seen, true).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

#[test]
fn a_viewer_hears_each_new_app_sound_with_or_without_silence_between() {
    evidence::fixed(|| worker::run(viewer_sound(&mut Seen::default())));
}

pub(super) async fn viewer_sound(seen: &mut Seen) {
    use voice::Act::{Join, Screen};

    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
    let mut streams = BTreeSet::new();
    let mut last = None;
    h.connect().await;
    h.drain(0).await;
    for (i, act) in [
        (0, Join((Channel, None))),
        (1, Join((Channel, None))),
        (0, Screen(Act::Share)),
        (0, Screen(Act::Pick)),
        (1, Screen(Act::Watch(0))),
        (0, Screen(Act::Sound(Some(0)))),
        (0, Screen(Act::Plays(true))),
        // Silence clears the playing indicator but keeps the recording.
        (0, Screen(Act::Plays(false))),
        (0, Screen(Act::Plays(true))),
        (0, Screen(Act::Sound(None))),
        (0, Screen(Act::Sound(Some(0)))),
        (0, Screen(Act::Plays(true))),
        // A new choice also replaces the stream without a silent interval.
        (0, Screen(Act::Sound(Some(1)))),
        (0, Screen(Act::Plays(true))),
        (0, Screen(Act::Stop)),
    ] {
        h.act_voice(i, act, seen).await;
        h.voices(seen, true).await;
        if let Screen(Act::Sound(Some(_))) = act {
            last = None;
        }
        if let Screen(Act::Plays(on)) = act {
            assert!(h.viewers(0).contains(&1));
            let viewer = h.peers[1].voice.worker.as_ref().unwrap();
            let heard = viewer.heard.borrow();
            let stream = heard.app_stream.unwrap();
            let number = h.peers[0].voice.recorder.as_ref().unwrap().number;
            if let Some((choice, before, word)) = last {
                assert_eq!((number, stream), (choice, before));
                // Even the silent step advances said. Only playing sends it.
                assert_ne!(h.said, word);
                assert_eq!(heard.word, Some(if on { h.said } else { word }));
            } else {
                assert!(on && streams.insert(stream), "reused or lost stream");
                assert_eq!(heard.word, Some(h.said));
            }
            if on {
                last = Some((number, stream, h.said));
            }
        }
    }
    h.disconnect(&mut Trace::default()).await;
    for p in &h.peers {
        live::close(p).await;
    }
}
