//! After a peer history has settled, change one thing at a time while its
//! Links stay up. Then no other event can hide a lost trigger.
//! The model here is only the list of chats, their posts and who is in them.
//! The log also covers the history before: it checks what a device wrote to
//! its Links and how it ended its streams. The walk, push and list rows of
//! the wiring are not checked here: they need the originals and the fixed
//! chat list of the history before. The pairs are, once all have ended.
use super::*;
use lalia_contract::{DraftRecord, FeatureOps, UnreadCount};
use lalia_core::CoreStore;
use lalia_core::sync::Leave;
use lalia_node::sync::app_reader::observe::Step as ReadStep;
use lalia_node::sync::{Class, Observation};
use lalia_node::{ChatCommand, ChatRefuse, FeatureDef, LinkClock, WindowReadError};
use lalia_proto::app::Root;
use lalia_proto::link::{Keeper, State as LinkState};
use lalia_proto::sync::pair::{Binding, Demand, Effect, Event as Input, Reason};
use lalia_proto::sync::{Network, Open};
use lalia_proto::trust::DmBody;
use std::fmt::Write as _;
use std::future::poll_fn;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};
use tokio::io::AsyncWrite;
use tokio::sync::watch;

/// So often a settle may go round, or the devices dial again, before that
/// counts as endless. Both report progress each time, so no quiet minute
/// would ever end them.
const ROUNDS: usize = 1000;

impl Peer {
    pub(super) async fn save_draft(&self, chat: AudienceId, text: String) -> anyhow::Result<()> {
        let request = CommandRequest {
            chat,
            action_id: text.clone(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: chat_command::native(text.clone(), None),
        };
        let draft = DraftRecord {
            feature: ChatFeature::LABEL,
            chat,
            item: Vec::new(),
            action_id: text.clone(),
            text,
            base_nr: 0,
            base_fp: Vec::new(),
        };
        let drafts = vec![(draft, request)];
        self.node.save_drafts::<ChatFeature>(chat, drafts).await
    }
}

// --- how the devices open their files ---

/// The node adds the built-in features that its caller left out.
pub(super) fn forget_features(seed: u8, features: &mut Vec<FeatureOps>) {
    let built_in: Vec<_> = lalia_node::builtin_features()
        .into_iter()
        .map(|f| f.label)
        .collect();
    features.retain(|f| match seed {
        2 => !built_in.contains(&f.label),
        3 => f.label != built_in[0],
        _ => true,
    });
}

/// Close the device and read the chat list that the app finds in its file:
/// every channel of the roster and every private chat with a known body.
pub(super) async fn close(p: &Peer) {
    p.node.shutdown().await.unwrap();
    check_list(p.seed, &p.core, p.limits, &p.node.trust().unwrap());
}

fn check_list(seed: u8, core: &CoreConfig, limits: Limits, trust: &trust::Trust) {
    let chats = trust.dm_ids().filter(|&a| trust.body(a).is_some());
    let expected = chats.chain([Channel.a(), Bridged.a()]).collect();
    let config = lalia_core::sync::Config {
        network: network(),
        service: seed_dev(SERVICE),
        local: id(seed),
        limits,
    };
    let store = CoreStore::open(core.clone(), config).unwrap();
    assert_eq!(store.listed_chats(), &expected, "chat list of {seed}");
}

// --- a network stream that takes only so many frames ---

type Output = Box<dyn AsyncWrite + Unpin + Send>;

#[derive(Default)]
struct Valve {
    left: usize,
    waiting: Vec<Waker>,
}

/// A device without a valve can write as much as it wants.
#[derive(Clone, Default)]
pub(super) struct Valves(Arc<Mutex<BTreeMap<DeviceId, Valve>>>, watch::Sender<()>);

impl Valves {
    pub(super) fn wrap(&self, local: DeviceId, output: Output) -> Output {
        Box::new(Writer {
            local,
            output,
            valves: self.clone(),
        })
    }
    fn close(&self, d: DeviceId) {
        self.0.lock().unwrap().insert(d, Valve::default());
    }
    async fn pass(&self, d: DeviceId) {
        let mut written = self.1.subscribe();
        let left = |frames: usize| {
            let mut valves = self.0.lock().unwrap();
            let valve = valves.get_mut(&d).unwrap();
            valve.left += frames;
            valve.waiting.drain(..).for_each(Waker::wake);
            valve.left
        };
        let mut frames = 1;
        while left(frames) > 0 {
            frames = 0;
            written.changed().await.unwrap();
        }
    }
    fn open(&self, d: DeviceId) {
        let valve = self.0.lock().unwrap().remove(&d).unwrap();
        valve.waiting.into_iter().for_each(Waker::wake);
    }
}

struct Writer {
    local: DeviceId,
    output: Output,
    valves: Valves,
}

impl AsyncWrite for Writer {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if let Some(valve) = self.valves.0.lock().unwrap().get_mut(&self.local) {
            if valve.left == 0 {
                valve.waiting.push(cx.waker().clone());
                return Poll::Pending;
            }
            valve.left -= 1;
            self.valves.1.send_replace(());
        }
        Pin::new(&mut self.output).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.output).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.output).poll_shutdown(cx)
    }
}

// --- what one process wrote and how it ended its streams ---

type Place = (DeviceId, AudienceId);

enum Fact {
    Roster(Handle, EntryHash),
    List(Handle),
    Want(Handle, AudienceId),
    // The Links that carried the current Want, or None if none is due.
    Demand(Place, Option<BTreeSet<Handle>>),
    Bound(Session),
    Ended(Session, Reason),
    Refused(Session, Reason),
}

#[derive(Default)]
pub(super) struct Log {
    facts: Vec<Fact>,
    allowed: bool,
}

impl Log {
    pub(super) fn record(&mut self, fact: &Observation<'_>) {
        use Observation as O;
        match fact {
            O::NetworkWrite(h, frame, _, Poll::Ready(Ok(_))) => self.facts.push(match frame {
                Network::Roster(env) => Fact::Roster(*h, entry_envelope_hash(env)),
                Network::List(_) => Fact::List(*h),
                Network::Want(a, _) => Fact::Want(*h, *a),
                _ => return,
            }),
            O::Begin(start, _) => self.facts.push(Fact::Bound(start.binding.id)),
            O::Write(start, bytes, 0, Poll::Ready(Ok(n))) if *n == bytes.len() => {
                self.facts.push(Fact::Bound(start.binding.id));
            }
            O::PairInput(key, pair, facts, event) => {
                self.allowed = facts.trust.session(key.0, key.1) != SyncScope::None;
                if let Input::Ended(Binding { id, .. }, why) = event
                    && matches!(pair.state(), PairState::Open(s, _) if s.binding.id == *id)
                {
                    self.facts
                        .push(Fact::Ended(*id, why.unwrap_or(Reason::Local)));
                }
            }
            O::PairResult(key, pair, effects) => {
                for effect in *effects {
                    match effect {
                        Effect::Cancel(b, why) => self.facts.push(Fact::Ended(b.id, *why)),
                        Effect::Refuse(h, o, why) => {
                            self.facts.push(Fact::Refused(session(h.peer, o), *why));
                        }
                        _ => {}
                    }
                }
                #[warn(clippy::wildcard_enum_match_arm)]
                let due = match pair.demand() {
                    Demand::High {
                        pending: true,
                        sent,
                        ..
                    } if self.allowed => Some(sent.clone()),
                    Demand::Low { .. } | Demand::High { .. } => None,
                };
                self.facts.push(Fact::Demand(*key, due));
            }
            _ => {}
        }
    }

    fn wants(&self, links: &BTreeSet<Handle>) -> Vec<AudienceId> {
        let wants = self.facts.iter().filter_map(|f| match f {
            Fact::Want(link, a) if links.contains(link) => Some(*a),
            _ => None,
        });
        wants.collect()
    }

    /// The process has ended and its log is whole.
    pub(super) fn check(&self, local: DeviceId, h: &History) {
        let mut offered = BTreeSet::new();
        let mut bound = BTreeSet::new();
        let mut ends = Vec::new();
        for (at, fact) in self.facts.iter().enumerate() {
            match *fact {
                Fact::Roster(link, id) => {
                    assert!(
                        offered.insert((link, id)),
                        "offered {id:?} twice on {link:?}"
                    );
                }
                Fact::Bound(id) => drop(bound.insert(id)),
                Fact::Ended(id, why) if bound.contains(&id) => ends.push((at, id, why)),
                Fact::Refused(id, why) => ends.push((at, id, why)),
                _ => {}
            }
        }
        let mut stopped = false;
        let mut last = BTreeSet::new();
        for (at, id, mut why) in ends {
            let remote = id.peer;
            let id = Session { peer: local, ..id };
            let traffic = h.traffic_between(local, remote).lock().unwrap();
            // A closing process ends all its streams at once, before its
            // pairs hear that the Links are gone. It sends nothing after.
            if !stopped && traffic.resets.get(&id) != Some(&why) {
                stopped = true;
                let quiet = |f: &Fact| matches!(f, Fact::Ended(..) | Fact::Demand(..));
                assert!(
                    self.facts[at..].iter().all(quiet),
                    "{id:?} ended by {why:?}"
                );
            }
            if stopped {
                assert!(last.insert((remote, id.audience)), "{id:?} ended late");
                why = Reason::Local;
            }
            // The other device learns why, instead of a silent end.
            assert_eq!(traffic.resets.get(&id), Some(&why), "reset of {id:?}");
            assert_eq!(traffic.stops.get(&id), Some(&why), "stop of {id:?}");
        }
        self.check_turns();
    }

    // Nothing that waits for a Link can be overtaken twice by the same
    // chat, or by two lists in a row.
    fn check_turns(&self) {
        let mut due = BTreeMap::<Place, (usize, BTreeSet<Handle>)>::new();
        let mut wanted = BTreeMap::<(Handle, AudienceId), usize>::new();
        let mut listed = BTreeMap::<Handle, usize>::new();
        for (i, fact) in self.facts.iter().enumerate() {
            let (link, chat, before) = match fact {
                Fact::Demand(key, None) => {
                    due.remove(key);
                    continue;
                }
                Fact::Demand(key, Some(sent)) => {
                    let entry = due.entry(*key).or_insert_with(|| (i, BTreeSet::new()));
                    if sent.is_empty() && !entry.1.is_empty() {
                        entry.0 = i;
                    }
                    entry.1.clone_from(sent);
                    continue;
                }
                Fact::Want(link, a) => {
                    listed.remove(link);
                    (link, Some(*a), wanted.insert((*link, *a), i))
                }
                Fact::List(link) => (link, None, listed.insert(*link, i)),
                _ => continue,
            };
            let Some(before) = before else { continue };
            for (&(peer, a), (since, sent)) in &due {
                assert!(
                    peer != link.peer || Some(a) == chat || *since > before || sent.contains(link),
                    "{a:?} waited on {link:?} while {chat:?} had two turns"
                );
            }
        }
    }
}

fn session(peer: DeviceId, o: &Open) -> Session {
    Session {
        peer,
        audience: o.audience,
        start: o.start,
        counter: o.counter,
    }
}

impl History {
    pub(super) fn traffic_between(&self, a: DeviceId, b: DeviceId) -> &Mutex<link::Traffic> {
        if bridge::third(a) || bridge::third(b) {
            &self.secondary_traffic
        } else {
            &self.traffic
        }
    }
}

// --- the drawn steps ---

#[derive(Clone, Copy, Debug)]
enum Stop {
    Once,
    Twice,
    // Drop the future after this many polls, then ask again.
    Cancelled(usize),
    // Commands before and after it in the same queue.
    Racing(usize, usize),
    // Another thread sends commands until the writer has ended.
    Crossing,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Make {
        by: usize,
        three: bool,
        count: usize,
        both: bool,
    },
    Post {
        by: usize,
        chat: usize,
        again: bool,
    },
    // A full page of entries waits for the key that arrives with them.
    Burst {
        by: usize,
        count: usize,
    },
    Leave {
        by: usize,
        chat: usize,
    },
    // One stream ends, with or without a reason. Then someone posts.
    // `alone`: a device that failed does nothing more, like an older
    // version without the timer. The other one must start the chat again.
    Lose {
        leaf: usize,
        chat: usize,
        silent: bool,
        by: usize,
        alone: bool,
    },
    // One more Link to the same device. Then one of the two goes away.
    Second {
        newest: bool,
        silent: bool,
        chat: usize,
        by: usize,
    },
    Choke {
        leaf: usize,
        chat: usize,
        turns: [bool; 3],
    },
    Rebuild {
        by: usize,
        chats: [usize; 3],
        steps: usize,
        barred: bool,
    },
    Replay {
        by: usize,
        post: usize,
        damaged: bool,
    },
    /// Lose the saved body of a private chat, and close once without it.
    Body {
        by: usize,
        chat: usize,
    },
    /// Make a DM while apart. Its only witness goes bad before it is sent.
    Witness {
        by: usize,
        three: bool,
    },
    Reopen {
        by: usize,
        stop: Stop,
    },
    /// Something with a shared folder.
    Folder {
        by: usize,
        act: folders::Act,
        pick: Pick,
    },
}

const SAVE_WHILE_STOPPING: &str = "save while it stops";
const HALF_STOP: &str = "reopen after half a stop";

/// What a step sets out to do. A step that finds nothing to do says why.
pub(super) const KINDS: [&str; 24] = [
    "make",
    "make at both ends",
    "post",
    "post again",
    "burst",
    "leave",
    "lose a stream",
    "lose a stream silently",
    "start again for a failed device",
    "second Link",
    "second Link lost silently",
    "choke",
    "rebuild",
    "rebuild and bar",
    "replay",
    "replay damaged",
    "body",
    "witness",
    "reopen",
    HALF_STOP,
    "remove",
    SAVE_WHILE_STOPPING,
    "refuse behind the stop",
    "folder",
];

/// A step of this kind did all of its work.
pub(super) fn cell(kind: &str) -> String {
    format!("live {kind}")
}

impl Step {
    fn kind(&self) -> &'static str {
        match self {
            Step::Make { both: false, .. } => "make",
            Step::Make { .. } => "make at both ends",
            Step::Post { again: false, .. } => "post",
            Step::Post { .. } => "post again",
            Step::Burst { .. } => "burst",
            Step::Leave { .. } => "leave",
            Step::Lose { silent: true, .. } => "lose a stream silently",
            Step::Lose { alone: true, .. } => "start again for a failed device",
            Step::Lose { .. } => "lose a stream",
            Step::Second { silent: false, .. } => "second Link",
            Step::Second { .. } => "second Link lost silently",
            Step::Choke { .. } => "choke",
            Step::Rebuild { barred: false, .. } => "rebuild",
            Step::Rebuild { .. } => "rebuild and bar",
            Step::Replay { damaged: false, .. } => "replay",
            Step::Replay { .. } => "replay damaged",
            Step::Body { .. } => "body",
            Step::Witness { .. } => "witness",
            Step::Reopen {
                stop: Stop::Cancelled(_),
                ..
            } => HALF_STOP,
            Step::Reopen { .. } => "reopen",
            Step::Folder { .. } => "folder",
        }
    }
}

fn count(totals: &mut Seen, kind: &str, done: bool) {
    assert!(KINDS.contains(&kind));
    let rest = if done { "" } else { ", nothing to do" };
    totals.count(cell(kind) + rest);
}

pub(super) type Done = Result<(), &'static str>;

#[derive(Clone, Copy, Debug)]
struct Removal {
    by: usize,
    leaf: usize,
}

#[derive(Debug)]
pub(super) struct Plan {
    steps: Vec<(Step, bool)>,
    removal: Option<Removal>,
    stops: [Stop; 3],
}

pub(super) fn draw(tc: &hegel::TestCase) -> Plan {
    let coin = || tc.draw(gs::booleans());
    let upto = |n: usize| tc.draw(gs::integers::<usize>().max_value(n));
    // Reduced to the number of peers, chats or posts when it runs.
    let any = || upto(59);
    let stop = || match upto(4) {
        0 => Stop::Once,
        1 => Stop::Twice,
        2 => Stop::Cancelled(upto(12)),
        3 => Stop::Racing(upto(2), 1 + upto(5)),
        _ => Stop::Crossing,
    };
    let steps: Vec<_> = (0..2 + upto(4))
        .map(|_| {
            let (by, chat) = (any(), any());
            let step = match upto(13) {
                0 | 1 => Step::Make {
                    by,
                    three: coin(),
                    count: 1 + upto(2),
                    both: coin(),
                },
                2 => Step::Post {
                    by,
                    chat,
                    again: coin(),
                },
                3 => Step::Burst {
                    by,
                    count: 17 + upto(3),
                },
                4 => Step::Leave { by, chat },
                5 => {
                    let (leaf, silent) = (any(), coin());
                    Step::Lose {
                        leaf,
                        chat,
                        silent,
                        by,
                        alone: !silent && coin(),
                    }
                }
                6 => Step::Second {
                    newest: coin(),
                    silent: coin(),
                    chat,
                    by,
                },
                7 => Step::Choke {
                    leaf: any(),
                    chat,
                    turns: [coin(), coin(), coin()],
                },
                8 => Step::Rebuild {
                    by,
                    chats: [any(), any(), any()],
                    steps: upto(9),
                    barred: coin(),
                },
                9 | 10 => Step::Replay {
                    by,
                    post: any(),
                    damaged: coin(),
                },
                11 => Step::Body { by, chat },
                12 => Step::Witness { by, three: coin() },
                _ => Step::Reopen { by, stop: stop() },
            };
            (step, upto(2) != 0)
        })
        .collect();
    let removal = coin().then(|| Removal {
        by: any(),
        leaf: any(),
    });
    let stops = [stop(), stop(), stop()];
    // Drawn last, so that a seed keeps the rest of its history.
    let folders = folders::draw(tc).into_iter();
    let folders = folders.map(|(by, act, pick, settle)| (Step::Folder { by, act, pick }, settle));
    Plan {
        steps: steps.into_iter().chain(folders).collect(),
        removal,
        stops,
    }
}

// --- the model ---

struct Post {
    signer: DeviceId,
    event: EventId,
    stamp: i64,
    text: String,
}

pub(super) struct Chat {
    pub(super) a: AudienceId,
    // None for a chat that was made in this phase.
    pub(super) room: Option<Room>,
    people: BTreeSet<u8>,
    left: BTreeSet<u8>,
    // Only those of this phase. The kit of the features knows all of them.
    posts: Vec<Post>,
}

/// What the app shows of one chat.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    // Only the visible part of a running rebuild.
    status: String,
    unread: UnreadCount,
    rows: Vec<WindowRow>,
    // Read before the rest. A Link can change the chat meanwhile.
    token: lalia_node::sync::app::TimelineToken,
}

#[derive(Default)]
struct Seat {
    // The change counter that the app watches, read before the look.
    seen: Option<(u64, BTreeMap<AudienceId, Look>)>,
    // Which jobs and classes still waited when this one had its last turn.
    jobs: BTreeMap<i64, BTreeSet<i64>>,
    classes: BTreeMap<Class, BTreeSet<Class>>,
}

pub(super) struct Live<'a> {
    pub(super) h: &'a mut History,
    first: usize,
    pub(super) chats: Vec<Chat>,
    /// From the first folder that is shared on.
    pub(super) folders: Option<folders::Folders>,
    seats: Vec<Seat>,
    events: u64,
    /// The last count that a device used in a chat, since its first post here.
    /// The store is asked only before that one.
    counts: BTreeMap<(AudienceId, DeviceId), i64>,
    // Whether commands were saved and refused, for each `Stop::Crossing`.
    crossed: Vec<[bool; 2]>,
    send_first: bool,
    cancelled_stop: bool,
    // The next stop that is given up cannot end before this read.
    reading: Option<app_reader::Hold>,
}

fn live_event(n: u64) -> EventId {
    seed_event(1_000_000 + n)
}

fn post_request(
    chat: AudienceId,
    event: EventId,
    text: &str,
    now: i64,
) -> CommandRequest<ChatCommand> {
    CommandRequest {
        chat,
        action_id: hex::encode(event.as_bytes()),
        explicit_event_id: Some(event),
        base_nr: None,
        base_fingerprint: None,
        command: chat_command::post_body(text.into(), None, now),
    }
}

pub(super) async fn begin(h: &mut History, first: usize) -> Live<'_> {
    let chats: Vec<_> = SHARED
        .into_iter()
        .map(|r| Chat {
            a: r.a(),
            room: Some(r),
            people: [1, 2].into(),
            left: BTreeSet::new(),
            posts: Vec::new(),
        })
        .collect();

    let seats = h.peers.iter().map(|_| Seat::default()).collect();
    let mut live = Live {
        h,
        first,
        chats,
        folders: None,
        seats,
        events: 0,
        counts: BTreeMap::new(),
        crossed: Vec::new(),
        send_first: false,
        cancelled_stop: false,
        reading: None,
    };
    live.settle().await;
    live.check();
    live
}

pub(super) fn directed() -> [String; 7] {
    [
        format!("Chat refused {}", features::SAME_EVENT),
        cell(HALF_STOP),
        features::EDIT_BESIDE_NEWER.into(),
        features::TAKEN_BACK.into(),
        voice::cell("app ended"),
        files::GIVEN_UP.into(),
        seen::KEY_TAKEN_AFTER.into(),
    ]
}

/// The draws can meet these too, but need not.
pub(super) fn on_purpose(totals: &Seen) {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let [same, half, edit, back, ended, gone, taken] = directed();
        first::step("directed", 0, None, format_args!("{same}"));
        let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
        h.connect().await;
        h.drain(0).await;
        let mut live = begin(&mut h, 0).await;
        live.same_event().await;
        totals.count(same);
        first::step("directed", 1, Some(1), format_args!("{half}"));
        live.half_stop().await;
        totals.count(half);
        for i in [1, 0] {
            live.stop(i, Stop::Once, false).await;
        }

        // The later writer adds a required field to a post in Channel.
        // The same person edits the text, reacts with "b", deletes the
        // post and takes back "b". Count only what the command checks saw.
        first::step("directed", 2, Some(0), format_args!("{edit}, {back}"));
        let other = tempfile::tempdir().unwrap();
        let mut h = History::new(other.path(), [3_600_000; 2], false).await;
        h.features.only = Some(ChatFeature::LABEL);
        h.features.picks = vec![Pick(0), Pick(3), Pick(185), Pick(7), Pick(666)];
        let mut changes = [Change::Post(0, Channel); 5];
        changes[0] = Change::Later(Pick(96));
        let plan = Plan {
            steps: vec![],
            removal: None,
            stops: [Stop::Once; 3],
        };
        let mut trace = Trace::default();
        h.run(&changes, &plan, 0, &mut trace, &mut Seen::default())
            .await;
        totals.add_of(&h.features.seen, &edit);
        totals.add_of(&h.features.seen, &back);

        first::step("directed", 3, Some(0), format_args!("{ended}"));
        let mut seen = Seen::default();
        screen::viewer_sound(&mut seen).await;
        totals.add_of(&seen, &ended);

        first::step("directed", 4, Some(0), format_args!("{gone}"));
        let disk = tempfile::tempdir().unwrap();
        let mut h = History::new(disk.path(), [3_600_000; 2], false).await;
        h.give_up_file().await;
        totals.add_of(&h.features.seen, &gone);

        first::step("directed", 5, Some(1), format_args!("{taken}"));
        let mut seen = Seen::default();
        restore::key_taken_after(&mut seen).await;
        totals.add_of(&seen, &taken);
    });
}

pub(super) async fn run(h: &mut History, plan: &Plan, first: usize, totals: &mut Seen) {
    first::step("live setup", 0, None, format_args!("settle"));
    let mut live = begin(h, first).await;
    live.send_first = totals.of(&cell(SAVE_WHILE_STOPPING)) == 0;
    for (index, &(step, settle)) in plan.steps.iter().enumerate() {
        first::step(
            "live",
            index,
            None,
            format_args!("{step:?} settle={settle}"),
        );
        eprintln!("peer-live-step {step:?} settle={settle}");
        let done = live.step(step).await;
        eprintln!("peer-live-step ends");
        if let Err(why) = done {
            first::note(format_args!("skipped: {why}"));
            eprintln!("peer-live-skipped {}: {why}", step.kind());
        }
        count(totals, step.kind(), done.is_ok());
        live.look_all();
        if settle {
            live.settle().await;
            live.settle_folders().await;
            live.check();
        }
    }
    first::step("live", plan.steps.len(), None, format_args!("final settle"));
    live.settle().await;
    live.settle_folders().await;
    live.check();
    if let Some(removal) = plan.removal {
        first::step("remove", 0, None, format_args!("{removal:?}"));
        live.remove(removal).await;
        live.folders_without_a_device().await;
        count(totals, "remove", true);
    }
    if let Some(folders) = &live.folders {
        totals.add(&folders.seen);
    }
    for (index, i) in (0..live.h.peers.len()).rev().enumerate() {
        let quiet = plan.removal.is_none() && i + 1 == live.h.peers.len();
        first::step(
            "stop",
            index,
            Some(i),
            format_args!("{:?} quiet={quiet}", plan.stops[i]),
        );
        live.stop(i, plan.stops[i], quiet).await;
    }
    for [saved, refused] in live.crossed {
        count(totals, SAVE_WHILE_STOPPING, saved);
        count(totals, "refuse behind the stop", refused);
    }
}

impl Live<'_> {
    // Each person posts under the same event. The first tries to withdraw
    // the second person's message.
    async fn same_event(&mut self) {
        let event = self.event();
        let chat = self.chats[0].a;
        for i in [0, 1] {
            self.counting(i, 0);
            let stamp = self.h.peers[i].now;
            let text = format!("from {i}");
            let post = chat_command::post(self.node(i), chat, event, text.clone(), None, stamp);
            let message = post.await.unwrap();
            assert_eq!((message.device, message.event_id), (self.device(i), event));
            self.posted(0, message.device, event, stamp, text);
        }
        self.settle().await;
        self.check();
        let request = CommandRequest {
            chat,
            action_id: "withdraw".into(),
            explicit_event_id: Some(self.event()),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::withdraw(self.h.peers[1].message(event)),
        };
        let answer = self.node(0).command::<ChatFeature>(request).await.unwrap();
        let refused = CommandRefusal::Feature(ChatRefuse::NotCreator);
        assert!(
            matches!(&answer, CommandOutcome::Refused(r) if *r == refused),
            "{answer:?}"
        );
        self.check();
    }

    async fn half_stop(&mut self) {
        // The writer and all tasks of the node can end within one poll here,
        // when this thread has to wait for a processor.
        let chat = self.chats[0].a;
        let root = Root {
            audience: chat,
            device: self.device(1),
            event: live_event(0),
            hash: lalia_proto::ids::EntryHash([0; 32].into()),
        };
        let view = self.node(1).app_view(chat);
        self.reading = Some(app_reader::Hold::at(&view, root, ReadStep::Open));
        self.reopen(1, Stop::Cancelled(1), None).await;
        assert!(self.cancelled_stop, "no shutdown was dropped in progress");
        self.join().await;
        self.settle().await;
        self.check();
    }

    fn node(&self, i: usize) -> &Arc<Node> {
        &self.h.peers[i].node
    }
    fn device(&self, i: usize) -> DeviceId {
        id(self.h.peers[i].seed)
    }
    fn person(&self, d: DeviceId) -> u8 {
        // The third device belongs to person 1, like the first, or to nobody.
        match d {
            _ if d == id(2) => 2,
            _ if d == id(profile::BRIDGE) => 0,
            _ => 1,
        }
    }
    pub(super) fn reads(&self, i: usize, c: usize) -> bool {
        let (p, chat) = (&self.h.peers[i], &self.chats[c]);
        let person = self.person(id(p.seed));
        self.h.head.active(p.seed)
            && match chat.room {
                Some(r) => p.model.reads(r, p.seed),
                None => chat.people.contains(&person) && !chat.left.contains(&person),
            }
    }
    /// Whether somebody on a Link of this device reads the chat.
    fn heard(&self, i: usize, c: usize) -> bool {
        let mut linked = if i == 0 { 1..self.h.peers.len() } else { 0..1 };
        linked.any(|j| self.reads(j, c))
    }
    fn knows(&self, i: usize, c: usize) -> bool {
        let chat = &self.chats[c];
        chat.room.is_some_and(|r| !r.dm()) || self.node(i).trust().unwrap().body(chat.a).is_some()
    }
    fn event(&mut self) -> EventId {
        self.events += 1;
        live_event(self.events)
    }
    fn cut(&self, leaf: usize) -> Option<&CancellationToken> {
        if leaf == 1 {
            self.h.connected.as_ref()
        } else {
            self.h.secondary.as_ref()
        }
    }
    async fn step(&mut self, step: Step) -> Done {
        let n = self.h.peers.len();
        let leaves = n - 1;
        // Only a person has private chats, so `member` stands in for a bridge.
        match step {
            Step::Make {
                by,
                three,
                count,
                both,
            } => {
                for _ in 0..count {
                    self.make(self.h.member(by % n), three, both).await;
                }
            }
            Step::Post { by, chat, again } => {
                let post = self.post(by % n, chat % self.chats.len(), again).await;
                post.ok_or("cannot write there")?;
            }
            Step::Burst { by, count } => self.burst(self.h.member(by % n), count).await,
            Step::Leave { by, chat } => self.leave(self.h.member(by % n), chat).await,
            Step::Lose {
                leaf,
                chat,
                silent,
                by,
                alone,
            } => {
                self.lose(1 + leaf % leaves, chat, silent, by, alone)
                    .await?;
            }
            Step::Second {
                newest,
                silent,
                chat,
                by,
            } => {
                self.second(newest, silent, chat, by).await?;
            }
            Step::Choke { leaf, chat, turns } => self.choke(1 + leaf % leaves, chat, turns).await,
            Step::Rebuild {
                by,
                chats,
                steps,
                barred,
            } => {
                let by = if barred {
                    self.h.member(by % n)
                } else {
                    by % n
                };
                self.rebuild(by, chats, steps, barred).await;
            }
            Step::Replay { by, post, damaged } => self.replay(by % n, post, damaged).await?,
            Step::Body { by, chat } => self.lose_body(by % n, chat).await?,
            Step::Witness { by, three } => self.lose_witness(self.h.member(by % n), three).await,
            Step::Reopen { by, stop } => {
                self.reopen(by % n, stop, None).await;
                self.join().await;
            }
            Step::Folder { by, act, pick } => self.act_folder(by, act, pick).await?,
        }
        Ok(())
    }

    async fn make(&mut self, i: usize, three: bool, both: bool) -> usize {
        first::target(
            i,
            format_args!("make chat {} three={three} both={both}", self.chats.len()),
        );
        let people: BTreeSet<u8> = if three {
            [1, 2, 3].into()
        } else {
            [1, 2].into()
        };
        let nonce = u8::try_from(self.chats.len()).unwrap();
        let members = people.iter().map(|&p| seed_member(p)).collect();
        let body = DmBody::group(network(), members, [nonce; 32]).unwrap();
        self.node(i).create_dm(body.clone()).await.unwrap();
        self.chats.push(Chat {
            a: body.id(),
            room: None,
            people,
            left: BTreeSet::new(),
            posts: Vec::new(),
        });
        if both {
            let other = self.h.member((i + 1) % self.h.peers.len());
            let node = self.node(other);
            // The first one can come over a Link before this one is made.
            // Then its id is taken, but it is the same chat.
            if let Err(error) = node.create_dm(body.clone()).await {
                let error = error.downcast_ref::<lalia_node::DmError>();
                let taken = lalia_node::DmError::AudienceIdCollision(body.id());
                assert_eq!(error, Some(&taken));
            }
            assert_eq!(node.trust().unwrap().body(body.id()), Some(&body));
        }
        self.chats.len() - 1
    }

    // Links can bring the same decision first, so either answer may come. The
    // second time this device must know it.
    async fn confirm(&self, i: usize, a: AudienceId, readers: impl IntoIterator<Item = usize>) {
        let node = self.node(i);
        for j in readers.into_iter().filter(|&j| j != i) {
            let first = node.confirm_reader(a, self.device(j)).await.unwrap();
            assert_ne!(first, Confirmation::Refused, "{i} cannot confirm {j}");
            let again = node.confirm_reader(a, self.device(j)).await.unwrap();
            assert_eq!(again, Confirmation::AlreadyReached, "{i} forgot {j}");
        }
    }

    async fn post(&mut self, i: usize, c: usize, again: bool) -> Option<EventId> {
        first::target(i, format_args!("post chat {c} again={again}"));
        if !self.reads(i, c) || !self.knows(i, c) {
            return None;
        }
        let chat = &self.chats[c];
        let a = chat.a;
        if chat.room.is_none_or(Room::private) {
            let readers: Vec<_> = (0..self.h.peers.len())
                .filter(|&j| self.reads(j, c))
                .collect();
            self.confirm(i, a, readers).await;
        }
        let event = self.event();
        let text = format!("live {}", self.events);
        let stamp = self.h.peers[i].now;
        let request = post_request(a, event, &text, stamp);
        let signer = self.device(i);
        self.counting(i, c);
        for replay in [false, true].into_iter().take(1 + usize::from(again)) {
            let node = self.node(i);
            let high = node.inclusion_page(a, 0, 1).unwrap().0;
            let answer = node.command::<ChatFeature>(request.clone()).await.unwrap();
            assert!(
                matches!(answer, CommandOutcome::Done { device, event_id, replayed, .. }
                    if (device, event_id, replayed) == (signer, event, replay)),
                "{answer:?}"
            );
            let own = node.inclusion_page(a, high, 1000).unwrap().2;
            assert_eq!(own.iter().any(|row| row.origin.is_none()), !replay);
        }
        self.posted(c, signer, event, stamp, text);
        Some(event)
    }

    /// Before this device posts here.
    fn counting(&mut self, i: usize, c: usize) {
        let a = self.chats[c].a;
        let node = &self.h.peers[i].node;
        let count = self.counts.entry((a, node.device_id()));
        count.or_insert_with(|| features::last_count(node, a));
    }

    fn posted(&mut self, c: usize, signer: DeviceId, event: EventId, stamp: i64, text: String) {
        let chat = &mut self.chats[c];
        let last = self.counts.get_mut(&(chat.a, signer)).unwrap();
        let id = MessageRef {
            device: signer,
            event_id: event,
        };
        let written = features::imported((chat.a, id), text.clone(), stamp, last);
        self.h.features.record(&written);
        chat.posts.push(Post {
            signer,
            event,
            stamp,
            text,
        });
    }

    // The reader gets every entry before it opens the key. Then more than
    // one page of entries waits, next to the work of a new head.
    async fn burst(&mut self, i: usize, count: usize) {
        self.settle().await;
        let c = self.make(i, true, false).await;
        for _ in 0..count {
            self.post(i, c, false).await.unwrap();
        }
        let a = self.chats[c].a;
        let j = if i == 0 { 1 } else { 0 };
        let node = self.node(j).clone();
        let mut progress = Moves::new([&node]);
        while !self.chats[c].posts.iter().all(|p| {
            let (_, _, rows) = node.inclusion_page(a, 0, 1000).unwrap();
            rows.iter()
                .any(|row| node.record(a, row.key.id()).unwrap().unwrap().event == Some(p.event))
        }) {
            progress.changed().await;
        }
        let head = self.h.head.next();
        self.roster(j, head).await;
    }

    async fn leave(&mut self, i: usize, pick: usize) {
        self.settle().await;
        let fresh: Vec<_> = (0..self.chats.len())
            .filter(|&c| self.chats[c].people.len() == 3 && self.reads(i, c))
            .collect();
        let c = match fresh.get(pick % fresh.len().max(1)) {
            Some(&c) => c,
            None => self.make(i, true, false).await,
        };
        first::target(i, format_args!("leave chat {c}"));
        let event = self.event();
        let request = Leave {
            operation: "leave".into(),
            action_id: hex::encode(event.as_bytes()),
            fingerprint: [0; 32],
        };
        let a = self.chats[c].a;
        let receipt = self.node(i).leave(a, request.clone()).await.unwrap();
        assert_eq!(self.node(i).leave(a, request).await.unwrap().id, receipt.id);
        let person = self.person(self.device(i));
        assert!(self.chats[c].left.insert(person));
    }

    // A chat that both ends of this Link read, so they keep a stream open.
    fn shared(&self, leaf: usize, pick: usize) -> Option<usize> {
        let shared: Vec<_> = (0..self.chats.len())
            .filter(|&c| self.reads(0, c) && self.reads(leaf, c))
            .collect();
        shared.get(pick % shared.len().max(1)).copied()
    }

    /// The stream of this chat as the hub and the leaf have it.
    fn streams(&self, leaf: usize, a: AudienceId) -> [Option<Binding>; 2] {
        [(0, leaf), (leaf, 0)].map(|(i, j)| {
            let streams = self.node(i).live_streams();
            streams
                .get(&(self.device(j), a))
                .map(|&(binding, _)| binding)
        })
    }

    async fn replaced(&self, leaf: usize, a: AudienceId, old: [Option<Binding>; 2]) {
        let mut progress = Moves::new([0, leaf].map(|i| self.node(i)));
        // Another Link can carry the next one before this task looks.
        while self
            .streams(leaf, a)
            .iter()
            .zip(&old)
            .any(|(now, old)| now == old)
        {
            progress.changed().await;
        }
    }

    /// A stream that ends without a reason, as with a lost Link.
    async fn drop_stream(&self, leaf: usize, a: AudienceId) {
        let old = self.streams(leaf, a);
        assert!(old.iter().all(Option::is_some));
        let traffic = self.h.wire_of(leaf);
        traffic.lock().unwrap().lose(old[0].unwrap().id);
        self.replaced(leaf, a, old).await;
    }

    /// This device cannot save what the other one writes. It names its own
    /// fault, so only this device may start the chat again.
    async fn fail_stream(&mut self, leaf: usize, failing: usize, c: usize) {
        let a = self.chats[c].a;
        let old = self.streams(leaf, a);
        assert!(old.iter().all(Option::is_some));
        self.h.peers[failing].fail(0, disk::BROKEN);
        self.post(leaf - failing, c, false).await.unwrap();
        self.replaced(leaf, a, old).await;
        self.h.peers[failing].mend();
    }

    async fn lose(
        &mut self,
        leaf: usize,
        pick: usize,
        silent: bool,
        by: usize,
        alone: bool,
    ) -> Done {
        self.settle().await;
        let c = self.shared(leaf, pick).unwrap();
        let by = [0, leaf][by % 2];
        first::target(by, format_args!("lose leaf {leaf} chat {c}"));
        if silent {
            self.drop_stream(leaf, self.chats[c].a).await;
        } else {
            self.fail_stream(leaf, by, c).await;
        }
        if alone {
            // The clock of the failed device stands still.
            self.h.quiet().await;
            let failed = self.h.peers[by].route.due();
            let waiting = &self.h.peers[leaf - by];
            let route = &waiting.route;
            let due = route.due().expect("nobody would start again");
            // What this device saves says nothing about the other disk.
            route.advance(route.now().midpoint(due));
            let a = self.chats[c].a;
            // The time makes each text new, so there is something to write.
            let saved = waiting.save_draft(a, format!("unsent at {due}"));
            saved.await.unwrap();
            assert_eq!(route.due(), Some(due), "an own commit moved the wait");
            route.advance(due);
            self.streaming(leaf, c).await;
            assert!(failed.is_some_and(|due| due > self.h.peers[by].route.now()));
        }
        // A stream that ends without a reason takes its Link with it.
        assert_eq!(self.cut(leaf).unwrap().is_cancelled(), silent);
        if silent {
            self.join().await;
        }
        let post = self.post(by, c, false).await;
        post.map(drop).ok_or("cannot write there")
    }

    async fn second(&mut self, newest: bool, silent: bool, pick: usize, by: usize) -> Done {
        self.settle().await;
        let (a, b) = (&self.h.peers[0], &self.h.peers[1]);
        let dialling = b.node.inspect_sync(|keeper, _, _, _| {
            keeper.snapshot(id(a.seed), 0).unwrap().outgoing.is_some()
        });
        if !dialling {
            return Err("device 2 does not dial");
        }
        let release = CancellationToken::new();
        release.cancel();
        let cut = b
            .route
            .connect(&b.node, &a.node, self.h.traffic.clone(), release);
        for (p, other) in [(a, b), (b, a)] {
            self.links(p, other, 2).await;
        }
        let c = self.shared(1, pick).unwrap();
        self.post([0, 1][by % 2], c, false).await;
        let old = self.h.connected.take().unwrap();
        if silent {
            self.settle_on(&[&old, &cut]).await;
            self.drop_stream(1, self.chats[c].a).await;
            assert_ne!(old.is_cancelled(), cut.is_cancelled());
        } else if newest {
            cut.cancel();
        } else {
            old.cancel();
        }
        self.h.connected = Some(if old.is_cancelled() { cut } else { old });
        let (a, b) = (&self.h.peers[0], &self.h.peers[1]);
        for (p, other) in [(a, b), (b, a)] {
            self.links(p, other, 1).await;
        }
        Ok(())
    }

    async fn links(&self, p: &Peer, other: &Peer, count: usize) {
        Self::until(p, |keeper| {
            let links = keeper.snapshot(id(other.seed), 0).unwrap().links;
            links.keys().filter(|&&h| keeper.agreed(h)).count() == count
        })
        .await;
    }

    // The higher device can send one frame at a time. Its chats ask again
    // and again, and new chats add lists.
    async fn choke(&mut self, leaf: usize, pick: usize, turns: [bool; 3]) {
        self.settle().await;
        let (high, low) = if self.device(leaf) > self.device(0) {
            (leaf, 0)
        } else {
            (0, leaf)
        };
        let valves = self.h.wire_of(leaf).lock().unwrap().valves.clone();
        let device = self.device(high);
        valves.close(device);
        let busy = self.shared(leaf, pick).unwrap();
        let others = [self.shared(leaf, pick + 1), self.shared(leaf, pick + 2)];
        let asks: BTreeSet<_> = [Some(busy), others[0], others[1]]
            .into_iter()
            .flatten()
            .collect();
        first::target(high, format_args!("choke leaf {leaf} chats {asks:?}"));
        for c in asks {
            self.ask(leaf, high, c).await;
        }
        for make in turns {
            let written = self.wants(high, low).len();
            if make {
                self.make(self.h.member(high), false, false).await;
            }
            valves.pass(device).await;
            self.node(high).barrier().await.unwrap();
            // Whichever chat had its turn asks again at once.
            let last = self.wants(high, low).split_off(written).pop();
            let last = last.and_then(|a| self.chats.iter().position(|c| c.a == a));
            if let Some(c) = last.filter(|&c| self.reads(low, c) && self.knows(low, c)) {
                self.streaming(leaf, c).await;
                self.ask(leaf, high, c).await;
            }
        }
        valves.open(device);
    }

    /// What this device has asked the other for on the Links they have now.
    fn wants(&self, i: usize, other: usize) -> Vec<AudienceId> {
        let to = self.device(other);
        let links = self.node(i).inspect_sync(|keeper, _, _, _| {
            let links = keeper.snapshot(to, 0).unwrap().links;
            links.keys().copied().collect()
        });
        self.h.peers[i].wiring.live(|log| log.wants(&links))
    }

    async fn ask(&mut self, leaf: usize, high: usize, c: usize) {
        self.fail_stream(leaf, high, c).await;
        self.post(high, c, false).await.unwrap();
    }

    async fn streaming(&self, leaf: usize, c: usize) {
        let a = self.chats[c].a;
        let [hub, other] = [0, leaf].map(|i| self.h.peers[i].end());
        let mut progress = Moves::new([0, leaf].map(|i| self.node(i)));
        loop {
            progress.seen();
            if hub.settled(other, a) && other.settled(hub, a) {
                return;
            }
            progress.changed().await;
        }
    }

    async fn rebuild(&mut self, i: usize, picks: [usize; 3], steps: usize, barred: bool) {
        self.settle().await;
        // Small pages let a rebuild meet other work.
        self.h.peers[i].core.chunk_size = 3;
        self.reopen(i, Stop::Once, None).await;
        self.join().await;
        self.settle().await;
        let node = self.node(i).clone();
        let mut chosen: Vec<_> = picks.map(|p| self.chats[p % self.chats.len()].a).into();
        first::target(i, format_args!("rebuild {chosen:?} and personal"));
        // Its settings decide what the other chats show, so they go first.
        chosen.push(Personal.a());
        for a in chosen {
            let readable = node.trust().unwrap().rights(node.device_id(), a).reads;
            let progress = node.watch_progress().unwrap();
            assert_eq!(node.rebuild(a).await.is_ok(), readable);
            if readable {
                assert!(progress.has_changed().unwrap());
                let empty = node.inclusion_page(a, 0, 1).unwrap().2.is_empty();
                assert!(
                    empty || self.running(i).contains_key(&a),
                    "no rebuild of {a:?}"
                );
            }
        }
        self.look(i);
        if !barred {
            return;
        }
        let person = self.person(self.device(i));
        let bar = |head: &Head, barred| Head {
            barred,
            ..head.next()
        };
        node.rebuild(Channel.a()).await.unwrap();
        for _ in 0..steps {
            self.work(i).await;
        }
        let head = bar(&self.h.head, Some((Channel, person)));
        self.roster(i, head).await;
        self.settle().await;
        self.check();
        assert!(node.rebuild(Channel.a()).await.is_err());
        // Every device of this person lost the channel. Check its players
        // now: once the rows are back, only the players remember the loss.
        for j in 0..self.h.peers.len() {
            if self.person(self.device(j)) == person {
                self.h.look_at_films(j).await;
            }
        }
        let head = bar(&self.h.head, None);
        self.roster(steps % self.h.peers.len(), head).await;
    }

    // One signed head at one device. The Links carry it to the others, or
    // go down because it takes a chat away from one of their ends.
    async fn roster(&mut self, i: usize, head: Head) {
        self.h.head = head;
        self.node(i)
            .apply_roster(self.h.head.signed())
            .await
            .unwrap();
        for p in &mut self.h.peers {
            p.model.head = self.h.head.clone();
        }
        self.join().await;
    }

    /// Bring every Link up, until all devices agree on the current head.
    /// It can reach a device over either Link, so wait for both at once.
    async fn join(&mut self) {
        let version = self.h.head.version;
        let leaves = 1..self.h.peers.len();
        for _ in 0..ROUNDS {
            for leaf in leaves.clone() {
                if self.cut(leaf).is_none_or(CancellationToken::is_cancelled) {
                    self.dial(leaf).await;
                }
            }
            let mut progress = Moves::new(self.h.peers.iter().map(|p| &p.node));
            let cuts: Vec<_> = leaves.clone().map(|leaf| self.cut(leaf).unwrap()).collect();
            let mut lost: Vec<_> = cuts.iter().map(|cut| Box::pin(cut.cancelled())).collect();
            loop {
                progress.seen();
                if cuts.iter().any(|cut| cut.is_cancelled()) {
                    break;
                }
                if leaves.clone().all(|leaf| self.agreed(leaf, version)) {
                    return;
                }
                let cut = poll_fn(|cx| {
                    if lost.iter_mut().any(|l| l.as_mut().poll(cx).is_ready()) {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                });
                tokio::select! {
                    () = cut => break,
                    () = progress.changed() => {}
                }
            }
        }
        panic!("lost a Link in each of {ROUNDS} rounds");
    }

    fn agreed(&self, leaf: usize, version: u64) -> bool {
        [(0, leaf), (leaf, 0)].into_iter().all(|(i, j)| {
            self.node(i).inspect_sync(|keeper, trust, _, _| {
                trust.roster().version() == version
                    && keeper
                        .snapshot(self.device(j), 0)
                        .is_some_and(|s| s.links.keys().any(|&h| keeper.agreed(h)))
            })
        })
    }

    async fn met(&self, leaf: usize, version: u64) {
        let mut progress = Moves::new([0, leaf].map(|i| self.node(i)));
        while !self.agreed(leaf, version) {
            progress.changed().await;
        }
    }

    // Until its last Link to the other device has ended, a device closes a
    // new one at once.
    async fn ended(p: &Peer, other: DeviceId) {
        Self::until(p, |keeper| {
            keeper.snapshot(other, 0).is_none_or(|s| {
                s.state != LinkState::Ending
                    && s.links.is_empty()
                    && s.closing.is_empty()
                    && s.attempts
                        .values()
                        .all(|a| !a.cancelled && a.hello_due.is_none())
            })
        })
        .await;
    }

    /// The end of a Link is no progress, but the device then asks the time.
    /// Asking alone must not put off the end of a quiet minute.
    async fn until(p: &Peer, done: impl Fn(&Keeper) -> bool) {
        let mut progress = Moves::new([&p.node]);
        let mut asked = p.route.asked.subscribe();
        loop {
            let mut moved = std::pin::pin!(progress.changed());
            loop {
                if p.node.inspect_sync(|keeper, _, _, _| done(keeper)) {
                    return;
                }
                tokio::select! {
                    asks = asked.changed() => asks.unwrap(),
                    () = &mut moved => break,
                }
            }
        }
    }

    async fn dial(&mut self, leaf: usize) {
        let (a, b) = (&self.h.peers[0], &self.h.peers[leaf]);
        for (p, other) in [(a, b), (b, a)] {
            Self::ended(p, id(other.seed)).await;
        }
        let (from, to) = if leaf == 1 { (a, b) } else { (b, a) };
        let release = CancellationToken::new();
        release.cancel();
        let cut = from
            .route
            .connect(&from.node, &to.node, self.h.wire_of(leaf).clone(), release);
        let slot = if leaf == 1 {
            &mut self.h.connected
        } else {
            &mut self.h.secondary
        };
        *slot = Some(cut);
    }

    // The app repeats a command whose answer it never saw.
    async fn replay(&mut self, i: usize, pick: usize, damaged: bool) -> Done {
        self.settle().await;
        let signer = self.device(i);
        self.post(i, pick % self.chats.len(), false).await;
        self.settle().await;
        let own: Vec<_> = (0..self.chats.len())
            .filter(|&c| self.reads(i, c))
            .flat_map(|c| self.chats[c].posts.iter().map(move |p| (c, p)))
            .filter(|(_, p)| p.signer == signer)
            .collect();
        if own.is_empty() {
            return Err("has no post of its own");
        }
        let (c, post) = own[pick % own.len()];
        first::target(i, format_args!("replay chat {c} event {:?}", post.event));
        let a = self.chats[c].a;
        let request = post_request(a, post.event, &post.text, post.stamp);
        let event = post.event;
        let hash = {
            let node = self.node(i);
            let (_, _, rows) = node.inclusion_page(a, 0, 1000).unwrap();
            rows.iter()
                .map(|row| row.key.id())
                .find(|&h| node.record(a, h).unwrap().unwrap().event == Some(event))
                .unwrap()
        };
        // Another device must be able to send it again.
        let alone = damaged && !self.heard(i, c);
        let damaged = damaged && !alone;
        if damaged {
            let fault = DiskCorruption::CorruptSyncRecord {
                audience_id: a,
                id: hash,
                bytes: vec![0xff],
            };
            self.reopen(i, Stop::Once, Some(fault)).await;
            assert_eq!(self.node(i).record(a, hash).unwrap().unwrap().damage, None);
        }
        let answer = self.node(i).command::<ChatFeature>(request).await.unwrap();
        assert!(
            matches!(answer, CommandOutcome::Done { device, event_id, replayed: true, .. }
                if (device, event_id) == (signer, event)),
            "{answer:?}"
        );
        if damaged {
            // It must not confirm bytes that it can no longer send.
            let row = self.node(i).record(a, hash).unwrap().unwrap();
            assert!(row.damage.is_some(), "unnoticed damage");
            self.join().await;
        }
        if alone {
            return Err("nobody else has the post");
        }
        Ok(())
    }

    async fn lose_body(&mut self, i: usize, pick: usize) -> Done {
        self.settle().await;
        let private: Vec<_> = (0..self.chats.len())
            .filter(|&c| self.chats[c].room.is_none_or(Room::dm))
            .filter(|&c| self.reads(i, c) && self.heard(i, c))
            .collect();
        if private.is_empty() {
            return Err("shares no private chat");
        }
        let a = self.chats[private[pick % private.len()]].a;
        first::target(
            i,
            format_args!("lose body of chat {}", private[pick % private.len()]),
        );
        let fault = DiskCorruption::CorruptDmBody {
            audience_id: a,
            bytes: vec![0xff],
        };
        self.reopen(i, Stop::Once, Some(fault)).await;
        let node = self.node(i);
        assert!(node.trust().unwrap().body(a).is_none());
        let page = node.window::<ChatFeature>(a, None, 50).unwrap();
        assert_eq!(page.status, ChatStatus::Denied);
        assert!(page.rows.is_empty());
        // It is off the saved chat list. A peer that has the chat sends the
        // body again, and then the chat is back with all its posts.
        self.reopen(i, Stop::Once, None).await;
        self.join().await;
        self.settle().await;
        assert!(self.knows(i, private[pick % private.len()]));
        Ok(())
    }

    async fn lose_witness(&mut self, i: usize, three: bool) {
        self.settle().await;
        self.reopen(i, Stop::Once, None).await;
        let c = self.make(i, three, false).await;
        let a = self.chats[c].a;
        let node = self.node(i);
        while node.step_due(None).await.unwrap() {}
        let hash = node.trust().unwrap().witness(a).unwrap();
        let bytes = vec![0xff];
        let fault = DiskCorruption::CorruptSyncRecord {
            audience_id: a,
            id: hash,
            bytes: bytes.clone(),
        };
        let path = self.h.peers[i].core.path.as_deref().unwrap();
        assert_eq!(corrupt_open_store(path, fault).unwrap(), 1);
        assert_eq!(node.record(a, hash).unwrap().unwrap().raw, bytes);
        // The other device asks for it. Then this one signs it again.
        self.join().await;
        self.settle().await;
        let witness = self.node(i).trust().unwrap().witness(a).unwrap();
        assert_ne!(self.node(i).record(a, witness).unwrap().unwrap().raw, bytes);
    }

    async fn reopen(&mut self, i: usize, stop: Stop, fault: Option<DiskCorruption>) {
        first::target(
            i,
            format_args!("reopen {stop:?} damaged={}", fault.is_some()),
        );
        let core = self.h.peers[i].core.clone();
        let (seed, now, limits, model) = {
            let p = &self.h.peers[i];
            (p.seed, p.now, p.limits, p.model.clone())
        };
        self.stop(i, stop, false).await;
        if let Some(fault) = fault {
            let path = core.path.as_deref().unwrap();
            assert_eq!(apply_disk_corruption(path, fault).unwrap(), 1);
        }
        let mut p = Peer::open_with(seed, core, now, limits, false).await;
        p.model = model;
        self.seats.insert(i, Seat::default());
        self.h.peers.insert(i, p);
        self.start_folders(i).await;
    }

    // Until its transport tasks end, a stopped device can keep the attempts
    // that it cancelled.
    fn unlinked(&self, node: &Node, how: Stop, ended: bool) {
        for j in 0..self.h.peers.len() {
            let gone = node.inspect_sync(|keeper, _, _, _| {
                keeper.snapshot(self.device(j), 0).is_none_or(|s| {
                    s.links.is_empty() && s.attempts.values().all(|a| a.cancelled && !ended)
                })
            });
            assert!(gone, "{how:?} still counts a Link to {j}");
        }
    }

    /// Stop the device and take it out of the history.
    async fn stop(&mut self, i: usize, how: Stop, quiet: bool) {
        let node = self.node(i).clone();
        let local = node.device_id();
        let streams = node.live_streams();
        let films = &self.h.features.films;
        let playing = films.playing(&self.h.peers[i]).await;
        eprintln!("peer-live-stop {i} {how:?} begins");
        let interrupted = match how {
            Stop::Once => {
                node.shutdown().await.unwrap();
                false
            }
            Stop::Twice => {
                let (a, b) = tokio::join!(node.shutdown(), node.shutdown());
                a.unwrap();
                b.unwrap();
                node.shutdown().await.unwrap();
                false
            }
            Stop::Cancelled(polls) => {
                let mut left = polls;
                let mut finished = false;
                {
                    // Count only its own steps. Tokio can end the turn of this
                    // task just before, and then nothing has begun.
                    let stop = tokio::task::unconstrained(node.shutdown());
                    let mut stop = std::pin::pin!(stop);
                    poll_fn(|cx| {
                        if left == 0 {
                            return Poll::Ready(());
                        }
                        left -= 1;
                        let step = stop.as_mut().poll(cx).map(|r| {
                            r.unwrap();
                            finished = true;
                        });
                        // Give up at once. It may be waiting for the read that
                        // ends only after this, so nothing would wake it.
                        if left == 0 { Poll::Ready(()) } else { step }
                    })
                    .await;
                }
                drop(self.reading.take());
                let closed = node.endpoint().is_closed();
                // From then on it refuses every change, so no peer may
                // still count on one of its Links.
                if node.barrier().await.is_err() {
                    self.cancelled_stop = polls > 0 && !finished;
                    self.unlinked(&node, how, false);
                }
                match node.shutdown().await {
                    // Whoever closes the endpoint must also see that end.
                    Ok(()) => {
                        assert!(finished || !closed, "{polls} polls lost the router");
                        false
                    }
                    Err(e) => {
                        eprintln!("peer-live-interrupted polls={polls} closed={closed}");
                        assert_eq!(e.to_string(), "router shutdown was interrupted");
                        assert!(node.shutdown().await.is_err());
                        true
                    }
                }
            }
            Stop::Racing(before, after) => {
                self.race(i, before, after).await;
                false
            }
            Stop::Crossing => {
                self.cross(i).await;
                false
            }
        };
        eprintln!("peer-live-stop {i} {how:?} ends");
        assert!(node.live_streams().is_empty(), "{how:?} left a stream");
        assert_eq!(
            node.barrier().await.unwrap_err().to_string(),
            "writer closed",
            "{how:?} left the writer running"
        );
        for traffic in [&self.h.traffic, &self.h.secondary_traffic] {
            let traffic = traffic.lock().unwrap();
            for (d, socket) in &traffic.sockets {
                assert!(
                    *d != local || socket.upgrade().is_none(),
                    "{how:?} left a Link"
                );
            }
        }
        for (key, (binding, _)) in streams {
            let id = Session {
                peer: local,
                ..binding.id
            };
            let traffic = self.h.traffic_between(local, key.0).lock().unwrap();
            // Nobody knows of a stream that was still being opened.
            if traffic.opened(id) {
                let why = traffic.resets.get(&id);
                assert!(why.is_some(), "{how:?} left {key:?} without a reset");
                assert!(!quiet || why == Some(&Reason::Local));
            }
        }
        self.unlinked(&node, how, true);
        self.seats.remove(i);
        node.set_sync_observer(None);
        let trust = node.trust().unwrap();
        let p = self.h.peers.remove(i);
        let kit = &mut self.h.features;
        kit.films.end(&p, &playing, &kit.seen).await;
        self.h.retired.push(p.wiring);
        let weak = Arc::downgrade(&node);
        drop((node, p.node));
        assert!(
            weak.upgrade().is_none(),
            "{how:?} left a task: {interrupted}"
        );
        check_list(p.seed, &p.core, p.limits, &trust);
    }

    // All of these enter one queue in this order. Whatever is behind the
    // shutdown must fail and leave nothing.
    async fn race(&mut self, i: usize, before: usize, after: usize) {
        let node = self.node(i).clone();
        let c = (0..self.chats.len()).find(|&c| self.reads(i, c) && self.knows(i, c));
        if let Some(c) = c {
            self.counting(i, c);
        }
        let mut posts = Vec::new();
        let mut turns: Vec<Pin<Box<dyn Future<Output = bool>>>> = Vec::new();
        for turn in 0..=before + after {
            if turn == before {
                let node = node.clone();
                turns.push(Box::pin(async move { node.shutdown().await.is_ok() }));
                continue;
            }
            let Some(c) = c else { continue };
            let event = self.event();
            let text = format!("live {}", self.events);
            let stamp = self.h.peers[i].now;
            let request = post_request(self.chats[c].a, event, &text, stamp);
            let node = node.clone();
            turns.push(Box::pin(async move {
                node.command::<ChatFeature>(request).await.is_ok()
            }));
            if turn < before {
                posts.push((event, stamp, text));
            }
        }
        let mut results = vec![None; turns.len()];
        poll_fn(|cx| {
            for (n, (turn, result)) in turns.iter_mut().zip(&mut results).enumerate() {
                if result.is_none()
                    && let Poll::Ready(ok) = turn.as_mut().poll(cx)
                {
                    eprintln!("peer-live-race turn {n} of {before}+1+{after} ends: {ok}");
                    *result = Some(ok);
                }
            }
            if results.iter().all(Option::is_some) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        for (turn, ok) in results.into_iter().enumerate() {
            let expected = c.is_none() || turn <= before;
            if ok != Some(expected) {
                first::note(format_args!("command {turn} around shutdown {before}"));
                first::difference("command saved", Some(expected), ok);
            }
            assert_eq!(
                ok,
                Some(expected),
                "command {turn} around shutdown {before}"
            );
        }
        for (event, stamp, text) in posts {
            self.posted(c.unwrap(), self.device(i), event, stamp, text);
        }
    }

    // Each command must be answered, and with what really happened to it.
    async fn cross(&mut self, i: usize) {
        let node = self.node(i).clone();
        let c = (0..self.chats.len()).find(|&c| self.reads(i, c) && self.knows(i, c));
        let Some(c) = c else {
            node.shutdown().await.unwrap();
            return;
        };
        self.counting(i, c);
        let (a, signer) = (self.chats[c].a, self.device(i));
        let (stamp, first) = (self.h.peers[i].now, self.events);
        let high = node.inclusion_page(a, 0, 1).unwrap().0;
        let other = node.clone();
        let sending = async move {
            let (mut done, mut refused, mut n) = (Vec::new(), false, first);
            loop {
                n += 1;
                let (event, text) = (live_event(n), format!("live {n}"));
                let request = post_request(a, event, &text, stamp);
                match other.command::<ChatFeature>(request).await {
                    Ok(answer) => {
                        assert!(matches!(answer, CommandOutcome::Done { .. }), "{answer:?}");
                        done.push((event, text));
                    }
                    Err(e) if e.to_string() == "writer closed" => {
                        return (done, refused, n);
                    }
                    Err(e) => {
                        assert_eq!(e.to_string(), "writer stopped");
                        refused = true;
                    }
                }
            }
        };
        // In the first crossing of the batch with a chat, put a command
        // in the writer's queue before the stop. Race all the others.
        let (done, refused, last) = if std::mem::take(&mut self.send_first) {
            let (sent, stopped) = tokio::join!(biased; sending, node.shutdown());
            stopped.unwrap();
            assert!(!sent.0.is_empty());
            sent
        } else {
            let sending = tokio::spawn(sending);
            node.shutdown().await.unwrap();
            sending.await.unwrap()
        };
        self.events = last;
        eprintln!("peer-live-crossed {} of {}", done.len(), last - first);
        self.crossed.push([!done.is_empty(), refused]);
        let (_, _, rows) = node.inclusion_page(a, high, 1000).unwrap();
        let saved: BTreeSet<_> = rows
            .iter()
            .filter(|row| row.signer == signer && row.origin.is_none())
            .filter_map(|row| node.record(a, row.key.id()).unwrap().unwrap().event)
            .collect();
        assert_eq!(saved, done.iter().map(|d| d.0).collect());
        for (event, text) in done {
            self.posted(c, signer, event, stamp, text);
        }
    }

    // A linked device loses its place in the roster. Every other device
    // forgets it at once, whoever learned of it first.
    async fn remove(&mut self, removal: Removal) {
        let n = self.h.peers.len();
        let leaf = 1 + removal.leaf % (n - 1);
        let mut by = removal.by % n;
        if by == leaf {
            by = 0;
        }
        let gone = self.device(leaf);
        first::target(by, format_args!("remove leaf {leaf}"));
        self.h.head = self.h.head.next().with(self.h.peers[leaf].seed, Missing);
        let version = self.h.head.version;
        let signed = self.h.head.signed();
        self.node(by).apply_roster(signed.clone()).await.unwrap();
        if by != 0 {
            self.met(by, version).await;
        }
        self.cut(leaf).unwrap().cancelled().await;
        for i in (0..n).filter(|&i| i != leaf) {
            if i != 0 && i != by {
                self.met(i, version).await;
            }
            let node = self.node(i);
            assert!(node.live_streams().keys().all(|key| key.0 != gone));
            node.inspect_sync(|_, _, lists, _| {
                assert_eq!(lists.outgoing(gone), None, "still offers lists");
                assert!(lists.offers(gone).is_none(), "still keeps offers");
            });
        }
        Self::ended(&self.h.peers[0], gone).await;
        link::Route::rejected(self.node(leaf), self.node(0)).await;
        self.node(leaf).apply_roster(signed).await.unwrap();
        for c in 0..self.chats.len() {
            let a = self.chats[c].a;
            let state = self.node(leaf).chat_state(a).unwrap();
            assert_eq!(state, (ChatStatus::Denied, UnreadCount::None));
        }
    }

    // --- the ordinary work of one device ---

    // Pages done of every rebuild that is not finished.
    fn running(&self, i: usize) -> BTreeMap<AudienceId, u64> {
        let node = self.node(i);
        self.chats
            .iter()
            .map(|c| c.a)
            .chain([Personal.a()])
            .filter_map(|a| match node.chat_state(a).unwrap().0 {
                ChatStatus::Preparing { done, .. } => Some((a, done)),
                _ => None,
            })
            .collect()
    }

    fn due(&self, i: usize) -> (BTreeSet<AudienceId>, BTreeMap<i64, Position>) {
        let node = self.node(i);
        let attest = node.inspect_sync(|_, trust, _, _| {
            trust
                .dm_ids()
                .filter(|&a| trust.needs_attestation(a))
                .collect()
        });
        let jobs = node.jobs(0).unwrap().into_iter();
        let jobs = jobs.map(|j| (j.position.generation, j.position));
        (attest, jobs.collect())
    }

    pub(super) async fn work(&mut self, i: usize) -> bool {
        let node = self.node(i).clone();
        let progress = node.watch_progress().unwrap();
        let (attest, jobs) = self.due(i);
        let running = self.running(i);
        let Some(class) = node.turn().await.unwrap() else {
            return false;
        };
        let (attest_now, jobs_now) = self.due(i);
        let running_now = self.running(i);
        // A new key or head replaces a job that waits. That is no turn.
        let target = |p: &Position| (p.kind, p.audience, p.signer);
        let page = jobs.iter().find(|(g, old)| match jobs_now.get(g) {
            Some(new) => new != *old,
            None => !jobs_now.values().any(|new| target(new) == target(old)),
        });
        let rebuilt = running
            .iter()
            .any(|(a, done)| running_now.get(a) != Some(done));
        let seat = &mut self.seats[i];
        // A Link can change a job in the turn of another class.
        if let Some((&g, _)) = page.filter(|_| class == Class::Job) {
            // No signer gets a second page before the others had one.
            let waited = seat.jobs.remove(&g).unwrap_or_default();
            assert!(
                !waited.iter().any(|g| jobs_now.contains_key(g)),
                "job {g} ran again before {waited:?}"
            );
            for others in seat.jobs.values_mut() {
                others.remove(&g);
            }
            if jobs_now.contains_key(&g) {
                let others = jobs.keys().copied().filter(|&o| o != g).collect();
                seat.jobs.insert(g, others);
            }
        }
        if rebuilt {
            assert!(progress.has_changed().unwrap(), "a silent rebuild page");
            assert!(
                running.get(&Personal.a()) != running_now.get(&Personal.a())
                    || !running.contains_key(&Personal.a()),
                "another chat went before the settings"
            );
        }
        // The same for the three classes of work. A Link brings work at any
        // time, so only what was there before and after surely waited.
        let mut waits = BTreeSet::new();
        for (other, waited) in [
            (Class::Attest, !attest.is_disjoint(&attest_now)),
            (Class::Job, jobs.keys().any(|g| jobs_now.contains_key(g))),
            (
                Class::Rebuild,
                running.keys().any(|a| running_now.contains_key(a)),
            ),
        ] {
            if waited && other != class {
                waits.insert(other);
            }
        }
        for others in seat.classes.values_mut() {
            others.retain(|other| waits.contains(other));
        }
        let waited = seat.classes.insert(class, waits).unwrap_or_default();
        assert!(waited.is_empty(), "{class:?} ran again before {waited:?}");
        true
    }

    pub(super) async fn reopen_simply(&mut self, i: usize) {
        self.reopen(i, Stop::Once, None).await;
        self.join().await;
    }

    pub(super) async fn settle(&mut self) {
        let cuts: Vec<_> = (1..self.h.peers.len())
            .map(|leaf| self.cut(leaf).unwrap().clone())
            .collect();
        self.settle_on(&cuts.iter().collect::<Vec<_>>()).await;
    }

    async fn settle_on(&mut self, cuts: &[&CancellationToken]) {
        let mut progress = Moves::new(self.h.peers.iter().map(|p| &p.node));
        let mut known = BTreeSet::new();
        let mut rounds = 0;
        loop {
            // Work that only starts over never leaves a device idle.
            rounds += 1;
            if known.insert(self.progress()) {
                rounds = 0;
            }
            assert!(
                rounds < ROUNDS,
                "STILL BUSY: went round {ROUNDS} times without anything new\n{}",
                worker::owed()
            );
            progress.seen();
            let mut ran = false;
            for i in [self.first, 1 - self.first, 2] {
                if i < self.h.peers.len() {
                    ran |= self.work(i).await;
                }
            }
            if ran {
                continue;
            }
            // A record can still arrive while this looks at the others.
            for p in &self.h.peers {
                p.node.barrier().await.unwrap();
            }
            let waits = self.waits();
            if progress.moved() {
                continue;
            }
            let Some(waits) = waits else { break };
            let _pending = first::waiting(|| waits.clone());
            eprintln!("peer-live-wait {waits}");
            assert!(!cuts.iter().any(|cut| cut.is_cancelled()), "lost a Link");
            worker::waits(&waits, progress.changed()).await;
        }
    }

    /// How far the work of every device has come. Generations are left out:
    /// they also rise when the same work starts over.
    /// A new kind of work belongs in here, or a settle takes it for endless.
    fn progress(&self) -> String {
        let mut out = String::new();
        for (i, p) in self.h.peers.iter().enumerate() {
            let (attest, mut jobs) = (self.due(i).0, p.node.jobs(0).unwrap());
            jobs.iter_mut().for_each(|j| j.position.generation = 0);
            let high = |a| p.node.inclusion_page(a, 0, 1).unwrap().0;
            let chats = self.chats.iter().map(|c| c.a).chain([Personal.a()]);
            let high: Vec<_> = chats.map(high).collect();
            let rebuilds = self.running(i);
            writeln!(out, "{attest:?} {jobs:?} {rebuilds:?} {high:?}").unwrap();
        }
        out
    }

    /// What is not finished yet, if anything.
    fn waits(&self) -> Option<String> {
        let n = self.h.peers.len();
        for (i, c) in (0..n).flat_map(|i| (0..self.chats.len()).map(move |c| (i, c))) {
            if self.reads(i, c) && !self.knows(i, c) {
                return Some(format!("{i} does not know chat {c}"));
            }
        }
        let all: Vec<_> = self
            .chats
            .iter()
            .map(|c| c.a)
            .chain([Personal.a()])
            .collect();
        for (i, j) in (1..n).flat_map(|leaf| [(0, leaf), (leaf, 0)]) {
            let (node, remote) = (self.node(i), self.device(j));
            if let Some(key) = node.live_streams().iter().find(|s| s.1.1).map(|s| s.0) {
                return Some(format!("{i} has unsent work for {key:?}"));
            }
            for (c, &a) in all.iter().enumerate() {
                let (scope, synced, pair) = node.inspect_sync(|keeper, trust, _, pairs| {
                    let pair = pairs.get(&(remote, a));
                    (
                        trust.session(remote, a),
                        pair.is_some_and(|pair| pair.in_sync(keeper, trust)),
                        format!("{:?}", pair.map(|p| (p.state(), p.demand()))),
                    )
                });
                if scope != SyncScope::None && !synced {
                    return Some(format!("{i} is not in sync with {j} on chat {c}: {pair}"));
                }
                let ids = |i: usize| -> BTreeSet<EntryHash> {
                    let (_, _, rows) = self.node(i).inclusion_page(a, 0, 1000).unwrap();
                    rows.iter().map(|row| row.key.id()).collect()
                };
                if scope == SyncScope::Full && ids(i) != ids(j) {
                    return Some(format!("{i} and {j} hold different records of chat {c}"));
                }
            }
        }
        for (i, c) in (0..n).flat_map(|i| (0..self.chats.len()).map(move |c| (i, c))) {
            // Only a reader confirms, and the last one can have left.
            let open = self.reads(i, c) && self.chats[c].left.is_empty() && self.heard(i, c);
            if open && self.node(i).unconfirmed(self.chats[c].a).unwrap() > 0 {
                return Some(format!("{i} has unconfirmed posts in chat {c}"));
            }
        }
        None
    }

    // --- what the app shows ---

    fn look_all(&mut self) {
        for i in 0..self.h.peers.len() {
            self.look(i);
        }
    }

    /// Whatever looks different now must have woken the app.
    fn look(&mut self, i: usize) {
        let _peer = first::checking(i);
        let node = self.node(i).clone();
        let revision = *node.watch_state().borrow();
        let mut looks = BTreeMap::new();
        for chat in &self.chats {
            let token = node.timeline_token(chat.a).unwrap();
            let (status, unread) = node.chat_state(chat.a).unwrap();
            let mut status = match status {
                ChatStatus::Preparing { done, total, .. } => format!("{done} of {total}"),
                other => format!("{other:?}"),
            };
            let mut rows = Vec::new();
            let mut cursor = None;
            loop {
                let page = match node.window::<ChatFeature>(chat.a, cursor.as_ref(), 50) {
                    Err(WindowReadError::StoreIntegrity(_)) => {
                        // Until another device sends the record again.
                        status = "damaged".into();
                        rows.clear();
                        break;
                    }
                    page => page.unwrap(),
                };
                rows.extend(page.rows);
                cursor = page.older_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            let look = Look {
                status,
                unread,
                rows,
                token,
            };
            looks.insert(chat.a, look);
        }
        let now = *node.watch_state().borrow();
        let tokens: BTreeMap<_, _> = looks
            .keys()
            .map(|&a| (a, node.timeline_token(a).unwrap()))
            .collect();
        if let Some((before, old)) = &self.seats[i].seen {
            for (a, look) in &looks {
                let Some(old) = old.get(a) else { continue };
                let same = (&old.status, &old.rows) == (&look.status, &look.rows);
                assert!(
                    same || old.token != tokens[a],
                    "{i} kept the token of {a:?}"
                );
                assert!(
                    (same && old.unread == look.unread) || *before != now,
                    "{i} did not wake the app for {a:?}: {old:?} {look:?}"
                );
            }
        }
        self.seats[i].seen = Some((revision, looks));
    }

    fn check(&mut self) {
        self.look_all();
        let looks: Vec<_> = self
            .seats
            .iter()
            .map(|s| s.seen.as_ref().unwrap().1.clone())
            .collect();
        for (i, looks) in looks.iter().enumerate() {
            let _peer = first::checking(i);
            let node = self.node(i);
            assert!(node.stalled_work().is_empty());
            assert!(node.jobs(0).unwrap().is_empty());
            for c in 0..self.chats.len() {
                self.check_chat(i, c, &looks[&self.chats[c].a]);
            }
            // What every chat shows, and what is unread in it.
            let settled = self.chats.iter().enumerate();
            let settled = settled.filter(|&(c, _)| self.reads(i, c));
            let settled: Vec<_> = settled.map(|(_, chat)| chat.a).collect();
            let kit = &self.h.features;
            kit.check(&self.h.peers[i], Personal.a(), &settled, &BTreeSet::new());
        }
    }

    fn check_chat(&self, i: usize, c: usize, look: &Look) {
        if !self.reads(i, c) {
            assert_eq!(look.unread, UnreadCount::None);
            assert_eq!(look.status, format!("{:?}", ChatStatus::Denied));
            assert!(look.rows.is_empty());
            return;
        }
        assert!(look.status.starts_with("Ready"), "{}", look.status);
    }
}
