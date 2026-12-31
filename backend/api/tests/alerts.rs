//! What the app is told to announce, on two devices of one member while
//! another member writes. The model knows only what was asked, and counts by
//! itself what came to a device after it was opened.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use hegel::{HealthCheck, TestCase, generators as gs};
use lalia_api::api::search::{
    SeenEditDto, do_mark_edits_seen, do_set_discord_me, list_mentions, mention_count,
};
use lalia_api::api::*;
use lalia_node::{AudienceId, MemberId, NetworkId, derive_personal_replica_id};
use tokio::runtime::Runtime;

#[path = "support/mentions.rs"]
mod mentions;

const LIMIT: u32 = 200;
const NAME: &str = "Will Test";

#[derive(Debug)]
struct Post {
    id: String,
    chat: usize,
    text: String,
    /// By the other member.
    foreign: bool,
    names: bool,
    answers_us: bool,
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
    owner: String,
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
        Self::with_group(false)
    }

    fn with_group(group: bool) -> Self {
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
        let mut members = vec![first.member_id_hex.clone()];
        if group {
            let path = root.path().join("third");
            let third = join(path.to_str().unwrap().into(), "Third", None);
            members.push(third.member_id_hex);
            close_session(third.session_id).unwrap();
        }
        let second = join(phone, NAME, Some(first.member_id_hex.clone()));
        let mira = join(other, "Mira", None);
        let owner = MemberId::from_bytes(bytes(&first.member_id_hex));
        let network = NetworkId::from_bytes(bytes(&first.network_id_hex));
        let personal = hex::encode(derive_personal_replica_id(network, owner).as_bytes());
        let ids = [first.session_id, second.session_id, mira.session_id];
        for [a, b] in [[0, 1], [0, 2], [1, 2]] {
            connect_sessions(ids[a], ids[b]).unwrap();
        }
        let direct = do_create_dm(ids[2], members).unwrap();
        let chats = [first.default_chat_id_hex.clone(), direct.dm_id_hex];
        let [laptop, phone, mira_dir] = dirs;
        let mut world = Self {
            _root: root,
            calls: Runtime::new().unwrap(),
            personal,
            mira: ids[2],
            owner: first.member_id_hex,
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
        // Sharing an individual chat does not confirm the phone. The
        // notification histories start with two confirmed readers.
        let phone = session_node(ids[1]).unwrap();
        let waiting = || {
            let frame = phone.channels(&[], |_| Default::default()).unwrap();
            assert_eq!(frame.problem, None);
            frame.list.waiting_for_marks
        };
        assert!(waiting());
        let yes = NetworkAskDto::ApproveDevice;
        let answer = ask_network(ids[0], yes, second.device_id_hex, vec![]).unwrap();
        assert_eq!(answer.refused, None);
        assert_eq!(answer.request, None);
        world.until(
            ids[1],
            &request(&world.personal, FeatureDto::Personal),
            |_| !waiting(),
        );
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
            Way::Plain => do_send_post(from, to, action, text.clone(), text.clone(), None, vec![]),
            Way::Answer(n) => {
                answers_us = !self.posts[n].foreign;
                let reply = Some(self.posts[n].id.clone());
                do_send_post(from, to, action, text.clone(), text.clone(), reply, vec![])
            }
            Way::Poll => {
                let choices = ["yes", "no"].map(String::from).into();
                do_send_poll(from, to, action, text.clone(), text.clone(), choices, false)
            }
        }
        .unwrap();
        assert_eq!(answer.refusal, None);
        let foreign = from == self.mira;
        self.posts.push(Post {
            id: answer.item.unwrap(),
            chat,
            foreign,
            names,
            answers_us,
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
                AlertLevelDto::Mentions => post.names || post.answers_us,
                AlertLevelDto::Everything => true,
            }
    }

    fn unread(&self, at: usize, n: usize) -> bool {
        let post = &self.posts[n];
        post.foreign && !post.deleted && !self.known[at].read.contains(&n)
    }

    fn edit(&mut self, n: usize, names: bool) {
        let action = self.action();
        let post = &mut self.posts[n];
        assert!(post.foreign);
        post.names = names;
        post.text = if names {
            format!("edited @{NAME} {action}")
        } else {
            format!("edited {action}")
        };
        let chat = self.chats[post.chat].clone();
        let (item, text) = (post.id.clone(), post.text.clone());
        let answer = do_edit_post(self.mira, chat, action, item, text.clone(), text, None).unwrap();
        assert_eq!(answer.refusal, None);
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
                    if shown.collect::<BTreeMap<_, _>>() != wanted {
                        return false;
                    }
                    for row in rows {
                        let post = self.posts.iter().find(|p| p.id == row.id).unwrap();
                        let body = row.body.chat.as_ref().unwrap();
                        let signed = if post.deleted {
                            None
                        } else if post.names {
                            Some(std::slice::from_ref(&self.owner))
                        } else {
                            body.edited.then_some([].as_slice())
                        };
                        assert_eq!(body.mentioned_member_ids.as_deref(), signed, "{post:?}");
                        if device != self.mira {
                            let other = post.foreign && !post.deleted;
                            assert_eq!(body.names_me, other && post.names, "{post:?}");
                            assert_eq!(body.answers_me, other && post.answers_us, "{post:?}");
                        }
                    }
                    true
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
        self.reopen_offline(at);
        self.connect(at);
    }

    fn reopen_offline(&mut self, at: usize) {
        let dir = self.mine[at].as_ref().err().unwrap().to_str().unwrap();
        let id = open_local_session(dir.to_owned(), true).unwrap().session_id;
        self.opened(at, id);
    }

    fn connect(&self, at: usize) {
        let id = self.mine[at].as_ref().unwrap().id;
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

#[cfg(feature = "highlight-trial")]
#[path = "../../../experiments/highlights/consent.rs"]
mod consent;
#[cfg(any(feature = "desktop-extensions", feature = "highlight-trial"))]
#[path = "../../../experiments/highlights/description.rs"]
mod description;
#[cfg(feature = "desktop-extensions")]
#[path = "../../../experiments/highlights/review.rs"]
mod review;

#[cfg(any(feature = "desktop-extensions", feature = "highlight-trial"))]
mod attachments {
    use super::*;

    pub(super) const FRIENDS: &str = include_str!("../../../experiments/highlights/friends.wat");
    pub(super) const HEADER: &str = include_str!("../../release/vectors/friends.txt");

    pub(super) fn send_package(
        from: u64,
        chat: &str,
        path: &std::path::Path,
        action: String,
    ) -> FileKeyDto {
        let draft = choose_file(from, chat.into(), path.to_str().unwrap().into(), false);
        let files = looked(from, vec![draft.unwrap().unwrap()]).unwrap();
        let sent = do_send_post(
            from,
            chat.into(),
            action,
            String::new(),
            String::new(),
            None,
            files,
        );
        FileKeyDto {
            chat_id_hex: chat.into(),
            feature: FeatureDto::Chat,
            item: sent.unwrap().item.unwrap(),
            part: 0,
        }
    }

    pub(super) fn save(
        id: u64,
        app: &mut App,
        key: &FileKeyDto,
        folder: &std::path::Path,
    ) -> Vec<FileDto> {
        use files::{SaveToDto, do_want_file};
        let to = SaveToDto {
            folder: folder.to_str().unwrap().into(),
            is_own: false,
        };
        assert!(wait(do_want_file(id, key.clone(), Some(to))).unwrap());
        loop {
            let frame = app.next().unwrap();
            if let Some(files) = frame.files
                && files
                    .iter()
                    .any(|f| f.key == *key && f.state == FileStateDto::Saved)
            {
                // The saved row can appear before the driver finishes
                // the copy. Start inspection with the committed result.
                wait(session_node(id).unwrap().files_rest()).unwrap();
                *app = App::open(id);
                return app.next().unwrap().files.unwrap();
            }
        }
    }

    #[cfg(feature = "desktop-extensions")]
    #[test]
    fn passive_host_reviews_saved_cards_and_only_allows_removal() {
        use extensions::{Panel, Slot};
        use review::Confirmation;
        use ring::digest::{SHA256, digest};
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let dir = profile.join("extensions");
        let slot = dir.join("filter-friends.lalia");
        let source = root.path().join("incoming.lalia");
        fs::write(&source, [HEADER, FRIENDS].concat()).unwrap();
        let session = create_profile(profile.to_str().unwrap().into(), NAME.into(), true).unwrap();
        let id = session.session_id;
        let chat = session.default_chat_id_hex;
        let window = request(&chat, FeatureDto::Chat);
        show_windows(id, 1, vec![window.clone()], vec![]).unwrap();
        let key = send_package(id, &chat, &source, "send".into());
        let folder = root.path().join("downloads");
        fs::create_dir(&folder).unwrap();
        let files = save(id, &mut App::open(id), &key, &folder);
        let i = files.iter().position(|f| f.key == key).unwrap();
        let page = read_window(id, &window).unwrap();
        let row = rows(&page).iter().find(|r| r.id == key.item).unwrap();
        assert!(!dir.exists());
        let panel = Panel::open(id).unwrap();
        assert!(Panel::open(id).is_err());
        assert!(panel.inspect_saved(i, &files[i], row.changed - 1).is_err());
        let original = [
            include_bytes!("../../release/vectors/extension.txt").as_slice(),
            b"\0asm\x0d\0\x01\0",
        ]
        .concat();
        let saved = files[i].saved_path.as_ref().unwrap();
        let bytes = fs::read(saved).unwrap();
        let pin = |bytes: &[u8]| hex::encode(digest(&SHA256, bytes));
        for installed in [false, true] {
            if installed {
                fs::write(&slot, &original).unwrap();
            }
            let button = panel.inspect_saved(i, &files[i], row.changed).unwrap();
            assert_eq!(button.posted_by.as_ref().unwrap().author, row.author);
            let text = review::attachment(&button);
            assert!(text.contains(&format!("Posted by: {:?}", row.author)));
            assert!(text.contains(&format!("Posting device: {}", row.author_device_hex)));
            assert!(text.contains(HEADER.lines().next().unwrap()));
            assert!(text.contains(&pin(&bytes)));
            assert_eq!(text.contains("Different publisher key."), installed);
            assert_eq!(text.contains(&pin(&original)), installed);
            assert_eq!(button.current.is_some(), installed);
            if let Some(old) = &button.current {
                assert_ne!(old.pin, button.incoming.as_ref().unwrap().pin);
                assert_ne!(old.publisher, button.incoming.as_ref().unwrap().publisher);
                assert!(text.contains(&old.publisher));
            }
            let failure = panel.confirm(&button).unwrap_err();
            assert!(failure.to_string().contains("Installation is disabled"));
            assert!(panel.confirm(&button).is_err());
            assert_eq!(slot.try_exists().unwrap(), installed);
        }
        assert_eq!(fs::read(&slot).unwrap(), original);
        let status = panel.status().unwrap();
        assert!(matches!(status.slots.as_slice(), [Slot::Installed(_)]));
        assert!(review::listing(&status).contains("Installed — off: friends"));
        let installed = &status.slots[0];
        let remove = |panel: &Panel| Confirmation::open(panel, installed).unwrap().unwrap();
        let changed = remove(&panel);
        fs::write(&slot, &bytes).unwrap();
        assert!(changed.confirm(&panel).is_err());
        assert!(Confirmation::open(&panel, installed).is_err());
        assert_eq!(fs::read(&slot).unwrap(), bytes);
        fs::write(&slot, &original).unwrap();
        let old = remove(&panel);
        let (text, label) = old.prompt();
        assert_eq!(label, "Remove installed copy");
        assert!(text.contains(&pin(&original)));
        assert!(text.contains("post and saved attachment will stay"));
        panel.revoke().unwrap();
        assert!(old.confirm(&panel).is_err());
        let superseded = remove(&panel);
        panel.inspect_saved(i, &files[i], row.changed).unwrap();
        assert!(superseded.confirm(&panel).is_err());
        let dismissed = remove(&panel);
        drop(panel);
        let panel = Panel::open(id).unwrap();
        assert!(dismissed.confirm(&panel).is_err());
        assert_eq!(fs::read(&slot).unwrap(), original);
        let confirmed = remove(&panel);
        confirmed.confirm(&panel).unwrap();
        assert!(confirmed.confirm(&panel).is_err());
        assert!(!slot.exists());
        fs::write(&slot, b"broken").unwrap();
        let broken = panel.status().unwrap();
        let damaged = &broken.slots[0];
        let discard = |panel: &Panel| Confirmation::open(panel, damaged).unwrap().unwrap();
        let cancelled = discard(&panel);
        panel.revoke().unwrap();
        assert!(cancelled.confirm(&panel).is_err());
        let earlier = discard(&panel);
        let dismissed = discard(&panel);
        assert!(earlier.confirm(&panel).is_err());
        drop(panel);
        let panel = Panel::open(id).unwrap();
        assert!(dismissed.confirm(&panel).is_err());
        assert_eq!(fs::read(&slot).unwrap(), b"broken");
        let damage = discard(&panel);
        let (text, label) = damage.prompt();
        assert_eq!(label, "Remove damaged slot");
        assert!(text.contains("Damaged slot: friends (invalid package)"));
        assert!(!text.contains("Publisher key"));
        fs::write(&slot, b"different").unwrap();
        assert!(damage.confirm(&panel).is_err());
        assert_eq!(fs::read(&slot).unwrap(), b"different");
        let confirmed = discard(&panel);
        confirmed.confirm(&panel).unwrap();
        assert!(confirmed.confirm(&panel).is_err());
        assert!(!slot.exists());
        fs::create_dir(&slot).unwrap();
        let unavailable = panel.status().unwrap();
        let entry = &unavailable.slots[0];
        assert!(matches!(entry, Slot::Unavailable(_)));
        assert!(Confirmation::open(&panel, entry).unwrap().is_none());
        assert_eq!(fs::read(saved).unwrap(), bytes);
        let after = read_window(id, &window).unwrap();
        let kept = rows(&after).iter().find(|r| r.id == key.item).unwrap();
        assert_eq!(kept.changed, row.changed);
        stop_session(id).unwrap();
        assert!(panel.status().is_err());
        close_session(id).unwrap();
    }
}

#[cfg(all(
    feature = "highlight-trial",
    any(target_os = "linux", target_os = "macos", windows)
))]
mod trial {
    use super::attachments::{FRIENDS, HEADER, save, send_package};
    use super::*;

    fn begin(world: &World, guest: &str, raise: bool, suppress: bool) -> u64 {
        let id = world.mine[0].as_ref().unwrap().id;
        let grant = highlight::Grant {
            chat: audience(&world.chats[0]),
            raise,
            suppress,
        };
        let worker = PathBuf::from(
            std::env::var_os("LALIA_HIGHLIGHT_WORKER")
                .expect("build the trial worker and set LALIA_HIGHLIGHT_WORKER"),
        );
        App::compare_highlights(id, &worker, &[(grant, guest.as_bytes())]).unwrap();
        id
    }

    pub(super) fn observe(world: &World) {
        let id = world.mine[0].as_ref().unwrap().id;
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let film = highlight::Grant {
            chat: audience(&world.chats[0]),
            raise: true,
            suppress: false,
        };
        let quiet = highlight::Grant {
            raise: false,
            suppress: true,
            ..film
        };
        highlight::start_many(
            id,
            &worker,
            &[
                (film, FRIENDS.as_bytes()),
                (
                    quiet,
                    include_bytes!("../../../experiments/highlights/quiet.wat"),
                ),
            ],
        )
        .unwrap();
    }

    #[test]
    fn a_saved_package_is_attributed_to_the_selected_post() {
        use std::fs;

        let mut w = World::new();
        let id = w.mine[0].as_ref().unwrap().id;
        let phone = w.mine[1].as_ref().unwrap().id;
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let panel = extensions::Panel::open(id, &worker).unwrap();
        let package = [HEADER, FRIENDS].concat();
        let source = w._root.path().join("friends.lalia");
        fs::write(&source, &package).unwrap();
        let folder = w._root.path().join("downloads");
        fs::create_dir(&folder).unwrap();

        let posts = [(w.mira, 0), (phone, 1)].map(|(from, chat)| {
            let chat = w.chats[chat].clone();
            let key = send_package(from, &chat, &source, w.action());
            let window = request(&chat, FeatureDto::Chat);
            w.until(id, &window, |rows| {
                rows.iter().any(|row| row.id == key.item)
            });
            let page = read_window(id, &window).unwrap();
            let row = rows(&page).iter().find(|row| row.id == key.item).unwrap();
            (key, row.clone())
        });
        let laptop = w.mine[0].as_mut().unwrap();
        let [(channel_key, channel), (direct_key, direct)] = posts;
        let files = save(id, &mut laptop.app, &channel_key, &folder);
        let at =
            |files: &[FileDto], key: &FileKeyDto| files.iter().position(|f| f.key == *key).unwrap();
        let i = at(&files, &channel_key);
        // The direct message names the same bytes, but has no saved copy yet.
        let crossed = FileDto {
            key: direct_key.clone(),
            ..files[i].clone()
        };
        assert!(panel.inspect_saved(i, &crossed, direct.changed).is_err());
        let files = save(id, &mut laptop.app, &direct_key, &folder);
        let [i, j] = [&channel_key, &direct_key].map(|key| at(&files, key));
        let [first, second] = [i, j].map(|index| files[index].clone());
        assert_ne!(first.saved_path, second.saved_path);
        assert_ne!(channel.author, direct.author);
        assert_ne!(channel.author_device_hex, direct.author_device_hex);
        assert!(panel.inspect_saved(j, &crossed, direct.changed).is_err());
        assert!(panel.inspect_saved(j, &first, channel.changed).is_err());
        let mut absent = first.clone();
        absent.saved_path = None;
        assert!(panel.inspect_saved(i, &absent, channel.changed).is_err());
        assert!(panel.inspect_saved(i, &first, channel.changed - 1).is_err());
        for change in [
            |f: &mut FileDto| f.key.feature = FeatureDto::Notes,
            |f: &mut FileDto| f.key.item.clear(),
            |f: &mut FileDto| f.key.part += 1,
            |f: &mut FileDto| f.state = FileStateDto::NoAccess,
            |f: &mut FileDto| f.file.size += 1,
            |f: &mut FileDto| f.file.hash_hex = "00".repeat(32),
        ] {
            let mut other = first.clone();
            change(&mut other);
            assert!(panel.inspect_saved(i, &other, channel.changed).is_err());
        }

        let path = PathBuf::from(first.saved_path.as_ref().unwrap());
        assert!(panel.inspect(&path).unwrap().posted_by.is_none());
        let inspect = |index, row: &ItemRowDto| {
            let proposal = panel
                .inspect_saved(index, &files[index], row.changed)
                .unwrap();
            let poster = proposal.posted_by.as_ref().unwrap();
            assert_eq!(poster.author, row.author);
            assert_eq!(poster.author_device_hex, row.author_device_hex);
            proposal
        };
        let prior = inspect(i, &channel);
        let mut replaced = package.as_bytes().to_vec();
        *replaced.last_mut().unwrap() ^= 1;
        fs::write(&path, replaced).unwrap();
        assert!(panel.inspect_saved(i, &first, channel.changed).is_err());
        assert!(panel.confirm(&prior).is_err());
        fs::write(&path, &package).unwrap();
        let installed = laptop.dir.join("extensions/filter-friends.lalia");
        let valid = inspect(j, &direct);
        let (text, button) = consent::review(&valid);
        assert_eq!(button, Some("Check and install off"));
        assert!(text.starts_with(&format!("Posted by: {:?}\n", direct.author)));
        assert!(text.contains(&format!("Posting device: {}", direct.author_device_hex)));
        assert!(text.contains("The poster may have forwarded this file."));
        assert!(text.contains(HEADER.lines().next().unwrap()));
        assert!(!text.contains("sender unknown"));
        fs::remove_file(second.saved_path.unwrap()).unwrap();
        panel.confirm(&valid).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), package.as_bytes());
        let chat = &channel_key.chat_id_hex;
        let action = w.action();
        let withdrawn =
            do_withdraw_post(w.mira, chat.clone(), action, channel.id.clone(), false).unwrap();
        assert_eq!(withdrawn.refusal, None);
        w.until(id, &request(chat, FeatureDto::Chat), |rows| {
            rows.iter()
                .any(|row| row.id == channel.id && row.status == RowStatusDto::Deleted)
        });
        assert!(panel.inspect_saved(i, &first, channel.changed).is_err());
        assert_eq!(fs::read(&path).unwrap(), package.as_bytes());
        assert_eq!(fs::read(installed).unwrap(), package.as_bytes());

        // Even a zero limit protects the most recently requested content.
        let other = w._root.path().join("other.txt");
        fs::write(&other, b"newer").unwrap();
        let newer = send_package(w.mira, chat, &other, w.action());
        w.until(id, &request(chat, FeatureDto::Chat), |rows| {
            rows.iter().any(|row| row.id == newer.item)
        });
        save(id, &mut App::open(id), &newer, &folder);
        // With both senders away, giving up the local blob then asking
        // again leaves the saved name in the table during the fetch.
        w.close(1);
        close_session(w.mira).unwrap();
        let node = session_node(id).unwrap();
        wait(node.set_file_limit(Some(0))).unwrap();
        wait(node.files_rest()).unwrap();
        let row = || {
            node.file_table()
                .unwrap()
                .into_iter()
                .find(|r| hex::encode(&r.key.item) == direct_key.item)
                .unwrap()
        };
        let previous = row();
        assert_eq!(previous.bytes, lalia_node::Bytes::Gone);
        assert!(node.saved_copy(&previous.key).unwrap().is_some());
        assert!(wait(files::do_want_file(id, direct_key.clone(), None)).unwrap());
        let fetching = row();
        assert_eq!(fetching.bytes, lalia_node::Bytes::Wanted);
        assert_eq!(fetching.save, previous.save);
        assert!(
            node.saved_copy(&fetching.key).unwrap().is_none(),
            "fetching file reported as saved"
        );
    }

    #[test]
    fn a_saved_file_outlives_permission_to_inspect_the_post() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let dir = |name: &str| root.path().join(name).to_str().unwrap().to_owned();
        let id = create_profile(dir("one"), NAME.into(), true)
            .unwrap()
            .session_id;
        let members = ["two", "three"].map(|name| {
            let join =
                prepare_join(dir(name), name.into(), None, export_join(id).unwrap()).unwrap();
            let member = join.member_id_hex.clone();
            admit_member_device(id, join).unwrap();
            member
        });
        let chat = do_create_dm(id, members.into()).unwrap().dm_id_hex;
        let window = request(&chat, FeatureDto::Chat);
        show_windows(id, 1, vec![window.clone()], vec![]).unwrap();
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let panel = extensions::Panel::open(id, &worker).unwrap();
        let source = root.path().join("friends.lalia");
        fs::write(&source, [HEADER, FRIENDS].concat()).unwrap();
        session_node(id).unwrap().set_files_stay(false);
        let key = send_package(id, &chat, &source, "send".into());
        let folder = root.path().join("downloads");
        fs::create_dir(&folder).unwrap();
        let files = save(id, &mut App::open(id), &key, &folder);
        let (i, file) = files
            .iter()
            .enumerate()
            .find(|(_, f)| f.key == key)
            .unwrap();
        let page = read_window(id, &window).unwrap();
        let changed = rows(&page)
            .iter()
            .find(|row| row.id == key.item)
            .unwrap()
            .changed;
        // Collection asks what to keep, even when nothing changed. Its
        // wakeups must not make a saved post impossible to inspect.
        let old = App::inspect_during_read(&panel, i, file, changed, || {
            wait(session_node(id).unwrap().files_rest()).unwrap();
        })
        .expect("unchanged saved post after collection");
        let node = session_node(id).unwrap();
        let native = node
            .file_table()
            .unwrap()
            .into_iter()
            .find(|r| r.key.chat == audience(&chat) && hex::encode(&r.key.item) == key.item)
            .unwrap()
            .key;
        let saved = || node.saved_copy(&native).unwrap().unwrap();
        let prior = saved();
        let rights = node.watch_access().unwrap();
        fs::remove_file(&prior.path).unwrap();
        assert!(prior.current());
        let renewed = save(id, &mut App::open(id), &key, &folder);
        assert_eq!(&renewed[i], file);
        let fresh = saved();
        assert_eq!(prior.path, fresh.path);
        assert_eq!(prior.file, fresh.file);
        assert!(fresh.current() && rights.current());
        assert!(!prior.current(), "same key and path revived saved copy");
        assert!(panel.confirm(&old).is_err(), "confirmed a recreated copy");
        let old = panel.inspect_saved(i, file, changed).unwrap();
        let mut left = false;
        let late = App::inspect_during_read(&panel, i, file, changed, || {
            do_leave_dm(id, chat).unwrap();
            left = true;
        });
        assert!(left && late.is_err(), "offered a post after access ended");
        assert!(panel.inspect_saved(i, file, changed).is_err());
        assert!(panel.confirm(&old).is_err());
        assert!(
            panel
                .inspect(std::path::Path::new(file.saved_path.as_ref().unwrap()))
                .unwrap()
                .posted_by
                .is_none()
        );
        drop(node);
        close_session(id).unwrap();
    }

    #[test]
    fn access_loss_and_writer_stop_expire_held_reviews() {
        let root = tempfile::tempdir().unwrap();
        let session = create_profile(
            root.path().join("one").to_str().unwrap().into(),
            NAME.into(),
            true,
        )
        .unwrap();
        let id = session.session_id;
        let node = session_node(id).unwrap();
        let chat = audience(&session.default_chat_id_hex);
        let member = MemberId::from_bytes(bytes(&session.member_id_hex));
        let members = |members| {
            administer_session(
                id,
                lalia_node::TypedRosterRequest::SetChannelMembers {
                    audience_id: chat,
                    members,
                },
            )
            .unwrap();
        };
        let reads = || node.trust().unwrap().rights(node.device_id(), chat).reads;
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let panel = extensions::Panel::open(id, &worker).unwrap();
        let source = root.path().join("friends.lalia");
        std::fs::write(&source, [HEADER, FRIENDS].concat()).unwrap();
        panel.confirm(&panel.inspect(&source).unwrap()).unwrap();
        let ask = || panel.permission(chat, &["friends"]).unwrap();
        let button = ask();
        let before = node.watch_access().unwrap();
        assert!(before.current() && reads());
        members(vec![]);
        assert!(!reads());
        members(vec![member]);
        assert!(reads());
        assert!(!before.current(), "restored read rights revived watch");
        assert!(panel.approve(&button).is_err());
        panel.approve(&ask()).unwrap();
        node.set_files_stay(false);
        let window = request(&session.default_chat_id_hex, FeatureDto::Chat);
        show_windows(id, 1, vec![window.clone()], vec![]).unwrap();
        let key = send_package(id, &session.default_chat_id_hex, &source, "send".into());
        let folder = root.path().join("downloads");
        std::fs::create_dir(&folder).unwrap();
        let cards = save(id, &mut App::open(id), &key, &folder);
        assert!(
            panel.approved().unwrap().is_some(),
            "file transfer cancelled access"
        );
        members(vec![]);
        members(vec![member]);
        assert!(
            panel.approved().is_err(),
            "restored read rights revived approval"
        );
        assert!(panel.approved().unwrap().is_none());
        let i = cards.iter().position(|f| f.key == key).unwrap();
        let page = read_window(id, &window).unwrap();
        let row = rows(&page).iter().find(|r| r.id == key.item).unwrap();
        let held = panel.inspect_saved(i, &cards[i], row.changed).unwrap();
        let last = node.watch_access().unwrap();
        assert!(last.current());
        let mut listening = std::pin::pin!(last.invalidated());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(listening.as_mut().poll(&mut cx).is_pending());
        wait(node.stop()).unwrap();
        assert!(panel.confirm(&held).is_err(), "confirmed after writer stop");
        assert!(!last.current(), "watch survived writer stop");
        assert!(
            listening.as_mut().poll(&mut cx).is_ready(),
            "stop missed by waiter"
        );
        drop(node);
        close_session(id).unwrap();
    }

    #[test]
    fn independent_providers_and_new_boundary_after_revocation() {
        let mut w = World::new();
        w.look(0);
        let id = w.mine[0].as_ref().unwrap().id;
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        // A joined device cannot use the developer founder's panel,
        // even when it belongs to the same member.
        let phone = w.mine[1].as_ref().unwrap();
        assert!(extensions::Panel::open(phone.id, &worker).is_err());
        assert!(!phone.dir.join("extensions").exists());
        let raise = highlight::Grant {
            chat: audience(&w.chats[0]),
            raise: true,
            suppress: false,
        };
        let suppress = highlight::Grant {
            raise: false,
            suppress: true,
            ..raise
        };
        let other = highlight::Grant {
            chat: audience(&w.chats[1]),
            ..raise
        };
        let film = (raise, FRIENDS.as_bytes());
        let quiet = include_str!("../../../experiments/highlights/quiet.wat");
        let veto = (suppress, quiet.as_bytes());
        let start =
            |bindings: &[(highlight::Grant, &[u8])]| App::compare_highlights(id, &worker, bindings);
        assert!(start(&[film, (other, film.1)]).is_err());
        for count in 3..=5 {
            let result = start(&[film; 5][..count]);
            assert_eq!(result.is_ok(), count <= 4);
            if result.is_ok() {
                highlight::finish(id).unwrap();
            }
        }
        assert!(start(&[film, (suppress, b"invalid")]).is_err());
        start(&[film]).unwrap();
        w.post(w.mira, 0, ("old film", false), Way::Plain);
        w.settle();
        highlight::revoke(id).unwrap();
        assert!(highlight::finish(id).is_err());
        for pair in [[film, veto], [veto, film]] {
            start(&pair).unwrap();
            w.post(w.mira, 0, ("@will test film", true), Way::Plain);
            w.settle();
            w.look(0);
            let r = highlight::finish(id).unwrap();
            assert_eq!(
                (r.compared, r.suppressed, r.highlighted),
                (1, 1, 0),
                "{r:?}"
            );
            assert_eq!(r.providers.iter().map(|p| p.highlighted).sum::<usize>(), 1);
        }
        // The first provider returns a mark without permission to raise.
        start(&[(suppress, film.1), film]).unwrap();
        for _ in 0..4 {
            w.post(w.mira, 0, ("film", false), Way::Plain);
        }
        w.settle();
        w.look(0);
        let r = highlight::finish(id).unwrap();
        // A missing veto blocks extra interruptions until that binding
        // pauses. The other provider sees exactly the same four posts.
        assert_eq!((r.compared, r.raised, r.highlighted), (4, 1, 1), "{r:?}");
        assert_eq!(r.providers[0].failed, 3);
        assert!(r.providers[0].paused);
        assert!(!r.providers[0].timed_out);
        assert_eq!(r.providers[1].highlighted, 4);
    }

    #[hegel::test(test_cases = 8, suppress_health_check = [HealthCheck::TooSlow])]
    fn an_old_decision_never_controls_a_new_selection(tc: TestCase) {
        use consent::Step::{Approve, Start};
        let root = tempfile::tempdir().unwrap();
        let session = create_profile(
            root.path().join("one").to_str().unwrap().into(),
            NAME.into(),
            true,
        )
        .unwrap();
        let id = session.session_id;
        let chat = audience(&session.default_chat_id_hex);
        let member = MemberId::from_bytes(bytes(&session.member_id_hex));
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let open = || extensions::Panel::open(id, &worker).unwrap();
        let mut panel = open();
        let source = root.path().join("friends.lalia");
        std::fs::write(&source, [HEADER, FRIENDS].concat()).unwrap();
        panel.confirm(&panel.inspect(&source).unwrap()).unwrap();
        let mut actions = vec![0, 1, 2, 3, 4];
        let mut previous = Vec::new();
        while !actions.is_empty() {
            let choice = tc.draw(gs::integers::<usize>().max_value(actions.len() - 1));
            let request = panel.permission(chat, &["friends"]).unwrap();
            let (shown, button) = Approve.prompt(&request);
            assert!(button.is_some());
            if tc.draw(gs::booleans()) {
                panel.approve(&request).unwrap();
                let approved = panel.approved().unwrap().unwrap();
                assert_eq!(Start.prompt(&approved).0, shown);
                assert!(highlight::finish(id).is_err(), "approval started a worker");
            }
            previous.push(request);
            let action = actions.swap_remove(choice);
            match action {
                0 => panel.revoke().unwrap(),
                1 => {
                    drop(panel);
                    panel = open();
                }
                2 => {
                    let same = panel.inspect(&source).unwrap();
                    assert_eq!(consent::review(&same).1, Some("Check and replace off"));
                    panel.confirm(&same).unwrap();
                }
                3 => {
                    for members in [vec![], vec![member]] {
                        administer_session(
                            id,
                            lalia_node::TypedRosterRequest::SetChannelMembers {
                                audience_id: chat,
                                members,
                            },
                        )
                        .unwrap();
                    }
                }
                _ => {} // The next permission request itself supersedes this one.
            }
            if action != 4 {
                let last = previous.last().unwrap();
                assert!(panel.approve(last).is_err(), "revived pending decision");
                assert!(panel.enable(last).is_err(), "revived previous approval");
                assert!(panel.approved().unwrap().is_none());
            }
            let next = panel.permission(chat, &["friends"]).unwrap();
            assert_eq!(Approve.prompt(&next).0, shown);
            for old in &previous {
                assert!(panel.approve(old).is_err(), "old decision was accepted");
            }
            panel.approve(&next).unwrap();
            for old in &previous {
                assert!(panel.enable(old).is_err(), "old decision started a worker");
            }
            let fresh = panel.approved().unwrap().unwrap();
            assert_eq!(Start.prompt(&fresh).0, shown);
            previous.push(next);
        }
        drop(panel);
        close_session(id).unwrap();
    }

    #[test]
    fn removing_another_slot_keeps_the_approved_worker() {
        use std::fs;

        let mut w = World::new();
        w.choose(0, 0, Some(AlertLevelDto::Mentions));
        w.settle();
        let laptop = w.mine[0].as_ref().unwrap();
        let id = laptop.id;
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let panel = extensions::Panel::open(id, &worker).unwrap();
        let source = w._root.path().join("friends.lalia");
        fs::write(&source, [HEADER, FRIENDS].concat()).unwrap();
        panel.confirm(&panel.inspect(&source).unwrap()).unwrap();
        let chat = audience(&w.chats[0]);
        let approve = || {
            let button = panel.permission(chat, &["friends"]).unwrap();
            panel.approve(&button).unwrap();
            button
        };
        let button = approve();
        let dir = laptop.dir.join("extensions");
        let other = dir.join("filter-other.lalia");
        // A misplaced copy has the same signed name as the running one.
        // Only the confirmed slot identifies the worker to stop.
        fs::copy(&source, &other).unwrap();
        let remove = panel.damaged_removal("other").unwrap();
        assert_eq!(remove.reason, extensions::Damage::WrongSlot);
        App::compare_installed(&panel, &button, || {}).unwrap();
        fs::write(&other, b"changed").unwrap();
        assert!(panel.confirm_damaged(&remove).is_err());
        assert!(
            panel.approved().unwrap().is_some(),
            "failed removal revoked another permission"
        );
        fs::copy(&source, &other).unwrap();
        let fresh = panel.damaged_removal("other").unwrap();
        assert!(panel.confirm_damaged(&remove).is_err());
        panel.confirm_damaged(&fresh).unwrap();
        assert!(!other.try_exists().unwrap());
        assert_eq!(panel.approved().unwrap().unwrap().copies, button.copies);
        assert!(panel.enable(&button).is_err());
        w.post(w.mira, 0, ("next film", false), Way::Plain);
        w.settle();
        w.look(0);
        let r = highlight::finish(id).unwrap();
        assert_eq!(
            (r.compared, r.highlighted, r.failed, r.skipped),
            (1, 1, 0, 0)
        );
        highlight::revoke(id).unwrap();
        assert!(
            panel.approved().unwrap().is_none(),
            "revoked grant survived"
        );

        // A failed removal of the running slot must do the opposite.
        let next = approve();
        App::compare_installed(&panel, &next, || {}).unwrap();
        let slot = dir.join("filter-friends.lalia");
        fs::write(&slot, b"damaged").unwrap();
        let remove = panel.damaged_removal("friends").unwrap();
        fs::copy(&source, &slot).unwrap();
        assert!(panel.confirm_damaged(&remove).is_err());
        assert!(panel.approved().unwrap().is_none());
        assert!(highlight::finish(id).is_err());
        assert!(panel.enable(&next).is_err());

        // The worker can outlive a file removed outside the library.
        let last = approve();
        App::compare_installed(&panel, &last, || {}).unwrap();
        fs::remove_file(&slot).unwrap();
        let install = panel.inspect(&source).unwrap();
        assert!(install.current.is_none());
        let (text, action) = consent::review(&install);
        assert_eq!(action, Some("Check and install off"));
        assert!(text.contains("Installing does not turn it on."));
        panel.confirm(&install).unwrap();
        assert!(highlight::finish(id).is_err());
        assert!(panel.approved().unwrap().is_none());
        assert!(panel.enable(&last).is_err());
    }

    #[test]
    fn installed_comparison_sees_only_new_silent_channel_posts() {
        use consent::Step::{Approve, Start};
        use ring::digest::{SHA256, digest};
        let mut w = World::new();
        let id = w.mine[0].as_ref().unwrap().id;
        let worker = PathBuf::from(std::env::var_os("LALIA_HIGHLIGHT_WORKER").unwrap());
        let panel = extensions::Panel::open(id, &worker).unwrap();
        let source = w._root.path().join("friends.lalia");
        let package = [HEADER, FRIENDS].concat();
        let pin = hex::encode(digest(&SHA256, package.as_bytes()));
        std::fs::write(&source, package).unwrap();
        let install = panel.inspect(&source).unwrap();
        let (local, action) = consent::review(&install);
        assert_eq!(action, Some("Check and install off"));
        assert!(local.starts_with("Local file, sender unknown.\n"));
        assert!(local.contains(&pin));
        panel.confirm(&install).unwrap();
        assert!(panel.approved().unwrap().is_none());
        let button = panel
            .permission(audience(&w.chats[0]), &["friends"])
            .unwrap();
        let (question, action) = Approve.prompt(&button);
        assert_eq!(action, Some("Approve for this dialog without starting"));
        assert!(question.starts_with(&format!("Chat: {}\nFilter: friends\n", w.chats[0])));
        assert!(question.contains(HEADER.lines().next().unwrap()));
        assert!(question.contains(&pin));
        // A modified handle can still be inspected. Only the supplied
        // package by itself ever gets a button on either screen.
        let mut altered = button.clone();
        let mut extra = altered.copies[0].clone();
        extra.name = "another".into();
        extra.pin[31] ^= 1;
        altered.copies.push(extra);
        for step in [Approve, Start] {
            let (text, action) = step.prompt(&altered);
            assert_eq!(action, None);
            assert!(text.starts_with(&format!("Chat: {}\nFilter: friends\n", w.chats[0])));
            assert!(text.contains(&format!("Package SHA-256: {pin}\nFilter: another\n")));
        }
        assert!(panel.enable(&button).is_err());
        panel.approve(&button).unwrap();
        assert!(highlight::finish(id).is_err());
        let stopped = panel.approved().unwrap().unwrap();
        assert_eq!(Start.prompt(&stopped).0, question);
        let replace = panel.inspect(&source).unwrap();
        assert_eq!(consent::review(&replace).1, Some("Check and replace off"));
        panel.confirm(&replace).unwrap();
        assert!(panel.approved().unwrap().is_none());
        let button = panel
            .permission(audience(&w.chats[0]), &["friends"])
            .unwrap();
        panel.approve(&button).unwrap();
        assert!(panel.enable(&stopped).is_err(), "same bytes revived grant");
        w.choose(0, 0, Some(AlertLevelDto::Mentions));
        w.post(w.mira, 0, ("before enable film", false), Way::Plain);
        w.settle();
        let slot = w.mine[0]
            .as_ref()
            .unwrap()
            .dir
            .join("extensions/filter-friends.lalia");
        let mut compiled = false;
        let result = App::compare_installed(&panel, &button, || {
            compiled = true;
            std::fs::write(&slot, b"changed").unwrap();
        });
        assert!(compiled && result.is_err(), "launched after slot changed");
        assert!(highlight::finish(id).is_err());
        assert!(panel.approved().unwrap().is_none());
        std::fs::copy(&source, &slot).unwrap();
        let button = panel
            .permission(audience(&w.chats[0]), &["friends"])
            .unwrap();
        assert_eq!(Approve.prompt(&button).0, question);
        panel.approve(&button).unwrap();
        let button = panel.approved().unwrap().unwrap();
        let (start, action) = Start.prompt(&button);
        assert_eq!(action, Some("Start comparison"));
        assert_eq!(start, question);
        let mut during = false;
        App::compare_installed(&panel, &button, || {
            w.post(w.mira, 0, ("during startup film", false), Way::Plain);
            w.settle();
            during = true;
        })
        .unwrap();
        assert!(during);
        w.look(0);
        w.post(w.mira, 1, ("private film", false), Way::Plain);
        w.post(w.mira, 0, ("film night", false), Way::Plain);
        w.post(w.mira, 0, ("@will test film", true), Way::Plain);
        w.post(w.mira, 0, ("reply film", false), Way::Answer(0));
        w.settle();
        w.look(0);
        let r = highlight::finish(id).unwrap();
        assert_eq!((r.compared, r.highlighted, r.failed), (1, 1, 0), "{r:?}");
        assert_eq!(r.skipped, 2, "only the native mention and reply: {r:?}");
        assert_eq!((r.native_alerts, r.suppressed), (0, 0));
        panel.revoke().unwrap();
        assert_eq!(
            consent::result(&r),
            "Posts compared: 1. Suggested marks: 1. Skipped: 2. Failed: 0. Any filter paused: false.\
             \nFilter 1: 0 failures. Paused: false."
        );
        assert!(panel.approved().unwrap().is_none());
        assert!(panel.enable(&button).is_err());
        for (chat, level) in [(0, AlertLevelDto::Everything), (1, AlertLevelDto::Mentions)] {
            w.choose(0, chat, Some(level));
            w.settle();
            let button = panel
                .permission(audience(&w.chats[chat]), &["friends"])
                .unwrap();
            panel.approve(&button).unwrap();
            App::compare_installed(&panel, &button, || {}).unwrap();
            w.post(w.mira, chat, ("ineligible film", false), Way::Plain);
            w.settle();
            w.look(0);
            let r = highlight::finish(id).unwrap();
            assert_eq!((r.compared, r.failed, r.skipped), (0, 0, 0), "{r:?}");
            panel.revoke().unwrap();
        }
    }

    #[test]
    fn only_new_eligible_posts_in_the_granted_chat() {
        let mut w = World::new();
        w.post(w.mira, 0, ("old film", false), Way::Plain);
        w.settle();
        let id = begin(&w, FRIENDS, true, false);
        w.look(0);
        w.show(0, Some(0));
        w.post(w.mira, 0, ("focused film", false), Way::Plain);
        w.settle();
        w.look(0);
        w.show(0, None);
        w.choose(0, 0, Some(AlertLevelDto::Nothing));
        w.post(w.mira, 0, ("muted film", false), Way::Plain);
        w.settle();
        w.look(0);
        w.choose(0, 0, Some(AlertLevelDto::Mentions));
        w.post(w.mira, 1, ("private film", false), Way::Plain);
        w.post(w.mira, 0, ("||film||", false), Way::Plain);
        w.post(w.mira, 0, ("film tonight?", false), Way::Plain);
        w.post(w.mira, 0, ("@will test", true), Way::Plain);
        w.settle();
        // The independent native model checks the actual frames and rings.
        w.look(0);
        let r = highlight::finish(id).unwrap();
        assert_eq!((r.compared, r.skipped, r.failed), (2, 1, 0), "{r:?}");
        assert_eq!((r.native_alerts, r.raised, r.highlighted), (1, 1, 1));
        assert_eq!(r.suppressed, 0);
        assert!(!r.paused);
    }

    #[test]
    fn trapping_guest_cannot_silence_a_mention() {
        let mut w = World::new();
        w.look(0);
        let guest = FRIENDS.replace("(block $done", "unreachable (block $done");
        let id = begin(&w, &guest, true, true);
        w.post(w.mira, 0, ("@will test film", true), Way::Plain);
        w.settle();
        w.look(0);
        let r = highlight::finish(id).unwrap();
        assert_eq!((r.compared, r.failed, r.skipped), (0, 1, 0), "{r:?}");
    }

    #[test]
    fn suppression_is_advisory_and_needs_its_own_grant() {
        let mut w = World::new();
        w.look(0);
        let guest = include_str!("../../../experiments/highlights/quiet.wat");
        for allow in [true, false] {
            let id = begin(&w, guest, true, allow);
            for _ in 0..4 {
                w.post(w.mira, 0, ("@will test film", true), Way::Plain);
            }
            w.settle();
            w.look(0);
            let r = highlight::finish(id).unwrap();
            assert_eq!(r.paused, !allow, "{r:?}");
            if allow {
                assert_eq!((r.native_alerts, r.suppressed, r.failed), (4, 4, 0));
            } else {
                assert_eq!((r.suppressed, r.failed, r.skipped), (0, 3, 1));
            }
        }
    }
}

#[test]
fn mentions_survive_a_read_elsewhere_but_not_a_withdrawal() {
    let mut w = World::new();
    private_writer(&mut w);
    let id = w.mine[0].as_ref().unwrap().id;
    let phone = w.mine[1].as_ref().unwrap().id;
    let node = session_node(id).unwrap();
    let revision = || *node.watch_state().borrow();
    let page = |w: &World, rev, n, after| {
        w.calls
            .block_on(list_mentions(id, rev, n, after, true))
            .unwrap()
    };
    assert_eq!(mentions::count(&w.calls, id), 0);
    w.choose(0, 0, Some(AlertLevelDto::Nothing));
    w.post(phone, 0, ("@Will Test", true), Way::Answer(0));
    w.post(w.mira, 0, ("@Will Test", true), Way::Answer(2));
    w.post(w.mira, 1, ("reply", false), Way::Answer(1));
    w.post(w.mira, 1, ("@Will Testing", false), Way::Plain);
    w.settle();
    assert_eq!(mentions::count(&w.calls, id), 2);
    let before = revision();
    let first = page(&w, before, 1, None).unwrap();
    assert!(first.replace && !first.more && !first.incomplete);
    let ids = |hits: &[search::SearchHitDto]| {
        hits.iter()
            .map(|hit| hit.row.id.clone())
            .collect::<BTreeSet<_>>()
    };
    let wanted = [7, 8].map(|i| w.posts[i].id.clone());
    assert_eq!(first.hits.len(), 2);
    assert_eq!(ids(&first.hits), BTreeSet::from(wanted.clone()));
    let both = first.hits.iter().find(|h| h.row.id == wanted[0]).unwrap();
    let body = both.row.body.chat.as_ref().unwrap();
    assert!(body.names_me && body.answers_me);
    assert_eq!(
        body.mentioned_member_ids.as_deref(),
        Some(std::slice::from_ref(&w.owner))
    );
    assert_eq!(mentions::count(&w.calls, id), 2);
    w.look(1);
    w.read(1, 0);
    w.settle();
    assert_eq!(w.calls.block_on(mention_count(id, before)).unwrap(), None);
    assert!(page(&w, before, 2, Some(1)).is_none());
    assert_eq!(mentions::count(&w.calls, id), 1);
    let again = page(&w, revision(), 3, None).unwrap();
    assert_eq!(ids(&again.hits), ids(&first.hits));
    let action = w.action();
    do_withdraw_post(w.mira, w.chats[1].clone(), action, wanted[1].clone(), false).unwrap();
    w.posts[8].deleted = true;
    w.settle();
    let changed = page(&w, revision(), 4, Some(3)).unwrap();
    assert!(changed.replace && !changed.more && !changed.incomplete);
    assert_eq!(ids(&changed.hits), BTreeSet::from([wanted[0].clone()]));
    assert_eq!(mentions::count(&w.calls, id), 0);
    w.close(0);
    assert_eq!(w.calls.block_on(mention_count(id, before)).unwrap(), None);
    assert!(page(&w, before, 5, None).is_none());
    w.reopen(0);
    edits_after_read(&mut w);
}

// The setting can be changed and withdrawn on either device. The original
// action, repeated after replacement, cannot bring its writer back.
fn private_writer(w: &mut World) {
    let [laptop, phone] = w.mine.each_ref().map(|d| d.as_ref().unwrap().id);
    let settings = request(&w.personal, FeatureDto::Personal);
    let slot = hex::encode("discord-me");
    let max = u64::MAX.to_string();
    let first = w.action();
    for bad in ["", "0", "01", "+1", "18446744073709551616"] {
        assert!(do_set_discord_me(laptop, first.clone(), Some(bad.into())).is_err());
    }
    for (device, action, writer) in [
        (laptop, first.clone(), Some(max.clone())),
        (phone, w.action(), Some("42".into())),
        (laptop, w.action(), None),
    ] {
        let answer = do_set_discord_me(device, action, writer.clone()).unwrap();
        assert_eq!(answer.refusal, None);
        assert_eq!(answer.item.as_ref(), Some(&slot));
        let again = do_set_discord_me(laptop, first.clone(), Some(max.clone())).unwrap();
        assert_eq!(again.refusal, None);
        w.settle();
        for at in 0..2 {
            w.look(at);
            let d = w.mine[at].as_mut().unwrap();
            let frame = d.app.settle().unwrap();
            assert_eq!(frame.channels.discord_me, writer);
            let window = read_window(d.id, &settings).unwrap();
            let row = rows(&window).iter().find(|r| r.id == slot).unwrap();
            let setting = row.body.setting.as_ref().unwrap();
            assert_eq!(setting.discord_me, writer);
            assert_eq!(setting.chat_id_hex, None);
            assert_eq!(
                (setting.alert, setting.dimmed, setting.read),
                (None, None, None)
            );
        }
        let other = read_window(w.mira, &settings).unwrap();
        assert_eq!(other.status.state, StateDto::NoAccess);
        assert!(rows(&other).is_empty());
    }
}

// One device sees the original mentions. The other first sees the
// removals. Both must keep the reply and drop the plain notification.
fn edits_after_read(w: &mut World) {
    w.choose(0, 0, Some(AlertLevelDto::Mentions));
    let original = w.posts.len();
    for way in [Way::Plain, Way::Answer(0)] {
        w.post(w.mira, 0, ("@Will Test", true), way);
    }
    w.settle();
    w.look(0);
    for i in original..original + 2 {
        w.edit(i, false);
    }
    w.settle();
    w.look(0);
    w.look(1);

    // An edit can call both devices even after both have the writer mark.
    let n = w.posts.len();
    w.post(w.mira, 0, ("plain", false), Way::Plain);
    w.settle();
    w.look(0);
    w.read(0, 0);
    w.settle();
    let check = |w: &mut World, at: usize, rings, alert, pending: bool| {
        let d = w.mine[at].as_mut().unwrap();
        let frame = d.app.settle().unwrap();
        let chat = frame
            .channels
            .channels
            .iter()
            .find(|c| c.id_hex == w.chats[0])
            .unwrap();
        assert_eq!(chat.unread_count, Some(0));
        assert_eq!(frame.alerts.rings, rings);
        let calls = frame
            .alerts
            .chats
            .iter()
            .filter(|c| c.chat_id_hex == w.chats[0]);
        let items: Vec<_> = calls.map(|c| (&c.item, c.count)).collect();
        assert_eq!(
            items,
            if alert {
                vec![(&w.posts[n].id, 1)]
            } else {
                vec![]
            }
        );
        let state = session_node(d.id).unwrap().watch_state();
        let rev = *state.borrow();
        assert_eq!(
            mentions::count(&w.calls, d.id),
            u32::from(pending),
            "device {at}, action {}, revision {rev} now {}",
            w.actions,
            *state.borrow()
        );
        d.id
    };
    let baseline = [0, 1].map(|at| {
        w.mine[at]
            .as_mut()
            .unwrap()
            .app
            .settle()
            .unwrap()
            .alerts
            .rings
    });
    for (at, rings) in baseline.into_iter().enumerate() {
        check(w, at, rings, false, false);
    }
    let [a, b] = baseline.map(|r| r + 1);
    w.edit(n, true);
    w.settle();
    let id = check(w, 0, a, true, true);
    check(w, 1, b, true, true);
    let chat_id_hex = w.chats[0].clone();
    let displayed = |item: &str| {
        let window = read_window(id, &request(&chat_id_hex, FeatureDto::Chat)).unwrap();
        let row = rows(&window).iter().find(|r| r.id == item).unwrap();
        SeenEditDto {
            chat_id_hex: chat_id_hex.clone(),
            item: item.to_owned(),
            version: row.body.chat.as_ref().unwrap().mention_version.unwrap(),
        }
    };
    let late = displayed(&w.posts[n].id);
    let settings = request(&w.personal, FeatureDto::Personal);
    let marks = || rows(&read_window(id, &settings).unwrap()).to_vec();
    let before = marks();
    w.edit(n, true);
    w.settle();
    do_mark_edits_seen(id, vec![late]).unwrap();
    check(w, 0, a, true, true);
    check(w, 1, b, true, true);
    // Looking clears the announcement even if the row is off screen.
    w.show(0, Some(0));
    check(w, 0, a, false, true);
    w.show(0, None);
    let node = session_node(id).unwrap();
    let rev = *node.watch_state().borrow();
    do_mark_edits_seen(id, vec![displayed(&w.posts[n].id)]).unwrap();
    assert_eq!(w.calls.block_on(mention_count(id, rev)).unwrap(), None);
    check(w, 0, a, false, false);
    check(w, 1, b, true, true);
    assert_eq!(marks(), before);
    drop(node);
    w.close(1);
    // Restart alone: the unread addition was local to the session, but
    // the phone has the edited text without asking either peer for it.
    w.reopen_offline(1);
    w.settle();
    let phone = check(w, 1, 0, false, false);
    let rev = *session_node(phone).unwrap().watch_state().borrow();
    let page = w
        .calls
        .block_on(list_mentions(phone, rev, 1, None, true))
        .unwrap()
        .unwrap();
    assert!(page.hits.iter().any(|h| h.row.id == w.posts[n].id));
    // Reconnecting can cancel a count even without a single new message.
    w.connect(1);
    let app = &mut w.mine[1].as_mut().unwrap().app;
    loop {
        let frame = app.next().unwrap();
        assert_eq!(frame.alerts.rings, 0);
        if frame.channels.routes.len() == 2 {
            break;
        }
    }
    assert_eq!(w.calls.block_on(mention_count(phone, rev)).unwrap(), None);
    for (names, pending) in [(true, false), (false, false), (true, true), (false, false)] {
        w.edit(n, names);
        w.settle();
        check(w, 0, a, false, pending);
        check(w, 1, 0, false, pending);
    }
    // One unread reply, even with an unread addition. Reading only the
    // addition leaves the reply; removing the name cannot take it either.
    let reply = w.posts.len();
    w.post(w.mira, 0, ("reply", false), Way::Answer(0));
    w.edit(reply, true);
    w.settle();
    assert_eq!(mentions::count(&w.calls, id), 1);
    do_mark_edits_seen(id, vec![displayed(&w.posts[reply].id)]).unwrap();
    assert_eq!(mentions::count(&w.calls, id), 1);
    w.edit(reply, false);
    w.settle();
    assert_eq!(mentions::count(&w.calls, id), 1);
}

#[test]
fn mentions_recheck_a_saved_post_and_forget_a_group_after_leaving() {
    let mut w = World::with_group(true);
    let id = w.mine[0].as_ref().unwrap().id;
    let node = session_node(id).unwrap();
    let revision = || *node.watch_state().borrow();
    let check = |w: &World, n, after, expected| {
        let rev = revision();
        let page = w.calls.block_on(list_mentions(id, rev, n, after, true));
        let page = page.unwrap().unwrap();
        assert!(page.replace && !page.more && !page.incomplete);
        assert_eq!(page.hits.len(), expected);
        assert_eq!(
            mentions::count(&w.calls, id),
            u32::try_from(expected).unwrap()
        );
        page.hits
    };
    let plain = w.posts.len();
    w.post(w.mira, 1, ("plain", false), Way::Plain);
    w.settle();
    w.look(0);
    w.read(0, 1);
    w.settle();
    w.post(w.mira, 1, ("@Will Test", true), Way::Plain);
    w.settle();
    let first = check(&w, 1, None, 1);
    let item = first[0].row.id.clone();
    let chat = w.chats[1].clone();
    let action = w.action();
    let fire = do_set_reaction(id, chat.clone(), action, item.clone(), "🔥".into(), true);
    assert_eq!(fire.unwrap().refusal, None);
    let saved = check(&w, 2, Some(1), 1);
    assert_eq!(saved[0].row.id, item);
    assert_eq!(saved[0].row.body.chat.as_ref().unwrap().reactions.len(), 1);
    // The badge now includes both an unread post and an edit of a read post.
    w.edit(plain, true);
    w.settle();
    let edited = check(&w, 3, Some(2), 2);
    let row = &edited
        .iter()
        .find(|h| h.row.id == w.posts[plain].id)
        .unwrap()
        .row;
    let delayed = SeenEditDto {
        chat_id_hex: chat.clone(),
        item: row.id.clone(),
        version: row.body.chat.as_ref().unwrap().mention_version.unwrap(),
    };
    // A namesake joins after the original writer named this member.
    let path = w._root.path().join("another");
    let network = export_join(id).unwrap();
    let join = prepare_join(path.to_str().unwrap().into(), NAME.into(), None, network).unwrap();
    admit_member_device(id, join).unwrap();
    let fresh = check(&w, 4, Some(3), 2);
    assert_eq!(fresh[0].row.id, item);
    let before = revision();
    do_leave_dm(id, chat).unwrap();
    let stale = w
        .calls
        .block_on(list_mentions(id, before, 5, Some(4), true));
    assert!(stale.unwrap().is_none());
    check(&w, 6, Some(4), 0);
    // Leaving already discarded the pending read. The delayed report
    // cannot change even the local edit marks.
    let seen = || node.channels(&[], |_| Default::default()).unwrap().marks.1;
    let left = seen();
    do_mark_edits_seen(id, vec![delayed]).unwrap();
    assert_eq!(seen(), left);
    check(&w, 7, None, 0);
}

#[test]
fn mentions_follow_a_phone_read_even_at_999_plus() {
    use lalia_node::UnreadCount;

    let mut w = World::new();
    let id = w.mine[0].as_ref().unwrap().id;
    let phone = w.mine[1].as_ref().unwrap().id;
    let node = session_node(id).unwrap();
    let chat = audience(&w.chats[0]);
    w.post(w.mira, 0, ("@Will Test", true), Way::Plain);
    w.settle();
    // The phone saw only the mention. It sends its read much later.
    w.look(1);
    for _ in 0..1000 {
        w.post(w.mira, 0, ("ordinary", false), Way::Plain);
    }
    let end = &w.posts.last().unwrap().id;
    w.until(id, &request(&w.chats[0], FeatureDto::Chat), |rows| {
        rows.last().is_some_and(|r| r.id == *end)
    });
    let summary = || {
        let all = node.channels(&[chat], |_| Default::default()).unwrap();
        let row = all
            .list
            .channels
            .iter()
            .find(|c| c.audience_id == chat)
            .unwrap();
        assert_eq!(row.summary.unread, UnreadCount::Known(1000));
        (all.tokens[&chat], all.revision)
    };
    let (token, before) = summary();
    assert_eq!(mentions::count(&w.calls, id), 1);
    w.read(1, 0);
    let settings = request(&w.personal, FeatureDto::Personal);
    let at = |rows: &[ItemRowDto]| {
        rows.iter()
            .map(|r| (r.id.clone(), r.place))
            .collect::<BTreeSet<_>>()
    };
    let sent = at(rows(&read_window(phone, &settings).unwrap()));
    assert!(!sent.is_empty());
    w.until(id, &settings, |rows| at(rows).is_superset(&sent));
    let (same, after) = summary();
    assert_eq!(token, same);
    assert_ne!(before, after);
    assert_eq!(mentions::count(&w.calls, id), 0);
}

#[test]
fn mentions_discard_a_partial_count_when_the_phone_reads_between_turns() {
    use lalia_node::UnreadCount;
    use lalia_node::sync::search::Badge;

    let mut w = World::new();
    let id = w.mine[0].as_ref().unwrap().id;
    let node = session_node(id).unwrap();
    w.post(w.mira, 0, ("@Will Test", true), Way::Plain);
    w.settle();
    w.look(1);
    let mut badge = Badge::default();
    let before = *node.watch_state().borrow();
    let mut partial = None;
    let stopped = badge.count(&node, before, |found| {
        partial = Some(found);
        found == 0
    });
    assert_eq!(stopped.unwrap(), None);
    assert_eq!(partial, Some(1));
    w.read(1, 0);
    w.settle();
    let after = *node.watch_state().borrow();
    assert_ne!(before, after);
    assert_eq!(
        badge.count(&node, after, |_| true).unwrap(),
        Some(UnreadCount::Known(0))
    );
}

#[test]
fn mentions_finish_the_count_under_arrivals_and_then_include_the_new_part() {
    use lalia_node::UnreadCount::Known;
    use lalia_node::sync::search::Badge;

    let mut w = World::new();
    let id = w.mine[0].as_ref().unwrap().id;
    let node = session_node(id).unwrap();
    let rev = || *node.watch_state().borrow();
    let last = |w: &World| {
        let end = &w.posts.last().unwrap().id;
        w.until(id, &request(&w.chats[0], FeatureDto::Chat), |rows| {
            rows.last().is_some_and(|r| r.id == *end)
        });
    };
    let history = || node.channels(&[], |_| Default::default()).unwrap().history;
    let before = history();
    w.post(w.mira, 0, ("@Will Test", true), Way::Plain);
    for _ in 0..520 {
        w.post(w.mira, 0, ("ordinary", false), Way::Plain);
    }
    w.post(w.mira, 0, ("newest", false), Way::Answer(0));
    last(&w);
    let mut badge = Badge::default();
    let mut arrivals = 0;
    let first = badge.count(&node, rev(), |partial| {
        if partial == 1 {
            // Another hit arrives before the oldest one is counted.
            w.post(w.mira, 0, ("@Will Test", true), Way::Plain);
            last(&w);
            arrivals += 1;
        }
        true
    });
    assert_eq!(first.unwrap(), Some(Known(2)));
    assert!(arrivals > 0);
    assert_eq!(history(), before);
    let mut expected = 2 + arrivals;
    assert_eq!(
        badge.count(&node, rev(), |_| true).unwrap(),
        Some(Known(expected))
    );
    // More than two whole turns arrive before the next question.
    for i in 0..530 {
        if i % 256 == 0 {
            w.post(w.mira, 0, ("@Will Test", true), Way::Answer(0));
            expected += 1;
        } else {
            w.post(w.mira, 0, ("ordinary", false), Way::Plain);
        }
    }
    last(&w);
    let mut between = false;
    let count = badge.count(&node, rev(), |partial| {
        between |= u64::from(partial) == expected - 1;
        true
    });
    assert!(between);
    assert_eq!(count.unwrap(), Some(Known(expected)));
}

#[test]
fn mentions_finish_the_open_list_through_plain_posts_and_other_peoples_replies() {
    use lalia_node::search::{End, Pace};
    use lalia_node::sync::search::Mentions;

    let mut w = World::with_group(true);
    let id = w.mine[0].as_ref().unwrap().id;
    let node = session_node(id).unwrap();
    let dir = w._root.path().join("third");
    let third = open_local_session(dir.to_str().unwrap().into(), true).unwrap();
    let third = third.session_id;
    connect_sessions(id, third).unwrap();
    let window = request(&w.chats[0], FeatureDto::Chat);
    w.until(third, &window, |rows| {
        rows.iter().any(|r| r.id == w.posts[4].id)
    });
    w.post(w.mira, 0, ("@Will Test", true), Way::Plain);
    for _ in 0..110 {
        w.post(w.mira, 0, ("history", false), Way::Plain);
    }
    w.post(w.mira, 0, ("newest", false), Way::Answer(0));
    w.settle();
    let mut list = Mentions::default();
    let pace = Pace {
        turn: 2,
        some: 2,
        none: 5,
        ..Pace::default()
    };
    let mut hits = Vec::new();
    let mut reply = w.posts[4].id.clone();
    let mut done = false;
    for i in 0..=40 {
        if i > 0 {
            let to = (i > 20).then_some(reply);
            let from = if i % 2 == 1 { third } else { w.mira };
            let action = w.action();
            let words = format!("post {i}");
            let send = do_send_post(
                from,
                w.chats[0].clone(),
                action,
                words.clone(),
                words,
                to,
                vec![],
            );
            reply = send.unwrap().item.unwrap();
            for reader in [id, third, w.mira] {
                w.until(reader, &window, |rows| rows.iter().any(|r| r.id == reply));
            }
        }
        let rev = *node.watch_state().borrow();
        let page = list
            .page(&node, rev, i > 0, pace, || true)
            .unwrap()
            .unwrap();
        assert_eq!(page.0, i == 0);
        for hit in page.1.hits {
            hits.push(hit.page.places[0].clone());
        }
        assert!(!hits.is_empty());
        if matches!(page.1.end, End::Done) {
            assert!(i > 20);
            done = true;
        }
    }
    assert!(done);
    assert_eq!(hits.len(), 2);
    assert!(hits[0] > hits[1]);
    assert_eq!(mentions::count(&w.calls, id), 2);
    close_session(third).unwrap();
}

#[test]
fn mentions_cannot_report_zero_while_marks_or_messages_are_unknown() {
    use lalia_node::UnreadCount;
    use lalia_node::sync::search::Badge;

    let mut w = World::new();
    w.look(0);
    w.read(0, 0);
    w.settle();
    // Pausing rebuild work does not stop incoming writes. Keep the same
    // revision for both questions so cancellation cannot look like Unknown.
    w.close(0);
    let dir = w.mine[0].as_ref().err().unwrap().to_str().unwrap();
    let id = open_local_session(dir.into(), true).unwrap().session_id;
    w.opened(0, id);
    let node = session_node(id).unwrap();
    let mut badge = Badge::default();
    let chats = [
        (&w.personal, FeatureDto::Personal),
        (&w.chats[0], FeatureDto::Chat),
    ];
    for (n, (chat, feature)) in chats.into_iter().enumerate() {
        let window = request(chat, feature);
        w.until(id, &window, |_| true);
        let quiet = w.calls.block_on(node.pause_work());
        w.calls.block_on(node.rebuild(audience(chat))).unwrap();
        let rev = *node.watch_state().borrow();
        let count = badge.count(&node, rev, |_| true).unwrap();
        assert_eq!(count, Some(UnreadCount::Unknown), "rebuilding {chat}");
        assert_eq!(w.calls.block_on(mention_count(id, rev)).unwrap(), None);
        let number = u64::try_from(n + 1).unwrap();
        let page = w.calls.block_on(list_mentions(id, rev, number, None, true));
        assert_eq!(*node.watch_state().borrow(), rev, "rebuilding {chat}");
        assert_eq!(page.unwrap().unwrap().incomplete, n == 1);
        drop(quiet);
        w.until(id, &window, |_| true);
    }
    assert_eq!(mentions::count(&w.calls, id), 0);
}

#[test]
fn mentions_recover_a_lost_page_and_stop_on_close() {
    let mut w = World::new();
    let id = w.mine[0].as_ref().unwrap().id;
    for _ in 0..105 {
        w.post(w.mira, 0, ("@Will Test", true), Way::Plain);
    }
    w.settle();
    let node = session_node(id).unwrap();
    let state = || *node.watch_state().borrow();
    assert_eq!(mentions::count(&w.calls, id), 100);
    // The app asks again from the top when the state changed under it. Late
    // work and the network may still change it here.
    let pages = |rev, asked| {
        let page = |n, after: Option<u64>, open| {
            let after = after.map(|n| asked + n);
            w.calls
                .block_on(list_mentions(id, rev, asked + n, after, open))
                .unwrap()
        };
        let first = page(1, None, true)?;
        assert!(first.more && first.replace);
        let lost = page(2, Some(1), true)?;
        assert!(lost.more && !lost.replace);
        let again = page(3, Some(1), true)?;
        assert!(again.more && again.replace);
        let second = page(4, Some(3), true)?;
        assert!(second.more && !second.replace);
        let last = page(5, Some(4), true)?;
        assert!(!last.more && !last.replace);
        let hits = again.hits.iter().chain(&second.hits).chain(&last.hits);
        let shown: Vec<_> = hits.map(|h| &h.row.id).collect();
        let expected: Vec<_> = w.posts[6..].iter().rev().map(|p| &p.id).collect();
        assert_eq!(shown, expected);
        assert!(page(7, None, false).is_none());
        assert!(page(6, Some(5), true).is_none());
        let opened = page(8, None, true)?;
        assert!(opened.replace && opened.more);
        assert_eq!(opened.hits[0].row.id, first.hits[0].row.id);
        Some(())
    };
    let (mut rev, mut asked) = (state(), 0);
    while pages(rev, asked).is_none() {
        assert_ne!(state(), rev, "a page is withheld and nothing changed");
        (rev, asked) = (state(), asked + 8);
    }
    assert_eq!(mentions::count(&w.calls, id), 100);
}

// Each case opens three whole profiles. Their time says nothing about the
// draws.
#[hegel::test(test_cases = 40, suppress_health_check = [HealthCheck::TooSlow])]
fn what_calls_is_announced_until_it_is_read(tc: TestCase) {
    eprintln!("alerts begin");
    let mut w = World::new();
    #[cfg(all(
        feature = "highlight-trial",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    trial::observe(&w);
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
                    ("hello film", false),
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
                    if tc.draw(gs::booleans()) {
                        w.edit(n, false);
                    } else {
                        let (item, action) = (w.posts[n].id.clone(), w.action());
                        let chat_id = w.chats[w.posts[n].chat].clone();
                        do_withdraw_post(w.mira, chat_id, action, item, false).unwrap();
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
