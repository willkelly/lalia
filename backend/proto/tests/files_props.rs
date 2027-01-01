//! Names of files, the notes about them, and who gives them to whom.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hegel::generators as gs;
use hegel::{Settings, TestCase};
use lalia_proto::files::{
    Access, Exchange, Fetch, FileId, LinkId, MAX_NAME_BYTES, MAX_OPEN, Moment, Note, Outbox,
    Outcome, SMALL, Turn, clean_name, numbered_name,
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
        assert!(name.len() <= MAX_NAME_BYTES);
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

/// All that turns the direction of a line or hides, by Unicode 16.
const TURNING: [char; 17] = [
    '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200b}', '\u{2060}', '\u{feff}', '\u{2028}',
    '\0',
];

/// So `exe` never looks like `mkv`: what is shown and saved ends as the name
/// that was sent, and nothing in it turns the line.
#[test]
fn any_name_ends_as_it_was_sent() {
    hegel::Hegel::new(|tc: TestCase| {
        let mut raw: String = tc.draw(gs::text().max_size(300));
        let mut ending = String::from(".");
        raw.push('.');
        for _ in 0..=below(&tc, 20) {
            if below(&tc, 2) == 0 {
                raw.push(TURNING[below(&tc, TURNING.len())]);
            }
            let letter = ['e', 'x', 'm', 'k', 'v', '7', '\u{5d0}', '\u{627}'][below(&tc, 8)];
            raw.push(letter);
            // Longer than any ending that a system knows.
            if ending.len() + letter.len_utf8() > 32 {
                raw.pop();
                break;
            }
            ending.push(letter);
        }
        if below(&tc, 2) == 0 {
            raw.push(TURNING[below(&tc, TURNING.len())]);
        }
        tc.note(&format!("{raw:?}"));
        let name = clean_name(&raw);
        assert!(!name.contains(TURNING), "{name:?}");
        // Nothing before the dot: that name would be hidden.
        if name != format!("_{}", &ending[1..]) {
            assert!(name.ends_with(&ending), "{name:?}");
            assert!(numbered_name(&name, 7).ends_with(&ending));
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
    let stem = "x".repeat(174);
    let cut = clean_name(&format!("{stem}..{}", "y".repeat(40)));
    assert_eq!(cut, format!("{stem}.{}", "y".repeat(24)));
    let device = clean_name(&format!("CON.{}", "y".repeat(196)));
    assert_eq!(device, format!("_CON.{}", "y".repeat(195)));
    for name in [cut, device] {
        assert_eq!(clean_name(&name), name);
    }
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

fn turn(tc: &TestCase) -> Turn {
    [
        Turn::First,
        Turn::Chosen,
        Turn::Followed,
        Turn::Watched,
        Turn::House,
        Turn::Waiting(Reverse(1)),
        Turn::Waiting(Reverse(2)),
    ][below(tc, 7)]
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

/// A peer that asks and never reads costs a bounded amount of memory, however
/// often our disk stops and goes on: for each open question one answer and one
/// note about the disk, and beside them one question of our own for each file
/// that we may ask for.
#[test]
fn a_peer_cannot_make_us_hold_more_than_its_open_questions() {
    let files: Vec<_> = (0..4 * MAX_OPEN)
        .map(|n| FileId {
            chat: chat(0),
            hash: BlobHash::from_bytes(*blake3::hash(&n.to_be_bytes()).as_bytes()),
        })
        .collect();
    hegel::Hegel::new(|tc: TestCase| {
        let mut world = World::new();
        world.rights.0 = (0..2).map(|n| (device(n), chat(0))).collect();
        world.devices[0].state.set_access(world.rights.clone());
        world.connect(0, 1);
        let link = world.links[&(0, 1)].0;
        let state = &mut world.devices[0].state;
        // What happens to one file after the other, over and over.
        let steps: Vec<_> = (0..1 + below(&tc, 6)).map(|_| below(&tc, 5)).collect();
        // Some of them are not here, so our disk says nothing about them.
        let every = 1 + below(&tc, 3);
        let here = files.iter().copied().enumerate();
        let here: BTreeSet<_> = here.filter(|(n, _)| n % every == 0).map(|f| f.1).collect();
        state.set_here(here.clone());
        if below(&tc, 2) == 1 {
            state.set_wanted(files.iter().map(|&f| (f, 1, Turn::First)).collect());
        }
        let own = state.unsent(link);
        assert!(own <= MAX_OPEN);
        let (mut asked, mut disk) = (BTreeSet::new(), BTreeSet::new());
        let mut full = 0;
        for (n, &file) in files.iter().enumerate() {
            // A note about the disk looks at all questions, so only some, and
            // all that come near the limit.
            let drawn = n % 64 == 0 || asked.len().abs_diff(2 * MAX_OPEN) < 20 && n % 16 == 0;
            let steps = if drawn { steps.as_slice() } else { &[] };
            if asked.len() == 2 * MAX_OPEN {
                let unsent = state.unsent(link);
                for again in [asked.first(), asked.last()].into_iter().flatten() {
                    assert!(state.note(link, Note::Want(*again)), "a repeat is free");
                }
                assert_eq!(state.unsent(link), unsent, "a repeat adds nothing");
                full += 1;
            }
            for step in [0].iter().chain(steps) {
                match step {
                    0 | 1 => {
                        let taken = state.note(link, Note::Want(file));
                        let may = asked.contains(&file) || asked.len() < 2 * MAX_OPEN;
                        assert_eq!(taken, may, "question {n}");
                        if taken {
                            asked.insert(file);
                        }
                    }
                    2 | 3 => {
                        state.say_disk(device(1), file.hash, *step == 2);
                        if asked.contains(&file) && here.contains(&file) {
                            disk.insert(file);
                        }
                    }
                    _ => {
                        assert!(state.note(link, Note::Enough(file)));
                        asked.remove(&file);
                        disk.remove(&file);
                    }
                }
            }
            assert!(asked.len() <= 2 * MAX_OPEN && disk.is_subset(&asked));
            assert_eq!(
                state.unsent(link),
                own + asked.len() + disk.len(),
                "after file {n}"
            );
        }
        assert!(full > 0, "the limit was never reached");
        for &file in &files {
            assert!(state.note(link, Note::Enough(file)));
        }
        assert_eq!(state.unsent(link), own);
    })
    .settings(Settings::new().test_cases(15))
    .run();
}

#[test]
fn a_question_reopened_before_its_close_was_sent_gets_another_answer() {
    let (mut world, film) = pair();
    world.connect(0, 1);
    let link = world.links[&(0, 1)].0;
    let back = world.links[&(1, 0)].0;
    let (viewer, giver) = world.devices.split_at_mut(1);
    let state = &mut viewer[0].state;
    let giver = &mut giver[0].state;
    let play = || vec![(film, SMALL + 1, Turn::Waiting(Reverse(1)))];
    // The peer hears the first Want. Its answer arrives during the gap.
    assert!(giver.note(back, state.outgoing(link).unwrap()));
    state.set_wanted(vec![]);
    assert!(state.note(link, giver.outgoing(back).unwrap()));
    state.set_wanted(play());
    assert_eq!(state.next_fetch(|_| false), None);
    let again = state.outgoing(link).unwrap();
    assert_eq!(again, Note::Want(film));
    assert!(giver.note(back, again));
    assert_eq!(state.outgoing(link), None);
    assert!(state.note(link, giver.outgoing(back).unwrap()));
    assert_eq!(state.next_fetch(|_| false).unwrap().file, film);
    state.finished(link.peer, Outcome::Cancelled);

    // This time the second Want never goes out. The first still needs
    // its close. None of the other clicks reached the wire.
    state.set_wanted(vec![]);
    state.set_wanted(play());
    for click in 1_u8..=100 {
        let next = file(0, usize::from(click));
        let turn = Turn::Waiting(Reverse(u32::from(click)));
        state.set_wanted(vec![(next, SMALL + 1, turn)]);
        assert_eq!(state.unsent(link), 2);
    }
    state.set_wanted(vec![]);
    assert_eq!(state.outgoing(link), Some(Note::Enough(film)));
    assert_eq!(state.outgoing(link), None);
}

/// Keep an independent account of what the writer actually sent. Both
/// ends can change their minds any number of times between two sends.
#[test]
fn only_questions_the_peer_heard_need_a_close() {
    hegel::Hegel::new(|tc: TestCase| {
        let (mut world, first) = pair();
        let link = world.links[&(0, 1)].0;
        let state = &mut world.devices[0].state;
        let mut heard = BTreeSet::from([first]);
        let mut wanted = heard.clone();
        let mut theirs = BTreeSet::new();
        let send = |note, heard: &mut BTreeSet<_>, wanted: &BTreeSet<_>, theirs: &BTreeSet<_>| {
            match note {
                Note::Want(f) => {
                    assert!(wanted.contains(&f));
                    assert!(heard.is_subset(wanted), "a close was due first");
                    heard.insert(f);
                }
                Note::Enough(f) => assert!(!wanted.contains(&f) && heard.remove(&f)),
                Note::Answer(f, false) => assert!(theirs.contains(&f)),
                Note::Answer(_, true) | Note::Disk(..) => panic!("unexpected {note:?}"),
            }
        };
        for _ in 0..100 {
            let f = file(0, below(&tc, 8));
            match below(&tc, 6) {
                0 | 1 => {
                    if !wanted.remove(&f) {
                        wanted.insert(f);
                    }
                    state.set_wanted(wanted.iter().map(|&f| (f, 1, Turn::First)).collect());
                }
                2 => {
                    theirs.insert(f);
                    assert!(state.note(link, Note::Want(f)));
                }
                3 => {
                    theirs.remove(&f);
                    assert!(state.note(link, Note::Enough(f)));
                }
                _ => {
                    if let Some(note) = state.outgoing(link) {
                        send(note, &mut heard, &wanted, &theirs);
                    }
                }
            }
            let closes = heard.difference(&wanted).count();
            assert!(state.unsent(link) <= wanted.len() + theirs.len() + closes);
        }
        while let Some(note) = state.outgoing(link) {
            send(note, &mut heard, &wanted, &theirs);
        }
        assert_eq!(state.unsent(link), 0);
        assert_eq!(heard, wanted);
    })
    .run();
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
    let all: Vec<_> = files.iter().map(|&f| (f, 1, Turn::First)).collect();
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
        let fetch = world.devices[0].state.next_fetch(|_| false).unwrap();
        let state = &mut world.devices[0].state;
        state.finished(fetch.link.peer, Outcome::Done);
        wanted.retain(|w| w.0 != fetch.file);
        if wanted.len() < 20 || wanted.len().is_multiple_of(512) {
            state.set_wanted(wanted.clone());
            while world.carry(0, 1) | world.carry(1, 0) {}
        }
    }
}

#[test]
fn a_player_can_ask_even_when_every_question_is_taken() {
    let (mut world, first) = pair();
    let link = world.links[&(0, 1)].0;
    let state = &mut world.devices[0].state;
    let running = state.next_fetch(|_| false).unwrap();
    let mut wanted = vec![(first, 1, Turn::Followed)];
    for n in 1..MAX_OPEN {
        let hash = BlobHash::from_bytes(*blake3::hash(&n.to_be_bytes()).as_bytes());
        wanted.push((
            FileId {
                chat: first.chat,
                hash,
            },
            1,
            Turn::First,
        ));
    }
    state.set_wanted(wanted.clone());
    for &(file, ..) in &wanted[1..] {
        assert_eq!(state.outgoing(link), Some(Note::Want(file)));
    }
    let film = file(0, 4);
    wanted.push((film, SMALL + 1, Turn::Waiting(Reverse(2))));
    state.set_wanted(wanted.clone());
    let displaced = wanted[MAX_OPEN - 1].0;
    assert_eq!(state.outgoing(link), Some(Note::Enough(displaced)));
    assert_eq!(state.outgoing(link), Some(Note::Want(film)));
    assert_eq!(state.outgoing(link), None);
    assert!(state.goes_on(running, true), "no answer yet");
    assert!(state.note(link, Note::Answer(film, true)));
    assert!(!state.goes_on(running, true));
    state.finished(link.peer, Outcome::Cancelled);
    assert_eq!(state.next_fetch(|_| false).unwrap().file, film);
    state.finished(link.peer, Outcome::Wrong);
    assert_eq!(state.outgoing(link), Some(Note::Enough(film)));
    state.set_wanted(wanted);
    assert_eq!(state.outgoing(link), Some(Note::Want(displaced)));
    assert_eq!(state.outgoing(link), None);
    assert!(state.note(link, Note::Answer(film, true)));
    assert_eq!(state.moment(film), Moment::Mismatch);
    assert_eq!(state.next_fetch(|_| false).unwrap().file, first);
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

#[test]
fn races_have_one_writer_per_hash_and_one_fetch_per_device() {
    hegel::Hegel::new(|tc: TestCase| {
        let rights = Rights(
            (0..=4)
                .flat_map(|n| [chat(0), chat(1)].map(|c| (device(n), c)))
                .collect(),
        );
        let mut state = Exchange::new(device(0), rights);
        let files = [file(0, 1), file(1, 1), file(0, 2), file(0, 0)];
        state.set_wanted(files.map(|f| (f, size(f), Turn::First)).to_vec());
        let links = [1, 2, 2, 3, 4].map(|n| state.link_up(device(n)));
        let mut dials = Vec::<Fetch>::new();
        let mut writers = BTreeMap::new();
        let mut cancelled = Vec::new();
        for _ in 0..60 {
            let link = links[below(&tc, links.len())];
            let f = files[below(&tc, files.len())];
            assert!(state.note(link, Note::Answer(f, true)));
            while let Some(dial) = state.next_fetch(|peer| peer == link.peer) {
                assert!(dials.iter().all(|d| d.link.peer != dial.link.peer));
                assert!(!writers.contains_key(&dial.file.hash));
                let mut same = dials.iter().filter(|d| d.file.hash == dial.file.hash);
                if let Some(other) = same.next() {
                    assert_eq!(other.file, dial.file);
                    assert!(dial.size <= SMALL && same.next().is_none());
                }
                if dial.size > SMALL {
                    writers.insert(dial.file.hash, dial);
                }
                dials.push(dial);
            }
            if dials.is_empty() {
                continue;
            }
            let at = below(&tc, dials.len());
            let dial = dials[at];
            let hash = dial.file.hash;
            if below(&tc, 2) == 0 {
                let wins = !cancelled.contains(&dial);
                assert_eq!(state.proved(dial), wins);
                if wins {
                    assert_eq!(*writers.entry(hash).or_insert(dial), dial);
                    cancelled.extend(
                        dials
                            .iter()
                            .copied()
                            .filter(|d| d.file.hash == hash && *d != dial),
                    );
                }
            } else {
                state.finished(dial.link.peer, Outcome::Lost { progress: false });
                if writers.get(&hash) == Some(&dial) {
                    writers.remove(&hash);
                }
                dials.swap_remove(at);
            }
            for &d in &dials {
                assert_eq!(state.filling(d), writers.get(&d.file.hash) == Some(&d));
                if cancelled.contains(&d) {
                    assert!(!state.goes_on(d, false));
                }
            }
        }
    })
    .run();
}

#[test]
fn only_the_first_proof_can_fill_a_small_file() {
    let f = file(0, 0);
    let rights = Rights((0..=3).map(|n| (device(n), f.chat)).collect());
    for size in [0, 30_000, SMALL, SMALL + 1] {
        for winner in 0..2 {
            for saved in [false, true] {
                let mut state = Exchange::new(device(0), rights.clone());
                state.set_wanted(vec![(f, size, Turn::First)]);
                for n in [1, 2, 2, 3] {
                    let link = state.link_up(device(n));
                    assert!(state.note(link, Note::Answer(f, true)));
                }
                let mut next = || state.next_fetch(|peer| peer == device(2));
                let first = next().unwrap();
                assert_eq!(first.link.peer, device(2));
                if size > SMALL {
                    assert_eq!(next(), None);
                    assert!(state.filling(first));
                    continue;
                }
                let pair = [first, next().unwrap()];
                assert_eq!(pair[1].link.peer, device(1));
                assert_eq!(next(), None);
                assert_eq!(state.moment(f), Moment::Fetching(first.link.peer));
                let (a, b) = (pair[winner], pair[1 - winner]);
                assert!(state.proved(a));
                assert!(!state.proved(b));
                assert!(!state.goes_on(b, true));
                assert_eq!(state.running(), 1);
                assert_eq!(state.moment(f), Moment::Fetching(a.link.peer));
                if saved {
                    state.saves(a.link.peer);
                    state.set_here([f].into());
                    state.finished(a.link.peer, Outcome::Done);
                }
                assert!(!state.filling(b));
                assert!(!state.proved(b));
                state.finished(b.link.peer, Outcome::Cancelled);
                assert_eq!(state.next_fetch(|_| false), None);
                assert_eq!(state.filling(a), !saved);
                if !saved {
                    state.finished(a.link.peer, Outcome::Lost { progress: false });
                    // Even a direct path does not put Failed before a fresh Yes.
                    let again = state.next_fetch(|peer| peer == a.link.peer).unwrap();
                    assert_eq!(again.link.peer, b.link.peer);
                }
            }
        }
    }
}

#[test]
fn a_later_yes_can_help_but_another_chat_cannot() {
    let (f, alias, g) = (file(0, 0), file(1, 0), file(0, 1));
    let rights = Rights(
        (0..=3)
            .flat_map(|n| [f.chat, alias.chat].map(|c| (device(n), c)))
            .collect(),
    );
    let mut state = Exchange::new(device(0), rights);
    state.set_wanted([f, alias, g].map(|f| (f, 30_000, Turn::First)).to_vec());
    let [a, b, c] = [1, 2, 3].map(|n| state.link_up(device(n)));
    assert!(state.note(a, Note::Answer(f, true)));
    let first = state.next_fetch(|_| false).unwrap();
    assert!(state.note(b, Note::Answer(alias, true)));
    assert_eq!(state.next_fetch(|_| false), None);
    assert!(state.note(b, Note::Answer(f, true)));
    assert!(state.note(b, Note::Answer(g, true)));
    assert_eq!(state.next_fetch(|_| false).unwrap().file, g);
    assert!(state.note(c, Note::Answer(f, true)));
    let second = state.next_fetch(|_| false).unwrap();
    assert_eq!(second.link, c);
    state.finished(first.link.peer, Outcome::Wrong);
    assert!(state.proved(second));
    assert_eq!(state.moment(f), Moment::Fetching(c.peer));
}

struct Device {
    state: Exchange<Rights>,
    here: BTreeSet<FileId>,
    wanted: Vec<(FileId, u64, Turn)>,
    wished: BTreeSet<(DeviceId, FileId)>,
    known: Rights,
    running: Option<Fetch>,
    /// All bytes of it are here, and only the row is missing. From then on
    /// it needs nobody.
    saves: bool,
}

/// Devices whose Links lose nothing in order, as the product's do.
struct World {
    devices: Vec<Device>,
    rights: Rights,
    links: BTreeMap<(usize, usize), (LinkId, VecDeque<Note>)>,
    /// How often in a row a connection of the first device to the second
    /// ended without a byte, for a file.
    failed: BTreeMap<(usize, usize, FileId), u8>,
    /// Ends of fetches that are easily never drawn.
    ends: BTreeMap<&'static str, usize>,
}

impl World {
    fn new() -> Self {
        let devices = (0..DEVICES)
            .map(|n| Device {
                state: Exchange::new(device(n), Rights::default()),
                here: BTreeSet::new(),
                wanted: Vec::new(),
                wished: BTreeSet::new(),
                known: Rights::default(),
                running: None,
                saves: false,
            })
            .collect();
        Self {
            devices,
            rights: Rights::default(),
            links: BTreeMap::new(),
            failed: BTreeMap::new(),
            ends: BTreeMap::new(),
        }
    }

    /// Most devices read most chats and are linked, and files are here or
    /// wanted, as in daily use.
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
            for n in 0..CHATS * HASHES {
                let f = file(n / HASHES, n % HASHES);
                match below(tc, 3) {
                    0 => {}
                    1 => world.devices[at].wanted.push((f, size(f), turn(tc))),
                    _ => {
                        world.devices[at].here.insert(f);
                    }
                }
            }
            world.publish(at);
        }
        // Fetches already run in half of the histories.
        if below(tc, 2) == 1 {
            let pairs = |n| (n / DEVICES, n % DEVICES);
            while (0..DEVICES * DEVICES)
                .map(pairs)
                .any(|(a, b)| world.carry(a, b))
            {}
            for at in 0..DEVICES {
                world.start(at);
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
        let fetch = self.devices[at].state.next_fetch(|_| false);
        self.devices[at].running = fetch;
        if let Some(fetch) = fetch {
            let mut wanted = self.devices[at].wanted.iter();
            assert!(wanted.any(|w| w.0 == fetch.file), "a wish is no download");
            let sent = (at, self.number(fetch.link.peer), fetch.file);
            assert!(self.failed.get(&sent) < Some(&2), "dials without news");
            assert!(
                self.devices[at].state.goes_on(fetch, true),
                "starts what it ends at once: {fetch:?}"
            );
        }
        fetch.is_some()
    }

    /// The last byte has come. The giver may go away before the row is saved.
    fn all_came(&mut self, at: usize) {
        let Some(fetch) = self.devices[at].running else {
            return;
        };
        let giver = self.number(fetch.link.peer);
        if self.devices[at].state.is_up(fetch.link)
            && self.devices[giver].state.gives(device(at), fetch.file.hash)
        {
            self.devices[at].saves = true;
            self.devices[at].state.saves(fetch.link.peer);
        }
    }

    /// The end of a fetch as the giving device decides it now.
    fn end(&mut self, at: usize, broken: Option<bool>, starts: bool) -> bool {
        let Some(fetch) = self.devices[at].running.take() else {
            return false;
        };
        let giver = self.number(fetch.link.peer);
        let gives = self.devices[giver].state.gives(device(at), fetch.file.hash);
        let saves = std::mem::take(&mut self.devices[at].saves);
        let goes_on = self.devices[at].state.goes_on(fetch, starts);
        let wants = self.devices[at].wanted.iter().any(|w| w.0 == fetch.file);
        let known = &self.devices[at].known;
        let shared = [device(at), fetch.link.peer]
            .iter()
            .all(|&d| known.reads(d, fetch.file.chat));
        let has = self.devices[at].here.contains(&fetch.file);
        // What is here by another way needs no fetch.
        let reason = (if has { saves } else { wants }) && shared;
        if has && !saves {
            *self.ends.entry("it came another way").or_default() += 1;
        }
        if saves && !self.devices[at].state.is_up(fetch.link) {
            let end = self.ends.entry("the giver went away before it was saved");
            *end.or_default() += 1;
        }
        // It stops while it has a reason only for one that goes before it.
        let place = |w: &(FileId, u64, Turn)| match (w.2, w.1 > SMALL) {
            (Turn::Waiting(Reverse(n)), _) => (0, u32::MAX - n),
            (Turn::First, false) => (1, 0),
            (Turn::Watched, _) => (2, 0),
            (Turn::First, true) => (3, 0),
            (Turn::Chosen, large) => (4, u32::from(large)),
            (Turn::House, _) => (5, 0),
            (Turn::Followed, large) => (6, u32::from(large)),
        };
        let wanted = &self.devices[at].wanted;
        let mine = wanted.iter().find(|w| w.0 == fetch.file).map(place);
        let earlier = wanted.iter().any(|w| Some(place(w)) < mine);
        let may_stop = starts && !has && earlier;
        assert!(goes_on == reason || reason && may_stop, "{fetch:?}");
        let outcome = match broken {
            _ if !goes_on => Outcome::Cancelled,
            _ if saves => Outcome::Done,
            _ if !self.devices[at].state.is_up(fetch.link) => Outcome::Cancelled,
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
        d.state.set_wished(d.wished.clone());
        d.state.set_here(d.here.clone());
    }

    fn step(&mut self, tc: &TestCase) {
        let at = below(tc, DEVICES);
        // Much of what matters happens to a fetch that runs.
        let running = self.devices[at].running.filter(|_| below(tc, 2) == 1);
        let (other, f) = if let Some(fetch) = running {
            (self.number(fetch.link.peer), fetch.file)
        } else {
            let other = (at + 1 + below(tc, DEVICES - 1)) % DEVICES;
            (other, file(below(tc, CHATS), below(tc, HASHES)))
        };
        match below(tc, 13) {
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
                    d.wanted.push((f, size(f), turn(tc)));
                }
                self.publish(at);
            }
            // Often a whole question and its answer.
            7 | 8 => {
                for _ in 0..below(tc, 8) {
                    if !self.carry(at, other) {
                        self.carry(other, at);
                    }
                }
            }
            9 => {
                self.start(at);
            }
            10 => {
                let broken = [None, None, Some(true), Some(false)][below(tc, 4)];
                self.end(at, broken, below(tc, 4) > 0);
            }
            11 => {
                self.all_came(at);
                if below(tc, 2) == 1 {
                    self.disconnect(at, other);
                }
            }
            // Also what is wanted, and what the other one has.
            12 => {
                let wish = (device(other), f);
                let wished = &mut self.devices[at].wished;
                if !wished.remove(&wish) {
                    wished.insert(wish);
                }
                self.publish(at);
            }
            _ => unreachable!(),
        }
    }

    /// Whom this device sees waiting for a file that it has not got.
    fn check_missed(&self, at: usize) {
        let mut missed = Vec::new();
        for n in (0..DEVICES).filter(|&n| self.links.contains_key(&(n, at))) {
            let Device { wished, wanted, .. } = &self.devices[n];
            for f in (0..CHATS * HASHES).map(|m| file(m / HASHES, m % HASHES)) {
                let wants = wanted.iter().any(|w| w.0 == f);
                if (wants || wished.contains(&(device(at), f)))
                    && !self.devices[at].here.contains(&f)
                    && [n, at]
                        .iter()
                        .all(|&n| self.rights.reads(device(n), f.chat))
                {
                    missed.push((device(n), f));
                }
            }
        }
        let mut seen = self.devices[at].state.missed();
        seen.sort();
        missed.sort();
        assert_eq!(seen, missed);
    }

    /// This device learns of a loss of access before the asker does.
    /// The open question has not been withdrawn yet.
    fn lose_a_right(&mut self, at: usize) {
        let open = self.devices[at].state.missed();
        let Some((peer, file)) = open.first().copied() else {
            return;
        };
        for who in [peer, device(at)] {
            let right = (who, file.chat);
            assert!(self.rights.0.remove(&right));
            self.learn(at);
            self.check_missed(at);
            self.rights.0.insert(right);
            self.learn(at);
            self.check_missed(at);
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
    let mut ends = BTreeMap::new();
    hegel::Hegel::new(|tc: TestCase| {
        let mut world = World::drawn(&tc);
        for _ in 0..below(&tc, 80) {
            world.step(&tc);
            world.check_gives();
        }
        world.settle();
        for at in 0..DEVICES {
            world.check_missed(at);
            for &(f, ..) in &world.devices[at].wanted {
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
        for (end, n) in std::mem::take(&mut world.ends) {
            *ends.entry(end).or_insert(0) += n;
        }
        // A click tries those again too.
        world.failed.clear();
        for d in &mut world.devices {
            d.state.retry();
        }
        world.settle();
        for at in 0..DEVICES {
            for &(f, ..) in &world.devices[at].wanted {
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
        for at in 0..DEVICES {
            world.lose_a_right(at);
        }
    })
    .settings(Settings::new().test_cases(2000))
    .run();
    eprintln!("fetch-ends {ends:?}");
    assert_eq!(ends.len(), 2);
}

/// Somebody chose the file here, or the table was read before the last fetch
/// noted it. The device may never answer, and its other files must not wait.
#[test]
fn a_fetch_ends_when_its_file_came_another_way() {
    let mut world = World::new();
    let (first, second) = (file(0, 1), file(0, 2));
    world.rights.0 = (0..2).map(|n| (device(n), first.chat)).collect();
    world.learn(0);
    world.learn(1);
    world.connect(0, 1);
    world.devices[1].here = [first, second].into();
    world.publish(1);
    let both = [first, second].map(|f| (f, size(f), Turn::First)).to_vec();
    world.devices[0].state.set_wanted(both.clone());
    while world.carry(0, 1) | world.carry(1, 0) {}
    let state = &mut world.devices[0].state;
    let fetch = state.next_fetch(|_| false).unwrap();
    state.saves(fetch.link.peer);
    state.set_here([first].into());
    assert!(state.goes_on(fetch, true), "it is just ending");
    state.finished(fetch.link.peer, Outcome::Done);

    state.set_here(BTreeSet::new());
    state.set_wanted(both.clone());
    let again = state.next_fetch(|_| false).unwrap();
    assert_eq!(again.file, first);
    assert!(state.goes_on(again, true));
    state.set_here([first].into());
    state.set_wanted(both[1..].to_vec());
    assert!(!state.goes_on(again, true), "it is here without this fetch");
    state.finished(again.link.peer, Outcome::Cancelled);
    assert_eq!(state.next_fetch(|_| false).unwrap().file, second);
}

/// The rows and the store can disagree for a moment, or by a mistake. A fetch
/// that starts and ends for it at once would do so for ever.
#[test]
fn what_is_here_is_never_fetched_and_holds_up_nothing() {
    let mut world = World::new();
    let (film, picture) = (file(0, 0), file(0, 1));
    world.rights.0 = (0..2).map(|n| (device(n), film.chat)).collect();
    world.learn(0);
    world.learn(1);
    world.connect(0, 1);
    world.devices[1].here = [film, picture].into();
    world.publish(1);
    let state = &mut world.devices[0].state;
    state.set_wanted([film, picture].map(|f| (f, size(f), Turn::First)).to_vec());
    while world.carry(0, 1) | world.carry(1, 0) {}
    let state = &mut world.devices[0].state;
    state.set_here([picture].into());
    let fetch = state.next_fetch(|_| false).unwrap();
    assert_eq!(fetch.file, film, "fetches what is here");
    assert!(state.goes_on(fetch, true), "waits for what is here");
    state.finished(fetch.link.peer, Outcome::Cancelled);
    state.set_here([film, picture].into());
    assert_eq!(state.next_fetch(|_| false), None, "fetches what is here");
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
    world.devices[0]
        .wanted
        .push((film, size(film), Turn::First));
    world.publish(0);
    carry(&mut world);
    let running = world.devices[0].state.next_fetch(|_| false).unwrap();
    assert_eq!(running.file, film);

    // Nobody can give the picture yet, so the film goes on.
    world.devices[0]
        .wanted
        .push((picture, size(picture), Turn::First));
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
    let next = state.next_fetch(|_| false).unwrap();
    assert_eq!(next.file, picture);
    assert_eq!(state.next_fetch(|_| false), None);
    world.devices[0]
        .wanted
        .push((second, size(second), Turn::First));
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
    let next = state.next_fetch(|_| false).unwrap();
    assert_eq!(next.file, second);
    state.finished(next.link.peer, Outcome::Done);
    assert_eq!(state.next_fetch(|_| false).unwrap().file, film);
}

#[test]
fn only_a_newer_wait_interrupts_a_waiting_player() {
    let (mut world, older) = pair();
    let (newer, picture) = (file(0, 1), file(0, 2));
    let link = world.links[&(0, 1)].0;
    let state = &mut world.devices[0].state;
    let waiting = |click| Turn::Waiting(Reverse(click));
    let set = |state: &mut Exchange<Rights>, a, b| {
        state.set_wanted(vec![
            (older, SMALL + 1, a),
            (picture, SMALL, Turn::First),
            (newer, SMALL + 1, b),
        ]);
    };
    set(state, Turn::Watched, Turn::Watched);
    assert!(state.note(link, Note::Answer(picture, true)));
    let small = state.next_fetch(|_| false).unwrap();
    assert_eq!(small.file, picture);
    set(state, waiting(1), waiting(2));
    assert!(!state.goes_on(small, true));
    state.finished(link.peer, Outcome::Cancelled);
    let a = state.next_fetch(|_| false).unwrap();
    assert_eq!(a.file, older, "no source yet for the newer film");
    assert!(state.note(link, Note::Answer(newer, true)));
    assert!(state.goes_on(a, false));
    assert!(!state.goes_on(a, true));
    assert_eq!(
        state.next_fetch(|_| false),
        None,
        "still saving the first transfer"
    );
    state.finished(link.peer, Outcome::Cancelled);
    let b = state.next_fetch(|_| false).unwrap();
    assert_eq!(b.file, newer);
    set(state, Turn::Watched, waiting(2));
    set(state, waiting(1), waiting(2));
    assert!(state.goes_on(b, true), "the older player waits again");
    set(state, waiting(1), Turn::Watched);
    assert!(!state.goes_on(b, true));
    state.finished(link.peer, Outcome::Cancelled);
    let again = state.next_fetch(|_| false).unwrap();
    assert_eq!(again.file, older);
    set(state, Turn::Watched, Turn::Watched);
    assert!(!state.goes_on(again, true));
    state.finished(link.peer, Outcome::Cancelled);
    assert_eq!(state.next_fetch(|_| false).unwrap().file, picture);
}

#[test]
fn a_wait_only_interrupts_a_giver_that_can_help() {
    let (mut world, older) = pair();
    let (newer, alias) = (file(1, 1), file(0, 1));
    let mut rights = world.rights.clone();
    rights.0.extend((0..3).map(|n| (device(n), newer.chat)));
    let link = world.links[&(0, 1)].0;
    let state = &mut world.devices[0].state;
    let a = state.next_fetch(|_| false).unwrap();
    let other = state.link_up(device(2));
    state.set_access(rights.clone());
    state.set_wanted(vec![
        (older, a.size, Turn::Waiting(Reverse(1))),
        (newer, SMALL + 1, Turn::Waiting(Reverse(2))),
        (alias, SMALL + 1, Turn::Chosen),
    ]);
    assert!(state.note(link, Note::Answer(newer, false)));
    assert!(state.goes_on(a, true));
    assert!(state.note(other, Note::Answer(newer, true)));
    let b = state.next_fetch(|_| false).unwrap();
    assert_eq!((b.link, b.file), (other, newer));
    assert!(state.note(link, Note::Answer(newer, true)));
    assert!(state.note(link, Note::Answer(alias, true)));
    assert!(state.goes_on(a, true), "the other giver is feeding B");
    state.finished(link.peer, Outcome::Cancelled);
    let next = state.next_fetch(|_| false).unwrap();
    assert_eq!(
        (next.link, next.file),
        (a.link, a.file),
        "only one writer for both chats"
    );
    assert!(!state.proved(a), "the old dial cannot win a new attempt");
    let a = next;
    rights.0.remove(&(link.peer, newer.chat));
    state.set_access(rights.clone());
    state.finished(other.peer, Outcome::Cancelled);
    assert!(state.goes_on(a, true), "the giver lost the right");
    state.set_access(world.rights.clone());
    assert!(state.note(link, Note::Answer(newer, true)));
    assert!(state.goes_on(a, true), "a late answer after losing access");
    state.set_access(rights);
    assert!(state.note(other, Note::Answer(newer, true)));
    let next = state.next_fetch(|_| false).unwrap();
    assert_eq!((next.link, next.file), (b.link, b.file));
    let b = next;
    state.set_access(world.rights.clone());
    assert!(!state.goes_on(b, false), "access lost during the wait");
}

#[test]
fn what_nobody_clicked_on_waits_for_everything_else() {
    let (mut world, by_itself) = pair();
    let film = file(0, 0);
    let watched = file(0, 3);
    let picture = file(0, 4);
    let large = file(0, 5);
    let small = file(0, 6);
    let files = [file(0, 1), film, file(0, 2), watched, picture, large, small];
    assert!(size(film) > SMALL && by_itself == film);
    let (chosen, followed) = (files[0], files[2]);
    world.devices[0].wanted = vec![
        (followed, size(followed), Turn::Followed),
        (large, SMALL + 1, Turn::House),
        (small, SMALL, Turn::House),
        (chosen, size(chosen), Turn::Chosen),
        (film, size(film), Turn::First),
        (watched, SMALL + 1, Turn::Watched),
        (picture, SMALL, Turn::First),
    ];
    world.devices[1].here.extend(files);
    world.publish(0);
    world.publish(1);
    while world.carry(0, 1) | world.carry(1, 0) {}
    let device = &mut world.devices[0];
    let state = &mut device.state;
    for expected in [picture, watched, film, chosen, large, small, followed] {
        let fetch = state.next_fetch(|_| false).unwrap();
        assert_eq!(fetch.file, expected);
        assert!(state.goes_on(fetch, true), "nothing goes before it");
        state.finished(fetch.link.peer, Outcome::Done);
        device.wanted.retain(|w| w.0 != expected);
        state.set_wanted(device.wanted.clone());
    }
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
    world.devices[0].wanted.push((f, 1, Turn::First));
    world.publish(0);
    while world.carry(0, 1) | world.carry(1, 0) {}
    (world, f)
}

#[test]
fn a_wrong_source_is_left_until_its_next_link() {
    let (mut world, f) = pair();
    let fetch = world.devices[0].state.next_fetch(|_| false).unwrap();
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
        assert_eq!(world.devices[0].state.next_fetch(|_| false), None);
    }
    world.connect(0, 1);
    while world.carry(0, 1) | world.carry(1, 0) {}
    assert!(world.devices[0].state.next_fetch(|_| false).is_some());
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
            world.devices[0].wanted.push((g, 1, Turn::First));
            world.publish(0);
            while world.carry(0, 1) | world.carry(1, 0) {}
            let state = &mut world.devices[0].state;
            assert_eq!(state.next_fetch(|_| false).unwrap().file, g);
            state.finished(device(1), Outcome::Done);
            assert_eq!(state.moment(f), Moment::Waiting);
        },
    ];
    for happens in news {
        let (mut world, f) = pair();
        for _ in 0..2 {
            let state = &mut world.devices[0].state;
            assert_eq!(state.next_fetch(|_| false).unwrap().file, f);
            state.finished(device(1), Outcome::Lost { progress: false });
        }
        assert_eq!(world.devices[0].state.next_fetch(|_| false), None);
        assert_eq!(world.devices[0].state.moment(f), Moment::Waiting);
        happens(&mut world, f);
        assert_eq!(
            world.devices[0].state.next_fetch(|_| false).unwrap().file,
            f
        );
    }
}

#[test]
fn a_fault_of_this_device_blames_nobody() {
    let (mut world, f) = pair();
    let state = &mut world.devices[0].state;
    for _ in 0..3 {
        assert_eq!(state.next_fetch(|_| false).unwrap().file, f);
        state.finished(device(1), Outcome::OwnFault);
    }
}
