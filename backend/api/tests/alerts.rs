//! What the app is told to announce, on two devices of one member while
//! another member writes. The model knows only what was asked, and counts by
//! itself what came to a device after it was opened.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use hegel::{HealthCheck, TestCase, generators as gs};
use lalia_api::api::*;
use lalia_node::{AudienceId, MemberId, NetworkId, derive_personal_replica_id};
use tokio::runtime::Runtime;

const LIMIT: u32 = 200;
const NAME: &str = "Will Test";

#[derive(Debug)]
struct Post {
    id: String,
    chat: usize,
    text: String,
    /// By the other member.
    foreign: bool,
    /// It names the member or answers them.
    mentions: bool,
    deleted: bool,
}

#[derive(Clone, Copy)]
enum Way {
    Plain,
    Answer(usize),
    Poll,
}

/// What a device has of the member's settings. The other one can be closed
/// before it has told.
#[derive(Clone, Default)]
struct Known {
    read: BTreeSet<usize>,
    /// For the channel, for the private chat and for all channels: which
    /// action it was, and what the member chose.
    levels: [(u64, Option<AlertLevelDto>); 3],
}

struct Device {
    dir: PathBuf,
    id: u64,
    app: App,
    shows: u64,
    looking: Option<usize>,
    /// The posts of the last frame, and the numbers of its pages.
    seen: usize,
    /// The arrival of each window, and where its last row stands.
    pages: [(i64, Option<String>); 2],
    // Of this run:
    decided: usize,
    open: BTreeSet<usize>,
    numbers: [i64; 2],
    rings: u64,
}

struct World {
    _root: tempfile::TempDir,
    calls: Runtime,
    personal: String,
    /// A channel and a private chat.
    chats: [String; 2],
    mira: u64,
    mira_dir: PathBuf,
    /// A closed device keeps its folder.
    mine: [Result<Device, PathBuf>; 2],
    posts: Vec<Post>,
    known: [Known; 2],
    /// How many posts each device had when it was closed.
    held: [usize; 2],
    actions: u64,
}

fn pick(tc: &TestCase, len: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(len - 1))
}

fn bytes(hex: &str) -> [u8; 32] {
    hex::decode(hex).unwrap().try_into().unwrap()
}

fn audience(hex: &str) -> AudienceId {
    AudienceId::from_bytes(bytes(hex))
}

fn request(chat: &str, feature: FeatureDto) -> WindowRequestDto {
    WindowRequestDto {
        chat_id_hex: chat.to_owned(),
        feature,
        item: None,
        limit: LIMIT,
        at: None,
    }
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let dirs = ["laptop", "phone", "mira"].map(|name| root.path().join(name));
        let [laptop, phone, other] = dirs.clone().map(|d| d.to_str().unwrap().to_owned());
        let first = create_profile(laptop, NAME.into(), true).unwrap();
        let join = |dir: String, name: &str, member: Option<String>| {
            let network = export_join(first.session_id).unwrap();
            let request = prepare_join(dir.clone(), name.into(), member, network).unwrap();
            let join = admit_member_device(first.session_id, request).unwrap();
            open_joined_session(dir, join, true).unwrap()
        };
        let second = join(phone, NAME, Some(first.member_id_hex.clone()));
        let mira = join(other, "Mira", None);
        let owner = MemberId::from_bytes(bytes(&first.member_id_hex));
        let network = NetworkId::from_bytes(bytes(&first.network_id_hex));
        let personal = hex::encode(derive_personal_replica_id(network, owner).as_bytes());
        let ids = [first.session_id, second.session_id, mira.session_id];
        for [a, b] in [[0, 1], [0, 2], [1, 2]] {
            connect_sessions(ids[a], ids[b]).unwrap();
        }
        let direct = do_create_dm(ids[2], vec![first.member_id_hex.clone()]).unwrap();
        let chats = [first.default_chat_id_hex.clone(), direct.dm_id_hex];
        let [laptop, phone, mira_dir] = dirs;
        let mut world = Self {
            _root: root,
            calls: Runtime::new().unwrap(),
            personal,
            mira: ids[2],
            mira_dir,
            mine: [Err(laptop), Err(phone)],
            chats,
            posts: Vec::new(),
            known: Default::default(),
            held: [0; 2],
            actions: 0,
        };
        for (at, id) in ids.into_iter().take(2).enumerate() {
            world.opened(at, id);
        }
        // A person with two devices is reached there after a click.
        let private = [&world.chats[1], &world.personal];
        for (id, chats) in [
            (ids[0], &private[..]),
            (ids[1], &private),
            (ids[2], &private[..1]),
        ] {
            for chat in chats {
                world.until(id, &request(chat, FeatureDto::Chat), |_| true);
                let node = session_node(id).unwrap();
                for device in node.readers(audience(chat)).unwrap().waiting {
                    let device = hex::encode(device.as_bytes());
                    do_confirm_reader(id, (*chat).clone(), device).unwrap();
                }
            }
        }
        // Whoever has read one post of each device can read all.
        for from in ids {
            for chat in 0..2 {
                world.post(from, chat, ("", false), Way::Plain);
            }
        }
        world.settle();
        world
    }

    fn opened(&mut self, at: usize, id: u64) {
        let dir = self.mine[at].as_ref().err().unwrap().clone();
        self.mine[at] = Ok(Device {
            dir,
            id,
            app: App::open(id),
            shows: 0,
            looking: None,
            seen: 0,
            pages: [(0, None), (0, None)],
            decided: self.held[at],
            open: BTreeSet::new(),
            numbers: [0; 2],
            rings: 0,
        });
        self.show(at, None);
    }

    fn show(&mut self, at: usize, looking: Option<usize>) {
        let windows = self.chats.iter().map(|c| request(c, FeatureDto::Chat));
        let device = self.mine[at].as_mut().unwrap();
        device.shows += 1;
        device.looking = looking;
        let looking = looking.map(|chat| self.chats[chat].clone());
        show_windows(
            device.id,
            device.shows,
            windows.collect(),
            looking.into_iter().collect(),
        )
        .unwrap();
    }

    fn action(&mut self) -> String {
        self.actions += 1;
        format!("action-{}", self.actions)
    }

    fn post(&mut self, from: u64, chat: usize, (text, names): (&str, bool), way: Way) {
        let action = self.action();
        let text = format!("{text} {action}");
        let to = self.chats[chat].clone();
        let mut answers_us = false;
        let answer = match way {
            Way::Plain => do_send_post(from, to, action, text.clone(), None, vec![]),
            Way::Answer(n) => {
                answers_us = !self.posts[n].foreign;
                let reply = Some(self.posts[n].id.clone());
                do_send_post(from, to, action, text.clone(), reply, vec![])
            }
            Way::Poll => {
                let choices = ["yes", "no"].map(String::from).into();
                do_send_poll(from, to, action, text.clone(), choices, false)
            }
        }
        .unwrap();
        assert_eq!(answer.refusal, None);
        let foreign = from == self.mira;
        self.posts.push(Post {
            id: answer.item.unwrap(),
            chat,
            foreign,
            mentions: names || answers_us,
            text,
            deleted: false,
        });
    }

    /// The person chooses a level: for a chat, or for all channels.
    fn choose(&mut self, at: usize, of: usize, level: Option<AlertLevelDto>) {
        eprintln!("alerts level {level:?} of {of}");
        let (id, action) = (self.mine[at].as_ref().unwrap().id, self.action());
        let (personal, chat_id) = (self.personal.clone(), self.chats.get(of).cloned());
        let answer = do_set_alert(id, personal, chat_id, action, level).unwrap();
        assert_eq!(answer.refusal, None);
        self.known[at].levels[of] = (self.actions, level);
    }

    /// A channel begins with mentions, a private chat with everything.
    fn level(&self, at: usize, chat: usize) -> AlertLevelDto {
        let begins = if chat == 0 {
            self.known[at].levels[2]
                .1
                .unwrap_or(AlertLevelDto::Mentions)
        } else {
            AlertLevelDto::Everything
        };
        self.known[at].levels[chat].1.unwrap_or(begins)
    }

    fn calls(&self, at: usize, n: usize) -> bool {
        let post = &self.posts[n];
        self.unread(at, n)
            && match self.level(at, post.chat) {
                AlertLevelDto::Nothing => false,
                AlertLevelDto::Mentions => post.mentions,
                AlertLevelDto::Everything => true,
            }
    }

    fn unread(&self, at: usize, n: usize) -> bool {
        let post = &self.posts[n];
        post.foreign && !post.deleted && !self.known[at].read.contains(&n)
    }

    /// Until every open device holds all, without taking a frame.
    fn settle(&mut self) {
        let ids = || self.mine.iter().flatten().map(|d| d.id);
        for (chat, id) in self.chats.iter().enumerate() {
            let wanted: BTreeMap<_, _> = (self.posts.iter().filter(|p| p.chat == chat))
                .map(|p| (&p.id, (!p.deleted).then_some(&p.text)))
                .collect();
            for device in ids().chain([self.mira]) {
                self.until(device, &request(id, FeatureDto::Chat), |rows| {
                    let shown = rows.iter().map(|row| {
                        let text = row.body.chat.as_ref().map(|chat| &chat.text);
                        (&row.id, text.filter(|_| row.status == RowStatusDto::Shown))
                    });
                    shown.collect::<BTreeMap<_, _>>() == wanted
                });
            }
        }
        let settings = request(&self.personal, FeatureDto::Personal);
        let of = |id| {
            let window = read_window(id, &settings).unwrap();
            let rows = rows(&window).iter();
            rows.map(|r| (r.id.clone(), r.place))
                .collect::<BTreeSet<_>>()
        };
        // Only one device at a time changes a setting, so all is there once
        // both have the later one.
        if let [a, b] = ids().collect::<Vec<_>>()[..] {
            for (one, other) in [(a, b), (b, a)] {
                self.until(one, &settings, |_| {
                    of(one).is_superset(&newest(&of(one), &of(other)))
                });
            }
            let [mut one, other] = self.known.clone();
            one.read.extend(other.read);
            for (a, b) in one.levels.iter_mut().zip(other.levels) {
                if b.0 > a.0 {
                    *a = b;
                }
            }
            self.known = [one.clone(), one];
        }
    }

    fn until(&self, id: u64, window: &WindowRequestDto, done: impl Fn(&[ItemRowDto]) -> bool) {
        let mut state = session_node(id).unwrap().watch_state();
        loop {
            state.borrow_and_update();
            if read_window(id, window)
                .is_ok_and(|w| w.status.state == StateDto::Ready && done(rows(&w)))
            {
                return;
            }
            self.calls.block_on(state.changed()).unwrap();
        }
    }

    /// The device takes its frames, and the model decides what is new there.
    fn look(&mut self, at: usize) {
        let mut device = std::mem::replace(&mut self.mine[at], Err(PathBuf::new())).unwrap();
        let Some(frame) = device.app.settle() else {
            panic!("no frame");
        };
        let looking = device.looking;
        let mut called = [false; 2];
        for n in device.decided..self.posts.len() {
            let post = &self.posts[n];
            if self.calls(at, n) && looking != Some(post.chat) {
                device.open.insert(n);
                called[post.chat] = true;
            }
        }
        device.decided = self.posts.len();
        device
            .open
            .retain(|&n| self.calls(at, n) && looking != Some(self.posts[n].chat));

        let context = format!(
            "device {at}: {:?} at {:?} of {:?}",
            device.open, self.known[at].levels, self.posts
        );
        let of_channels = self.known[at].levels[2]
            .1
            .unwrap_or(AlertLevelDto::Mentions);
        assert_eq!(frame.channels.channel_alert, Some(of_channels));
        let mut alerts: Vec<_> = frame.alerts.chats.iter().collect();
        for (chat, &calls) in called.iter().enumerate() {
            let open: Vec<_> = (device.open.iter().filter(|&&n| self.posts[n].chat == chat))
                .map(|&n| &self.posts[n])
                .collect();
            let listed = (frame.channels.channels.iter())
                .find(|c| c.id_hex == self.chats[chat])
                .unwrap();
            let unread = (0..self.posts.len()).filter(|&n| self.posts[n].chat == chat);
            let unread = u32::try_from(unread.filter(|&n| self.unread(at, n)).count()).unwrap();
            assert_eq!(listed.unread_count, Some(unread), "{context}");
            assert_eq!(listed.own_alert, self.known[at].levels[chat].1);
            assert_eq!(listed.alert, Some(self.level(at, chat)));
            let found = alerts
                .iter()
                .position(|a| a.chat_id_hex == self.chats[chat]);
            assert_eq!(found.is_some(), !open.is_empty(), "{context}: {alerts:?}");
            let Some(alert) = found.map(|i| alerts.remove(i)) else {
                continue;
            };
            assert_eq!(alert.count as usize, open.len(), "{context}");
            assert!(alert.count <= unread);
            // Nobody writes at the same time here, so the last one is last.
            let last = open.last().unwrap();
            assert_eq!((&alert.item, &alert.text), (&last.id, &last.text));
            // The app puts the names of channels in, as in a row.
            let signs: Vec<_> = alert.channels.iter().map(|c| c.sign.as_str()).collect();
            let sign = "<#7>";
            let expected: &[&str] = if last.text.contains(sign) {
                &[sign]
            } else {
                &[]
            };
            assert_eq!(signs, expected, "{context}");
            assert!(last.id.starts_with(&alert.author_device_hex));
            assert_eq!(alert.author_device_hex.len(), 64);
            let before = std::mem::replace(&mut device.numbers[chat], alert.number);
            assert_eq!(alert.number > before, calls, "{context}");
            assert!(alert.number >= before);
        }
        assert!(alerts.is_empty(), "{alerts:?}");
        // All of it was there before the first of these frames.
        let rings = device.rings + u64::from(called.contains(&true));
        assert_eq!(frame.alerts.rings, rings, "{context}");
        device.rings = rings;
        device.seen = self.posts.len();
        device.pages = [0, 1].map(|chat| {
            let windows = frame.windows.iter();
            let mut page = windows.filter(|w| w.chat_id_hex == self.chats[chat]);
            let page = page.next().unwrap();
            (page.arrival, rows(page).last().map(|r| r.at.clone()))
        });
        self.mine[at] = Ok(device);
    }

    /// The person reads down to the end of what the device last showed.
    fn read(&mut self, at: usize, chat: usize) {
        let action = self.action();
        let device = self.mine[at].as_ref().unwrap();
        let (page, Some(last)) = device.pages[chat].clone() else {
            return;
        };
        let (personal, chat_id) = (self.personal.clone(), self.chats[chat].clone());
        let answer = do_mark_read(device.id, personal, chat_id, action, last, page);
        assert_eq!(answer.unwrap().refusal, None);
        let seen = device.seen;
        let read = (0..seen).filter(|&n| self.posts[n].chat == chat);
        self.known[at].read.extend(read);
    }

    /// The settings or a chat are prepared again, as after an update, with a
    /// new post in that chat. As long as that lasts nobody knows whether it is
    /// muted or already read, so the post waits for the next look.
    fn prepare_again(&mut self, at: usize, chat: usize, text: (&str, bool), settings: bool) {
        self.look(at);
        self.post(self.mira, chat, text, Way::Plain);
        self.settle();
        let mut device = std::mem::replace(&mut self.mine[at], Err(PathBuf::new())).unwrap();
        let node = session_node(device.id).unwrap();
        let prepared = if settings {
            &self.personal
        } else {
            &self.chats[chat]
        };
        let quiet = self.calls.block_on(node.pause_work());
        self.calls
            .block_on(node.rebuild(audience(prepared)))
            .unwrap();
        let frame = device.app.paused();
        let listed = frame.channels.channels.iter();
        let mut listed = listed.filter(|c| c.id_hex == self.chats[chat]);
        assert_eq!(listed.next().unwrap().unread_count, None);
        let mut alerts = frame.alerts.chats.iter();
        let alert = alerts.find(|a| a.chat_id_hex == self.chats[chat]);
        let number = device.numbers[chat];
        assert!(alert.is_none_or(|a| a.number == number), "{alert:?}");
        assert_eq!(frame.alerts.rings, device.rings, "rang before it is known");
        drop(quiet);
        let prepared = request(prepared, FeatureDto::Chat);
        self.until(device.id, &prepared, |_| true);
        self.mine[at] = Ok(device);
    }

    /// Whoever is open catches up with the other member once more.
    fn mira_was_alone(&mut self, chat: usize, text: (&str, bool)) {
        close_session(self.mira).unwrap();
        let dir = self.mira_dir.to_str().unwrap().to_owned();
        self.mira = open_local_session(dir, true).unwrap().session_id;
        self.post(self.mira, chat, text, Way::Plain);
        for id in self.mine.iter().flatten().map(|d| d.id) {
            connect_sessions(self.mira, id).unwrap();
        }
    }

    fn close(&mut self, at: usize) {
        let device = std::mem::replace(&mut self.mine[at], Err(PathBuf::new())).unwrap();
        close_session(device.id).unwrap();
        self.mine[at] = Err(device.dir);
        self.held[at] = self.posts.len();
    }

    fn reopen(&mut self, at: usize) {
        let dir = self.mine[at].as_ref().err().unwrap().to_str().unwrap();
        let id = open_local_session(dir.to_owned(), true).unwrap().session_id;
        self.opened(at, id);
        for other in self.mine.iter().flatten().map(|d| d.id).chain([self.mira]) {
            if other != id {
                connect_sessions(id, other).unwrap();
            }
        }
    }
}

/// Of each setting the later one.
fn newest(a: &BTreeSet<(String, i64)>, b: &BTreeSet<(String, i64)>) -> BTreeSet<(String, i64)> {
    let mut all = BTreeMap::new();
    for (id, place) in a.iter().chain(b) {
        let last = all.entry(id.clone()).or_insert(*place);
        *last = (*last).max(*place);
    }
    all.into_iter().collect()
}

impl Drop for World {
    fn drop(&mut self) {
        let mine = self.mine.iter().flatten().map(|d| d.id);
        for id in mine.chain([self.mira]) {
            drop(close_session(id));
        }
    }
}

// Each case opens three whole profiles. Their time says nothing about the
// draws.
#[hegel::test(test_cases = 40, suppress_health_check = [HealthCheck::TooSlow])]
fn what_calls_is_announced_until_it_is_read(tc: TestCase) {
    eprintln!("alerts begin");
    let mut w = World::new();
    for _ in 0..pick(&tc, 24) + 4 {
        let (at, chat) = (pick(&tc, 2), pick(&tc, 2));
        let open = w.mine[at].is_ok();
        let what = pick(&tc, 14);
        eprintln!("alerts {what} device {at} open {open} chat {chat}");
        match what {
            0..=3 => {
                let of_chat = (0..w.posts.len()).filter(|&n| w.posts[n].chat == chat);
                let of_chat: Vec<_> = of_chat.collect();
                let text = [
                    ("hello", false),
                    ("Hi @will TEST, come", true),
                    ("@will testing", false),
                    ("a@will test b", false),
                    ("see <#7>", false),
                ];
                let text = text[pick(&tc, text.len())];
                let way = match pick(&tc, 4) {
                    0 => Way::Answer(of_chat[pick(&tc, of_chat.len())]),
                    1 => Way::Poll,
                    _ => Way::Plain,
                };
                w.post(w.mira, chat, text, way);
            }
            4 if open => {
                let id = w.mine[at].as_ref().unwrap().id;
                w.post(id, chat, ("@will test ", true), Way::Plain);
            }
            5 | 6 if open => w.read(at, chat),
            7 if open => {
                let of = pick(&tc, 3);
                let level = [
                    None,
                    Some(AlertLevelDto::Nothing),
                    Some(AlertLevelDto::Mentions),
                    Some(AlertLevelDto::Everything),
                ][pick(&tc, 4)];
                w.choose(at, of, level);
            }
            // A quiet time: what comes in it is decided, and stays so.
            13 if open => {
                w.choose(at, chat, Some(AlertLevelDto::Nothing));
                w.post(w.mira, chat, ("@will test", true), Way::Plain);
                w.settle();
                w.look(at);
                w.choose(at, chat, Some(AlertLevelDto::Everything));
            }
            8 => {
                let mira: Vec<_> = (0..w.posts.len())
                    .filter(|&n| w.posts[n].foreign && !w.posts[n].deleted)
                    .collect();
                if !mira.is_empty() {
                    let n = mira[pick(&tc, mira.len())];
                    let (item, action) = (w.posts[n].id.clone(), w.action());
                    let chat_id = w.chats[w.posts[n].chat].clone();
                    if tc.draw(gs::booleans()) {
                        w.posts[n].text = format!("edited {action}");
                        let text = w.posts[n].text.clone();
                        do_edit_post(w.mira, chat_id, action, item, text, None).unwrap();
                    } else {
                        do_withdraw_post(w.mira, chat_id, action, item).unwrap();
                        w.posts[n].deleted = true;
                    }
                }
            }
            9 if open => {
                let looking = [None, Some(0), Some(1)][pick(&tc, 3)];
                w.show(at, looking);
            }
            10 if open => w.close(at),
            10 | 11 if !open => w.reopen(at),
            12 => w.mira_was_alone(chat, ("@will test", true)),
            13 if open => {
                let text = [("hello", false), ("@will test", true)][pick(&tc, 2)];
                w.prepare_again(at, chat, text, tc.draw(gs::booleans()));
            }
            _ => {}
        }
        w.settle();
        // A slow app takes its frames late, and then only the newest.
        for at in 0..2 {
            if w.mine[at].is_ok() && tc.draw(gs::booleans()) {
                w.look(at);
            }
        }
    }
    for at in 0..2 {
        if w.mine[at].is_err() {
            w.reopen(at);
        }
    }
    w.settle();
    for (n, at) in [0, 1, 0, 1].into_iter().enumerate() {
        w.prepare_again(at, n / 2, ("@will test", true), n % 3 == 0);
        w.look(at);
        w.read(at, 0);
        w.read(at, 1);
        w.settle();
    }
    for at in 0..2 {
        w.look(at);
        assert!(w.mine[at].as_ref().unwrap().open.is_empty());
    }
}
