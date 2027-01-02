//! Generated commands, loss and restart on real writers and stream drivers.
//! Only the transport and clocks are synthetic. No store seeding.
// The modules that may use wildcards only observe: they pick a few kinds of
// event and pass over the rest on purpose. Where a match decides what is
// expected, all kinds are written out, so that a new one is not missed.
// They all pass over a new kind of Observation: who adds one has to add it
// to the module that needs it.
#[path = "support/sync_peer_app.rs"]
mod app;
#[path = "support/sync_peer_app_reader.rs"]
mod app_reader;
#[path = "support/sync_peer_auto.rs"]
mod auto;
#[path = "support/sync_peer_bridge.rs"]
mod bridge;
#[path = "support/damage.rs"]
mod broken;
#[path = "support/sync_peer_causes.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod causes;
#[path = "support/chat_command.rs"]
mod chat_command;
#[path = "support/sync_peer_clock.rs"]
mod clock;
#[path = "support/sync_peer_contact.rs"]
mod contact;
#[path = "support/sync_peer_converge.rs"]
mod converge;
#[path = "support/sync_peer_credit.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod credit;
#[path = "support/sync_peer_damage.rs"]
mod damage;
#[path = "support/sync_peer_departure.rs"]
mod departure;
#[path = "support/sync_peer_discovery.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod discovery;
#[path = "support/sync_peer_disk.rs"]
mod disk;
#[path = "support/sync_peer_edges.rs"]
mod edges;
#[path = "support/sync_peer_endpoint.rs"]
mod endpoint;
#[path = "support/sync_evidence.rs"]
#[allow(dead_code)]
pub mod evidence;
#[path = "support/sync_peer_features.rs"]
mod features;
#[path = "support/sync_peer_files.rs"]
mod files;
#[path = "support/sync_peer_film.rs"]
mod film;
#[path = "support/sync_peer_folders.rs"]
mod folders;
#[path = "support/sync_peer_gone.rs"]
mod gone;
#[path = "support/sync_harness.rs"]
pub mod harness;
#[path = "support/sync_peer_helper.rs"]
mod helper;
#[path = "support/sync_peer_jobs.rs"]
mod jobs;
#[path = "support/sync_peer_left.rs"]
mod left;
#[path = "support/sync_peer_limits.rs"]
mod limits;
#[path = "support/sync_peer_link.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod link;
#[path = "support/sync_peer_live.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod live;
#[path = "support/sync_share_model.rs"]
#[allow(dead_code)]
mod model;
#[path = "support/sync_peer_network.rs"]
mod network_writer;
#[path = "support/sync_share_oracle.rs"]
mod oracle;
#[path = "support/sync_peer_order.rs"]
mod order;
#[path = "support/sync_peer_overtake.rs"]
mod overtake;
#[path = "support/saved_profile.rs"]
pub mod profile;
#[path = "support/sync_peer_progress.rs"]
mod progress;
#[path = "support/sync_peer_proof.rs"]
mod proof;
#[path = "support/sync_peer_quiet.rs"]
mod quiet;
#[path = "support/sync_peer_read.rs"]
mod read;
#[path = "support/sync_peer_read_store.rs"]
mod read_store;
#[path = "support/sync_peer_restore.rs"]
mod restore;
#[path = "support/sync_peer_screen.rs"]
mod screen;
#[path = "support/sync_peer_search.rs"]
mod search;
#[path = "support/sync_peer_seen.rs"]
mod seen;
#[path = "support/sync_peer_share.rs"]
mod share;
#[path = "../../test_common/store.rs"]
#[allow(dead_code)]
mod store;
#[path = "support/sync_peer_stream.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod stream;
#[path = "support/sync_peer_tie.rs"]
mod tie;
#[path = "support/sync_peer_voice.rs"]
mod voice;
#[path = "support/voice_recorder.rs"]
mod voice_recorder;
#[path = "support/voice_screen.rs"]
mod voice_screen;
#[path = "support/voice_worker.rs"]
mod voice_worker;
#[path = "support/sync_wire.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod wire;
#[path = "support/sync_wire_lists.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod wire_lists;
#[path = "support/sync_wire_push.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod wire_push;
#[path = "support/sync_wire_walk.rs"]
#[allow(clippy::wildcard_enum_match_arm)]
mod wire_walk;
#[path = "support/worker.rs"]
#[allow(dead_code)]
mod worker;
#[path = "support/sync_wrap_cut.rs"]
mod wrap_cut;
#[path = "support/sync_peer_writer.rs"]
mod writer;

use edges::Goal;
use evidence::Trace;
use features::{Ask, Pick};
use hegel::generators as gs;
use lalia_core::CoreConfig;
use lalia_core::sync::{Confirmation, JobKind, Kind, Limits, Need, Position, Status};
use lalia_node::sync::Node;
use lalia_node::{
    ChatFeature, ChatStatus, CommandOutcome, CommandRefusal, CommandRequest, ItemStatus, WindowRow,
};
use lalia_proto::chat::MessageRef;
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId, KeyId, NetworkId};
use lalia_proto::link::{Handle, State as Contact};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sender_keys::{PersistedKeyBook, SymmetricKey};
use lalia_proto::sync::Session;
use lalia_proto::sync::pair::State as PairState;
use lalia_proto::trust::{self, Event, Readers, SyncScope};
use lalia_proto::wire::SignedEnvelope;
use lalia_test_fixtures::{DiskCorruption, apply_disk_corruption, corrupt_open_store};
use model::{Device::*, Input::*, Room::*, *};
use profile::common as test_common;
use profile::common::*;
use progress::{Asks, End, Moves};
use seen::Seen;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use worker::first;
use wrap_cut::Mode;

const CHANNELS: [Room; 2] = [Channel, Bridged];
const PRIVATE: [Room; 2] = [Direct, Group];
const SHARED: [Room; 4] = [Channel, Bridged, Direct, Group];

struct Peer {
    seed: u8,
    model: Model,
    auto: bool,
    // Every model that a newer one took the place of since the last look at
    // the automatic worker.
    earlier: Vec<Model>,
    rights_changes: usize,
    // How often this device itself lost the right to read a chat.
    chats_lost: BTreeMap<AudienceId, usize>,
    // How often it was opened again.
    opened: usize,
    now: i64,
    clock: Arc<lalia_core::ManualClock>,
    core: CoreConfig,
    // Rules of its version that panic.
    fault: Option<features::faulty::Fault>,
    limits: Limits,
    route: Arc<link::Route>,
    closings: endpoint::Waits,
    // Each device accepts a Link from at most one other device (3 -> 1 -> 2).
    before_incoming: Option<(u8, Contact)>,
    // Its connection closes first: only the writer clears the WAL at the end.
    app: app::App,
    voice: voice::App,
    node: Arc<Node>,
    wiring: wire::Process,
}

impl Peer {
    async fn open(seed: u8, core: CoreConfig, now: i64) -> Self {
        Self::open_with(seed, core, now, Limits::default(), false).await
    }
    async fn open_with(seed: u8, core: CoreConfig, now: i64, limits: Limits, auto: bool) -> Self {
        Self::open_as(seed, core, now, limits, None, auto).await
    }
    async fn open_as(
        seed: u8,
        core: CoreConfig,
        now: i64,
        limits: Limits,
        fault: Option<features::faulty::Fault>,
        auto: bool,
    ) -> Self {
        // The second Link is dialled by the newcomer: 3 -> 1 -> 2. Device
        // 2 dials too, but gets a socket only for one more Link to 1.
        let route = link::Route::new(seed, if seed == 1 { 2 } else { 1 });
        let micros = voice::micros(seed);
        route
            .micros
            .store(micros, std::sync::atomic::Ordering::SeqCst);
        let mut setup = harness::configured(seed, &core, Some(route.online())).await;
        setup.network = network();
        let clock = Arc::new(lalia_core::ManualClock::new(now));
        setup.clock = clock.clone();
        setup.deadlines = route.clone();
        setup.limits = limits;
        let desktop = Arc::<voice_screen::Desktop>::default();
        setup.screen = desktop.clone();
        setup.entropy = evidence::entropy();
        // Rules that panic are not the built-in ones, which the node would add.
        if fault.is_none() {
            live::forget_features(seed, &mut setup.store.features);
        }
        let node = if auto {
            Node::open(setup).await.unwrap()
        } else {
            Node::manual(setup).await.unwrap()
        };
        worker::watch(&node);
        let model = Model {
            local: seed,
            ..Model::empty()
        };
        Self {
            wiring: wire::Process::start(&node),
            app: app::App::new(&node, &core),
            voice: voice::App::new(&node, desktop),
            seed,
            auto,
            earlier: Vec::new(),
            model,
            rights_changes: 0,
            chats_lost: BTreeMap::new(),
            opened: 0,
            now,
            clock,
            core,
            fault,
            limits,
            route,
            closings: Default::default(),
            before_incoming: None,
            node,
        }
    }
    /// After its shutdown no task may keep the node, whose files would then
    /// stay open, or the clock that a timer waits for.
    fn let_go(self) -> wire::Process {
        let Peer {
            app,
            node,
            route,
            wiring,
            ..
        } = self;
        drop(app);
        let left = Arc::downgrade(&node);
        drop(node);
        assert_eq!(left.strong_count(), 0, "a task keeps a closed node");
        assert_eq!(Arc::strong_count(&route), 1, "a task keeps its clock");
        wiring
    }
    // Only the devices of one person hold their settings, and a bridge has
    // one room.
    fn rooms(&self) -> Vec<Room> {
        let mut rooms = ROOMS.to_vec();
        rooms.retain(|&r| self.model.reads(r, self.seed));
        rooms
    }
    // Whether records of this room can arrive here at all.
    fn keeps(&self, r: Room) -> bool {
        match self.seed {
            2 => r != Personal,
            profile::BRIDGE => r == Bridged,
            _ => true,
        }
    }
    fn settled(&self, other: &Peer, a: AudienceId) -> bool {
        self.end().settled(other.end(), a)
    }
    async fn know_wants(&self, other: &Peer) {
        let nodes = [&self.node, &other.node];
        self.end().know_wants(other.end(), nodes).await;
    }
    fn end(&self) -> End<'_> {
        End(&self.node, &self.wiring.asks)
    }
    fn message(&self, event_id: EventId) -> MessageRef {
        MessageRef {
            device: id(self.seed),
            event_id,
        }
    }
    fn remote(&self) -> DeviceId {
        id(if self.seed == 1 { 2 } else { 1 })
    }
    fn handle(&self, remote: DeviceId) -> Option<Handle> {
        self.node.inspect_sync(|keeper, _, _, _| {
            let Some(s) = keeper.snapshot(remote, 0) else {
                assert!(
                    !self.model.head.active(self.seed)
                        || !DEVICES
                            .into_iter()
                            .any(|d| id(d) == remote && self.model.head.active(d))
                );
                return None;
            };
            assert!(s.links.len() <= 1);
            let current = s.links.keys().next().copied();
            assert_eq!(s.generation, current);
            if let Some(h) = current {
                assert!(keeper.agreed(h));
                assert_eq!(s.state, Contact::Linked);
            }
            current
        })
    }
    async fn unlinked(&self, remote: DeviceId) {
        let mut progress = Moves::new([&self.node]);
        while self.handle(remote).is_some() {
            progress.changed().await;
        }
    }

    async fn agreed(&self, remote: DeviceId, version: u64) {
        let mut progress = Moves::new([&self.node]);
        while !self.node.inspect_sync(|keeper, trust, _, _| {
            trust.roster().version() == version
                && keeper
                    .snapshot(remote, 0)
                    .and_then(|s| s.generation)
                    .is_some_and(|h| keeper.agreed(h))
        }) {
            progress.changed().await;
        }
    }

    async fn initialize(
        &mut self,
        head: &Head,
        originals: &mut BTreeMap<(Room, EntryHash), share::Original>,
        learner: bool,
    ) {
        let roster = Roster(head.clone());
        let event = roster.event().unwrap();
        let Event::Roster(signed) = &event else {
            unreachable!()
        };
        self.node.apply_roster(signed.clone()).await.unwrap();
        self.model.apply(&roster, Some(&event), &[], self.now);
        // Each writer creates both DMs under its first head. The approved
        // sibling can therefore join with an independent revocation history.
        for r in PRIVATE {
            // After the last copy is lost there is nothing to introduce
            // to a learner, so don't count its future signature.
            if self.keeps(r) && (!learner || originals.keys().any(|&(room, _)| room == r)) {
                self.start_chat(r, originals, learner).await;
            }
        }
    }

    /// A learner signs the same attestation once it knows the DM.
    async fn start_chat(
        &mut self,
        r: Room,
        originals: &mut BTreeMap<(Room, EntryHash), share::Original>,
        learner: bool,
    ) {
        let join = Join(r, self.seed);
        let intro = join.event().unwrap();
        if !learner {
            self.act("commit", || self.node.create_dm(r.body())).await;
            self.model.apply(&join, Some(&intro), &[], self.now);
        }
        let Event::Introduce { attestation, .. } = intro else {
            unreachable!()
        };
        let hash = entry_envelope_hash(&attestation);
        assert!(
            originals
                .insert((r, hash), share::Original::attestation(attestation))
                .is_none()
        );
    }

    /// The service tells this device a head.
    async fn hear(&mut self, head: &Head) {
        self.act("roster", || self.node.apply_roster(head.signed()))
            .await;
        self.see_head(head);
    }

    /// The worker may have acted on the model that ends here.
    fn turn(&mut self, next: Model) -> Model {
        let before = std::mem::replace(&mut self.model, next);
        // A departure on another device can also close this device's players.
        // They remember the loss even if a later roster restores access.
        for r in ROOMS {
            if before.reads(r, self.seed) && !self.model.reads(r, self.seed) {
                *self.chats_lost.entry(r.a()).or_default() += 1;
            }
        }
        if self.auto {
            self.earlier.push(before.clone());
        }
        before
    }

    fn learn(&mut self, input: &Input, event: Option<&Event>) -> Model {
        let mut next = self.model.clone();
        next.apply(input, event, &[], self.now);
        self.turn(next)
    }

    fn see_head(&mut self, head: &Head) {
        if self.model.head.version == head.version {
            return;
        }
        let input = Roster(head.clone());
        let before = self.learn(&input, input.event().as_ref());
        for r in ROOMS {
            for d in DEVICES {
                let old = (before.reads(r, d), before.writes(r, d));
                let new = (self.model.reads(r, d), self.model.writes(r, d));
                if old != new {
                    self.rights_changes += 1;
                    eprintln!(
                        "peer-rights peer={} head={} room={r:?} device={d} before={old:?} after={new:?}",
                        self.seed, head.version
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Change {
    WrapCut(Mode, Room, usize),
    SkippedTail(Room),
    AddPeer(usize, i64),
    Roster(usize, u8),
    RemoveWriter(usize, Room),
    RestoreWriter(usize),
    AwaitKey(usize, Room),
    Resume(usize, Room),
    RefreshRoster,
    DamageWrap(usize, Room),
    RepairWrap(usize, Room),
    Private(usize, Room),
    /// A private message that says something new. One before it is deleted.
    Text(usize, Room),
    Confirm(usize, Room, u8),
    Post(usize, Room),
    Clock(usize, i64),
    Interrupt(usize, Room, usize),
    Link,
    Restart(usize),
    Work(usize),
    Drain,
    Fail(auto::Fault),
    /// One disk stays broken for this whole step.
    Outage(edges::Outage),
    /// The disks of the hub and of one leaf are full for this whole step.
    Full(edges::Full),
    /// Let everything run that does not wait for a cause.
    Idle,
    Credit(proof::Act),
    Restore(restore::Step),
    /// Only this leaf meets the hub, until both have the same.
    Only(usize),
    Tie(tie::Tie),
    File(usize, features::Pick),
    /// Ask a device for the bytes of every file, with and without the right.
    TakeFiles(usize, usize),
    /// Open a film, and look at those that are open.
    Play(usize, features::Pick),
    /// The disk of a device refuses the next file that arrives, and with
    /// `true` also the note that it has come in full.
    FileFault(usize, bool, Pick),
    /// A device cannot read its files the next time it is asked for one.
    UnreadFile(usize),
    /// A device has a small limit for files, or none.
    FileLimit(usize, bool),
    /// Its disk has little free room, or enough.
    FreeRoom(usize, usize, Pick),
    /// The files of a device are gone at its next start.
    LoseFiles(usize),
    /// The person moves a file that was sent without a copy, or puts something
    /// else in its place, or the file back.
    OwnFile(usize, Pick),
    Overtake(overtake::Overtake),
    Later(features::Pick),
    Click(Pick),
    Closing(endpoint::Closing),
    Voice(usize, voice::Act),
}

impl Change {
    fn actor(self) -> Option<usize> {
        use Change::*;
        match self {
            AddPeer(i, ..)
            | Roster(i, ..)
            | RemoveWriter(i, ..)
            | RestoreWriter(i)
            | AwaitKey(i, ..)
            | Resume(i, ..)
            | DamageWrap(i, ..)
            | RepairWrap(i, ..)
            | Private(i, ..)
            | Text(i, ..)
            | Confirm(i, ..)
            | Post(i, ..)
            | Clock(i, ..)
            | Interrupt(i, ..)
            | Restart(i)
            | Work(i)
            | Only(i)
            | File(i, ..)
            | TakeFiles(i, ..)
            | Play(i, ..)
            | FileFault(i, ..)
            | UnreadFile(i)
            | FileLimit(i, ..)
            | FreeRoom(i, ..)
            | LoseFiles(i)
            | OwnFile(i, ..)
            | Voice(i, ..) => Some(i),
            Fail(f) => Some(f.peer),
            Outage(plan) => Some(plan.peer),
            Restore(step) => step.actor(),
            WrapCut(..) | SkippedTail(_) | RefreshRoster | Link | Drain | Full(_) | Idle
            | Credit(_) | Tie(_) | Overtake(_) | Later(_) | Click(_) | Closing(_) => None,
        }
    }
}

const BOTH_FULL: &str = "two full disks each stopped a chat that the other one completed";
const TIMED_SHARE: &str = "the timer opened a closed chat";
const TIMED_SIGNER: &str = "the timer opened a chat whose signer was revoked";
const SAVED_NOTHING: &str = "saving nothing left a wait alone";
const OWN_FAULT: &str = "an own fault did not wait for another's disk";
/// In the wait, or just when it was over.
const OUTAGE_STOPS: [&str; 2] = [
    "a waiting device stopped",
    "a device stopped when its wait was over",
];
/// What happened to a page of several messages in one record.
const PAGE_WRITTEN: &str = "a page written";
const PAGE_REFUSED: &str = "a page that the disk refused at first";
const PAGE_RECEIVED: &str = "a page received";
const PAGE_RESTARTED: &str = "a page read after a restart";
const PAGE_KEYLESS: &str = "a page kept without its key";
const PAGE_BLIND: &str = "a page kept by a device that cannot read it";
const PAGE_DAMAGED: &str = "a page damaged and repaired";
const PAGE_OLDER: &str = "a page lost with an older copy put back";
const UNSIGNED: &str = "an entry given without its key";

/// What a run must have seen happen, and not only have tried.
const HAPPENED: [&str; 39] = [
    PAGE_WRITTEN,
    PAGE_REFUSED,
    PAGE_RECEIVED,
    PAGE_RESTARTED,
    PAGE_KEYLESS,
    PAGE_BLIND,
    PAGE_DAMAGED,
    PAGE_OLDER,
    seen::OLD_KEYS[0],
    seen::OLD_KEYS[1],
    restore::LOST,
    seen::KEY_TAKEN_AFTER,
    bridge::JOINED,
    seen::CONFIRMATIONS,
    "limits refused",
    "limits sealed",
    "limits returned",
    "quiet leaves",
    "quiet damage of a control record that still decodes",
    "quiet damage of a part of a record",
    quiet::FOUND_BY_WALK,
    quiet::FOUND_AFTER_STOP,
    "quiet shown",
    "quiet shown, edited",
    "quiet outdated",
    "quiet stalled",
    quiet::CLOCK_SET[0],
    quiet::CLOCK_SET[1],
    "removed device heard out",
    UNSIGNED,
    TIMED_SHARE,
    TIMED_SIGNER,
    OWN_FAULT,
    limits::NOTED,
    limits::ROOM_LIST,
    SAVED_NOTHING,
    BOTH_FULL,
    OUTAGE_STOPS[0],
    OUTAGE_STOPS[1],
];

struct History {
    peers: Vec<Peer>,
    dir: std::path::PathBuf,
    early: bool,
    /// The third device is a bridge.
    bridge: bool,
    /// Every drawn post is a plain one with a file.
    only_files: bool,
    /// The third device signs in and nobody has confirmed it yet: the step
    /// before which its person does, and on which device the service says so.
    unconfirmed: Option<(usize, usize)>,
    confirmed_by: Option<usize>,
    /// The later keys of each sender that the third device was not there for.
    before_joining: BTreeSet<(Room, Key)>,
    // The next Link keeps its records back.
    hold: bool,
    connected: Option<CancellationToken>,
    traffic: Arc<Mutex<link::Traffic>>,
    // Session counters are pair-local. Keep the two transport logs
    // separate even if the hub opens both streams with the same counter.
    secondary: Option<CancellationToken>,
    secondary_traffic: Arc<Mutex<link::Traffic>>,
    head: Head,
    // Independent of store sequence, order of arrivals and transport sessions.
    posts: BTreeMap<(Room, DeviceId, EventId), (features::Written, Key)>,
    // The same in the order of their first writing.
    order: Vec<(Room, DeviceId, EventId)>,
    features: features::Kit,
    keys: BTreeMap<(Room, Key), KeyId>,
    originals: BTreeMap<(Room, EntryHash), share::Original>,
    removed: BTreeMap<(u8, Room, EntryHash), lalia_core::sync::Record>,
    before_relist: BTreeMap<(u8, Room), i64>,
    unsent: Option<(u8, Room, EntryHash)>,
    damaged: Option<damage::Witness>,
    shared: usize,
    /// Counts every packet of anybody's voice.
    said: u32,
    /// Said while nobody was there to hear it, and in which room.
    into_nothing: BTreeMap<u32, voice::Spot>,
    /// People who left voice because another device of theirs joined later.
    moved: usize,
    /// Steps at a film that came, or did not.
    contacts: Vec<voice::Contact>,
    credit: credit::Ledger,
    restored: restore::Restored,
    retired: Vec<wire::Process>,
    run: auto::Run,
    after: Vec<quiet::Change>,
    /// Once everybody is linked and has everything.
    call: Vec<(usize, voice::Act)>,
    quiet: quiet::Ledger,
    tight: Option<limits::Tight>,
    limits: Option<limits::Plan>,
    /// The bridge is removed at the very end.
    gone: Option<gone::Plan>,
    /// A device looks for a message of a page that waits for its key.
    late_page: std::cell::Cell<Option<(u8, search::Late)>>,
}

impl History {
    async fn open(dir: &std::path::Path, seed: u8, now: i64) -> Peer {
        Self::open_auto(dir, seed, now, false).await
    }
    async fn open_auto(dir: &std::path::Path, seed: u8, now: i64, auto: bool) -> Peer {
        let path = dir.join(format!("{seed}.sqlite"));
        let mut core = CoreConfig::persistent(path, features::ops());
        // The chats here never reach the real limit.
        if seed == 2 {
            core.unread_limit = 3;
        }
        Peer::open_with(seed, core, now, Limits::default(), auto).await
    }
    async fn new(dir: &std::path::Path, clocks: [i64; 2], early: bool) -> Self {
        Self::with(dir, clocks, early, Default::default()).await
    }

    async fn with(dir: &std::path::Path, clocks: [i64; 2], early: bool, run: auto::Run) -> Self {
        let head = Head::new().with(3, Missing);
        let mut peers = vec![
            Self::open_auto(dir, 1, clocks[0], run.auto(0)).await,
            Self::open_auto(dir, 2, clocks[1], run.auto(1)).await,
        ];
        let mut originals = BTreeMap::new();
        for peer in &mut peers {
            peer.initialize(&head, &mut originals, false).await;
        }
        Self {
            peers,
            dir: dir.to_owned(),
            early,
            bridge: false,
            only_files: false,
            unconfirmed: None,
            confirmed_by: None,
            before_joining: BTreeSet::new(),
            hold: false,
            connected: None,
            traffic: Default::default(),
            secondary: None,
            secondary_traffic: Default::default(),
            head,
            posts: BTreeMap::new(),
            order: Vec::new(),
            features: Default::default(),
            keys: BTreeMap::new(),
            originals,
            removed: Default::default(),
            before_relist: Default::default(),
            unsent: None,
            damaged: None,
            shared: 0,
            said: 0,
            into_nothing: BTreeMap::new(),
            moved: 0,
            contacts: Vec::new(),
            credit: Default::default(),
            restored: Default::default(),
            retired: Vec::new(),
            run,
            after: Vec::new(),
            call: Vec::new(),
            quiet: Default::default(),
            tight: None,
            limits: None,
            gone: None,
            late_page: Default::default(),
        }
    }

    async fn add_peer(&mut self, i: usize, now: i64) {
        assert_eq!(self.peers.len(), 2);
        let [sibling, bridge] = bridge::THIRD;
        let (seed, kind) = if self.bridge {
            (bridge, Bridge)
        } else if self.unconfirmed.is_some() {
            (sibling, Member(1))
        } else {
            (sibling, Approved(1, 1))
        };
        let later = self.keys.keys().filter(|(_, k)| k.1 != 0);
        self.before_joining = later.copied().collect();
        self.update(i, self.head.next().with(seed, kind)).await;
        let mut peer = Self::open_auto(&self.dir, seed, now, self.run.auto(2)).await;
        peer.initialize(&self.head, &mut self.originals, self.run.learner)
            .await;
        self.peers.push(peer);
        self.keep_due();
        if self.connected.is_some() {
            self.secondary = Some(self.connect_edge(2, false).await);
        }
    }

    /// The person says on the first device that the new one is theirs.
    async fn confirm_joined(&mut self) {
        if self.peers.len() == 3
            && let Some((_, i)) = self.unconfirmed.take()
        {
            let head = self.head.next().with(bridge::THIRD[0], Approved(1, 1));
            self.update(i, head).await;
            self.absorb();
            self.confirmed_by = Some(i);
            self.features.seen.count(seen::CONFIRMED_LATER);
        }
    }

    // Only one writer receives a service update. Its peer may miss an
    // entire removal and readmission while disconnected.
    async fn roster(&mut self, i: usize, d: u8) {
        let owner = d - 3;
        let kind = if self.head.listed(d) {
            Missing
        } else {
            Approved(owner, owner)
        };
        self.update(i, self.head.next().with(d, kind)).await;
    }

    async fn update(&mut self, i: usize, head: Head) {
        // The first devices of a DM depend on the head it arrives under. A
        // Link that is gone by now can have brought one.
        if self.learning() {
            self.quiet().await;
            self.absorb();
        }
        self.head = head;
        let before: Vec<_> = self.peers.iter().map(Peer::failures).collect();
        self.peers[i].hear(&self.head).await;
        if self.connected.is_none() {
            return;
        }
        // Only the source can bring the new head to the hub. If its Link
        // ends, advance its dial clock before waiting for any other leaf.
        let mut leaves: Vec<_> = (1..self.peers.len()).collect();
        leaves.sort_by_key(|&j| j != i);
        for j in leaves {
            let cut = if j == 1 {
                &self.connected
            } else {
                &self.secondary
            };
            let version = self.head.version;
            let (hub, leaf) = (&self.peers[0], &self.peers[j]);
            let lost = tokio::select! {
                _ = cut.as_ref().unwrap().cancelled() => true,
                _ = async { tokio::join!(hub.agreed(id(leaf.seed), version), leaf.agreed(id(1),version)); } => false
            };
            if lost {
                // A head that cannot be saved ends the Link it came over.
                // Dial again.
                let mut ends = [0, j].into_iter().filter(|&at| at != i);
                assert!(
                    ends.any(|at| self.peers[at].failures() > before[at]),
                    "lost Link to {} during roster {version}",
                    leaf.seed
                );
                tokio::join!(hub.closed(id(leaf.seed)), leaf.closed(id(1)));
                // One of them has the head, also if it came over another
                // Link and the model does not know that yet.
                let head = self.head.clone();
                let cut = Some(self.connect_under(j, head, false).await);
                if j == 1 {
                    self.connected = cut;
                } else {
                    self.secondary = cut;
                }
            }
        }
        for p in &mut self.peers {
            p.see_head(&self.head)
        }
    }

    async fn connect(&mut self) {
        assert!(self.connected.is_none());
        let interrupting = self.traffic.lock().unwrap().armed();
        // After a restored store only the third device can have the newest
        // head. The hub must hear of it before the other two can agree on it.
        let mut known = self.peers.iter().take(2).map(|p| p.model.head.version);
        let third = !interrupting && self.peers.len() == 3;
        let last = third && known.all(|v| v < self.head.version);
        if last {
            self.secondary = Some(self.connect_edge(2, false).await);
        }
        self.connected = Some(self.connect_edge(1, interrupting).await);
        if third && !last {
            self.secondary = Some(self.connect_edge(2, false).await);
            // The second leaf can be the only one with the newest head.
            let head = self.peers[0].model.head.clone();
            let [hub, leaf, _] = &mut self.peers[..] else {
                unreachable!()
            };
            if leaf.model.head.version != head.version {
                let cut = self.connected.as_ref().unwrap();
                tokio::select! {
                    _ = cut.cancelled() => panic!("lost Link during a roster update"),
                    _ = async { tokio::join!(
                        hub.agreed(id(leaf.seed), head.version),
                        leaf.agreed(id(1), head.version),
                    ); } => {}
                }
                leaf.see_head(&head);
            }
        }
    }

    // The newest head that one of the two brings along. A hub that no longer
    // knows the device refuses it, until the service tells the hub again.
    async fn meet(&mut self, leaf: usize) -> Head {
        let d = self.peers[leaf].seed;
        if !self.peers[0].model.head.listed(d) {
            let head = self.head.clone();
            let hub = &mut self.peers[0];
            hub.node.apply_roster(head.signed()).await.unwrap();
            hub.see_head(&head);
        }
        let heads = [0, leaf].map(|j| &self.peers[j].model.head);
        heads.into_iter().max_by_key(|h| h.version).unwrap().clone()
    }

    /// The two ends agree on the head. Let the records pass, or keep them
    /// back until the next command is saved.
    fn pass(&mut self, release: CancellationToken) {
        if std::mem::take(&mut self.hold) {
            let first = None;
            *self.features.held.get_mut() = Some(features::Held { release, first });
        } else {
            release.cancel();
        }
    }

    async fn connect_edge(&mut self, leaf: usize, interrupting: bool) -> CancellationToken {
        let head = self.meet(leaf).await;
        self.connect_under(leaf, head, interrupting).await
    }

    /// Until both ends agree on this head, which one of them brings along.
    async fn connect_under(
        &mut self,
        leaf: usize,
        head: Head,
        interrupting: bool,
    ) -> CancellationToken {
        let seed = self.peers[leaf].seed;
        self.features.ways.get_mut().linked.insert(seed);
        let (a, b) = (&self.peers[0], &self.peers[leaf]);
        let (from, receiver, traffic) = if leaf == 1 {
            (a, leaf, &self.traffic)
        } else {
            (b, 0, &self.secondary_traffic)
        };
        let to = &self.peers[receiver];
        assert_eq!(a.handle(id(b.seed)), None);
        assert_eq!(b.handle(id(a.seed)), None);
        let release = CancellationToken::new();
        if self.early && !self.hold {
            release.cancel();
        }
        let version = head.version;
        let (cut, prior) = loop {
            let marks = [a, b].map(Peer::mark);
            let before = a.failures() + b.failures();
            let prior = to
                .node
                .inspect_sync(|k, _, _, _| k.state(id(from.seed), to.route.time()));
            let cut = from
                .route
                .connect(&from.node, &to.node, traffic.clone(), release.clone());
            tokio::select! {
                _=cut.cancelled()=>if !interrupting {
                    // The newer head could not be saved. Dial again.
                    assert!(a.failures() + b.failures() > before, "Link lost during Hello");
                    tokio::join!(a.closed(id(b.seed)), b.closed(id(a.seed)));
                    continue;
                },
                _=async { tokio::join!(a.agreed(id(b.seed),version),b.agreed(id(a.seed),version)); }=>{
                    // Most Links hold their sessions back until later.
                    for (p, mark) in [a, b].into_iter().zip(marks) {
                        p.released("contact", mark);
                    }
                }
            }
            break (cut, prior);
        };
        for (p, other) in [(a, b), (b, a)] {
            // With early opens a complete handshake and the drawn prefix
            // can both pass before this task wakes. Never infer a handle.
            if interrupting && cut.is_cancelled() {
                break;
            }
            let handle = p.handle(id(other.seed));
            if interrupting && cut.is_cancelled() {
                break;
            }
            assert_eq!(handle.unwrap().peer, id(other.seed));
        }
        self.peers[receiver].before_incoming = Some((from.seed, prior));
        // Even an early cut is on a Records frame, after head agreement.
        for i in [0, leaf] {
            self.peers[i].see_head(&head);
        }
        if !self.early && self.has_to_learn(&self.peers[leaf]) {
            // No session can wake a device now. A new private chat alone
            // must make it attest, also when its disk fails.
            self.finish(&[0, leaf]).await;
        }
        if !release.is_cancelled() {
            tokio::select! {
                _ = cut.cancelled() => assert!(interrupting, "Link lost before the streams"),
                () = self.peers[0].know_wants(&self.peers[leaf]) => {}
            }
        }
        self.pass(release);
        if !interrupting {
            self.met(leaf, &cut).await;
        }
        self.passed_on(leaf, &cut, interrupting).await;
        cut
    }

    async fn meet_only(&mut self, leaf: usize, t: &mut Trace) {
        if leaf >= self.peers.len() {
            return;
        }
        let up = self.connected.is_some();
        if up {
            self.disconnect(t).await;
        }
        self.only(leaf).await;
        self.settle_edges(&[leaf], &[]).await;
        self.cut(leaf, t).await;
        if up {
            self.connect().await;
        }
    }

    async fn disconnect_secondary(&mut self, t: &mut Trace) {
        if let Some(cut) = self.secondary.take() {
            self.disconnect_edge(2, cut, t).await;
        }
    }

    async fn disconnect(&mut self, t: &mut Trace) {
        self.disconnect_secondary(t).await;
        let cut = self.connected.take().unwrap();
        self.disconnect_edge(1, cut, t).await;
    }

    async fn disconnect_edge(&self, leaf: usize, cut: CancellationToken, t: &mut Trace) {
        let (a, b) = (&self.peers[0], &self.peers[leaf]);
        for (p, other) in [(a, b), (b, a)] {
            assert!(p.handle(id(other.seed)).is_some());
        }
        let outstanding = self.before_loss(leaf);
        cut.cancel();
        for (p, other) in [(a, b), (b, a)] {
            p.unlinked(id(other.seed)).await;
        }
        for push in outstanding {
            push.after_loss(self, t);
        }
    }

    async fn restart(&mut self, i: usize, t: &mut Trace) {
        let core = self.features.next_version(&self.peers[i], self.peers.len());
        self.restart_as(i, core, t).await;
    }

    async fn restart_as(&mut self, i: usize, core: CoreConfig, t: &mut Trace) {
        if i == 1 {
            self.disconnect_secondary(t).await;
        }
        let p = &self.peers[i];
        let failures = p.failures();
        p.node.shutdown().await.unwrap();
        if p.node.voice().choice_views().1.is_some() {
            assert!(
                p.failures() > failures,
                "last choice lost without a refusal"
            );
        }
        if i != 2
            && let Some(cut) = self.connected.take()
        {
            assert!(cut.is_cancelled());
            self.peers[1 - i].unlinked(id(p.seed)).await;
        }
        if let Some(cut) = self.secondary.take() {
            assert!(cut.is_cancelled());
            self.peers[2 - i].unlinked(id(p.seed)).await;
        }
        let updated = core.view_version != p.core.view_version;
        self.peers[i].core = core;
        self.reopen(i, None).await;
        // An automatic worker can read them at any moment.
        if updated && !self.peers[i].auto {
            let (p, event) = (&self.peers[i], self.next_event());
            let rooms = SHARED.map(Room::a);
            for r in p.rooms() {
                if p.model.writes(r, p.seed) {
                    let id = p.message(event);
                    self.features.early(p, r.a(), &rooms, id).await;
                }
            }
        }
        if i == 2 && self.connected.is_some() {
            self.secondary = Some(self.connect_edge(2, false).await);
        }
    }

    // The old node is closed. Damage its file before it opens again.
    async fn reopen(&mut self, i: usize, fault: Option<DiskCorruption>) {
        self.features.films.close(self.peers[i].seed).await;
        let p = &self.peers[i];
        if self.features.files.get(&p.seed).is_some_and(|a| a.lose) {
            // Shutdown cleared this keeper. Another leaf can still be linked.
            let others = (1..self.peers.len()).filter(|&j| i != 0 && j != i && self.linked(j));
            let leaves = others.map(|j| self.peers[j].seed);
            let up = leaves.filter(|&d| self.peers[0].handle(id(d)).is_some());
            self.check_ways_with(up.collect());
        }
        if let Some(fault) = fault {
            let path = p.core.path.as_deref().unwrap();
            assert_eq!(apply_disk_corruption(path, fault).unwrap(), 1);
        }
        if let (Some(path), Some(asked)) =
            (p.core.path.as_deref(), self.features.files.get_mut(&p.seed))
        {
            let lost = asked.lose(path);
            if lost {
                self.features.seen.count(files::LOST);
                self.restored.lost_files(p.seed);
            }
            let ways = self.features.ways.get_mut();
            ways.starts(p.node.device_id(), lost);
        }
        let auto = self.run.auto(i);
        let mut reopened =
            Peer::open_as(p.seed, p.core.clone(), p.now, p.limits, p.fault, auto).await;
        let rows = reopened.node.file_table().unwrap();
        if rows.iter().any(|r| r.bytes == lalia_core::Bytes::Wanted) {
            self.features.seen.count(files::WANTED_AT_START);
        }
        // An older copy of the file brings back older ones.
        if !self.restored.any() {
            reopened.voice.check_restart(p);
        }
        reopened
            .voice
            .starts_after(&p.voice, lalia_core::Clock::now_ms(&*reopened.clock));
        reopened.model = p.model.clone();
        reopened.earlier = p.earlier.clone();
        reopened.wiring.go_on(p.wiring.places());
        reopened.rights_changes = p.rights_changes;
        reopened.chats_lost = p.chats_lost.clone();
        reopened.opened = p.opened + 1;
        let mut previous = std::mem::replace(&mut self.peers[i], reopened);
        previous.voice.closed().await;
        self.retired.push(previous.let_go());
        assert_eq!(self.peers[i].handle(self.peers[i].remote()), None);
    }

    async fn confirm(&mut self, i: usize, r: Room, d: u8) -> Confirmation {
        let mut view = self.latest(i, r);
        let expected = view.confirmation(r, d);
        let node = &self.peers[i].node;
        let result = self.peers[i]
            .act("commit", || node.confirm_reader(r.a(), id(d)))
            .await;
        if result != expected {
            assert_eq!(expected, Confirmation::Saved);
            assert_eq!(result, Confirmation::AlreadyReached);
            self.absorb();
            view = self.latest(i, r);
            assert_eq!(view.confirmation(r, d), result);
        }
        share::evidence(&view, r, "confirm");
        if result == Confirmation::Saved {
            let p = &mut self.peers[i];
            p.learn(&Click(r, d), None);
            assert!(p.model.clicks.contains(&(r, d)));
        }
        result
    }

    async fn post(&mut self, i: usize, r: Room, totals: &mut Seen) {
        if self.only_files {
            return self.post_file(i, r, totals).await;
        }
        // There are only settings here. The device must first know them all.
        while r == Personal && !self.features.ready(&self.peers[i], r.a()) {
            if !self.step(i).await {
                // Its worker or its timer has to run.
                self.finish(&[i]).await;
                assert!(self.features.ready(&self.peers[i], r.a()));
            }
        }
        if r == Personal
            && let Some(mut pick) = self.features.looks_next()
        {
            let room = SHARED[pick.next(SHARED.len())];
            let how = [pick.next(4) == 0, pick.next(2) == 0];
            if self.read_to(i, room, pick, how, totals).await {
                return;
            }
        }
        let chosen = !self.features.makes_next();
        let event = chosen.then(|| {
            let taken = self.taken_event(i, r);
            taken.unwrap_or_else(|| self.next_event())
        });
        assert!(self.send(i, r, event, Ask::Any, totals).await.is_some());
    }

    async fn post_text(&mut self, i: usize, r: Room, text: String, totals: &mut Seen) {
        let (p, event) = (&self.peers[i], self.next_event());
        let post = features::post((r.a(), p.message(event)), text);
        let sent = self.send(i, r, Some(event), Ask::Again(&post, false), totals);
        assert!(sent.await.is_some());
    }

    // Only what is asked again can be refused. Without an event, the core
    // makes one.
    async fn send(
        &mut self,
        i: usize,
        r: Room,
        event: Option<EventId>,
        ask: Ask<'_>,
        totals: &mut Seen,
    ) -> Option<(EntryHash, features::Written, Key)> {
        let _peer = first::checking(i);
        self.check_acks();
        self.read_chats(i).await;
        let p = &self.peers[i];
        let n = &p.node;
        let a = r.a();
        assert!(p.model.writes(r, p.seed));
        let (before, _, _) = n.inclusion_page(a, 0, 1).unwrap();
        let readers = self.push_readers(i, r);
        let rooms = SHARED.map(Room::a);
        let name = p.message(event.unwrap_or_else(|| self.next_event()));
        let made = event.is_none();
        let write = self.features.write(p, a, &rooms, name, ask, made);
        let written = write.await?;
        first::note(format_args!(
            "peer {i} {r:?}: saved {} {} item={:?} event={:?}",
            written.feature, written.command, written.fact.item, written.fact.id.1.event_id
        ));
        let event = written.fact.id.1.event_id;
        let all = std::slice::from_ref(&written);
        let (hash, key) = self.wrote((i, r), before, &readers, event, all, totals);
        Some((hash, written, key))
    }

    /// Several new posts in one signed record.
    async fn page(&mut self, i: usize, r: Room, pick: usize, totals: &mut Seen) {
        self.check_acks();
        self.read_chats(i).await;
        let before = self.peers[i].node.inclusion_page(r.a(), 0, 1).unwrap().0;
        let readers = self.push_readers(i, r);
        let p = &self.peers[i];
        let next = u64::try_from(self.posts.len()).unwrap() + 1;
        let many = 1 + u64::try_from(pick % 4).unwrap();
        let messages: Vec<_> = (next..next + many)
            .map(|n| p.message(seed_event(n)))
            .collect();
        if next.is_multiple_of(3) {
            p.fail_next();
        }
        let written = self.features.page(p, r.a(), &messages, pick / 4).await;
        let record = self.features.record_of(messages[0]);
        self.wrote((i, r), before, &readers, record, &written, totals);
        self.features.seen.count(PAGE_WRITTEN);
    }

    /// The pages that a device holds: under `cell`, or else those of others.
    fn count_pages(&self, i: usize, cell: Option<&str>, totals: &Seen) {
        let p = &self.peers[i];
        let n = &p.node;
        for r in ROOMS {
            for row in n.inclusion_page(r.a(), 0, 1000).unwrap().2 {
                let saved = n.record(r.a(), row.key.id()).unwrap().unwrap();
                if !saved.event.is_some_and(|e| self.features.is_page(e)) {
                    continue;
                }
                let foreign = usize::from(row.origin.is_some());
                totals.many(cell.unwrap_or(PAGE_RECEIVED), cell.map_or(foreign, |_| 1));
                let blind = usize::from(!p.model.reads(r, p.seed));
                totals.many(PAGE_BLIND, blind);
            }
        }
    }

    /// Look at the one entry that a device has just signed, and at the wraps
    /// that went with it.
    fn wrote(
        &mut self,
        (i, r): (usize, Room),
        before: i64,
        readers: &[(usize, lalia_proto::sync::pair::Start)],
        event: EventId,
        all: &[features::Written],
        totals: &mut Seen,
    ) -> (EntryHash, Key) {
        let p = &self.peers[i];
        let n = &p.node;
        let (a, d) = (r.a(), id(p.seed));
        let stamp = all.iter().map(|w| w.stamp).max().unwrap();
        // A wrap can still have come in before this was written.
        let (_, _, mut rows) = n.inclusion_page(a, before, 1000).unwrap();
        let post = rows.iter().find(|row| {
            let saved = n.record(a, row.key.id()).unwrap().unwrap();
            saved.signer == d && saved.event == Some(event)
        });
        let end = post.unwrap().sequence;
        // A wrap that came in after this record takes the key only from the
        // next one. So choose the key before looking at anything later.
        self.give_up(i, end);
        // Bind only random values: the first key id and signed bytes. Predict
        // all identities, wrap destinations, reuse and visible rows separately.
        let sending = &self.peers[i].model.keys;
        let mut outbound = sending
            .iter()
            .filter_map(|(&(a, k), &out)| (a == r && out).then_some(k));
        let existing = outbound.next();
        assert!(outbound.next().is_none());
        self.absorb_records();
        let p = &self.peers[i];
        let n = &p.node;
        let taken = existing.is_some_and(|k| !p.model.keys[&(r, k)]);
        totals.many(seen::KEY_TAKEN_AFTER, usize::from(taken));
        // The worker can commit around the command. The wraps of the
        // command carry its new key, and that key had no reader before.
        let used = rows.iter().find_map(|row| {
            let saved = n.record(a, row.key.id()).unwrap().unwrap();
            (saved.signer == d && saved.event == Some(event)).then_some(saved.key_id)
        });
        rows.retain(|row| {
            let saved = n.record(a, row.key.id()).unwrap().unwrap();
            row.origin.is_none()
                && (!p.auto
                    || saved.kind == Kind::Entry
                    || (existing.is_none() && Some(saved.key_id) == used))
        });
        let (key, mut expected) = if let Some(k) = existing {
            (k, BTreeSet::new())
        } else {
            let epoch = self
                .keys
                .keys()
                .filter(|&&(a, k)| a == r && k.0 == p.seed)
                .count();
            totals.many(seen::ROTATIONS, usize::from(epoch != 0));
            let key = Key(p.seed, u8::try_from(epoch).unwrap());
            let first = rows.iter().find(|row| row.origin.is_none()).unwrap();
            let view = self.view(p, r, first.sequence - 1);
            if r.private() {
                share::evidence(&view, r, "rotate");
            }
            (key, view.readers(r).eligible)
        };
        assert_eq!(key.0, p.seed);
        let mut entries = Vec::new();
        let mut number = None;
        for row in rows.into_iter().filter(|row| row.origin.is_none()) {
            let hash = row.key.id();
            let saved = n.record(a, hash).unwrap().unwrap();
            assert_eq!(saved.signer, d);
            assert_eq!(saved.damage, None);
            let k = saved.key_id.unwrap();
            if !self.keys.contains_key(&(r, key)) {
                assert!(self.keys.values().all(|&old| old != k));
            }
            assert_eq!(*self.keys.entry((r, key)).or_insert(k), k);
            match saved.kind {
                Kind::Wrap => {
                    assert_eq!(saved.sender, Some(d));
                    assert!(expected.remove(&saved.recipient.unwrap()));
                }
                Kind::Entry => {
                    assert_eq!((saved.event, saved.status), (Some(event), Status::Admitted));
                    assert_eq!(saved.hour.unwrap().value(), stamp.div_euclid(3_600_000));
                    if let Some(push) = self.before_ack(i, r, hash, &saved, readers) {
                        self.credit.pushes.insert((i, r), push);
                    }
                    entries.push(hash);
                    number = saved.author_seq;
                }
                kind @ (Kind::Seal | Kind::Attestation | Kind::Left) => {
                    panic!("unexpected command output {kind:?}")
                }
            }
            let mut original = share::Original::local(r, hash, p, &saved, key);
            original.stamp = Some(stamp);
            assert!(self.originals.insert((r, hash), original).is_none());
        }
        assert!(expected.is_empty());
        let [hash] = entries[..] else {
            panic!("expected one entry: {entries:?}")
        };
        self.restored.number(d, r, number.unwrap());
        // What is sent again takes the place that its name already has.
        for written in all {
            let post = (r, d, written.fact.id.1.event_id);
            if let std::collections::btree_map::Entry::Vacant(place) = self.posts.entry(post) {
                place.insert((written.clone(), key));
                self.order.push(post);
            }
        }
        totals.count(seen::POSTS);
        totals.many("apart", usize::from(self.connected.is_none()));
        if existing.is_none() {
            assert!(self.peers[i].model.keys.insert((r, key), true).is_none());
        }
        (hash, key)
    }

    async fn interrupt(
        &mut self,
        i: usize,
        r: Room,
        position: usize,
        first: usize,
        t: &mut Trace,
        totals: &mut Seen,
    ) {
        // A fresh event is guaranteed to have a transfer. While apart it
        // belongs to the next walk. While linked, wait for mutual Done so
        // the same operation crosses in a live push instead.
        let push = self.connected.is_some();
        if push {
            self.drain(first).await;
            // Preserve the no-credit assertion: the other Link must not
            // acknowledge the fresh event before the selected prefix cuts.
            self.disconnect_secondary(t).await;
        } else {
            // Enumeration or Inclusion might have survived a prior loss.
            // The new entry must be in a ready index before the first cut.
            self.finish(&self.everyone()).await;
            for j in 0..self.peers.len() {
                assert!(self.peers[j].node.inclusion_page(r.a(), 0, 1).unwrap().1);
            }
        }
        let event = seed_event(u64::try_from(self.posts.len()).unwrap() + 1);
        let receiver = &self.peers[1 - i].node;
        let a = r.a();
        let signer = id(self.peers[i].seed);
        assert!(
            !receiver
                .observe_snapshot()
                .unwrap()
                .accepted_ids(a, 1000)
                .unwrap()
                .contains(&(signer, event))
        );
        self.traffic
            .lock()
            .unwrap()
            .arm(link::Target::Post(signer, event), position);
        // The cut waits for this event.
        let sent = self.send(i, r, Some(event), Ask::Any, totals).await;
        assert!(sent.is_some());
        let pending = (!push).then(|| self.before_prefix(i, r, event));
        let prefix = self.receive_prefix(i, r, position).await;
        let hash = prefix.hash;
        assert_eq!(prefix.push, push);
        totals.many("later cuts", usize::from(prefix.later));
        eprintln!(
            "peer-prefix len={} frame={} later={} push={}",
            prefix.len, prefix.frame, prefix.later, push
        );
        let sender = self.peers[i].node.record(a, hash).unwrap().unwrap();
        assert_eq!(
            (sender.signer, sender.event, sender.delivered),
            (signer, Some(event), false)
        );
        assert!(self.peers[1 - i].node.record(a, hash).unwrap().is_none());
        assert!(
            !self.peers[1 - i]
                .node
                .observe_snapshot()
                .unwrap()
                .accepted_ids(a, 1000)
                .unwrap()
                .contains(&(signer, event))
        );
        if let Some(h) = pending {
            assert_eq!(h, hash);
            self.check_no_answer(i, r, hash);
            t.observed("N", "handoff", "awaiting", "partialFrame", "awaiting");
        }
        if push {
            totals.count("push cuts");
        } else {
            totals.count("walk cuts");
        }
    }

    fn expected(&self, r: Room) -> BTreeSet<(DeviceId, EventId)> {
        self.posts
            .keys()
            .filter(|&post| post.0 == r && !self.is_gone(post))
            .map(|&(_, d, e)| (d, e))
            .collect()
    }

    // On a stable head with no refusals or damage, Full Done is a
    // possession claim for every original at or below the local cut.
    // Later entries may still be in flight. Leave their state in the log
    // before parking so a missing push is distinguishable from a lost Ack.
    fn check_transfer(&self, i: usize, r: Room) {
        for j in 0..self.peers.len() {
            if (i == 0) != (j == 0) {
                self.check_edge(i, j, r);
            }
        }
    }
    fn check_edge(&self, i: usize, j: usize, r: Room) {
        let sender = &self.peers[i];
        let receiver = &self.peers[j];
        let remote = id(receiver.seed);
        let n = &sender.node;
        let a = r.a();
        let Some(start) = n.inspect_sync(|keeper, trust, _, pairs| {
            let pair = pairs.get(&(remote, a))?;
            match pair.state() {
                PairState::Open(start, _)
                    if pair.in_sync(keeper, trust)
                        && trust.session(remote, a) == SyncScope::Full =>
                {
                    Some(start)
                }
                PairState::Idle(_) | PairState::Open(..) => None,
            }
        }) else {
            return;
        };
        let (high, _, rows) = n.inclusion_page(a, 0, 1000).unwrap();
        for row in rows {
            let hash = row.key.id();
            if receiver.node.record(a, hash).unwrap().is_some() {
                continue;
            }
            let saved = n.record(a, hash).unwrap().unwrap();
            assert!(
                row.sequence > start.cut,
                "Full Done missing pre-cut original: sender={i} room={r:?} seq={} hash={hash:?} event={:?} {start:?}",
                row.sequence,
                saved.event
            );
            if row.origin.is_none() {
                let session = Session {
                    peer: id(sender.seed),
                    ..start.binding.id
                };
                let traffic = if i == 2 || j == 2 {
                    &self.secondary_traffic
                } else {
                    &self.traffic
                };
                let sent = traffic.lock().unwrap().sent(session, hash);
                let queued = n.live_streams().get(&(remote, a)) == Some(&(start.binding, true));
                eprintln!(
                    "peer-wait sender={i} room={r:?} kind={:?} status={:?} session={} cut={} high={high} seq={} hash={} sent={sent} credit={} queued={}",
                    saved.kind,
                    saved.status,
                    session.counter,
                    start.cut,
                    row.sequence,
                    hex::encode(hash.as_bytes()),
                    saved.delivered,
                    queued
                );
            }
        }
    }

    fn check_waiter(p: &Peer, r: Room, d: DeviceId, key: KeyId, hash: EntryHash, kind: JobKind) {
        // Only a manual job step can advance a Recheck cursor. No such
        // step can run between these reads. Incoming records can add work.
        let jobs = p.node.jobs(0).unwrap();
        let target = if kind == JobKind::Recheck && p.node.trust().unwrap().needs_seal(r.a(), d) {
            let row = p.node.record(r.a(), hash).unwrap().unwrap();
            let distance = lalia_proto::sync::Hour::MAX.value() - row.hour.unwrap().value();
            [distance.to_be_bytes(), (i64::MAX - row.n).to_be_bytes()].concat()
        } else {
            hash.as_bytes().to_vec()
        };
        assert!(
            jobs.iter().any(|j| {
                let pos = &j.position;
                (pos.kind, pos.audience, pos.signer) == (kind, Some(r.a()), Some(d))
                    && pos.cursor < target
            }),
            "no {kind:?} ahead: peer={} room={r:?} sender={d:?} key={key:?} hash={hash:?} jobs={jobs:?}",
            p.seed
        );
    }

    fn check(&mut self, settled: bool) {
        self.check_ways();
        let posts = self.posts.iter();
        let locked = posts.filter(|&(&(r, ..), &(_, key))| self.locked(r, key));
        let locked =
            locked.map(|(&(r, device, event_id), _)| (r.a(), MessageRef { device, event_id }));
        let locked: BTreeSet<_> = locked.collect();
        for i in 0..self.peers.len() {
            let _peer = first::checking(i);
            let p = &self.peers[i];
            let n = &p.node;
            assert_eq!(n.now_ms(), p.now);
            for other in &self.peers {
                if other.seed == p.seed {
                    continue;
                }
                let linked = match (p.seed, other.seed) {
                    (1, 2) | (2, 1) => self.connected.is_some(),
                    (1, _) | (_, 1) => self.secondary.is_some(),
                    _ => false,
                };
                assert_eq!(p.handle(id(other.seed)).is_some(), linked);
                let trust = n.trust().unwrap();
                for r in ROOMS {
                    // It can have learned the chat since the model looked.
                    if !settled && self.learning() && r.dm() && !p.model.established(r) {
                        continue;
                    }
                    let expected = edges::scope(&p.model, r, [p.seed, other.seed]);
                    assert_eq!(trust.session(id(other.seed), r.a()), expected, "{r:?}");
                }
            }
            let stalled = n.stalled_work();
            // A step of files can fail alone.
            let failures = p.failures() + usize::from(n.files_refused() > 0);
            assert!(
                stalled.len() <= failures,
                "{failures} failures, {stalled:?}"
            );
            assert!(!settled || stalled.is_empty(), "at the end {stalled:?}");
            if self.has_to_learn(p) {
                assert!(!settled);
                continue;
            }
            let trust = n.trust().unwrap();
            assert_eq!(trust.roster().version(), p.model.head.version);
            assert_eq!(trust.roster().body_hash(), p.model.hash);
            for r in ROOMS {
                for d in DEVICES {
                    let rights = trust.rights(id(d), r.a());
                    assert_eq!(
                        (rights.reads, rights.writes),
                        (p.model.reads(r, d), p.model.writes(r, d)),
                        "peer={} room={r:?} device={d} heads={}/{}",
                        p.seed,
                        trust.roster().version(),
                        p.model.head.version
                    );
                }
            }
            // A Link can return a forgotten wrap between worker turns.
            // Count what is already here, then allow for a receive racing
            // the snapshot, just as on a manual turn.
            let returning = !settled && self.restored.any();
            if returning {
                self.give_up(i, i64::MAX);
            }
            let snap = self.peers[i].node.observe_snapshot().unwrap();
            let book = snap.key_book().unwrap();
            let keys = self.installed(&book);
            if returning && keys != self.peers[i].model.keys {
                self.give_up_by(i, &keys);
            }
            let p = &self.peers[i];
            let n = &p.node;
            assert_eq!(keys, p.model.keys, "peer={} settled={settled}", p.seed);
            // The first private chat writes both sets. A learner joining
            // after the last copy was lost starts without one too.
            let learner = self.discovering()
                && p.seed == 3
                && PRIVATE.into_iter().all(|r| !self.known_somewhere(r));
            assert!(
                self.helper()
                    || p.seed == profile::BRIDGE
                    || ((self.restored.begun_again(p.seed) || learner) && !p.model.written)
                    || (book.confirmed_private_devices.is_some()
                        && book.revoked_approvals.is_some())
            );
            assert_eq!(
                book.confirmed_private_devices
                    .into_iter()
                    .flatten()
                    .collect::<BTreeSet<_>>(),
                p.model.confirmed(),
                "device={} head={} helper={} linked={:?} private chats: known={:?} model={:?}",
                p.seed,
                p.model.head.version,
                self.helper(),
                [&self.connected, &self.secondary].map(Option::is_some),
                PRIVATE.map(|r| trust.body(r.a()).is_some()),
                PRIVATE.map(|r| p.model.established(r))
            );
            assert_eq!(
                book.revoked_approvals
                    .into_iter()
                    .flatten()
                    .collect::<BTreeSet<_>>(),
                p.model.witnessed().removed
            );
            assert_eq!(
                book.refused_approvals
                    .into_iter()
                    .flatten()
                    .collect::<BTreeSet<_>>(),
                p.model.witnessed().refused
            );
            for &(r, k) in self.keys.keys() {
                let gone = self.gone_key(p.seed, r, k);
                if (k.0 == p.seed && !self.restored.lost_key(r, k))
                    || (settled && p.model.reads(r, p.seed) && !gone)
                {
                    let knows = |q: &&Peer| q.model.keys.contains_key(&(r, k));
                    let known: Vec<_> = self.peers.iter().filter(knows).map(|q| q.seed).collect();
                    let here = self.originals.iter().filter(|((room, _), _)| *room == r);
                    let wraps = here.filter_map(|(_, o)| o.wrap);
                    let to: BTreeSet<_> = wraps.filter(|w| w.key == k).map(|w| w.to).collect();
                    assert!(
                        keys.contains_key(&(r, k)),
                        "device {} lacks key {k:?} of {r:?}, known by {known:?}, wrapped for {to:?}",
                        p.seed
                    );
                }
            }
            let path = p.core.path.as_deref().unwrap();
            if settled {
                lalia_test_fixtures::check_erased_bodies(path).unwrap();
            }
            let unsent =
                lalia_test_fixtures::unconfirmed(path, ROOMS.map(Room::a), id(p.seed)).unwrap();
            for (r, (saved, unconfirmed)) in ROOMS.into_iter().zip(unsent) {
                let a = r.a();
                if r.dm() {
                    let known = p.model.established(r).then(|| r.body());
                    assert_eq!(trust.body(a), known.as_ref());
                    if settled {
                        assert_eq!(
                            trust.witness(a).is_some(),
                            p.keeps(r) && self.known_somewhere(r)
                        );
                    }
                }
                if !p.keeps(r) {
                    // Only one's own settings, and no private chats on a bridge.
                    assert_eq!(n.readers(a).unwrap(), p.model.readers(r));
                    assert!(n.inclusion_page(a, 0, 1).unwrap().2.is_empty());
                    continue;
                }
                let blind = p.model.head.kind(p.seed) == Blind;
                let accepted = snap
                    .accepted_ids(a, 1000)
                    .unwrap()
                    .into_iter()
                    .collect::<BTreeSet<_>>();
                let expected = self.expected(r);
                assert!(accepted.is_subset(&expected));
                for &(d, e) in &expected {
                    if (d == id(p.seed) && !self.restored.lost_post(p.seed, r, e))
                        || (settled && !blind)
                    {
                        assert!(
                            accepted.contains(&(d, e)) || self.locked(r, self.posts[&(r, d, e)].1),
                            "peer {} misses {r:?} {d:?} {e:?} settled={settled}",
                            p.seed
                        );
                    }
                }
                assert!(!blind || accepted.is_empty());
                let (high, ready, rows) = n.inclusion_page(a, 0, 1000).unwrap();
                self.check_inclusion(p, r, high, ready, rows.len(), &accepted);
                if saved != unconfirmed {
                    first::difference("unconfirmed", unconfirmed, saved);
                }
                assert_eq!(saved, unconfirmed, "peer={} room={r:?}", p.seed);
                let view = self.view(p, r, high);
                let readers = view.readers(r);
                let reads = p.model.reads(r, p.seed);
                assert_eq!(readers.eligible.contains(&id(p.seed)), reads);
                let observed = n.readers(a).unwrap();
                if observed != readers {
                    // A peer's wrap can reach a sibling between these reads.
                    let after = n.inclusion_page(a, 0, 1).unwrap().0;
                    assert!(
                        !settled
                            && (high + 1..=after)
                                .any(|cut| self.view(p, r, cut).readers(r) == observed),
                        "{r:?} {readers:?} {observed:?}"
                    );
                }
                if !reads {
                    assert!(
                        !settled || blind || !p.model.established(r) || p.model.departed(r, p.seed)
                    );
                    let page = n.window::<ChatFeature>(a, None, 50).unwrap();
                    assert_eq!(page.status, ChatStatus::Denied);
                    assert!(page.rows.is_empty() && !page.has_more && page.older_cursor.is_none());
                }
                for (hash, w) in view.effective(r) {
                    if reads && w.to == p.seed && !keys.contains_key(&(r, w.key)) {
                        assert!(!settled);
                        Self::check_waiter(
                            p,
                            r,
                            id(w.key.0),
                            self.keys[&(r, w.key)],
                            hash,
                            JobKind::Wraps,
                        );
                    }
                }
                let owed = self.owed(&view, r);
                if !owed.is_empty() {
                    assert!(
                        !settled
                            && n.jobs(0).unwrap().iter().any(|job| {
                                job.position.kind == JobKind::Share
                                    && job.position.audience == Some(a)
                            }),
                        "missing Share work: peer={} room={r:?} owed={owed:?}",
                        p.seed
                    );
                }
                let mut admitted = Vec::new();
                for row in &rows {
                    let hash = row.key.id();
                    let saved = n.record(a, hash).unwrap().unwrap();
                    self.original(r, hash, &saved);
                    assert_eq!(
                        (saved.sequence, saved.signer, saved.origin),
                        (Some(row.sequence), row.signer, row.origin)
                    );
                    assert!(saved.damage.is_none() && !saved.unavailable);
                    if saved.kind == Kind::Entry {
                        let all = self.features.messages(saved.event.unwrap());
                        let all = all.into_iter().map(|e| (row.signer, e));
                        assert!(all.clone().all(|post| expected.contains(&post)));
                        if blind {
                            assert_eq!(saved.status, Status::Blind);
                        } else {
                            assert!(matches!(saved.status, Status::Admitted | Status::Key));
                        }
                        // A copy at a helper is no delivery to a reader.
                        assert!(!self.helper() || !saved.delivered);
                        let k = self.sender_key(r, row.signer, saved.event.unwrap(), hash);
                        let key = self.keys[&(r, k)];
                        assert_eq!(saved.key_id, Some(key));
                        if saved.status == Status::Admitted {
                            assert!(keys.contains_key(&(r, k)));
                        } else if reads && p.model.head.listed(k.0) && keys.contains_key(&(r, k)) {
                            Self::check_waiter(p, r, row.signer, key, hash, JobKind::Recheck);
                        }
                        if settled && !blind && !self.locked(r, k) {
                            assert_eq!(saved.status, Status::Admitted);
                            // Even identical contents can have different signatures.
                            if self.restored.contested(r, hash) && !self.features.loses(hash) {
                                let event = saved.event.unwrap();
                                let winner = snap.accepted_envelope(a, row.signer, event).unwrap();
                                assert_eq!(winner, Some(saved.raw), "{r:?} {event:?} {hash:?}");
                            }
                        }
                        if saved.status == Status::Admitted {
                            admitted.extend(all);
                        }
                    } else {
                        assert!(matches!(
                            saved.kind,
                            Kind::Wrap | Kind::Seal | Kind::Attestation | Kind::Left
                        ));
                        assert_eq!(saved.status, Status::Control);
                    }
                }
                // An entry can only be missing while its record is not held and
                // admitted. New ones can have arrived since the first look.
                let snap = n.observe_snapshot().unwrap();
                let accepted = snap.accepted_ids(a, 1000).unwrap();
                assert!(admitted.iter().all(|post| accepted.contains(post)));
                if settled {
                    assert!(ready);
                    if r.dm() && !self.known_somewhere(r) {
                        assert!(rows.is_empty());
                    }
                    let ids = rows.iter().map(|row| row.key.id()).collect::<BTreeSet<_>>();
                    assert_eq!(
                        ids,
                        self.originals
                            .keys()
                            .filter_map(|&(room, h)| (room == r).then_some(h))
                            .collect()
                    );
                    assert!(n.waiting(a, None).unwrap().is_empty());
                    assert!(self.confirmed(p, r));
                }
            }
            let rooms: Vec<_> = p.rooms().into_iter().map(Room::a).collect();
            let settled_rooms = if settled { &rooms[..] } else { &[] };
            self.features.check(p, Personal.a(), settled_rooms, &locked);
            if settled {
                (p.app.search).go_on(n, settled_rooms, &self.features.seen);
                if let Some((seed, late)) = self.late_page.take() {
                    let late = match seed == p.seed {
                        true => late.try_on(n, settled_rooms, &self.features.seen),
                        false => Some(late),
                    };
                    self.late_page.set(late.map(|late| (seed, late)));
                }
                assert!(n.jobs(0).unwrap().is_empty());
                assert!(n.live_streams().values().all(|&(_, dirty)| !dirty));
            }
        }
    }
    // A copy at a helper is no delivery to a reader. A person with one
    // device has no other reader of the settings either.
    fn confirmed(&self, p: &Peer, r: Room) -> bool {
        let other = |q: &Peer| q.seed != p.seed && p.model.reads(r, q.seed);
        let alone = r == Personal && !self.peers.iter().any(other);
        let waiting = if alone || self.helper() {
            self.entries_of(p.seed, r).count().try_into().unwrap()
        } else {
            self.awaiting_contact(p, r)
        };
        p.node.unconfirmed(r.a()).unwrap() == waiting
    }
    async fn drain(&mut self, first: usize) {
        assert!(self.connected.is_some());
        assert_eq!(self.secondary.is_some(), self.peers.len() == 3);
        // Until then the old private chats stay closed on the new device.
        self.confirm_joined().await;
        let mut run = vec![first, 1 - first];
        run.extend(2..self.peers.len());
        let leaves = &self.everyone()[1..];
        let goal = Goal {
            run: &run,
            leaves,
            all: true,
        };
        self.settle(goal).await;
        self.check(true);
        // The scripts after a drain use both chats. Only after checking
        // that the last copy is gone may a member start the chat anew.
        let mut started = false;
        for r in PRIVATE {
            if !self.known_somewhere(r) {
                assert!(self.restored.any_begun_again());
                for p in &mut self.peers {
                    if p.keeps(r) {
                        p.start_chat(r, &mut self.originals, p.seed != 1).await;
                    }
                }
                started = true;
            }
        }
        if started {
            self.settle(goal).await;
            self.check(true);
        }
    }
    /// What the sibling reads although its key was not the first one of the
    /// sender, and older than the sibling. Of private chats only.
    fn count_old_keys(&self, totals: &mut Seen) {
        let Some(p) = self.peers.get(2).filter(|_| !self.bridge) else {
            return;
        };
        for &(r, hash) in self.originals.keys().filter(|(r, _)| r.private()) {
            let record = p.node.record(r.a(), hash).unwrap().unwrap();
            if record.kind == Kind::Entry && record.status == Status::Admitted {
                let k = self.sender_key(r, record.signer, record.event.unwrap(), hash);
                let old = self.before_joining.contains(&(r, k));
                let cell = seen::OLD_KEYS[usize::from(self.confirmed_by.is_some())];
                totals.many(cell, usize::from(old));
            }
        }
    }
    fn count_deliveries(&self, totals: &mut Seen) {
        for p in &self.peers {
            let given = p.wiring.introductions();
            for &(r, hash) in self.originals.keys() {
                if !p.model.reads(r, p.seed) {
                    continue;
                }
                let record = p.node.record(r.a(), hash).unwrap().unwrap();
                let lost = self.restored.lost(p.seed, r, hash);
                let own = record.signer == id(p.seed);
                if own && !lost {
                    assert_eq!(record.origin, self.credit.repaired(p.seed, r, hash));
                    continue;
                }
                let again = self.restored.begun_again(p.seed);
                let removed = self.removed.get(&(p.seed, r, hash));
                if (self.learning() && p.seed == 3 || again)
                    && record.kind == Kind::Attestation
                    && record.origin.is_none()
                    && removed.is_none_or(|old| old.origin.is_none())
                {
                    if own {
                        // Its own word, which it gives again.
                        continue;
                    }
                    // It came with the DM itself, on the network stream.
                    assert!(
                        r.dm() && given.contains_key(&(r.a(), hash)),
                        "unexplained witness {hash:?} of {r:?} at {}",
                        p.seed
                    );
                    totals.count(seen::LEARNED);
                    totals.many(
                        seen::LEARNED_RELAYS,
                        usize::from(p.seed != 1 && record.signer != id(1)),
                    );
                    continue;
                }
                // A relisting is a fresh local inclusion. Count the first
                // committed transmission exactly once, from its saved origin.
                let origin = if let Some(old) = removed {
                    assert!(record.origin.is_none());
                    old.origin.unwrap()
                } else if let Some(w) = &self.damaged
                    && (p.seed, r, hash) == (w.local, w.room, w.wrap)
                {
                    assert_ne!(record.origin, Some(w.origin));
                    w.origin
                } else {
                    record.origin.unwrap()
                };
                assert_eq!(origin.audience, r.a());
                // Either leaf can return what the hub forgot.
                if p.seed == 1 && !lost {
                    assert_eq!(origin.peer, record.signer);
                }
                let secondary = bridge::third(id(p.seed)) || bridge::third(origin.peer);
                let leaf = &self.peers[if secondary { 2 } else { 1 }];
                assert_eq!(origin.peer, id(if p.seed == 1 { leaf.seed } else { 1 }));
                let traffic = if secondary {
                    &self.secondary_traffic
                } else {
                    &self.traffic
                };
                let returned = own || (p.seed == 1 && lost);
                totals.many(
                    seen::RELAYED,
                    usize::from(origin.peer != record.signer && !returned),
                );
                let pushed = {
                    let traffic = traffic.lock().unwrap();
                    let sent = traffic.sent(origin, hash);
                    sent.then(|| traffic.pushed(origin, hash))
                };
                let pushed = pushed.expect("saved an origin that never sent this record");
                if own {
                    // Others gave this record back in that session.
                    assert!(record.sequence.is_some());
                } else if pushed {
                    totals.count(seen::PUSH);
                } else {
                    totals.count(seen::WALK);
                }
            }
        }
    }
    async fn run(
        &mut self,
        changes: &[Change],
        plan: &live::Plan,
        first: usize,
        t: &mut Trace,
        totals: &mut Seen,
    ) {
        let start = totals.clone();
        let mut resumed = None;
        let mut repair_cut = None;
        let mut awaiting = None;
        first::step(
            "setup",
            0,
            None,
            format_args!(
                "bridge={} first={first} early={} confirm={:?} files_only={}",
                self.bridge, self.early, self.unconfirmed, self.only_files
            ),
        );
        self.check(false);
        let mut schedule = Schedule {
            changes,
            first,
            step: 0,
        };
        for (index, &change) in changes.iter().enumerate() {
            schedule.step = index;
            first::step("main", index, change.actor(), format_args!("{change:?}"));
            if self.unconfirmed.is_some_and(|(at, _)| at == index) {
                first::note(format_args!("confirm newcomer"));
                self.confirm_joined().await;
            }
            let clicks = matches!(change, Change::Voice(..));
            if !self.begin(index, change).await {
                first::note(format_args!("skipped: unknown chat"));
                continue;
            }
            match change {
                Change::WrapCut(mode, r, position) => {
                    assert_eq!(index, 0);
                    self.wrap_cut(mode, r, position, first, t, totals).await;
                }
                Change::SkippedTail(r) => {
                    assert_eq!(index, 0);
                    self.skipped_tail(r, first, t, totals).await;
                }
                Change::Post(i, r) => self.post(i, r, totals).await,
                Change::Clock(i, now) => {
                    self.peers[i].set_clock(now);
                    totals.count("jumps");
                }
                Change::AddPeer(i, now) => {
                    self.add_peer(i, now).await;
                    self.count_bridge(2, bridge::JOINED, totals);
                    totals.count("rosters");
                    totals.count("newcomers");
                }
                Change::Private(i, r) => {
                    self.post(i, r, totals).await;
                    totals.count("private");
                }
                Change::Text(i, r) => {
                    self.delete_waiting_hit(i, r, totals).await;
                    let text = format!("late {}", self.posts.len());
                    self.post_text(i, r, text, totals).await;
                    totals.count("private");
                }
                Change::Roster(i, d) => {
                    self.roster(i, d).await;
                    totals.count("rosters");
                }
                Change::RemoveWriter(i, r) => self.remove_writer(i, r, totals).await,
                Change::RestoreWriter(i) => self.restore_writer(i, totals).await,
                Change::AwaitKey(i, r) => {
                    self.await_key(i, r).await;
                    if let Some(hash) = awaiting.take() {
                        self.check_walk_answer(i, r, hash, t);
                    }
                }
                Change::Resume(i, r) => resumed = Some(self.resume(i, r, t).await),
                Change::RefreshRoster => {
                    // Queue a real Wraps scan without changing any rights.
                    self.service(self.head.next()).await;
                    totals.count("rosters");
                }
                Change::DamageWrap(i, r) => {
                    let witness = resumed.take().unwrap();
                    assert_eq!((self.peers[i].seed, r), (witness.local, witness.room));
                    repair_cut = Some(self.damage_wrap(i, witness, t).await);
                    totals.count("restarts");
                    totals.count(seen::DAMAGED_WRAPS);
                }
                Change::RepairWrap(i, r) => {
                    self.repair_wrap(i, r, repair_cut.take().unwrap()).await;
                    totals.count(seen::REPAIRED_WRAPS);
                }
                Change::Confirm(i, r, d) => {
                    let result = self.confirm(i, r, d).await;
                    totals.many(
                        seen::CONFIRMATIONS,
                        usize::from(result == Confirmation::Saved),
                    );
                }
                Change::Interrupt(i, r, bytes) => {
                    self.interrupt(i, r, bytes, first, t, totals).await
                }
                Change::Link if self.connected.is_some() => {
                    first::note(format_args!("disconnect"));
                    self.count_bridge(2, bridge::CUT, totals);
                    self.disconnect(t).await;
                }
                Change::Link => {
                    first::note(format_args!("connect"));
                    if let Some(&Change::AwaitKey(i, r)) = changes.get(index + 1) {
                        let (hash, _, _) = self.last_post(0, r);
                        assert!(self.peers[i].node.record(r.a(), hash).unwrap().is_none());
                        assert!(awaiting.replace(hash).is_none());
                    }
                    // The answer is checked on the only walk of this contact.
                    let early = self.early;
                    self.early &= awaiting.is_none();
                    self.connect().await;
                    self.early = early;
                }
                Change::Restart(i) => {
                    totals.count("restarts");
                    totals.many("linked restarts", usize::from(self.connected.is_some()));
                    self.count_bridge(i, bridge::RESTARTED, totals);
                    // A real click can race the drawn refusal and shutdown.
                    // Do not wait for either the driver or the save here.
                    if let [.., Change::Fail(f)] = &changes[..index]
                        && f.peer == i
                    {
                        let volume = self.peers[i].voice.volumes.get(&2);
                        let level = if volume == Some(&60) { 160 } else { 60 };
                        let note = format!("peer {i} volume 2 to {level} at shutdown step {index}");
                        eprintln!("peer-voice: {note}");
                        first::note(format_args!("{note}"));
                        self.act_voice(i, voice::Act::Volume(2, level), totals)
                            .await;
                    }
                    self.restart(i, t).await;
                    self.count_pages(i, Some(PAGE_RESTARTED), totals);
                    if let Some(cut) = repair_cut {
                        self.check_mark(i, cut);
                    }
                }
                Change::Work(i) => {
                    self.work(i).await;
                }
                Change::Drain if self.connected.is_some() => self.drain(first).await,
                Change::Credit(act) => self.act(act, first, t, totals).await,
                Change::Only(leaf) => self.meet_only(leaf, t).await,
                Change::File(i, pick) => self.click_file(i, pick).await,
                Change::Play(i, pick) => self.play_film(i, pick).await,
                Change::TakeFiles(i, j) => {
                    self.take_files(i, j).await;
                }
                Change::FileFault(i, notes, pick) => {
                    self.fail_file(i, notes, pick).await;
                }
                Change::LoseFiles(i) => self.lose_files(i),
                Change::OwnFile(i, pick) => self.own_file(i, pick),
                Change::UnreadFile(i) => self.unread_file(i),
                Change::FileLimit(i, small) => self.limit_files(i, small).await,
                Change::FreeRoom(i, little, pick) => self.free_room(i, little, pick).await,
                Change::Later(pick) => self.later(pick, totals).await,
                Change::Click(pick) => self.click_app(pick, totals).await,
                Change::Closing(plan) => self.closing(plan, t, totals).await,
                Change::Voice(i, act) => self.act_voice(i, act, totals).await,
                Change::Tie(tie) => self.tie(tie, first, t, totals).await,
                Change::Overtake(plan) => self.overtake(plan, first, t, totals).await,
                Change::Restore(step) => self.restore(step, t, totals).await,
                Change::Drain => self.finish(&self.everyone()).await,
                Change::Fail(f) => {
                    self.peers[f.peer].fail(f.after, f.n);
                    totals.count("faults");
                }
                Change::Idle => self.idle(&self.everyone()).await,
                Change::Full(plan) => {
                    if self.connected.is_none() {
                        self.connect().await;
                    }
                    self.drain(first).await;
                    self.both_full(plan, t, totals).await;
                }
                Change::Outage(plan) => {
                    let up = self.connected.is_some();
                    if !up {
                        self.connect().await;
                    }
                    self.drain(first).await;
                    self.outage(plan, t, totals).await;
                    // Its last restart can have ended the Link already.
                    if up && self.connected.is_none() {
                        self.connect().await;
                    } else if !up && self.connected.is_some() {
                        self.disconnect(t).await;
                    }
                }
            }
            self.end().await;
            self.check_fetches().await;
            self.check_order();
            self.voices(totals, clicks).await;
            self.named_again();
            for i in 0..self.peers.len() {
                let _peer = first::checking(i);
                self.look_at_films(i).await;
            }
        }
        schedule.step = changes.len();
        first::step("main", changes.len(), None, format_args!("final drain"));
        if self.connected.is_none() {
            self.connect().await;
        }
        self.drain(first).await;
        for (index, (i, act)) in std::mem::take(&mut self.call).into_iter().enumerate() {
            first::step("call", index, Some(i), format_args!("{act:?}"));
            self.act_voice(i, act, totals).await;
            self.voices(totals, true).await;
        }
        first::step("finish", 0, None, format_args!("restore and upgrade"));
        if self.restored.any() {
            // Only a second contact confirms what the first one returned.
            self.disconnect(t).await;
            self.connect().await;
            self.drain(first).await;
            self.replay(totals).await;
        }
        if let Some(i) = self.features.update() {
            first::target(i, format_args!("learn"));
            self.learn(i, first, t, totals).await;
        }
        first::step("finish", 1, None, format_args!("rebuild"));
        for p in &self.peers {
            p.node.barrier().await.unwrap();
        }
        self.rebuild(first).await;
        first::step("finish", 2, None, format_args!("files and final checks"));
        self.settle_files(t).await;
        for i in 0..self.peers.len() {
            let _peer = first::checking(i);
            self.look_at_films(i).await;
        }
        self.check(true);
        self.check_fetches().await;
        self.check_order();
        self.named_again();
        self.read_all(first, totals).await;
        self.count_workers(totals);
        self.count_deliveries(totals);
        self.count_old_keys(totals);
        for p in &self.peers {
            self.features.count(p, self.posts.values().map(|(w, _)| w));
        }
        for i in 0..self.peers.len() {
            self.count_pages(i, None, totals);
        }
        self.account(totals, &start);
        first::step("finish", 3, None, format_args!("wire and shutdown"));
        wire::check(self, t);
        eprintln!("peer-shared {}", self.shared);
        self.stop_workers(first, t).await;
        let head = self.head.signed();
        self.features.older(&self.dir, &self.peers[0], head).await;
        if let Some(plan) = self.limits.take() {
            first::step("limits", 0, None, format_args!("{plan:?}"));
            limits::run(self, &plan, t, totals).await;
        }
        let after = std::mem::take(&mut self.after);
        quiet::run(self, &after, first, t, totals).await;
        self.look_anew();
        self.credit.emit(t);
        self.restored.emit(t);
        self.emit_released(t);
        for (i, p) in self.peers.iter().enumerate() {
            totals.many(format!("rights {i}"), p.rights_changes);
        }
        // A drawn fault can still wait for more commits.
        self.heal().await;
        if let Some(plan) = self.gone.take() {
            first::step("gone", 0, None, format_args!("{plan:?}"));
            gone::run(self, &plan, t, totals).await;
        } else {
            live::run(self, plan, first, totals).await;
        }
        first::step("finish", 4, None, format_args!("ended links"));
        wire::check_ended(self, t);
    }
}

struct Schedule<'a> {
    changes: &'a [Change],
    first: usize,
    step: usize,
}
impl Drop for Schedule<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "peer step {} (drain first {}): {:?}",
                self.step, self.first, self.changes
            );
        }
    }
}

#[test]
fn commands_loss_and_restart() {
    features::check_commands();
    // One history in four gets a helper as its hub. The others keep
    // the number of histories with a reading hub near one hundred.
    let owned = || {
        (restore::OWNED.iter())
            .chain(&overtake::OWNED)
            .chain(&quiet::OWNED)
            .chain(&limits::OWNED)
            .chain(&disk::ROWS)
    };
    let run = |tc: hegel::TestCase, t: &mut Trace, totals: &mut Seen| {
        let side = || usize::from(tc.draw(gs::booleans()));
        let len = tc.draw(gs::integers::<usize>().min_value(16).max_value(32));
        let mut changes = Vec::new();
        let position =
            || tc.draw(gs::integers::<usize>().max_value(lalia_proto::link::MAX_SENT_FRAME_BYTES));
        let prefix = tc.draw(gs::integers::<u8>().max_value(9));
        match prefix {
            1..=4 => changes.push(Change::WrapCut(Mode::Walk, CHANNELS[side()], position())),
            5 => changes.push(Change::WrapCut(Mode::Push, CHANNELS[side()], position())),
            _ => {}
        }
        for _ in 0..len {
            changes.push(match tc.draw(gs::integers::<u8>().max_value(10)) {
                0..=3 => Change::Post(side(), CHANNELS[side()]),
                4 | 5 => Change::Link,
                6 => Change::Restart(side()),
                7 | 8 => Change::Work(side()),
                9 => Change::Drain,
                _ => Change::Interrupt(side(), CHANNELS[side()], position()),
            });
        }
        let first = side();
        let clock = || {
            let offset = match tc.draw(gs::integers::<u8>().max_value(4)) {
                0 => -1,
                1 => 0,
                2 => 1,
                _ => tc.draw(gs::integers::<i64>().min_value(-600_000).max_value(600_000)),
            };
            3_600_000 + offset
        };
        let clocks = [clock(), clock()];
        let early = tc.draw(gs::booleans());
        let helped = helper::draw(&changes, &tc);
        // Keep every original draw, including the optional first wrap cut.
        // Interleave additional actions without displacing any existing step.
        let base = changes;
        let mut changes = Vec::new();
        let sibling = || [4, 5][side()];
        for change in base {
            changes.push(change);
            match tc.draw(gs::integers::<u8>().max_value(7)) {
                1 => changes.push(Change::Roster(side(), sibling())),
                2 => changes.push(Change::Private(side(), PRIVATE[side()])),
                5 => changes.push(Change::Private(0, Personal)),
                3 | 4 => changes.push(Change::Confirm(side(), PRIVATE[side()], sibling())),
                _ => {}
            }
        }
        let mut confirmed = None;
        if tc.draw(gs::booleans()) {
            // How many steps later the person says that the newcomer is theirs.
            let after = gs::integers::<usize>().max_value(9);
            confirmed = (tc.draw(gs::booleans())).then(|| (tc.draw(after), side()));
            // Never disturb the optional two-writer split. The newcomer
            // can read history written before its device was listed.
            let at = tc.draw(
                gs::integers::<usize>()
                    .min_value(1)
                    .max_value(changes.len()),
            );
            let tail = changes.split_off(at);
            if tc.draw(gs::booleans()) {
                // One of the two steps removes a reader, whether it was there
                // or not. So the newcomer needs more than the first key.
                let (i, r, d) = (side(), PRIVATE[side()], sibling());
                let post = Change::Private(i, r);
                let toggle = Change::Roster(side(), d);
                changes.extend([post, toggle, post, toggle, post]);
            }
            changes.push(Change::AddPeer(side(), clock()));
            for change in tail {
                changes.push(change);
                match tc.draw(gs::integers::<u8>().max_value(9)) {
                    1 | 7 | 8 => changes.push(Change::Post(2, CHANNELS[side()])),
                    2 => changes.push(Change::Private(2, PRIVATE[side()])),
                    3 => changes.push(Change::Work(2)),
                    4 => changes.push(Change::Restart(2)),
                    5 | 6 => changes.push(Change::Private(2, Personal)),
                    _ => {}
                }
            }
        }
        writer::draw(&mut changes, &tc);
        if prefix == 6 {
            changes.insert(0, Change::SkippedTail(CHANNELS[side()]));
        }
        proof::draw(&mut changes, clocks[0], &tc);
        tie::draw(&mut changes, &tc);
        overtake::draw(&mut changes, &tc);
        tie::draw_later(&mut changes, &tc);
        let third = changes.iter().any(|c| matches!(c, Change::AddPeer(..)));
        let devices = if third { 3 } else { 2 };
        let from = proof::after_blocks(&changes);
        restore::draw(&mut changes, from, devices, 0..=2, Change::Restore, &tc);
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(2)) {
            let at = tc.draw(
                gs::integers::<usize>()
                    .min_value(from)
                    .max_value(changes.len()),
            );
            changes.insert(at, Change::Only(1 + side()));
        }
        endpoint::draw(&mut changes, from, &tc);
        files::draw(&mut changes, from, devices, &tc);
        clock::draw(&mut changes, &tc);
        let limits = limits::draw(clock(), &tc);
        let peers = if third || limits.is_some() { 3 } else { 2 };
        let after = quiet::draw(peers, &tc);
        let plan = live::draw(&tc);
        voice::draw(&mut changes, &tc);
        let call = voice::call(&tc);
        film::draw(&mut changes, &tc);
        eprintln!("peer-live {plan:?}");
        let dir = tempfile::tempdir().unwrap();
        if let Some(steps) = helped {
            let clocks = [clocks[0], clocks[1], clock()];
            first::note(format_args!("helper clocks={clocks:?} early={early}"));
            eprintln!("peer-helper {steps:?}");
            let mut kit = features::Kit::default();
            kit.draw(&tc);
            worker::run(helper::run(
                dir.path(),
                clocks,
                early,
                &steps,
                &mut kit,
                t,
                totals,
            ));
            totals.add(&kit.seen);
            return;
        }
        let run = auto::draw(&mut changes, &tc);
        first::note(format_args!("clocks={clocks:?} early={early}"));
        eprintln!("peer-schedule first={first} clocks={clocks:?} early={early} {changes:?}");
        worker::run(async {
            let mut history = History::with(dir.path(), clocks, early, run).await;
            history.after = after;
            history.call = call;
            history.limits = limits;
            history.features.draw(&tc);
            let mut changes = changes;
            if bridge::draw(&changes, history.limits.is_some(), &tc) {
                history.bridge = true;
                // It has no private chats that it could learn of.
                history.run.learner = false;
                bridge::fit(&mut changes);
                let call = std::mem::take(&mut history.call).into_iter();
                history.call = call.map(voice::beside_a_bridge).collect();
                bridge::fit_quiet(&mut history.after);
                eprintln!("peer-bridge {changes:?} {:?}", history.after);
            }
            // A writer that goes missing has a block of its own, which counts on
            // the confirmation. It begins with a post.
            let joined = |c: &Change| matches!(c, Change::AddPeer(..));
            let removed = |c: &Change| matches!(c, Change::RemoveWriter(..));
            let end = changes.iter().position(removed);
            let end = end.map_or(changes.len(), |at| at - 1);
            if let Some((after, i)) = confirmed
                && let Some(at) = changes.iter().position(joined)
                && at < end
                && !history.bridge
            {
                history.unconfirmed = Some(((at + 1 + after).min(end), i));
                eprintln!("peer-confirmed {:?}", history.unconfirmed);
            }
            if let Some(i) = history.features.outdate(&mut history.peers) {
                first::target(i, format_args!("outdated restart"));
                history.restart(i, t).await;
            }
            history.run(&changes, &plan, first, t, totals).await;
            totals.add(&history.features.seen);
        });
        for row in t.rows().filter(|&row| owned().any(|o| o == row)) {
            totals.count(row.join(" "));
        }
    };
    // These four outcomes have no directed setup yet (kit-verdicts.md B1).
    // Check them when they occur and report even a zero count.
    const OBSERVED: [&str; 4] = [
        "delete of a post with a newer part",
        "film deleted",
        "folders a newer version beside the old one",
        "voice another app chosen",
    ];
    let seen = Seen::default();
    let required = || {
        let mut all = features::required();
        for command in ["Start", "Apply"] {
            for what in ["written", "received"] {
                all.push(format!("App {command} {what}"));
            }
        }
        all.extend(live::KINDS.map(live::cell));
        all.extend(folders::cells());
        all.extend(voice::CELLS.map(voice::cell));
        all.extend(HAPPENED.map(str::to_owned));
        all.extend(endpoint::CELLS.map(str::to_owned));
        all.extend(quiet::faulty_cells());
        all.extend(owned().map(|row| row.join(" ")));
        all.retain(|name| !OBSERVED.contains(&name.as_str()));
        all
    };
    // A split run needs both whole-run checks in tools/judge_seed.py.
    if std::env::var_os("LALIA_BATCH").is_some() {
        eprintln!(
            "peer-required {}",
            serde_json::to_string(&required()).unwrap()
        );
        eprintln!(
            "peer-bridge-required {}",
            serde_json::to_string(&bridge::required()).unwrap()
        );
    }
    let bridges = evidence::side_by_side(
        "peer-bridge",
        bridge::BATCHES,
        8,
        first::start,
        |tc, t, totals| bridge::on_purpose(&tc, t, totals),
    );
    let whole = bridges.len() == bridge::BATCHES.count();
    let outside = Seen::default();
    bridges.iter().for_each(|own| outside.add(own));
    for cell in bridge::required() {
        eprintln!("peer-bridge {} {cell}", outside.of(&cell));
    }
    if whole {
        outside.check(bridge::required());
    }
    // The long histories no longer have to reach these rows. What else the short
    // ones meet does not count: the long ones have to reach that themselves.
    for cell in features::from_outside() {
        seen.add_of(&outside, &cell);
    }
    let rows = overtake::OWNED.len() as u64;
    for own in evidence::side_by_side(
        "peer-overtake",
        13..14,
        rows,
        first::start,
        |tc, t, totals| {
            let row = overtake::OWNED[evidence::history()];
            overtake::on_purpose(row, &tc, t, totals);
        },
    ) {
        for row in overtake::OWNED {
            seen.add_of(&own, &row.join(" "));
        }
    }
    for own in evidence::side_by_side("peer-resume", 14..15, 4, first::start, disk::on_purpose) {
        let row = disk::ROWS[0].join(" ");
        for name in [row.as_str(), BOTH_FULL] {
            assert!(own.of(name) > 0, "peer-resume never reached {name}");
            seen.add_of(&own, name);
        }
    }
    // The first history always goes that far. By chance only few do: it needs
    // a file, and a version that reads all that is here.
    let strays = evidence::side_by_side(
        "peer-strays",
        19..20,
        24,
        first::start,
        |tc, t, (fixed, totals)| {
            if evidence::history() == 0 {
                evidence::fixed(|| live::on_purpose(fixed));
            }
            files::strays_on_purpose(&tc, t, totals);
        },
    );
    for (fixed, own) in strays {
        own.check(vec![files::STRAY_GONE.to_owned()]);
        fixed.check(live::directed().into());
        seen.add(&fixed);
    }
    let mut ran = 0;
    // A rare cell can be missing by chance. Then a few more batches run.
    let mut first = None;
    // With a core per batch, start even the extra ones together. A red
    // in any of them stops the run. Count only the same groups as below.
    let together = std::env::var_os("LALIA_BATCH").is_none()
        && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 13);
    let draw = |batches| evidence::side_by_side("peer-history", batches, 20, first::start, run);
    let mut all = together.then(|| draw(0..13).into_iter());
    for batches in [0..7, 7..10, 10..13] {
        let used = batches.end;
        let group = match &mut all {
            Some(all) => all.take(batches.count()).collect(),
            None => draw(batches),
        };
        for own in group {
            // So a planted fault can run in one batch that would show it.
            let lacks = own.missing(required());
            eprintln!("peer-history: batch {ran} of this run lacks {lacks:?}");
            seen.add(&own);
            ran += 1;
        }
        let missing = seen.missing(required());
        let first_missed = first.get_or_insert_with(|| missing.clone());
        if missing.is_empty() {
            evidence::batches("peer-history", used, first_missed);
            break;
        }
        eprintln!("peer-history: not yet reached {missing:?}");
    }
    seen.print();
    for name in OBSERVED {
        eprintln!("peer-observed {} {name}", seen.of(name));
    }
    // Only a whole run can be expected to reach every command.
    if std::env::var_os("LALIA_BATCH").is_none() {
        seen.check(required());
        eprintln!("peer-history: nothing is missing after {ran} batches");
    }
}
