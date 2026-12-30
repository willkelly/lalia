//! The IDs that the app gets for Chat and Personal, on two devices of one
//! member. This suite moves into the feature adapters of the one test kit
//! (`Exchange`) when that is on this branch, so do not grow it.
//! The model knows only what was asked, never how the store keeps it.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use hegel::{HealthCheck, Hegel, Settings, TestCase, generators as gs};
use lalia_api::api::*;
use lalia_contract::{DecideResult, ItemEntry};
use lalia_node::{
    AudienceId, ChatFeature, CommandContext, CommandOutcome, CommandRequest, CommandTarget,
    EventId, FeatureDef, FeatureLabel, ItemAim, ItemRowView, MemberId, NetworkId,
    TypedRosterRequest, derive_personal_replica_id,
};
use ring::digest::{SHA256, digest};
use tokio::runtime::Runtime;

const LIMIT: u32 = 200;
const REBUILD: &str = "UPDATE chats SET version=1";
/// Saving fails, as on a full disk.
const FAULT: &str = "CREATE TRIGGER fault BEFORE INSERT ON sent
    BEGIN SELECT RAISE(ABORT, 'fault'); END";
/// The chat stays unprepared. Settings and new polls, which refer to nothing
/// in it, do not mind.
const STUCK: &str = "UPDATE chats SET version=1 WHERE chat IN (SELECT chat FROM listed_chats);
    CREATE TRIGGER fault BEFORE UPDATE OF next ON chats WHEN OLD.next IS NOT NULL
    BEGIN SELECT RAISE(ABORT, 'fault'); END";

/// Settings that no read accepts, as a disk error, and the way back.
const BROKEN: &str = "UPDATE items SET stamp=stamp||'x' WHERE feature IN
    (SELECT feature FROM items WHERE effect_chat IS NOT NULL)";
const MENDED: &str = "UPDATE items SET stamp=CAST(stamp AS INTEGER) WHERE typeof(stamp)='text'";

/// Writes Chat entries that no version of Chat can read.
struct Unreadable;

impl FeatureDef for Unreadable {
    type State = <ChatFeature as FeatureDef>::State;
    type Decoded = <ChatFeature as FeatureDef>::Decoded;
    type Command = u8;
    type Refuse = &'static str;
    const LABEL: FeatureLabel = FeatureLabel::Chat;
    const VIEW_VERSION: u32 = 1;

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        let stamp = payload[2..].try_into().unwrap();
        (ItemAim::Create, i64::from_be_bytes(stamp), None)
    }
    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        ChatFeature::start(create)
    }
    fn add(_: &mut Self::State, _: &ItemEntry<'_, Self::Decoded>) {}
    fn show(state: &Self::State, _: Option<lalia_node::ChatAuthorId>) -> ItemRowView {
        ChatFeature::show(state, None)
    }
    fn command_op(_: &u8) -> &'static str {
        "unreadable"
    }
    fn command_target(_: &u8) -> CommandTarget {
        CommandTarget::New {
            draft_scope: Vec::new(),
        }
    }
    fn command_fingerprint(variant: &u8) -> Result<Vec<u8>, Self::Refuse> {
        Ok(vec![*variant])
    }
    fn decide(
        _: Option<&Self::State>,
        _: Option<&Self::State>,
        context: &CommandContext<'_>,
        variant: &u8,
    ) -> DecideResult<Self::Refuse> {
        let stamp = context.stamp_ms.to_be_bytes();
        DecideResult::Write([&[0xff, *variant], stamp.as_slice()].concat())
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Message {
        text: String,
        reply_to: Option<String>,
        edited: bool,
        withdrawn: bool,
        reactions: BTreeSet<String>,
        poll: Option<Poll>,
    },
    Damaged,
}

const LEVELS: [Option<AlertLevelDto>; 4] = [
    None,
    Some(AlertLevelDto::Nothing),
    Some(AlertLevelDto::Mentions),
    Some(AlertLevelDto::Everything),
];

#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Post(String, Option<String>),
    /// The message, its new text and the fingerprint of the one that was seen.
    Edit(String, String, String),
    Withdraw(String),
    React(String, bool),
    Poll(String, bool),
    Vote(String, Vec<u32>),
    Close(String, bool),
    Read(String),
    Alert(Option<AlertLevelDto>),
    Dim(bool),
}

/// Both devices are one member, so there is one vote.
#[derive(Clone, Debug, PartialEq)]
struct Poll {
    several: bool,
    vote: BTreeSet<u32>,
    closed: bool,
    seen: Option<Vec<u32>>,
}

impl Poll {
    fn counts(&self) -> Vec<u32> {
        (0..3).map(|n| u32::from(self.vote.contains(&n))).collect()
    }
}

/// A command that was saved, to be sent again later.
#[derive(Clone)]
struct Saved {
    action: String,
    ask: Ask,
    item: String,
}

struct Device {
    dir: PathBuf,
    key: String,
    id: u64,
    frames: App,
    latest: SessionFrameDto,
    settings: BTreeSet<String>,
}

struct World {
    root: tempfile::TempDir,
    member: MemberId,
    personal: String,
    calls: Runtime,
    general: String,
    devices: [Device; 2],
    rows: BTreeMap<String, Shown>,
    /// The choice of what is announced, and dimmed.
    flags: (Option<AlertLevelDto>, bool),
    actions: u64,
}

/// The app's windows for Chat and Personal go through the same read.
fn watch(id: u64, general: &str, personal: &str) -> (App, SessionFrameDto) {
    let windows = [
        (general, FeatureDto::Chat),
        (personal, FeatureDto::Personal),
    ];
    let window = |(chat, feature): (&str, _)| WindowRequestDto {
        chat_id_hex: chat.to_owned(),
        feature,
        item: None,
        limit: LIMIT,
        at: None,
    };
    show_windows(id, 1, windows.map(window).to_vec(), vec![]).unwrap();
    let mut frames = App::open(id);
    let first = frames.next().unwrap();
    (frames, first)
}

fn window(frame: &SessionFrameDto, feature: FeatureDto) -> &WindowDto {
    let mut windows = frame.windows.iter();
    windows.find(|w| w.feature == feature).unwrap()
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for file in std::fs::read_dir(from).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), to.join(file.file_name())).unwrap();
    }
}

fn bytes(hex: &str) -> [u8; 32] {
    hex::decode(hex).unwrap().try_into().unwrap()
}

fn pick(tc: &TestCase, len: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(len - 1))
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let [a, b] = ["a", "b"].map(|name| root.path().join(name));
        let path = |dir: &Path| dir.to_str().unwrap().to_owned();
        let first = create_profile(path(&a), "will".into(), true).unwrap();
        let general = first.default_chat_id_hex.clone();
        let network = export_join(first.session_id).unwrap();
        let member = Some(first.member_id_hex.clone());
        let owner = MemberId::from_bytes(bytes(&first.member_id_hex));
        let network_id = NetworkId::from_bytes(bytes(&first.network_id_hex));
        let request = prepare_join(path(&b), "will".into(), member, network).unwrap();
        let join = admit_member_device(first.session_id, request).unwrap();
        let second = open_joined_session(path(&b), join, true).unwrap();
        connect_sessions(first.session_id, second.session_id).unwrap();
        let personal = hex::encode(derive_personal_replica_id(network_id, owner).as_bytes());
        let device = |dir, session: SessionOpenDto| {
            let (frames, latest) = watch(session.session_id, &general, &personal);
            Device {
                dir,
                key: session.device_id_hex,
                id: session.session_id,
                frames,
                latest,
                settings: BTreeSet::new(),
            }
        };
        let mut world = Self {
            root,
            member: owner,
            calls: Runtime::new().unwrap(),
            devices: [device(a, first), device(b, second)],
            general,
            personal,
            rows: BTreeMap::new(),
            flags: (None, false),
            actions: 0,
        };
        world.exchange();
        world
    }

    fn action(&mut self) -> String {
        self.actions += 1;
        format!("action-{}", self.actions)
    }

    /// Wait for a frame that covers everything the device has saved by now
    /// and for which `done` holds.
    fn wait(
        &mut self,
        at: usize,
        done: impl Fn(&ChannelViewDto, &[ItemRowDto]) -> bool,
    ) -> &SessionFrameDto {
        let device = &mut self.devices[at];
        let saved = *session_node(device.id).unwrap().watch_state().borrow();
        loop {
            let frame = &device.latest;
            let mut chats = frame.channels.channels.iter();
            if frame.state_rev >= saved
                && frame.show_number == 1
                && window(frame, FeatureDto::Personal).status.state == StateDto::Ready
                && chats.any(|c| {
                    let rows = rows(window(frame, FeatureDto::Chat));
                    c.id_hex == self.general && done(c, rows)
                })
            {
                return &device.latest;
            }
            device.latest = device.frames.next().unwrap();
        }
    }

    fn check(&mut self) {
        for at in 0..2 {
            self.wait(at, |chat, _| {
                chat.unconfirmed == 0 && chat.status.state == StateDto::Ready
            });
        }
        self.compare();
    }

    fn compare(&mut self) {
        for at in 0..2 {
            self.compare_at(at);
        }
    }

    /// The device shows exactly what was asked.
    fn compare_at(&mut self, at: usize) {
        let frame = self
            .wait(at, |chat, _| chat.status.state == StateDto::Ready)
            .clone();
        assert_eq!(frame.channels.personal_chat_id_hex, self.personal);
        let messages = rows(window(&frame, FeatureDto::Chat));
        // The core's order: by place, and in one place items before damage.
        let order = |row: &ItemRowDto| {
            let damaged = row.status == RowStatusDto::Damaged;
            (row.place, damaged.then_some(row.changed), row.id.clone())
        };
        assert!(
            messages.is_sorted_by_key(order),
            "device {at}: {messages:?}"
        );
        let shown: Vec<_> = messages
            .iter()
            .map(|row| (row.id.clone(), shown(row)))
            .collect();
        let by_id: BTreeMap<_, _> = shown.iter().cloned().collect();
        assert_eq!(by_id.len(), shown.len(), "an ID names two rows: {shown:?}");
        assert_eq!(by_id, self.rows, "device {at}");
        let settings: BTreeSet<_> = rows(window(&frame, FeatureDto::Personal))
            .iter()
            .map(|row| row.id.clone())
            .collect();
        assert!(settings.is_superset(&self.devices[at].settings));
        let asked: BTreeSet<_> = self.devices.iter().flat_map(|d| &d.settings).collect();
        assert!(settings.iter().all(|item| asked.contains(item)));
        for list in &frame.windows {
            for row in rows(list) {
                self.alone(at, list, row);
            }
        }
    }

    /// The row has exactly the body of its feature, and its ID opens a window
    /// with that row only. A damaged row names no item.
    fn alone(&self, at: usize, list: &WindowDto, row: &ItemRowDto) {
        let request = WindowRequestDto {
            chat_id_hex: list.chat_id_hex.clone(),
            feature: list.feature,
            item: Some(row.id.clone()),
            limit: 1,
            at: None,
        };
        let alone = read_window(self.devices[at].id, &request);
        let damaged = row.status == RowStatusDto::Damaged;
        assert_eq!(row.reason.is_some(), damaged, "{row:?}");
        let body = |feature| !damaged && list.feature == feature;
        assert_eq!(row.body.chat.is_some(), body(FeatureDto::Chat), "{row:?}");
        assert_eq!(
            row.body.setting.is_some(),
            body(FeatureDto::Personal),
            "{row:?}"
        );
        if damaged {
            assert!(alone.is_err());
        } else {
            let alone = alone.unwrap();
            let rows = rows(&alone);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, row.id);
            // The sibling may have written or confirmed since the frame.
            if (rows[0].changed, rows[0].delivered) == (row.changed, row.delivered) {
                assert_eq!(&rows[0], row);
            }
        }
    }

    fn reopen(&mut self, at: usize) {
        let device = &mut self.devices[at];
        let session = open_local_session(device.dir.to_str().unwrap().into(), true).unwrap();
        device.id = session.session_id;
        (device.frames, device.latest) = watch(session.session_id, &self.general, &self.personal);
    }

    /// Until both are linked, for the same reason.
    fn connect(&mut self) {
        connect_sessions(self.devices[0].id, self.devices[1].id).unwrap();
        for device in &mut self.devices {
            while !device.latest.channels.online {
                device.latest = device.frames.next().unwrap();
            }
        }
    }

    fn close(&mut self, at: usize) {
        self.devices[at].frames.close().unwrap();
    }

    fn sql(&self, at: usize, sql: &str) {
        rusqlite::Connection::open(self.devices[at].dir.join("lalia.sqlite3"))
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }

    fn restart(&mut self, at: usize, sql: &str) {
        self.close(at);
        self.sql(at, sql);
        self.reopen(at);
    }

    /// The settings cannot be read for a while. The next commit after that
    /// is a draft, which shows nothing, but the failed window is read again.
    fn fail(&mut self, tc: &TestCase, at: usize) {
        self.close(at);
        self.sql(at, BROKEN);
        self.reopen(at);
        let settings = |w: &Self| {
            let settings = window(&w.devices[at].latest, FeatureDto::Personal);
            settings.status.state
        };
        let (id, chat) = (self.devices[at].id, self.general.clone());
        let commit = |text: &str| {
            let draft = DraftDto {
                chat_id_hex: chat.clone(),
                item_hex: String::new(),
                action_id: text.to_owned(),
                text: text.to_owned(),
                base_fp_hex: String::new(),
                files: Vec::new(),
            };
            do_save_drafts(id, chat.clone(), vec![draft]).unwrap();
        };
        let failed = settings(self) == StateDto::Failed;
        for (broken, state, text) in [
            (true, StateDto::Failed, "first"),
            (false, StateDto::Ready, "second"),
        ] {
            if !broken {
                self.sql(at, MENDED);
            }
            let frames = &mut self.devices[at].frames;
            let answer = frames.during(|| commit(text)).flatten();
            if failed {
                // The node may commit work of its own, and that heals it too.
                assert!(answer.is_some() || !broken, "not read again");
                self.devices[at].latest = self.devices[at].frames.settle().unwrap();
                assert_eq!(settings(self), state);
            }
        }
        if failed {
            tc.event("failed window");
        }
        self.connect();
    }

    fn send(&self, at: usize, action: &str, ask: &Ask) -> Result<AnswerDto, ApiError> {
        self.sender(at, action, ask)()
    }

    /// The same as a call that another thread can make.
    fn sender(
        &self,
        at: usize,
        action: &str,
        ask: &Ask,
    ) -> impl FnOnce() -> Result<AnswerDto, ApiError> + Send + 'static {
        let (id, chat, action) = (self.devices[at].id, self.general.clone(), action.to_owned());
        let personal = self.personal.clone();
        // A read names the page that is on the screen when it is asked for.
        let (page, place) = match ask {
            Ask::Read(item) => {
                let page = window(&self.devices[at].latest, FeatureDto::Chat);
                let row = rows(page).iter().find(|r| r.id == *item).unwrap();
                (page.arrival, row.at.clone())
            }
            _ => (0, String::new()),
        };
        let ask = ask.clone();
        move || match ask {
            Ask::Post(text, reply) => {
                do_send_post(id, chat, action, text.clone(), text, reply, Vec::new())
            }
            Ask::Edit(item, text, seen) => {
                do_edit_post(id, chat, action, item, text.clone(), text, Some(seen))
            }
            Ask::Withdraw(item) => do_withdraw_post(id, chat, action, item, false),
            Ask::React(item, on) => do_set_reaction(id, chat, action, item, "🔥".into(), on),
            Ask::Poll(text, several) => {
                let choices = ["a", "b", "c"].map(String::from).into();
                do_send_poll(id, chat, action, text.clone(), text, choices, several)
            }
            Ask::Vote(item, choices) => do_vote(id, chat, action, item, choices),
            Ask::Close(item, on) => do_close_poll(id, chat, action, item, on),
            Ask::Read(_) => do_mark_read(id, personal, chat, action, place, page),
            Ask::Alert(level) => do_set_alert(id, personal, Some(chat), action, level),
            Ask::Dim(on) => do_set_dim(id, personal, chat, action, on),
        }
    }

    /// Both devices are of one member, who has nothing unread and so writes
    /// no mark.
    fn read(&mut self, at: usize, action: &str, ask: &Ask) {
        let Ask::Read(item) = ask else {
            unreachable!("only a read has a place")
        };
        // Nobody can see a row before the window has it.
        self.wait(at, |_, rows| rows.iter().any(|r| r.id == *item));
        let answer = self.send(at, action, ask).unwrap();
        assert_eq!((answer.refusal, answer.item), (None, None), "{ask:?}");
    }

    /// Send something new. The answer must name the item it acted on.
    fn ask(&mut self, at: usize, action: String, ask: Ask) -> Saved {
        let answer = self.send(at, &action, &ask).unwrap();
        assert_eq!(answer.refusal, None, "{ask:?}");
        let item = answer.item.unwrap();
        let slot = |name| format!("{}{}", hex::encode(name), self.general);
        match &ask {
            Ask::Post(text, _) | Ask::Poll(text, _) => {
                // The whole key, so that nothing has to be looked up to use it.
                assert!(item.starts_with(&self.devices[at].key), "{item}");
                assert_eq!(item.len(), 96, "{item}");
                let message = Shown::Message {
                    text: text.clone(),
                    reply_to: if let Ask::Post(_, reply_to) = &ask {
                        reply_to.clone()
                    } else {
                        None
                    },
                    edited: false,
                    withdrawn: false,
                    reactions: BTreeSet::new(),
                    poll: if let Ask::Poll(_, several) = ask {
                        Some(Poll {
                            several,
                            vote: BTreeSet::new(),
                            closed: false,
                            seen: None,
                        })
                    } else {
                        None
                    },
                };
                assert!(self.rows.insert(item.clone(), message).is_none());
            }
            Ask::Edit(target, ..)
            | Ask::Withdraw(target)
            | Ask::React(target, _)
            | Ask::Vote(target, _)
            | Ask::Close(target, _) => {
                assert_eq!(&item, target);
                let Some(Shown::Message {
                    text,
                    edited,
                    withdrawn,
                    reactions,
                    poll,
                    ..
                }) = self.rows.get_mut(target)
                else {
                    panic!("{ask:?} changed no message");
                };
                match &ask {
                    Ask::Edit(_, new, _) => (*text, *edited) = (new.clone(), true),
                    Ask::React(_, true) => drop(reactions.insert("🔥".into())),
                    Ask::React(_, false) => reactions.clear(),
                    Ask::Vote(_, new) => {
                        poll.as_mut().unwrap().vote = new.iter().copied().collect();
                    }
                    Ask::Close(_, on) => {
                        let poll = poll.as_mut().unwrap();
                        poll.closed = *on;
                        poll.seen = on.then(|| poll.counts());
                    }
                    _ => {
                        *withdrawn = true;
                        text.clear();
                        reactions.clear();
                        *poll = None;
                    }
                }
            }
            Ask::Read(_) => unreachable!("answered above"),
            Ask::Alert(level) => {
                assert_eq!(item, slot("alert/"));
                self.flags.0 = *level;
            }
            Ask::Dim(on) => {
                assert_eq!(item, slot("dim/"));
                self.flags.1 = *on;
            }
        }
        if matches!(ask, Ask::Alert(_) | Ask::Dim(_)) {
            self.devices[at].settings.insert(item.clone());
        }
        Saved { action, ask, item }
    }

    fn refused(&self, at: usize, action: &str, ask: &Ask, kind: RefusalKindDto) -> Option<String> {
        let answer = self.send(at, action, ask).unwrap();
        assert_eq!(answer.refusal, Some(kind), "{ask:?}");
        answer.item
    }

    fn post(&mut self, at: usize, reply_to: Option<String>) -> String {
        let action = self.action();
        self.ask(at, action.clone(), Ask::Post(action, reply_to))
            .item
    }

    fn unreadable(&mut self, at: usize, event: [u8; 16], variant: u8) {
        let request = CommandRequest {
            chat: AudienceId::from_bytes(bytes(&self.general)),
            action_id: self.action(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: Some(EventId::from_bytes(event)),
            command: variant,
        };
        let node = session_node(self.devices[at].id).unwrap();
        let outcome = self
            .calls
            .block_on(node.command::<Unreadable>(request))
            .unwrap();
        assert!(
            matches!(outcome, CommandOutcome::Done { .. }),
            "{outcome:?}"
        );
        let id = format!("entry:{}{}", self.devices[at].key, hex::encode(event));
        self.rows.insert(id, Shown::Damaged);
    }

    /// The device loses its last entry, writes another with the same
    /// identity, and only then meets its sibling, which holds the first.
    fn second_copy(&mut self, at: usize, event: [u8; 16]) {
        self.close(at);
        let saved = self.root.path().join("copy");
        copy(&self.devices[at].dir, &saved);
        self.reopen(at);
        self.connect();
        self.unreadable(at, event, 1);
        self.check();
        self.close(at);
        std::fs::remove_dir_all(&self.devices[at].dir).unwrap();
        std::fs::rename(&saved, &self.devices[at].dir).unwrap();
        self.reopen(at);
        self.unreadable(at, event, 2);
        self.connect();
        // The copy that loses stays unconfirmed.
        self.exchange();
        self.compare();
    }

    /// A confirmed entry can still wait for its key at the reader.
    fn exchange(&mut self) {
        for from in 0..2 {
            let id = self.post(from, None);
            self.wait(1 - from, |_, rows| rows.iter().any(|r| r.id == id));
        }
    }

    /// Any ID from a frame names a target, whichever device wrote it.
    fn draw(&self, tc: &TestCase) -> Ask {
        let ids: Vec<_> = self.rows.keys().collect();
        let id = ids[pick(tc, ids.len())].clone();
        let text = format!("text-{}", self.actions);
        let vote = [vec![], vec![0], vec![2], vec![0, 1], vec![1, 3]];
        match pick(tc, 13) {
            7 | 8 => Ask::Poll(text, tc.draw(gs::booleans())),
            // Mostly a poll, if there is one.
            n @ 9..=12 => {
                let polls: Vec<_> = (self.rows.iter())
                    .filter(|(_, row)| matches!(row, Shown::Message { poll: Some(_), .. }))
                    .map(|(id, _)| id.clone())
                    .collect();
                let id = match polls.len() {
                    0 => id,
                    len => polls[pick(tc, len)].clone(),
                };
                match n {
                    12 => Ask::Close(id, tc.draw(gs::booleans())),
                    _ => Ask::Vote(id, vote[pick(tc, vote.len())].clone()),
                }
            }
            0 => Ask::Post(text, Some(id)),
            1 => {
                let seen = match &self.rows[&id] {
                    Shown::Message { text, .. } => hex::encode(digest(&SHA256, text.as_bytes())),
                    Shown::Damaged => String::new(),
                };
                Ask::Edit(id, text, seen)
            }
            2 => Ask::Withdraw(id),
            3 => Ask::React(id, tc.draw(gs::booleans())),
            4 => Ask::Read(id),
            5 => Ask::Alert(LEVELS[pick(tc, 4)]),
            _ => Ask::Dim(tc.draw(gs::booleans())),
        }
    }

    /// An ID that is no message is refused before anything is asked.
    fn damaged(&self, ask: &Ask) -> bool {
        let (Ask::Post(_, Some(id))
        | Ask::Edit(id, ..)
        | Ask::Withdraw(id)
        | Ask::React(id, _)
        | Ask::Vote(id, _)
        | Ask::Close(id, _)) = ask
        else {
            return false;
        };
        self.rows.get(id) == Some(&Shown::Damaged)
    }

    /// Chat itself refuses it, whenever it is asked now.
    fn forbidden(&self, ask: &Ask) -> bool {
        let (Ask::Vote(id, _) | Ask::Close(id, _)) = ask else {
            return self.deleted(ask);
        };
        let Shown::Message {
            poll: Some(poll), ..
        } = &self.rows[id]
        else {
            return true;
        };
        let Ask::Vote(_, choices) = ask else {
            return false;
        };
        let known = choices.iter().all(|&n| n < 3);
        poll.closed || !known || (choices.len() > 1 && !poll.several)
    }

    fn deleted(&self, ask: &Ask) -> bool {
        let (Ask::Edit(id, ..) | Ask::React(id, true)) = ask else {
            return false;
        };
        matches!(
            self.rows[id],
            Shown::Message {
                withdrawn: true,
                ..
            }
        )
    }

    fn change(&mut self, tc: &TestCase, at: usize) {
        let (action, ask) = (self.action(), self.draw(tc));
        if self.damaged(&ask) {
            tc.event("damaged target");
            assert!(self.send(at, &action, &ask).is_err());
        } else if self.forbidden(&ask) {
            self.refused(at, &action, &ask, RefusalKindDto::Feature);
        } else if let Ask::Read(_) = ask {
            self.read(at, &action, &ask);
        } else {
            self.over_newer(at, &action, &ask);
            self.ask(at, action, ask);
        }
    }

    /// The person saw another text than the message has now. That writes
    /// nothing, and the same action can be done once they have seen it.
    fn over_newer(&self, at: usize, action: &str, ask: &Ask) {
        if let Ask::Edit(id, text, _) = ask {
            let ask = Ask::Edit(id.clone(), text.clone(), "0".repeat(64));
            self.refused(at, action, &ask, RefusalKindDto::Changed);
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // Together, because a device that is left alone dials the other one,
        // and closing during that takes 3 seconds, until QUIC gives up.
        std::thread::scope(|scope| {
            for device in &self.devices {
                scope.spawn(|| drop(close_session(device.id)));
            }
        });
    }
}

fn shown(row: &ItemRowDto) -> Shown {
    let Some(body) = &row.body.chat else {
        return Shown::Damaged;
    };
    assert!(row.id.starts_with(&row.author_device_hex));
    Shown::Message {
        text: body.text.clone(),
        reply_to: body.reply_to.clone(),
        edited: body.edited,
        withdrawn: row.status == RowStatusDto::Deleted,
        reactions: body.reactions.iter().map(|r| r.emoji.clone()).collect(),
        poll: body.poll.as_ref().map(|poll| {
            assert_eq!(poll.choices, ["a", "b", "c"]);
            assert!(!poll.newer && poll.votes.iter().all(|vote| vote.mine));
            assert!(poll.votes.len() <= 1 && [1, 3].contains(&poll.most));
            let mine = poll.votes.first();
            Poll {
                several: poll.most == 3,
                vote: mine.iter().flat_map(|v| v.choices.clone()).collect(),
                closed: poll.closed,
                seen: poll.seen.clone(),
            }
        }),
    }
}

// Each case opens two whole profiles. On a busy machine that is slow, which
// says nothing about the draws. Both tests together took 111 seconds there.
#[hegel::test(
    test_cases = 40,
    show_statistics = true,
    suppress_health_check = [HealthCheck::TooSlow]
)]
fn an_id_names_one_item_everywhere(tc: TestCase) {
    let mut w = World::new();
    for step in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(12)) {
        let at = pick(&tc, 2);
        let event = [step; 16];
        match pick(&tc, 9) {
            0 => {
                w.post(at, None);
            }
            1 => w.unreadable(at, event, 0),
            how @ 2..=3 => {
                w.restart(at, if how == 2 { "" } else { REBUILD });
                w.connect();
            }
            4 => drop(w.devices[at].frames.lose()),
            _ => w.change(&tc, at),
        }
        w.check();
    }
    if tc.draw(gs::booleans()) {
        w.fail(&tc, pick(&tc, 2));
        w.check();
    }
    if tc.draw(gs::booleans()) {
        tc.event("second copy");
        w.second_copy(pick(&tc, 2), [0xee; 16]);
    }
}

/// Same operation and action ID, other content.
fn altered(ask: &Ask, other: &str) -> Ask {
    let other = other.to_owned();
    match ask.clone() {
        Ask::Post(text, reply) => Ask::Post(text + "!", reply),
        Ask::Edit(id, text, seen) => Ask::Edit(id, text + "!", seen),
        Ask::Withdraw(_) => Ask::Withdraw(other),
        Ask::React(id, on) => Ask::React(id, !on),
        Ask::Poll(text, several) => Ask::Poll(text, !several),
        Ask::Vote(id, choices) => Ask::Vote(id, if choices.is_empty() { vec![0] } else { vec![] }),
        Ask::Close(id, on) => Ask::Close(id, !on),
        Ask::Read(_) => unreachable!("a read is not saved as a command"),
        Ask::Alert(level) => Ask::Alert(match level {
            None => Some(AlertLevelDto::Nothing),
            Some(_) => None,
        }),
        Ask::Dim(on) => Ask::Dim(!on),
    }
}

/// Every saved command gives its first answer again, and refuses to take
/// other content under the same ID.
fn answer_again(tc: &TestCase, w: &World, saved: &[Saved]) {
    if saved.is_empty() {
        return;
    }
    let Saved { action, ask, item } = &saved[pick(tc, saved.len())];
    let again = w.send(0, action, ask).unwrap();
    assert_eq!((again.item.as_ref(), again.refusal), (Some(item), None));
    let unknown = "ff".repeat(48);
    let named = w.refused(0, action, &altered(ask, &unknown), RefusalKindDto::Conflict);
    assert_eq!(named.as_ref(), Some(item), "{ask:?}");
}

#[test]
fn a_command_has_one_answer() {
    let mut at_once = 0;
    Hegel::new(|tc| one_answer(tc, &mut at_once))
        .settings(
            Settings::new()
                .test_cases(40)
                .show_statistics(true)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    assert!(at_once > 0, "never sent two commands at once");
}

fn one_answer(tc: TestCase, at_once: &mut u32) {
    let mut w = World::new();
    let founder = w.devices[0].id;
    let network = export_join(founder).unwrap();
    let dir = w.root.path().join("c").to_str().unwrap().to_owned();
    let other = prepare_join(dir, "bob".into(), None, network).unwrap();
    let bob = MemberId::from_bytes(bytes(&other.member_id_hex));
    admit_member_device(founder, other).unwrap();
    let mut saved = Vec::new();
    // The other device stays away after the first restart. To close while the
    // two connect takes 3 seconds, until QUIC gives up on an answer.
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(12)) {
        let (action, ask) = (w.action(), w.draw(&tc));
        if let Ask::Read(_) = ask {
            w.read(0, &action, &ask);
            continue;
        }
        let setting = matches!(ask, Ask::Alert(_) | Ask::Dim(_));
        let deleted = w.forbidden(&ask);
        match pick(&tc, 8) {
            0 => {
                let unknown = Ask::Edit("ff".repeat(48), "x".into(), "0".repeat(64));
                w.refused(0, &action, &unknown, RefusalKindDto::NotFound);
                let large = Ask::Post("x".repeat(300_000), None);
                w.refused(0, &action, &large, RefusalKindDto::TooLarge);
            }
            1 => w.restart(0, ""),
            fault @ 2..=3 if !deleted => {
                let free = setting || matches!(ask, Ask::Poll(..));
                let stuck = fault == 2 && !free;
                tc.event(if stuck { "unprepared" } else { "disk error" });
                w.restart(0, if stuck { STUCK } else { FAULT });
                w.refused(0, &action, &ask, RefusalKindDto::Later);
                answer_again(&tc, &w, &saved);
                w.restart(0, "DROP TRIGGER fault");
                w.compare_at(0);
                saved.push(w.ask(0, action, ask));
            }
            5 if matches!(ask, Ask::Poll(..)) => {
                tc.event("new poll, unprepared");
                w.restart(0, STUCK);
                saved.push(w.ask(0, action, ask));
                answer_again(&tc, &w, &saved);
                w.restart(0, "DROP TRIGGER fault");
            }
            4 if !setting && !deleted => {
                tc.event("access lost");
                let members = |members| TypedRosterRequest::SetChannelMembers {
                    audience_id: AudienceId::from_bytes(bytes(&w.general)),
                    members,
                };
                administer_session(w.devices[0].id, members(vec![bob])).unwrap();
                w.refused(0, &action, &ask, RefusalKindDto::NoAccess);
                answer_again(&tc, &w, &saved);
                administer_session(w.devices[0].id, members(vec![w.member, bob])).unwrap();
                w.compare_at(0);
                saved.push(w.ask(0, action, ask));
            }
            5 if !deleted => {
                tc.event("at once");
                *at_once += 1;
                // Twice the same and a post beside it. Any order gives this.
                let post = (w.action(), Ask::Post("beside".into(), None));
                let calls = [
                    w.sender(0, &action, &ask),
                    w.sender(0, &post.0, &post.1),
                    w.sender(0, &action, &ask),
                ];
                let [one, _, two] = calls
                    .map(std::thread::spawn)
                    .map(|call| call.join().unwrap().unwrap());
                assert_eq!((&one.item, &one.refusal), (&two.item, &two.refusal));
                for (action, ask) in [(action, ask), post] {
                    saved.push(w.ask(0, action, ask));
                }
                assert_eq!(one.item.as_ref(), Some(&saved[saved.len() - 2].item));
            }
            _ if deleted => drop(w.refused(0, &action, &ask, RefusalKindDto::Feature)),
            _ => {
                w.over_newer(0, &action, &ask);
                saved.push(w.ask(0, action, ask));
            }
        }
        answer_again(&tc, &w, &saved);
        w.compare_at(0);
        let chats = &w.devices[0].latest.channels.channels;
        let chat = chats.iter().find(|c| c.id_hex == w.general).unwrap();
        assert_eq!((chat.own_alert, chat.dimmed), w.flags);
        let settings = rows(window(&w.devices[0].latest, FeatureDto::Personal));
        let settings = || settings.iter().filter_map(|row| row.body.setting.as_ref());
        let shown = (
            settings().find_map(|s| s.alert),
            settings().find_map(|s| s.dimmed).unwrap_or(false),
        );
        assert_eq!(shown, w.flags);
    }
}
