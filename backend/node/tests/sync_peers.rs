//! Generated commands, loss and restart on real writers and stream drivers.
//! Only the transport and clocks are synthetic. No store seeding.
#[path = "support/sync_peer_app.rs"]
mod app;
#[path = "support/sync_peer_causes.rs"]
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
mod credit;
#[path = "support/sync_peer_damage.rs"]
mod damage;
#[path = "support/sync_peer_departure.rs"]
mod departure;
#[path = "support/sync_peer_discovery.rs"]
mod discovery;
#[path = "support/sync_peer_edges.rs"]
mod edges;
#[path = "support/sync_evidence.rs"]
pub mod evidence;
#[path = "support/sync_peer_features.rs"]
mod features;
#[path = "support/sync_peer_files.rs"]
mod files;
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
mod link;
#[path = "support/sync_peer_live.rs"]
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
#[path = "support/sync_peer_share.rs"]
mod share;
#[path = "../../test_common/store.rs"]
#[allow(dead_code)]
mod store;
#[path = "support/sync_peer_stream.rs"]
mod stream;
#[path = "support/sync_peer_tie.rs"]
mod tie;
#[path = "support/sync_wire.rs"]
mod wire;
#[path = "support/sync_wire_lists.rs"]
mod wire_lists;
#[path = "support/sync_wire_push.rs"]
mod wire_push;
#[path = "support/sync_wire_walk.rs"]
mod wire_walk;
#[path = "support/worker.rs"]
#[allow(dead_code)]
mod worker;
#[path = "support/sync_wrap_cut.rs"]
mod wrap_cut;
#[path = "support/sync_peer_writer.rs"]
mod writer;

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
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use wrap_cut::Mode;

const CHANNELS: [Room; 2] = [Channel, Bridged];
const PRIVATE: [Room; 2] = [Direct, Group];
const SHARED: [Room; 4] = [Channel, Bridged, Direct, Group];

struct Peer {
    seed: u8,
    model: Model,
    rights_changes: usize,
    now: i64,
    clock: Arc<lalia_core::ManualClock>,
    // Every value this clock had. Receipts are one of them.
    clocks: BTreeSet<i64>,
    core: CoreConfig,
    // Rules of its version that panic.
    fault: Option<features::faulty::Fault>,
    limits: Limits,
    route: Arc<link::Route>,
    node: Arc<Node>,
    app: app::App,
    wiring: wire::Process,
}

impl Peer {
    async fn open(seed: u8, core: CoreConfig, now: i64) -> Self {
        Self::open_with(seed, core, now, Limits::default()).await
    }
    async fn open_with(seed: u8, core: CoreConfig, now: i64, limits: Limits) -> Self {
        Self::open_as(seed, core, now, limits, None).await
    }
    async fn open_as(
        seed: u8,
        core: CoreConfig,
        now: i64,
        limits: Limits,
        fault: Option<features::faulty::Fault>,
    ) -> Self {
        // The second Link is dialled by the newcomer: 3 -> 1 -> 2. Device
        // 2 dials too, but gets a socket only for one more Link to 1.
        let route = link::Route::new(if seed == 1 { 2 } else { 1 });
        let mut setup = harness::configured(seed, &core, Some(route.clone())).await;
        setup.network = network();
        let clock = Arc::new(lalia_core::ManualClock::new(now));
        setup.clock = clock.clone();
        setup.deadlines = route.clone();
        setup.limits = limits;
        // Rules that panic are not the built-in ones, which the node would add.
        if fault.is_none() {
            live::forget_features(seed, &mut setup.store.features);
        }
        let node = Node::manual(setup).await.unwrap();
        Self {
            wiring: wire::Process::start(&node),
            app: app::App::new(&node),
            seed,
            model: Model {
                local: seed,
                ..Model::empty()
            },
            rights_changes: 0,
            now,
            clock,
            clocks: BTreeSet::from([now]),
            core,
            fault,
            limits,
            route,
            node,
        }
    }
    // Only the devices of one person hold their settings.
    fn rooms(&self) -> Vec<Room> {
        let mut rooms = ROOMS.to_vec();
        rooms.retain(|&r| self.model.reads(r, self.seed));
        rooms
    }
    // Whether records of this room can arrive here at all.
    fn keeps(&self, r: Room) -> bool {
        r != Personal || self.seed != 2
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
            let join = Join(r, self.seed);
            let intro = join.event().unwrap();
            self.model.apply(&join, Some(&intro), &[], self.now);
            self.node.create_dm(r.body()).await.unwrap();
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
    }

    fn see_head(&mut self, head: &Head) {
        if self.model.head.version == head.version {
            return;
        }
        let before = self.model.clone();
        let input = Roster(head.clone());
        self.model
            .apply(&input, input.event().as_ref(), &[], self.now);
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
    Confirm(usize, Room, u8),
    Post(usize, Room),
    Clock(usize, i64),
    Interrupt(usize, Room, usize),
    Link,
    Restart(usize),
    Work(usize),
    Drain,
    Credit(proof::Act),
    Restore(restore::Step),
    /// Only this leaf meets the hub, until both have the same.
    Only(usize),
    Tie(tie::Tie),
    File(usize, features::Pick),
    /// Ask a device for the bytes of every file, with and without the right.
    TakeFiles(usize, usize),
    /// The disk of a device refuses the next file that arrives, and with
    /// `true` also the note that it has come in full.
    FileFault(usize, bool, Pick),
    /// A device cannot read its files the next time it is asked for one.
    UnreadFile(usize),
    /// A device has a small limit for files, or none.
    FileLimit(usize, bool),
    /// Its disk has little free room, or enough.
    FreeRoom(usize, usize),
    /// The files of a device are gone at its next start.
    LoseFiles(usize),
    Overtake(overtake::Overtake),
    Later(features::Pick),
}

#[derive(Clone, Default, Debug)]
struct Totals {
    posts: usize,
    jumps: usize,
    apart: usize,
    restarts: usize,
    linked_restarts: usize,
    walk: usize,
    push: usize,
    walk_cuts: usize,
    push_cuts: usize,
    later_cuts: usize,
    walk_split: usize,
    walk_missed: usize,
    push_split: usize,
    push_missed: usize,
    rosters: usize,
    rights: [usize; 3],
    private: usize,
    confirmations: usize,
    rotations: usize,
    newcomers: usize,
    relayed: usize,
    writer_losses: usize,
    writer_regains: usize,
    damaged_wraps: usize,
    repaired_wraps: usize,
    helpers: usize,
    created: usize,
    introduced: usize,
    introduction_cuts: [usize; 3],
    helper_cuts: [usize; 2],
    quiet_damage: [usize; 5],
    quiet_inclusions: usize,
    quiet_leaves: usize,
    /// Posts as they were written, and edited ones.
    quiet_shown: [usize; 2],
    quiet_outdated: usize,
    quiet_faults: features::faulty::Reached,
    refused: usize,
    sealed: usize,
    returned: usize,
    live: live::Counts,
    // A Hello that was heard out, or that met an old Link still ending.
    rejected: [usize; 2],
}

impl Totals {
    /// What a run must have seen happen, and not only have tried.
    fn required(&self) -> [(&'static str, usize); 8] {
        [
            ("a reader confirmed", self.confirmations),
            ("a record refused for want of room", self.refused),
            ("a refused record taken once sealed", self.sealed),
            ("a refused record taken later", self.returned),
            ("a member left", self.quiet_leaves),
            ("a damaged post found", self.quiet_shown[0]),
            ("a damaged edited post found", self.quiet_shown[1]),
            ("the settings prepared alone", self.quiet_outdated),
        ]
    }
}

struct History {
    peers: Vec<Peer>,
    dir: std::path::PathBuf,
    early: bool,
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
    credit: credit::Ledger,
    restored: restore::Restored,
    retired: Vec<wire::Process>,
    after: Vec<quiet::Change>,
    quiet: quiet::Ledger,
    tight: Option<limits::Tight>,
    limits: Option<limits::Plan>,
}

impl History {
    async fn open(dir: &std::path::Path, seed: u8, now: i64) -> Peer {
        let path = dir.join(format!("{seed}.sqlite"));
        let mut core = CoreConfig::persistent(path, features::ops());
        // The chats here never reach the real limit.
        if seed == 2 {
            core.unread_limit = 3;
        }
        Peer::open(seed, core, now).await
    }
    async fn new(dir: &std::path::Path, clocks: [i64; 2], early: bool) -> Self {
        let head = Head::new().with(3, Missing);
        let mut peers = vec![
            Self::open(dir, 1, clocks[0]).await,
            Self::open(dir, 2, clocks[1]).await,
        ];
        let mut originals = BTreeMap::new();
        for peer in &mut peers {
            peer.initialize(&head, &mut originals).await;
        }
        Self {
            peers,
            dir: dir.to_owned(),
            early,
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
            credit: Default::default(),
            restored: Default::default(),
            retired: Vec::new(),
            after: Vec::new(),
            quiet: Default::default(),
            tight: None,
            limits: None,
        }
    }

    async fn add_peer(&mut self, i: usize, now: i64) {
        assert_eq!(self.peers.len(), 2);
        self.update(i, self.head.next().with(3, Approved(1, 1)))
            .await;
        let mut peer = Self::open(&self.dir, 3, now).await;
        peer.initialize(&self.head, &mut self.originals).await;
        self.peers.push(peer);
        if self.connected.is_some() {
            self.secondary = Some(self.connect_edge(2, false).await);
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
        self.head = head;
        self.peers[i]
            .node
            .apply_roster(self.head.signed())
            .await
            .unwrap();
        self.peers[i].see_head(&self.head);
        if let Some(primary) = &self.connected {
            for j in 1..self.peers.len() {
                let cut = if j == 1 {
                    primary
                } else {
                    self.secondary.as_ref().unwrap()
                };
                let version = self.head.version;
                let (hub, leaf) = (&self.peers[0], &self.peers[j]);
                tokio::select! {
                    _ = cut.cancelled() => panic!("lost Link to {} during roster {version}",leaf.seed),
                    _ = async { tokio::join!(hub.agreed(id(leaf.seed), version), leaf.agreed(id(1),version)); } => {}
                }
            }
            for p in &mut self.peers {
                p.see_head(&self.head)
            }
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
        let seed = self.peers[leaf].seed;
        self.features.ways.get_mut().linked.insert(seed);
        let (a, b) = (&self.peers[0], &self.peers[leaf]);
        let (from, to, traffic) = if leaf == 1 {
            (a, b, &self.traffic)
        } else {
            (b, a, &self.secondary_traffic)
        };
        assert_eq!(a.handle(id(b.seed)), None);
        assert_eq!(b.handle(id(a.seed)), None);
        let release = CancellationToken::new();
        if self.early && !self.hold {
            release.cancel();
        }
        let cut = from
            .route
            .connect(&from.node, &to.node, traffic.clone(), release.clone());
        let version = head.version;
        tokio::select! {
            _=cut.cancelled()=>assert!(interrupting,"Link lost during Hello"),
            _=async { tokio::join!(a.agreed(id(b.seed),version),b.agreed(id(a.seed),version)); }=>{}
        }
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
        // Even an early cut is on a Records frame, after head agreement.
        for i in [0, leaf] {
            self.peers[i].see_head(&head);
        }
        if !release.is_cancelled() {
            tokio::select! {
                _ = cut.cancelled() => assert!(interrupting, "Link lost before the streams"),
                () = self.peers[0].know_wants(&self.peers[leaf]) => {}
            }
        }
        self.pass(release);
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
        p.node.shutdown().await.unwrap();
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
        if updated {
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
        let p = &self.peers[i];
        if let Some(fault) = fault {
            let path = p.core.path.as_deref().unwrap();
            assert_eq!(apply_disk_corruption(path, fault).unwrap(), 1);
        }
        if let (Some(path), Some(asked)) =
            (p.core.path.as_deref(), self.features.files.get_mut(&p.seed))
        {
            let lost = asked.lose(path);
            self.features.seen.lost_files += usize::from(lost);
            if lost {
                self.restored.lost_files(p.seed);
            }
        }
        let mut reopened = Peer::open_as(p.seed, p.core.clone(), p.now, p.limits, p.fault).await;
        let rows = reopened.node.file_table().unwrap();
        self.features.seen.wanted_at_start +=
            usize::from(rows.iter().any(|r| r.bytes == lalia_core::Bytes::Wanted));
        reopened.model = p.model.clone();
        reopened.rights_changes = p.rights_changes;
        reopened.clocks = p.clocks.clone();
        let previous = std::mem::replace(&mut self.peers[i], reopened);
        self.retired.push(previous.wiring);
        assert_eq!(self.peers[i].handle(self.peers[i].remote()), None);
    }

    async fn confirm(&mut self, i: usize, r: Room, d: u8) -> Confirmation {
        let p = &self.peers[i];
        let mut view = self.view(p, r, i64::MAX);
        let expected = view.confirmation(r, d);
        let result = p.node.confirm_reader(r.a(), id(d)).await.unwrap();
        if result != expected {
            assert_eq!(expected, Confirmation::Saved);
            assert_eq!(result, Confirmation::AlreadyReached);
            view = self.view(p, r, i64::MAX);
            assert_eq!(view.confirmation(r, d), result);
        }
        share::evidence(&view, r, "confirm");
        if result == Confirmation::Saved {
            let p = &mut self.peers[i];
            p.model.apply(&Click(r, d), None, &[], p.now);
            assert!(p.model.clicks.contains(&(r, d)));
        }
        result
    }

    async fn post(&mut self, i: usize, r: Room, totals: &mut Totals) {
        // There are only settings here. The device must first know them all.
        while r == Personal && !self.features.ready(&self.peers[i], r.a()) {
            assert!(self.step(i).await);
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
        let event = chosen.then(|| self.next_event());
        assert!(self.send(i, r, event, Ask::Any, totals).await.is_some());
    }

    async fn post_text(&mut self, i: usize, r: Room, text: String, totals: &mut Totals) {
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
        totals: &mut Totals,
    ) -> Option<(EntryHash, features::Written, Key)> {
        self.check_acks();
        let p = &self.peers[i];
        let n = &p.node;
        let a = r.a();
        let d = id(p.seed);
        assert!(p.model.writes(r, p.seed));
        let (before, _, _) = n.inclusion_page(a, 0, 1).unwrap();
        let readers = self.push_readers(i, r);
        let rooms = SHARED.map(Room::a);
        let name = p.message(event.unwrap_or_else(|| self.next_event()));
        let made = event.is_none();
        let write = self.features.write(p, a, &rooms, name, ask, made);
        let written = write.await?;
        let event = written.fact.id.1.event_id;
        // Bind only random values: the first key id and signed bytes. Predict
        // all identities, wrap destinations, reuse and visible rows separately.
        let mut outbound = p
            .model
            .keys
            .iter()
            .filter_map(|(&(a, k), &out)| (a == r && out).then_some(k));
        let existing = outbound.next();
        assert!(outbound.next().is_none());
        let (_, _, rows) = n.inclusion_page(a, before, 1000).unwrap();
        let (key, mut expected) = if let Some(k) = existing {
            (k, BTreeSet::new())
        } else {
            let epoch = self
                .keys
                .keys()
                .filter(|&&(a, k)| a == r && k.0 == p.seed)
                .count();
            totals.rotations += usize::from(epoch != 0);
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
                    assert_eq!(
                        saved.hour.unwrap().value(),
                        written.stamp.div_euclid(3_600_000)
                    );
                    if let Some(push) = self.before_ack(i, r, hash, &saved, &readers) {
                        self.credit.pushes.insert((i, r), push);
                    }
                    entries.push(hash);
                }
                kind => panic!("unexpected command output {kind:?}"),
            }
            assert_eq!(saved.received_ms, p.now);
            let mut original = share::Original::local(r, hash, p, &saved, key);
            original.stamp = Some(written.stamp);
            assert!(self.originals.insert((r, hash), original).is_none());
        }
        assert!(expected.is_empty());
        let [hash] = entries[..] else {
            panic!("expected one entry: {entries:?}")
        };
        // What is sent again takes the place that its name already has.
        let post = (r, d, event);
        if let std::collections::btree_map::Entry::Vacant(place) = self.posts.entry(post) {
            place.insert((written.clone(), key));
            self.order.push(post);
        }
        totals.posts += 1;
        totals.apart += usize::from(self.connected.is_none());
        if existing.is_none() {
            assert!(self.peers[i].model.keys.insert((r, key), true).is_none());
        }
        Some((hash, written, key))
    }

    async fn interrupt(
        &mut self,
        i: usize,
        r: Room,
        position: usize,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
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
            for j in 0..self.peers.len() {
                while self.step(j).await {}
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
            .arm(link::Target::Post(event), position);
        // The cut waits for this event.
        let sent = self.send(i, r, Some(event), Ask::Any, totals).await;
        assert!(sent.is_some());
        let pending = (!push).then(|| self.before_prefix(i, r, event));
        let prefix = self.receive_prefix(i, r, position).await;
        let hash = prefix.hash;
        assert_eq!(prefix.push, push);
        totals.later_cuts += usize::from(prefix.later);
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
            totals.push_cuts += 1;
        } else {
            totals.walk_cuts += 1;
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
                _ => None,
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
        assert!(
            jobs.iter().any(|j| {
                let pos = &j.position;
                (pos.kind, pos.audience, pos.signer) == (kind, Some(r.a()), Some(d))
                    && pos.cursor.as_slice() < hash.as_bytes().as_slice()
            }),
            "no {kind:?} ahead: peer={} room={r:?} sender={d:?} key={key:?} hash={hash:?} jobs={jobs:?}",
            p.seed
        );
    }

    fn check(&self, settled: bool) {
        self.check_ways();
        for p in &self.peers {
            let n = &p.node;
            assert_eq!(n.now_ms(), p.now);
            for other in &self.peers {
                if other.seed == p.seed {
                    continue;
                }
                let linked = match (p.seed, other.seed) {
                    (1, 2) | (2, 1) => self.connected.is_some(),
                    (1, 3) | (3, 1) => self.secondary.is_some(),
                    _ => false,
                };
                assert_eq!(p.handle(id(other.seed)).is_some(), linked);
                let trust = n.trust().unwrap();
                for r in ROOMS {
                    let expected = edges::scope(&p.model, r, [p.seed, other.seed]);
                    assert_eq!(trust.session(id(other.seed), r.a()), expected, "{r:?}");
                }
            }
            assert!(n.stalled_work().is_empty());
            let trust = n.trust().unwrap();
            assert_eq!(trust.roster().version(), p.model.head.version);
            assert_eq!(trust.roster().body_hash(), p.model.hash);
            for r in ROOMS {
                for d in DEVICES {
                    let rights = trust.rights(id(d), r.a());
                    assert_eq!(
                        (rights.reads, rights.writes),
                        (p.model.reads(r, d), p.model.writes(r, d))
                    );
                }
            }
            let snap = n.observe_snapshot().unwrap();
            let book = snap.key_book().unwrap();
            let keys = self.installed(&book);
            assert_eq!(keys, p.model.keys);
            // The first private chat writes both sets. A helper hub's
            // history begins without one.
            assert!(
                self.helper()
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
                    assert!(keys.contains_key(&(r, k)));
                }
            }
            let path = p.core.path.as_deref().unwrap();
            let unsent =
                lalia_test_fixtures::unconfirmed(path, ROOMS.map(Room::a), id(p.seed)).unwrap();
            for (r, (saved, unconfirmed)) in ROOMS.into_iter().zip(unsent) {
                let a = r.a();
                if !p.keeps(r) {
                    // The settings of another person never arrive here.
                    assert_eq!(n.readers(a).unwrap(), p.model.readers(r));
                    assert!(n.inclusion_page(a, 0, 1).unwrap().2.is_empty());
                    continue;
                }
                if r.dm() {
                    let known = p.model.established(r).then(|| r.body());
                    assert_eq!(trust.body(a), known.as_ref());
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
                            accepted.contains(&(d, e)),
                            "peer {} misses {r:?} {d:?} {e:?} settled={settled}",
                            p.seed
                        );
                    }
                }
                assert!(!blind || accepted.is_empty());
                let (high, ready, rows) = n.inclusion_page(a, 0, 1000).unwrap();
                self.check_inclusion(p, r, high, ready, rows.len(), &accepted);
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
                    assert!(p.clocks.contains(&saved.received_ms));
                    if saved.kind == Kind::Entry {
                        assert!(expected.contains(&(row.signer, saved.event.unwrap())));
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
                        if settled && !blind {
                            assert_eq!(saved.status, Status::Admitted);
                        }
                        if saved.status == Status::Admitted {
                            admitted.push((row.signer, saved.event.unwrap()));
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
            self.features.check(p, Personal.a(), settled_rooms);
            if settled {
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
    fn complete(&self, p: &Peer) -> bool {
        let n = &p.node;
        assert!(n.stalled_work().is_empty());
        let trust = n.trust().unwrap();
        let current = self
            .peers
            .iter()
            .filter(|other| (p.seed == 1) != (other.seed == 1))
            .all(|other| {
                ROOMS.into_iter().all(|r| {
                    let shared = p.model.reads(r, p.seed) && p.model.reads(r, other.seed);
                    let scope = if shared {
                        SyncScope::Full
                    } else {
                        SyncScope::None
                    };
                    assert_eq!(trust.session(id(other.seed), r.a()), scope);
                    !shared || p.settled(other, r.a())
                })
            });
        // A Share job may have signed a wrap after the last post was
        // admitted. A Full push can still have that original in flight.
        if !current
            || self
                .originals
                .keys()
                .filter(|(r, _)| p.model.reads(*r, p.seed))
                .any(|&(r, hash)| n.record(r.a(), hash).unwrap().is_none())
        {
            return false;
        }
        let snap = n.observe_snapshot().unwrap();
        p.rooms().into_iter().all(|r| {
            self.confirmed(p, r)
                && self.expected(r).len() == snap.accepted_ids(r.a(), 1000).unwrap().len()
        })
    }
    async fn drain(&mut self, first: usize) {
        assert!(self.connected.is_some());
        assert_eq!(self.secondary.is_some(), self.peers.len() == 3);
        let mut progress = Moves::new(self.peers.iter().map(|p| &p.node));
        loop {
            progress.seen();
            let mut advanced = false;
            for i in [first, 1 - first, 2].into_iter().take(self.peers.len()) {
                advanced |= self.step(i).await;
            }
            if advanced {
                continue;
            }
            if self.peers.iter().all(|p| self.complete(p)) {
                let clean = self
                    .peers
                    .iter()
                    .all(|p| p.node.live_streams().values().all(|&(_, dirty)| !dirty));
                if clean && !progress.moved() {
                    break;
                }
                progress.changed().await;
                continue;
            }
            self.check(false);
            for i in 0..self.peers.len() {
                for r in ROOMS {
                    self.check_transfer(i, r);
                }
            }
            progress.changed().await;
        }
        self.check(true);
    }
    fn count_deliveries(&self, totals: &mut Totals) {
        for p in &self.peers {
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
                // A relisting is a fresh local inclusion. Count the first
                // committed transmission exactly once, from its saved origin.
                let origin = if let Some(old) = self.removed.get(&(p.seed, r, hash)) {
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
                let secondary = p.seed == 3 || origin.peer == id(3);
                let leaf = if secondary { 3 } else { 2 };
                assert_eq!(origin.peer, id(if p.seed == 1 { leaf } else { 1 }));
                let traffic = if secondary {
                    &self.secondary_traffic
                } else {
                    &self.traffic
                };
                let returned = own || (p.seed == 1 && lost);
                totals.relayed += usize::from(origin.peer != record.signer && !returned);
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
                    totals.push += 1;
                } else {
                    totals.walk += 1;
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
        totals: &mut Totals,
    ) {
        let start = totals.clone();
        let mut resumed = None;
        let mut repair_cut = None;
        let mut awaiting = None;
        self.check(false);
        let mut schedule = Schedule {
            changes,
            first,
            step: 0,
        };
        for (index, &change) in changes.iter().enumerate() {
            schedule.step = index;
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
                    totals.jumps += 1;
                }
                Change::AddPeer(i, now) => {
                    self.add_peer(i, now).await;
                    totals.rosters += 1;
                    totals.newcomers += 1;
                }
                Change::Private(i, r) => {
                    self.post(i, r, totals).await;
                    totals.private += 1;
                }
                Change::Roster(i, d) => {
                    self.roster(i, d).await;
                    totals.rosters += 1;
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
                    totals.rosters += 1;
                }
                Change::DamageWrap(i, r) => {
                    let witness = resumed.take().unwrap();
                    assert_eq!((self.peers[i].seed, r), (witness.local, witness.room));
                    repair_cut = Some(self.damage_wrap(i, witness, t).await);
                    totals.restarts += 1;
                    totals.damaged_wraps += 1;
                }
                Change::RepairWrap(i, r) => {
                    self.repair_wrap(i, r, repair_cut.take().unwrap()).await;
                    totals.repaired_wraps += 1;
                }
                Change::Confirm(i, r, d) => {
                    let result = self.confirm(i, r, d).await;
                    totals.confirmations += usize::from(result == Confirmation::Saved);
                }
                Change::Interrupt(i, r, bytes) => {
                    self.interrupt(i, r, bytes, first, t, totals).await
                }
                Change::Link if self.connected.is_some() => self.disconnect(t).await,
                Change::Link => {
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
                    totals.restarts += 1;
                    totals.linked_restarts += usize::from(self.connected.is_some());
                    self.restart(i, t).await;
                    if let Some(cut) = repair_cut {
                        self.check_mark(i, cut);
                    }
                }
                Change::Work(i) => {
                    self.step(i).await;
                }
                Change::Drain if self.connected.is_some() => self.drain(first).await,
                Change::Credit(act) => self.act(act, first, t, totals).await,
                Change::Only(leaf) => self.meet_only(leaf, t).await,
                Change::File(i, pick) => self.click_file(i, pick).await,
                Change::TakeFiles(i, j) => self.take_files(i, j).await,
                Change::FileFault(i, notes, pick) => self.fail_file(i, notes, pick).await,
                Change::LoseFiles(i) => self.lose_files(i),
                Change::UnreadFile(i) => self.unread_file(i),
                Change::FileLimit(i, small) => self.limit_files(i, small).await,
                Change::FreeRoom(i, little) => self.free_room(i, little),
                Change::Later(pick) => self.later(pick, totals).await,
                Change::Tie(tie) => self.tie(tie, first, t, totals).await,
                Change::Overtake(plan) => self.overtake(plan, first, t, totals).await,
                Change::Restore(step) => self.restore(step, t, totals).await,
                Change::Drain => {
                    for j in 0..self.peers.len() {
                        while self.step(j).await {}
                    }
                }
            }
            self.check_acks();
            self.check(false);
            self.check_order();
        }
        schedule.step = changes.len();
        if self.connected.is_none() {
            self.connect().await;
        }
        self.drain(first).await;
        if self.restored.any() {
            // Only a second contact confirms what the first one returned.
            self.disconnect(t).await;
            self.connect().await;
            self.drain(first).await;
            self.replay(totals).await;
        }
        if let Some(i) = self.features.update() {
            self.learn(i, first, t, totals).await;
        }
        for p in &self.peers {
            p.node.barrier().await.unwrap();
        }
        self.rebuild(first).await;
        self.settle_files().await;
        self.check(true);
        self.check_order();
        self.read_all(first, totals).await;
        self.count_deliveries(totals);
        for p in &self.peers {
            self.features.count(p, self.posts.values().map(|(w, _)| w));
        }
        self.account(totals, start);
        wire::check(self, t);
        eprintln!("peer-shared {}", self.shared);
        let head = self.head.signed();
        self.features.older(&self.dir, &self.peers[0], head).await;
        if let Some(plan) = self.limits.take() {
            limits::run(self, &plan, t, totals).await;
        }
        let after = std::mem::take(&mut self.after);
        quiet::run(self, &after, first, t, totals).await;
        self.credit.emit(t);
        self.restored.emit(t);
        for (i, p) in self.peers.iter().enumerate() {
            totals.rights[i] += p.rights_changes;
        }
        live::run(self, plan, first, &mut totals.live).await;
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
    // One history in four gets a helper as its hub. The others keep
    // the number of histories with a reading hub near one hundred.
    type Own = (Totals, features::Seen, BTreeSet<evidence::Observation>);
    let run = |tc: hegel::TestCase, t: &mut Trace, (totals, seen, rows): &mut Own| {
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
        if tc.draw(gs::booleans()) {
            // Never disturb the optional two-writer split. The newcomer
            // can read history written before its device was listed.
            let at = tc.draw(
                gs::integers::<usize>()
                    .min_value(1)
                    .max_value(changes.len()),
            );
            let tail = changes.split_off(at);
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
        files::draw(&mut changes, from, devices, &tc);
        clock::draw(&mut changes, &tc);
        let limits = limits::draw(clock(), &tc);
        let peers = if third || limits.is_some() { 3 } else { 2 };
        let after = quiet::draw(peers, &tc);
        let plan = live::draw(&tc);
        eprintln!("peer-schedule first={first} clocks={clocks:?} early={early} {changes:?}");
        eprintln!("peer-live {plan:?}");
        let dir = tempfile::tempdir().unwrap();
        if let Some(steps) = helped {
            let clocks = [clocks[0], clocks[1], clock()];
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
            seen.add(&kit.seen);
            return;
        }
        worker::run(async {
            let mut history = History::new(dir.path(), clocks, early).await;
            history.after = after;
            history.limits = limits;
            history.features.draw(&tc);
            if let Some(i) = history.features.outdate(&mut history.peers) {
                history.restart(i, t).await;
            }
            history.run(&changes, &plan, first, t, totals).await;
            seen.add(&history.features.seen);
        });
        rows.extend(t.rows());
    };
    let (mut seen, mut unseen) = (
        features::Seen::default(),
        BTreeSet::from_iter(
            restore::OWNED
                .into_iter()
                .chain(overtake::OWNED)
                .chain(quiet::OWNED)
                .chain(limits::OWNED),
        ),
    );
    let (mut ran, mut heard) = (0, 0);
    let mut required = BTreeMap::new();
    let mut faults = features::faulty::Reached::new();
    let mut live: BTreeMap<_, _> = live::KINDS.map(|kind| (kind, [0, 0])).into();
    // A rare cell can be missing by chance. Then a few more batches run.
    for batches in [0..7, 7..10, 10..13] {
        for (totals, own, rows) in evidence::side_by_side("peer-history", batches, 20, run) {
            eprintln!("peer-totals {totals:?}");
            seen.add(&own);
            unseen.retain(|row| !rows.contains(row));
            ran += 1;
            for (what, n) in totals.required() {
                *required.entry(what).or_insert(0) += n;
            }
            for (cell, n) in totals.quiet_faults {
                *faults.entry(cell).or_default() += n;
            }
            for (kind, own) in live::KINDS.iter().zip(totals.live) {
                let sum = live.get_mut(kind).unwrap();
                *sum = [sum[0] + own[0], sum[1] + own[1]];
            }
            heard += totals.rejected[0];
        }
        let missed = live.values().any(|&[_, whole]| whole == 0)
            || required.values().any(|&count| count == 0);
        let failed = quiet::faults_missing(&faults);
        if seen.missing().is_empty() && unseen.is_empty() && failed.is_empty() && !missed {
            break;
        }
        eprintln!(
            "peer-history: not yet reached {:?} {unseen:?} {live:?} {required:?} {failed:?}",
            seen.missing()
        );
    }
    eprintln!("peer-live-counts [drawn, whole] {live:?}");
    // One batch repeated alone cannot reach every command.
    if ran > 1 {
        seen.check();
        assert!(unseen.is_empty(), "the histories never reached {unseen:?}");
        for (what, count) in required {
            assert!(count > 0, "never happened: {what}");
        }
        eprintln!("peer-faults {faults:?}");
        let failed = quiet::faults_missing(&faults);
        assert!(failed.is_empty(), "no faulty version met {failed:?}");
        for (kind, [_, whole]) in live {
            assert!(whole > 0, "no live step did this: {kind}");
        }
        assert!(heard > 0, "no removed device was heard out");
    }
}
