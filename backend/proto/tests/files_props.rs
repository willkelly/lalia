//! Names of files, the notes about them, and who gives them to whom.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hegel::generators as gs;
use hegel::{Settings, TestCase};
use lalia_proto::files::{
    Access, Exchange, Fetch, FileId, LinkId, MAX_NAME_BYTES, MAX_OPEN, Moment, Note, Outbox,
    Outcome, SMALL, clean_name, numbered_name,
};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId};

fn below(tc: &TestCase, n: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(n - 1))
}

const PIECES: [&str; 26] = [
    "a",
    "Bild",
    "é",
    "字",
    "\u{1f600}",
    " ",
    "\t",
    ".",
    "..",
    "/",
    "\\",
    ":",
    "?",
    "\u{202e}",
    "\u{200b}",
    "\0",
    "\n",
    "CON",
    "nul",
    "COM1",
    ".txt",
    ".tar.gz",
    ".exe",
    "LPT\u{b9}",
    "_",
    "a-very-long-piece-of-a-name-that-somebody-chose-for-a-file",
];

fn stored(name: &str) {
    assert!(!name.is_empty() && name.len() <= 255);
    assert!(
        !name.starts_with(['.', ' ']) && !name.ends_with(['.', ' ']),
        "{name:?}"
    );
    assert!(
        !name
            .chars()
            .any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
    );
    assert!(!name.contains(['\u{202e}', '\u{200b}']));
    let stem = name.split('.').next().unwrap().trim_end().to_uppercase();
    assert!(
        !["CON", "NUL", "COM1", "LPT\u{b9}"].contains(&stem.as_str()),
        "{name:?}"
    );
}

#[test]
fn every_name_becomes_one_that_every_disk_takes() {
    hegel::Hegel::new(|tc: TestCase| {
        let raw: String = (0..below(&tc, 12))
            .map(|_| PIECES[below(&tc, PIECES.len())])
            .collect();
        tc.note(&format!("{raw:?}"));
        let name = clean_name(&raw);
        stored(&name);
        assert!(name.len() <= MAX_NAME_BYTES + 1);
        assert_eq!(clean_name(&name), name, "a clean name stays as it is");
        let mut seen = BTreeSet::from([name.clone()]);
        for n in 2..12 {
            let next = numbered_name(&name, n);
            stored(&next);
            assert!(seen.insert(next), "each number gives another name");
        }
    })
    .run();
}

#[test]
fn a_name_keeps_its_real_ending() {
    for (raw, clean) in [
        ("holiday.jpg", "holiday.jpg"),
        ("photo\u{202e}gpj.exe", "photogpj.exe"),
        ("../../.bashrc", "_._.._.bashrc"),
        (".profile", "_profile"),
        ("con.txt", "_con.txt"),
        ("a/b\\c:d.pdf", "a_b_c_d.pdf"),
        ("  . .", "file"),
        ("", "file"),
    ] {
        assert_eq!(clean_name(raw), clean, "{raw:?}");
    }
    let long = format!("{}.tar", "x".repeat(400));
    let name = clean_name(&long);
    assert!(name.ends_with("x.tar") && name.len() == MAX_NAME_BYTES);
    assert!(numbered_name(&name, 3).ends_with("x (3).tar"));
    assert_eq!(numbered_name("a.txt", 2), "a (2).txt");
    assert_eq!(numbered_name("a.txt", 1), "a.txt");
}

fn device(n: usize) -> DeviceId {
    DeviceId::from_bytes([n as u8 + 1; 32])
}
fn chat(n: usize) -> AudienceId {
    AudienceId::from_bytes([n as u8 + 1; 32])
}
fn file(chat_n: usize, hash: usize) -> FileId {
    FileId {
        chat: chat(chat_n),
        hash: BlobHash::from_bytes([hash as u8 + 1; 32]),
    }
}

/// The first file of each chat is a film, the others are pictures.
fn size(f: FileId) -> u64 {
    if f.hash == file(0, 0).hash {
        SMALL + 1
    } else {
        SMALL
    }
}

fn body(note: Note) -> Vec<u8> {
    let mut raw = Vec::new();
    minicbor::encode(note.encode(), &mut raw).unwrap();
    raw
}

#[test]
fn notes_survive_the_way_and_later_kinds_are_skipped() {
    let f = file(0, 1);
    for note in [
        Note::Want(f),
        Note::Answer(f, true),
        Note::Answer(f, false),
        Note::Enough(f),
    ] {
        assert_eq!(Note::decode(&body(note)).unwrap(), Some(note));
        // A field of a later version.
        let mut raw = body(note);
        assert_eq!(raw[0] & 0xe0, 0xa0);
        raw[0] += 1;
        raw.extend([0x17, 0xf5]);
        assert_eq!(Note::decode(&raw).unwrap(), Some(note));
        for cut in 0..raw.len() {
            assert!(Note::decode(&raw[..cut]).is_err());
        }
    }
    assert_eq!(Note::decode(&[0xa1, 0x00, 0x18, 0x2a]).unwrap(), None);
    assert!(
        Note::decode(&[0xa1, 0x00, 0x00]).is_err(),
        "a question for nothing"
    );
}

#[test]
fn a_repeated_note_moves_behind_what_came_between() {
    let (f, g) = (file(0, 0), file(0, 1));
    let mut out = Outbox::default();
    for note in [
        Note::Answer(f, true),
        Note::Want(f),
        Note::Want(g),
        Note::Answer(f, false),
        Note::Enough(f),
        Note::Answer(g, true),
    ] {
        out.push(note);
    }
    out.drop_answer(g);
    assert_eq!(out.len(), 3);
    let sent: Vec<_> = std::iter::from_fn(|| out.pop()).collect();
    assert_eq!(
        sent,
        [Note::Want(g), Note::Answer(f, false), Note::Enough(f)]
    );
    assert!(out.is_empty());
}

/// A peer that asks and never reads costs a bounded amount of memory.
#[test]
fn a_peer_cannot_make_us_hold_more_than_its_open_questions() {
    let mut world = World::new();
    world.connect(0, 1);
    let link = world.links[&(0, 1)].0;
    let state = &mut world.devices[0].state;
    let numbered = |n: usize| FileId {
        chat: chat(0),
        hash: BlobHash::from_bytes(*blake3::hash(&n.to_be_bytes()).as_bytes()),
    };
    for n in 0..4 * MAX_OPEN {
        assert!(state.note(link, Note::Want(numbered(n))));
        assert!(state.note(link, Note::Enough(numbered(n))));
    }
    assert_eq!(state.unsent(link), 0);
    let mut n = 0;
    while n < 4 * MAX_OPEN && state.note(link, Note::Want(numbered(n))) {
        n += 1;
        assert!(
            state.note(link, Note::Want(numbered(0))),
            "a repeat is free"
        );
    }
    assert_eq!(n, 2 * MAX_OPEN);
    assert_eq!(state.unsent(link), n);
}

/// Neither side ever has more open than the other allows, in any order of
/// clicks and with any delay on the way.
#[test]
fn many_wanted_files_stay_within_the_limit() {
    let mut world = World::new();
    world.rights.0 = (0..2).map(|n| (device(n), chat(0))).collect();
    for n in 0..2 {
        world.devices[n].state.set_access(world.rights.clone());
    }
    world.connect(0, 1);
    let files: Vec<_> = (0..MAX_OPEN + 10)
        .map(|n| FileId {
            chat: chat(0),
            hash: BlobHash::from_bytes(*blake3::hash(&n.to_be_bytes()).as_bytes()),
        })
        .collect();
    let all: Vec<_> = files.iter().map(|&f| (f, 1)).collect();
    let state = &mut world.devices[0].state;
    state.set_wanted(all.clone());
    state.set_wanted(all[10..].to_vec());
    state.set_wanted(all.clone());
    world.devices[1].here = files.iter().copied().collect();
    let here = world.devices[1].here.clone();
    world.devices[1].state.set_here(here);
    while world.carry(0, 1) | world.carry(1, 0) {}
    // Each one that arrives makes room for the next question.
    let mut wanted = all;
    while !wanted.is_empty() {
        let fetch = world.devices[0].state.next_fetch().unwrap();
        let state = &mut world.devices[0].state;
        state.finished(fetch.link.peer, Outcome::Done);
        wanted.retain(|w| w.0 != fetch.file);
        if wanted.len() < 20 || wanted.len().is_multiple_of(512) {
            state.set_wanted(wanted.clone());
            while world.carry(0, 1) | world.carry(1, 0) {}
        }
    }
}

const DEVICES: usize = 3;
const CHATS: usize = 2;
const HASHES: usize = 2;

#[derive(Clone, Default)]
struct Rights(BTreeSet<(DeviceId, AudienceId)>);

impl Access for Rights {
    fn reads(&self, device: DeviceId, chat: AudienceId) -> bool {
        self.0.contains(&(device, chat))
    }

    fn devices(&self) -> Vec<DeviceId> {
        self.0.iter().map(|r| r.0).collect()
    }
}

struct Device {
    state: Exchange<Rights>,
    here: BTreeSet<FileId>,
    wanted: Vec<(FileId, u64)>,
    known: Rights,
    running: Option<Fetch>,
}

/// Devices whose Links lose nothing in order, as the product's do.
struct World {
    devices: Vec<Device>,
    rights: Rights,
    links: BTreeMap<(usize, usize), (LinkId, VecDeque<Note>)>,
    /// How often in a row a connection of the first device to the second
    /// ended without a byte, for a file.
    failed: BTreeMap<(usize, usize, FileId), u8>,
}

impl World {
    fn new() -> Self {
        let devices = (0..DEVICES)
            .map(|n| Device {
                state: Exchange::new(device(n), Rights::default()),
                here: BTreeSet::new(),
                wanted: Vec::new(),
                known: Rights::default(),
                running: None,
            })
            .collect();
        Self {
            devices,
            rights: Rights::default(),
            links: BTreeMap::new(),
            failed: BTreeMap::new(),
        }
    }

    /// Most devices read most chats and are linked, as in daily use.
    fn drawn(tc: &TestCase) -> Self {
        let mut world = Self::new();
        for at in 0..DEVICES {
            for c in (0..CHATS).filter(|_| below(tc, 4) != 0) {
                world.rights.0.insert((device(at), chat(c)));
            }
        }
        for at in 0..DEVICES {
            world.learn(at);
            for other in (0..at).filter(|_| below(tc, 4) != 0) {
                world.connect(at, other);
            }
        }
        world
    }

    fn connect(&mut self, a: usize, b: usize) {
        self.disconnect(a, b);
        for (from, to) in [(a, b), (b, a)] {
            let link = self.devices[from].state.link_up(device(to));
            self.links.insert((from, to), (link, VecDeque::new()));
        }
    }

    fn disconnect(&mut self, a: usize, b: usize) {
        for (from, to) in [(a, b), (b, a)] {
            if let Some((handle, _)) = self.links.remove(&(from, to)) {
                self.devices[from].state.link_down(handle);
            }
            self.failed
                .retain(|&(at, giver, _), _| (at, giver) != (from, to));
        }
    }

    /// A device gives exactly what it has in a chat that, as far as it knows,
    /// both may read, and only over a Link.
    fn check_gives(&self) {
        for (n, d) in self.devices.iter().enumerate() {
            for asker in (0..DEVICES).filter(|&a| a != n) {
                for hash in (0..HASHES).map(|h| file(0, h).hash) {
                    let may = self.links.contains_key(&(n, asker))
                        && d.here.iter().any(|f| {
                            let reads = |n| d.known.reads(device(n), f.chat);
                            f.hash == hash && reads(n) && reads(asker)
                        });
                    assert_eq!(d.state.gives(device(asker), hash), may);
                }
            }
        }
    }

    /// Hand one note to the wire and take one off it.
    fn carry(&mut self, from: usize, to: usize) -> bool {
        let Some((handle, wire)) = self.links.get_mut(&(from, to)) else {
            return false;
        };
        if let Some(note) = self.devices[from].state.outgoing(*handle) {
            wire.push_back(note);
            return true;
        }
        let Some(note) = wire.pop_front() else {
            return false;
        };
        let back = self.links[&(to, from)].0;
        assert!(self.devices[to].state.note(back, note), "asks too much");
        true
    }

    fn number(&self, id: DeviceId) -> usize {
        (0..DEVICES).find(|&n| device(n) == id).unwrap()
    }

    fn start(&mut self, at: usize) -> bool {
        if self.devices[at].running.is_some() {
            return false;
        }
        let fetch = self.devices[at].state.next_fetch();
        self.devices[at].running = fetch;
        if let Some(fetch) = fetch {
            let sent = (at, self.number(fetch.link.peer), fetch.file);
            assert!(self.failed.get(&sent) < Some(&2), "dials without news");
        }
        fetch.is_some()
    }

    /// The end of a fetch as the giving device decides it now.
    fn end(&mut self, at: usize, broken: Option<bool>, starts: bool) -> bool {
        let Some(fetch) = self.devices[at].running.take() else {
            return false;
        };
        let giver = self.number(fetch.link.peer);
        let gives = self.devices[giver].state.gives(device(at), fetch.file.hash);
        let goes_on = self.devices[at].state.goes_on(fetch, starts);
        let wants = self.devices[at].wanted.iter().any(|w| w.0 == fetch.file);
        let known = &self.devices[at].known;
        let shared = [device(at), fetch.link.peer]
            .iter()
            .all(|&d| known.reads(d, fetch.file.chat));
        let has = self.devices[at].here.contains(&fetch.file);
        let reason = (wants || has) && shared;
        // Only a film stops while it has a reason, and only for a picture.
        let picture = self.devices[at].wanted.iter().any(|w| w.1 <= SMALL);
        let may_stop = starts && !has && fetch.size > SMALL && picture;
        assert!(goes_on == reason || reason && may_stop, "{fetch:?}");
        let outcome = match broken {
            _ if !goes_on || !self.devices[at].state.is_up(fetch.link) => Outcome::Cancelled,
            Some(progress) => Outcome::Lost { progress },
            None if !gives => Outcome::Refused,
            None => Outcome::Done,
        };
        self.devices[at].state.finished(fetch.link.peer, outcome);
        match outcome {
            Outcome::Lost { progress: false } => {
                *self.failed.entry((at, giver, fetch.file)).or_default() += 1;
            }
            Outcome::Done | Outcome::Lost { progress: true } => {
                self.failed.retain(|&(a, g, _), _| (a, g) != (at, giver));
            }
            Outcome::Refused | Outcome::OwnFault | Outcome::Cancelled | Outcome::Wrong => {}
        }
        if outcome == Outcome::Done {
            self.devices[at].wanted.retain(|w| w.0 != fetch.file);
            self.devices[at].here.insert(fetch.file);
            self.publish(at);
        }
        true
    }

    fn publish(&mut self, at: usize) {
        let d = &mut self.devices[at];
        d.state.set_wanted(d.wanted.clone());
        d.state.set_here(d.here.clone());
    }

    fn step(&mut self, tc: &TestCase) {
        let at = below(tc, DEVICES);
        let other = (at + 1 + below(tc, DEVICES - 1)) % DEVICES;
        let f = file(below(tc, CHATS), below(tc, HASHES));
        match below(tc, 11) {
            0 => self.connect(at, other),
            1 => self.disconnect(at, other),
            2 => {
                let right = (device(at), f.chat);
                if !self.rights.0.remove(&right) {
                    self.rights.0.insert(right);
                }
            }
            // Each device learns the news at its own time.
            3 => self.learn(at),
            4 => {
                self.devices[at].wanted.retain(|w| w.0 != f);
                if !self.devices[at].here.remove(&f) {
                    self.devices[at].here.insert(f);
                }
                self.publish(at);
            }
            5 | 6 => {
                let d = &mut self.devices[at];
                if d.here.contains(&f) {
                    return;
                }
                if let Some(n) = d.wanted.iter().position(|w| w.0 == f) {
                    d.wanted.remove(n);
                } else {
                    d.wanted.push((f, size(f)));
                }
                self.publish(at);
            }
            7 | 8 => {
                self.carry(at, other);
            }
            9 => {
                self.start(at);
            }
            10 => {
                let broken = [None, None, Some(true), Some(false)][below(tc, 4)];
                self.end(at, broken, below(tc, 4) > 0);
            }
            _ => unreachable!(),
        }
    }

    /// Everybody who may read a chat and has this file in it, and is linked.
    fn holder(&self, at: usize, f: FileId) -> bool {
        self.rights.reads(device(at), f.chat)
            && (0..DEVICES).any(|n| {
                self.links.contains_key(&(at, n))
                    && self.devices[n].here.contains(&f)
                    && self.rights.reads(device(n), f.chat)
            })
    }

    fn settle(&mut self) {
        for at in 0..DEVICES {
            self.learn(at);
        }
        loop {
            let mut more = false;
            for a in 0..DEVICES {
                for b in (0..DEVICES).filter(|&b| b != a) {
                    more |= self.carry(a, b);
                }
                more |= self.start(a) | self.end(a, None, true);
            }
            if !more {
                return;
            }
        }
    }

    fn learn(&mut self, at: usize) {
        self.devices[at].known = self.rights.clone();
        self.devices[at].state.set_access(self.rights.clone());
    }
}

#[test]
fn a_file_comes_as_soon_as_somebody_can_give_it() {
    hegel::Hegel::new(|tc: TestCase| {
        let mut world = World::drawn(&tc);
        for _ in 0..below(&tc, 80) {
            world.step(&tc);
            world.check_gives();
        }
        world.settle();
        for at in 0..DEVICES {
            for &(f, _) in &world.devices[at].wanted {
                if world.holder(at, f) {
                    // Only connections that carry nothing can keep it away.
                    let mut failed = world.failed.iter();
                    assert!(
                        failed.any(|(&(a, _, g), &n)| (a, g) == (at, f) && n >= 2),
                        "a holder is linked and the file waits"
                    );
                    assert_eq!(world.devices[at].state.moment(f), Moment::Waiting);
                }
            }
        }
        // A click tries those again too.
        world.failed.clear();
        for d in &mut world.devices {
            d.state.retry();
        }
        world.settle();
        for at in 0..DEVICES {
            for &(f, _) in &world.devices[at].wanted {
                assert!(
                    !world.holder(at, f),
                    "a holder is linked and the file waits"
                );
                let shares = |n: usize| {
                    world.links.contains_key(&(at, n))
                        && world.rights.reads(device(at), f.chat)
                        && world.rights.reads(device(n), f.chat)
                };
                let reads = |n: usize| world.rights.reads(device(n), f.chat);
                let mut others = (0..DEVICES).filter(|&n| n != at && reads(n));
                let expected = if reads(at) && others.all(shares) {
                    Moment::NobodyLeft
                } else if (0..DEVICES).any(shares) {
                    Moment::NobodyHasIt
                } else {
                    Moment::NobodyOnline
                };
                assert_eq!(world.devices[at].state.moment(f), expected);
            }
        }
    })
    .settings(Settings::new().test_cases(2000))
    .run();
}

#[test]
fn a_film_steps_aside_for_a_picture_and_goes_on_after_it() {
    let mut world = World::new();
    let (film, picture, second) = (file(0, 0), file(0, 1), file(0, 2));
    for n in 0..DEVICES {
        world.rights.0.insert((device(n), film.chat));
    }
    for n in 0..DEVICES {
        world.learn(n);
    }
    world.connect(0, 1);
    let carry = |world: &mut World| while world.carry(0, 1) | world.carry(1, 0) {};
    world.devices[1].here.insert(film);
    world.publish(1);
    world.devices[0].wanted.push((film, size(film)));
    world.publish(0);
    carry(&mut world);
    let running = world.devices[0].state.next_fetch().unwrap();
    assert_eq!(running.file, film);

    // Nobody can give the picture yet, so the film goes on.
    world.devices[0].wanted.push((picture, size(picture)));
    world.publish(0);
    carry(&mut world);
    assert!(world.devices[0].state.goes_on(running, true));
    world.devices[1].here.insert(picture);
    world.publish(1);
    carry(&mut world);
    let state = &mut world.devices[0].state;
    assert!(
        state.goes_on(running, false),
        "for a picture that cannot start"
    );
    assert!(!state.goes_on(running, true));
    state.finished(running.link.peer, Outcome::Cancelled);
    let next = state.next_fetch().unwrap();
    assert_eq!(next.file, picture);
    assert_eq!(state.next_fetch(), None);
    world.devices[0].wanted.push((second, size(second)));
    world.publish(0);
    world.devices[1].here.insert(second);
    world.publish(1);
    carry(&mut world);
    let state = &mut world.devices[0].state;
    assert!(state.goes_on(next, true), "a picture does not step aside");
    world.devices[0].wanted.retain(|w| w.0 != picture);
    world.devices[0].here.insert(picture);
    let state = &mut world.devices[0].state;
    state.finished(next.link.peer, Outcome::Done);
    let next = state.next_fetch().unwrap();
    assert_eq!(next.file, second);
    state.finished(next.link.peer, Outcome::Done);
    assert_eq!(state.next_fetch().unwrap().file, film);
}

/// Two linked devices of a chat. The second has the file, the first wants it.
fn pair() -> (World, FileId) {
    let mut world = World::new();
    let f = file(0, 0);
    for n in 0..DEVICES {
        world.rights.0.insert((device(n), f.chat));
    }
    for n in 0..DEVICES {
        world.learn(n);
    }
    world.connect(0, 1);
    world.devices[1].here.insert(f);
    world.publish(1);
    world.devices[0].wanted.push((f, 1));
    world.publish(0);
    while world.carry(0, 1) | world.carry(1, 0) {}
    (world, f)
}

#[test]
fn a_wrong_source_is_left_until_its_next_link() {
    let (mut world, f) = pair();
    let fetch = world.devices[0].state.next_fetch().unwrap();
    assert_eq!(
        world.devices[0].state.moment(f),
        Moment::Fetching(device(1))
    );
    world.devices[0]
        .state
        .finished(fetch.link.peer, Outcome::Wrong);
    assert_eq!(world.devices[0].state.moment(f), Moment::Mismatch);
    let link = world.links[&(0, 1)].0;
    for yes in [false, true] {
        assert!(world.devices[0].state.note(link, Note::Answer(f, yes)));
        assert_eq!(world.devices[0].state.next_fetch(), None);
    }
    world.connect(0, 1);
    while world.carry(0, 1) | world.carry(1, 0) {}
    assert!(world.devices[0].state.next_fetch().is_some());
}

#[test]
fn a_silent_source_is_dialled_twice_and_then_left_until_news() {
    let news: [fn(&mut World, FileId); 4] = [
        |world, f| {
            let link = world.links[&(0, 1)].0;
            assert!(world.devices[0].state.note(link, Note::Answer(f, true)));
        },
        |world, _| world.devices[0].state.retry(),
        |world, _| {
            world.connect(0, 1);
            while world.carry(0, 1) | world.carry(1, 0) {}
        },
        |world, f| {
            // Another file came from there.
            let g = file(0, 1);
            world.devices[1].here.insert(g);
            world.publish(1);
            world.devices[0].wanted.push((g, 1));
            world.publish(0);
            while world.carry(0, 1) | world.carry(1, 0) {}
            let state = &mut world.devices[0].state;
            assert_eq!(state.next_fetch().unwrap().file, g);
            state.finished(device(1), Outcome::Done);
            assert_eq!(state.moment(f), Moment::Waiting);
        },
    ];
    for happens in news {
        let (mut world, f) = pair();
        for _ in 0..2 {
            let state = &mut world.devices[0].state;
            assert_eq!(state.next_fetch().unwrap().file, f);
            state.finished(device(1), Outcome::Lost { progress: false });
        }
        assert_eq!(world.devices[0].state.next_fetch(), None);
        assert_eq!(world.devices[0].state.moment(f), Moment::Waiting);
        happens(&mut world, f);
        assert_eq!(world.devices[0].state.next_fetch().unwrap().file, f);
    }
}

#[test]
fn a_fault_of_this_device_blames_nobody() {
    let (mut world, f) = pair();
    let state = &mut world.devices[0].state;
    for _ in 0..3 {
        assert_eq!(state.next_fetch().unwrap().file, f);
        state.finished(device(1), Outcome::OwnFault);
    }
}
