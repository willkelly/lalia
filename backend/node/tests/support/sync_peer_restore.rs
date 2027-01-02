//! Put an older copy of a device's closed store back, as after a disk failure
//! or a copied profile. The device forgets what it did since then and can use
//! the same sequence numbers again. Everything another device has must return
//! to it. What no other device has is gone with the replaced file.
use super::*;
use broken::Damage;
use features::Ask;
use lalia_core::CoreStore;
use lalia_core::sync::Record;
use lalia_node::FeatureDef;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    /// Close the store, copy it and open it again.
    Copy(usize),
    /// Close the store, replace it by the copy and open that.
    PutBack(usize),
    /// The closed store is damaged. The person keeps it locked once, and then
    /// goes on without it: nothing is left but the identity.
    Lose(usize, Damage),
    /// Cut the Links, if they are up.
    Apart,
    /// Only this leaf meets the hub, until both have the same.
    Meet(usize),
    Post(usize, Room),
    /// Several posts in one signed record. The number says how many, and which
    /// of them count.
    Page(usize, Room, usize),
    /// Write by a feature whose commands name the version that they saw.
    Naming(usize, Room),
    /// Change an own post. Without one, post.
    Edit(usize, Room),
    /// Change the newest own message that came in a page, or delete it.
    InPage(usize, Room, bool),
    /// Repeat the command of a forgotten entry. Its action id is in the copy.
    /// The flag asks for another text. The number picks an entry.
    Resend(usize, bool, usize),
    /// The same over a new Link, which lets no record pass until the device
    /// has saved the new version. Then the first one comes back at once.
    Late(usize, bool, usize),
    /// Repeat a command that the device still knows, the nth last one.
    Repeat(usize, usize),
}

impl Step {
    pub(super) fn actor(self) -> Option<usize> {
        match self {
            Self::Apart => None,
            Self::Copy(i)
            | Self::PutBack(i)
            | Self::Lose(i, ..)
            | Self::Meet(i)
            | Self::Post(i, ..)
            | Self::Page(i, ..)
            | Self::Naming(i, ..)
            | Self::Edit(i, ..)
            | Self::InPage(i, ..)
            | Self::Resend(i, ..)
            | Self::Late(i, ..)
            | Self::Repeat(i, ..) => Some(i),
        }
    }
}

/// Copy a store and put it back later, up to twice. The steps of one round
/// often follow each other at once, and otherwise fall anywhere into the
/// schedule that was already there, from `from` on. `wrap` makes the steps.
/// Only `writers` have entries of their own.
pub(super) fn draw<T>(
    steps: &mut Vec<T>,
    from: usize,
    devices: usize,
    writers: std::ops::RangeInclusive<usize>,
    wrap: impl Fn(Step) -> T,
    tc: &hegel::TestCase,
) {
    let up_to = |max| tc.draw(gs::integers::<usize>().max_value(max));
    let coin = || tc.draw(gs::booleans());
    for _ in 0..up_to(2) {
        let i = up_to(devices - 1);
        let mut round = Vec::new();
        if coin() {
            // Then only the devices that meet here learn anything.
            round.push(Step::Apart);
        }
        round.push(Step::Copy(i));
        let first = 1 + up_to(1);
        if writers.contains(&i) {
            let room = SHARED[up_to(3)];
            for _ in 0..1 + up_to(3) {
                let r = if coin() { room } else { SHARED[up_to(3)] };
                round.push(match up_to(3) {
                    0 => Step::Page(i, r, up_to(63)),
                    1 => Step::Post(i, r),
                    _ => Step::Edit(i, r),
                });
            }
            round.extend(coin().then_some(Step::Meet(first)));
        }
        round.push(if i < 2 && coin() {
            Step::Lose(i, Damage::ALL[up_to(Damage::ALL.len() - 1)])
        } else {
            Step::PutBack(i)
        });
        if writers.contains(&i) {
            for _ in 0..1 + up_to(2) {
                let late = up_to(2) == 2;
                let (changed, pick) = (coin(), up_to(9));
                round.push(if late {
                    Step::Late(i, changed, pick)
                } else {
                    Step::Resend(i, changed, pick)
                });
                round.extend(coin().then(|| Step::Repeat(i, up_to(3))));
            }
            // The new version is often confirmed before the old one returns.
            round.extend(
                [3 - first, first]
                    .into_iter()
                    .filter(|_| coin())
                    .map(Step::Meet),
            );
        }
        let near = coin();
        let mut at = from + up_to(steps.len() - from);
        for step in round {
            steps.insert(at, wrap(step));
            at += 1;
            if !near && coin() {
                at += up_to(steps.len() - at);
            }
        }
    }
    for _ in 0..up_to(2) {
        let i = writers.start() + up_to((devices - 1).min(*writers.end()) - writers.start());
        let (at, r) = (from + up_to(steps.len() - from), SHARED[up_to(3)]);
        steps.insert(at, wrap(Step::Page(i, r, up_to(63))));
        if coin() {
            let at = at + 1 + up_to(steps.len() - at - 1);
            steps.insert(at, wrap(Step::InPage(i, r, coin())));
        }
    }
    // In the rounds above, a first version seldom comes back and wins while
    // its command is saved again. Here nothing can come between: the others
    // get both posts, and the second one has a higher number than its new
    // version.
    if up_to(2) == 0 {
        let last = (devices - 1).min(*writers.end());
        let i = writers.start() + up_to(last - writers.start());
        let room = SHARED[up_to(3)];
        // Half of the time these are all by a feature whose commands name a
        // version. The copy then has a beginning to write to.
        let naming = coin();
        let write = if naming { Step::Naming } else { Step::Post };
        let mut round = vec![Step::Apart];
        round.extend(naming.then(|| write(i, room)));
        round.push(Step::Copy(i));
        round.extend([write(i, room), write(i, room)]);
        // The hub does not know here which leaf it will meet.
        let leaves = if i == 0 { 1..=2 } else { i..=i };
        round.extend(leaves.map(Step::Meet));
        round.extend([Step::PutBack(i), Step::Late(i, coin(), up_to(4))]);
        // The device has seen both versions now, and writes next to them.
        round.extend([write(i, room), write(i, room)]);
        let at = from + up_to(steps.len() - from);
        steps.splice(at..at, round.into_iter().map(wrap));
    }
}

/// Another version is confirmed, but not the one that stands for the event.
/// Or a higher version is here and still waits for its key.
pub(super) const OWNED: [[&str; 5]; 3] = [
    ["N", "window", "pending", "nonwinner", "pending"],
    ["N", "window", "tick", "replaceWithUnconfirmed", "pending"],
    ["N", "window", "shown", "higherWaitsForKey", "shown"],
];

/// Far above every number that a history reaches by counting.
const SERVICE_TIME: u64 = 1_798_070_400_000;
/// The service says whole seconds, and every loss needs a new sign-in. Nothing
/// enforces that a device writes fewer entries in between than this has
/// milliseconds. The histories are short enough (the limit: `sync-3h.md`).
const SIGN_IN_AGAIN: u64 = 1_000;

pub(super) const LOST: &str = "store given up";

struct Saved {
    model: Model,
    files: Files,
    credit: credit::Saved,
    features: features::Copied,
    holes: BTreeMap<(u8, Room), usize>,
}

/// One of several signed originals of the same event.
pub(super) struct Version {
    post: Event,
    sequence: u64,
    key: Key,
}

#[derive(Clone, PartialEq)]
struct Sample {
    winner: EntryHash,
    tick: Option<bool>,
    delivered: BTreeMap<EntryHash, bool>,
    /// A higher version is here without its key.
    waits: bool,
}

type Event = (Room, DeviceId, EventId);

fn named((r, device, event_id): Event) -> (AudienceId, MessageRef) {
    (r.a(), MessageRef { device, event_id })
}

#[derive(Default)]
pub(super) struct Restored {
    // The last copy of each device.
    copies: BTreeMap<u8, Saved>,
    /// What others still had when a device forgot it. The device can miss it
    /// until it holds the record again.
    lost: BTreeMap<(u8, Room, EntryHash), Vec<Event>>,
    lost_keys: BTreeSet<(Room, Key)>,
    /// Nobody has these any more.
    gone: BTreeMap<(Room, EntryHash), share::Original>,
    gone_posts: BTreeSet<Event>,
    pub(super) dropped: usize,
    pub(super) resent: usize,
    /// How often each device gave its store up.
    losses: BTreeMap<u8, u64>,
    /// An unsent entry and a damaged Wrap that were noted about such a store.
    /// Both were over by then.
    pub(super) unsent: usize,
    pub(super) damaged: usize,
    /// The own numbers in all stores. Only an older copy may use one again.
    numbers: BTreeSet<(DeviceId, Room, u64)>,
    copied: BTreeSet<DeviceId>,
    versions: BTreeMap<(Room, EntryHash), Version>,
    samples: BTreeMap<Event, Sample>,
    events: Vec<[&'static str; 4]>,
}

/// Of two entries with one event, the higher sequence wins, then the lower id.
fn rank(sequence: u64, hash: EntryHash) -> (u64, std::cmp::Reverse<EntryHash>) {
    (sequence, std::cmp::Reverse(hash))
}

impl Restored {
    /// The older store of this device names files that are gone by now.
    pub(super) fn lost_files(&mut self, seed: u8) {
        if let Some(copy) = self.copies.get_mut(&seed) {
            copy.features.lost_files();
        }
    }

    pub(super) fn any(&self) -> bool {
        !self.lost.is_empty() || !self.gone.is_empty()
    }
    pub(super) fn any_begun_again(&self) -> bool {
        !self.losses.is_empty()
    }
    /// Whether this device once went on with nothing but its identity.
    pub(super) fn begun_again(&self, seed: u8) -> bool {
        self.losses.contains_key(&seed)
    }
    pub(super) fn signed_again(&self, p: &Peer) -> impl Iterator<Item = Room> {
        self.gone.iter().filter_map(move |(&(r, hash), old)| {
            if old.env.domain != trust::DOMAIN_ATTESTATION || old.env.signer != id(p.seed) {
                return None;
            }
            let row = p.node.record(r.a(), hash).unwrap()?;
            assert_eq!(row.origin, None);
            assert_eq!(row.signer, old.env.signer);
            Some(r)
        })
    }
    pub(super) fn attested(&mut self, r: Room, hash: EntryHash) {
        self.gone.remove(&(r, hash));
    }
    /// No two records of a device have the same number in a chat, over all the
    /// stores that it had.
    pub(super) fn number(&mut self, d: DeviceId, r: Room, number: u64) {
        let new = self.numbers.insert((d, r, number));
        assert!(new || self.copied.contains(&d), "an own number came twice");
    }
    pub(super) fn lost(&self, seed: u8, r: Room, hash: EntryHash) -> bool {
        self.lost.contains_key(&(seed, r, hash))
    }
    pub(super) fn lost_key(&self, r: Room, k: Key) -> bool {
        self.lost_keys.contains(&(r, k))
    }
    /// The entries that this device lost and that can come back.
    fn forgotten(&self, seed: u8) -> impl Iterator<Item = Event> {
        let lost = self.lost.iter();
        lost.filter(move |&(&(d, ..), _)| d == seed)
            .flat_map(|(_, events)| events.iter().copied())
    }
    pub(super) fn lost_post(&self, seed: u8, r: Room, e: EventId) -> bool {
        let own = (r, id(seed), e);
        self.lost
            .iter()
            .any(|(k, events)| k.0 == seed && events.contains(&own))
    }
    /// It can lose its place to another entry with the same event.
    pub(super) fn contested(&self, r: Room, hash: EntryHash) -> bool {
        self.versions.contains_key(&(r, hash))
    }
    pub(super) fn emit(&self, t: &mut Trace) {
        for &[axis, before, event, after] in &self.events {
            t.observed("N", axis, before, event, after);
        }
    }
}

/// A closed store with its side files, and the places of its member lists.
pub(super) struct Files(Vec<(PathBuf, Option<Vec<u8>>)>, wire::Places);

impl Files {
    pub(super) fn read(path: &Path, places: &wire::Places) -> Self {
        let files = ["", "-wal", "-shm"].map(|end| {
            let file = PathBuf::from(format!("{}{end}", path.display()));
            let bytes = file.exists().then(|| std::fs::read(&file).unwrap());
            (file, bytes)
        });
        Self(files.into(), places.clone())
    }

    pub(super) fn put_back(self, places: &mut wire::Places) {
        *places = self.1;
        for (file, bytes) in self.0 {
            match bytes {
                Some(bytes) => std::fs::write(file, bytes).unwrap(),
                None if file.exists() => std::fs::remove_file(file).unwrap(),
                None => {}
            }
        }
    }
}

/// Nothing may hold the file open while it is copied or replaced.
pub(super) async fn reopen(
    p: Peer,
    auto: bool,
    disk: impl FnOnce(&Path, &mut wire::Places),
) -> (Peer, wire::Process) {
    p.node.shutdown().await.unwrap();
    let (seed, now, limits, rights_changes) = (p.seed, p.now, p.limits, p.rights_changes);
    let (model, earlier, core) = (p.model.clone(), p.earlier.clone(), p.core.clone());
    let (opened, mut places) = (p.opened, p.wiring.places());
    let chats_lost = p.chats_lost.clone();
    let wiring = p.let_go();
    disk(core.path.as_deref().unwrap(), &mut places);
    let mut reopened = Peer::open_with(seed, core, now, limits, auto).await;
    reopened.earlier = earlier;
    reopened.wiring.go_on(places);
    reopened.model = model;
    reopened.rights_changes = rights_changes;
    reopened.chats_lost = chats_lost;
    reopened.opened = opened + 1;
    (reopened, wiring)
}

impl History {
    pub(super) async fn restore(&mut self, step: Step, t: &mut Trace, totals: &mut Seen) {
        match step {
            Step::Copy(i) if i >= self.peers.len() => {}
            Step::Copy(i) => {
                let mut copy = None;
                let up = self.closed(i, t, |path, places| copy = Some(Files::read(path, places)));
                if up.await {
                    self.connect().await;
                }
                let p = &self.peers[i];
                let saved = Saved {
                    model: p.model.clone(),
                    files: copy.unwrap(),
                    credit: self.credit.saved(i),
                    features: self.features.copied(p.seed),
                    holes: self.quiet.holes.clone(),
                };
                self.restored.copies.insert(p.seed, saved);
            }
            Step::PutBack(i) => {
                let seed = self.peers.get(i).map(|p| p.seed);
                if let Some(copy) = seed.and_then(|d| self.restored.copies.remove(&d)) {
                    self.count_bridge(i, bridge::OLDER, totals);
                    self.restored.copied.insert(id(copy.model.local));
                    self.put_back(i, copy, t, totals).await;
                    self.confirm_again().await;
                }
            }
            Step::Lose(i, _) if i >= self.peers.len() => {}
            Step::Lose(i, damage) => self.lose(i, damage, t, totals).await,
            Step::Apart if self.connected.is_none() => {}
            Step::Apart => self.disconnect(t).await,
            Step::Meet(leaf) => self.meet_only(leaf, t).await,
            Step::Post(i, r)
            | Step::Page(i, r, _)
            | Step::Naming(i, r)
            | Step::Edit(i, r)
            | Step::InPage(i, r, _)
                if !self.may_write(i, r) => {}
            Step::Post(i, r) => self.post(i, r, totals).await,
            Step::Page(i, r, pick) => self.page(i, r, pick, totals).await,
            Step::Naming(i, r) => {
                let event = Some(self.next_event());
                assert!(self.send(i, r, event, Ask::Naming, totals).await.is_some());
            }
            Step::Edit(i, r) => self.edit(i, r, totals).await,
            Step::InPage(i, r, delete) => self.in_page(i, r, delete, totals).await,
            Step::Resend(i, ..) if i >= self.peers.len() => {}
            Step::Resend(i, changed, pick) => self.resend(i, None, changed, pick, totals).await,
            Step::Late(i, ..) if i >= self.peers.len() => {}
            Step::Late(i, changed, pick) => {
                let up = self.connected.is_some();
                if up {
                    self.disconnect(t).await;
                }
                let leaf = if i == 0 {
                    1 + pick % (self.peers.len() - 1)
                } else {
                    i
                };
                self.hold = true;
                self.only(leaf).await;
                self.late(i, leaf, changed, pick, totals).await;
                self.settle_edges(&[leaf], &[]).await;
                self.cut(leaf, t).await;
                if up {
                    self.connect().await;
                }
            }
            Step::Repeat(i, _) if i >= self.peers.len() => {}
            Step::Repeat(i, n) => self.repeat(i, n).await,
        }
    }

    async fn lose(&mut self, i: usize, damage: Damage, t: &mut Trace, totals: &mut Seen) {
        let up = self.connected.is_some();
        if up {
            self.disconnect(t).await;
        }
        let mut struck = false;
        let core = self.peers[i].core.clone();
        let device = id(self.peers[i].seed);
        self.closed(i, t, |path, places| {
            // A store that is still whole gets it, and is looked at below.
            let whole = Files::read(path, places);
            struck = damage.strike(path);
            if struck {
                let before = broken::bytes(path);
                for _ in 0..2 {
                    let config = lalia_core::sync::Config {
                        local: device,
                        network: network(),
                        service: seed_dev(SERVICE),
                        limits: Default::default(),
                    };
                    let error = CoreStore::open(core.clone(), config).err().unwrap();
                    let asks = lalia_core::Unreadable::is_in(&error);
                    assert!(asks, "{damage:?}: {error:#}");
                    assert_eq!(broken::bytes(path), before, "{damage:?} wrote something");
                }
            }
            whole.put_back(places);
        })
        .await;
        eprintln!("peer-lost seed={} {damage:?} {struck}", self.peers[i].seed);
        totals.many(LOST, usize::from(struck));
        if struck {
            totals.count(format!("{LOST}: {damage:?}"));
        }
        *self.restored.losses.entry(self.peers[i].seed).or_default() += 1;
        let newest = self.head.clone();
        let nothing = Saved {
            model: Model {
                local: self.peers[i].seed,
                ..Model::empty()
            },
            files: Files(
                ["", "-wal", "-shm"]
                    .map(|end| {
                        (
                            broken::beside(self.peers[i].core.path.as_deref().unwrap(), end),
                            None,
                        )
                    })
                    .into(),
                wire::Places::default(),
            ),
            credit: credit::Saved::default(),
            features: features::Copied::default(),
            holes: BTreeMap::new(),
        };
        self.restored.copies.remove(&self.peers[i].seed);
        // What was noted about rows of this one store ends with it.
        let seed = self.peers[i].seed;
        self.removed.retain(|(local, ..), _| *local != seed);
        self.before_relist.retain(|(local, _), _| *local != seed);
        let unsent = self.unsent.take_if(|(local, ..)| *local == seed);
        self.restored.unsent += usize::from(unsent.is_some());
        let damaged = self.damaged.take_if(|w| w.local == seed);
        self.restored.damaged += usize::from(damaged.is_some());
        self.put_back(i, nothing, t, totals).await;
        // The service has the newest head, and says what time it is.
        self.head = newest;
        let after = SERVICE_TIME + SIGN_IN_AGAIN * self.restored.losses.values().sum::<u64>();
        let p = &mut self.peers[i];
        p.node
            .apply_offer(self.head.signed(), Some(after))
            .await
            .unwrap();
        p.see_head(&self.head);
        // Sign-in must save the floor for own numbers before a confirmation
        // can bring this device a roster and make the offer redundant.
        self.confirm_again().await;
        if up {
            self.connect().await;
        }
    }

    /// Whether the Links were up. They are down now.
    async fn closed(
        &mut self,
        i: usize,
        t: &mut Trace,
        disk: impl FnOnce(&Path, &mut wire::Places),
    ) -> bool {
        let up = self.connected.is_some();
        if up {
            self.disconnect(t).await;
        }
        self.check_ways_with(BTreeSet::new());
        self.features.films.close(self.peers[i].seed).await;
        let auto = self.run.auto(i);
        let (reopened, wiring) = reopen(self.peers.remove(i), auto, disk).await;
        self.retired.push(wiring);
        let device = reopened.node.device_id();
        self.features.ways.get_mut().starts(device, false);
        self.peers.insert(i, reopened);
        up
    }

    pub(super) fn may_write(&self, i: usize, r: Room) -> bool {
        let p = self.peers.get(i);
        p.is_some_and(|p| p.model.writes(r, p.seed))
    }

    async fn put_back(&mut self, i: usize, copy: Saved, t: &mut Trace, totals: &Seen) {
        let seed = self.peers[i].seed;
        // The others learn nothing new after this point.
        let up = self.connected.is_some();
        if up {
            self.disconnect(t).await;
        }
        self.check_order();
        self.peers[i].wiring.introductions();
        // What the file held until now, with the event of each entry.
        let held: BTreeMap<_, _> = self
            .originals
            .keys()
            .filter_map(|&(r, hash)| {
                let row = self.peers[i].node.record(r.a(), hash).unwrap()?;
                let event = row.event.filter(|_| row.kind == Kind::Entry);
                let events = event.map(|e| self.features.messages(e)).unwrap_or_default();
                let events = events.into_iter().map(|e| (r, row.signer, e));
                Some(((r, hash), events.collect::<Vec<_>>()))
            })
            .collect();
        let pages = ROOMS.map(|r| {
            let node = &self.peers[i].node;
            (r.a(), node.inclusion_page(r.a(), 0, 1000).unwrap())
        });
        let pages = Arc::new(wire::Pages::from(pages));
        let held_files = self.held_files(i).await;
        let mut known = BTreeSet::new();
        self.closed(i, t, |db, places| {
            copy.files.put_back(places);
            places.restored();
            known = files::known(db, &held_files.stored);
        })
        .await;
        let old = self.retired.iter_mut().filter(|p| p.local == id(seed));
        old.for_each(|p| {
            p.replaced.get_or_insert_with(|| pages.clone());
        });
        // The gaps in its local sequence are those of the copy.
        self.quiet.holes.retain(|&(d, _), _| d != seed);
        let holes = copy.holes.into_iter().filter(|((d, _), _)| *d == seed);
        self.quiet.holes.extend(holes);
        let later = self.peers[i].turn(copy.model).keys;
        let row = |j: usize, r: Room, hash| self.peers[j].node.record(r.a(), hash).unwrap();
        // The copy itself can hold what had come back before it was made. What
        // was missing all the time still is.
        self.restored.lost.retain(|&(d, r, hash), _| {
            let back = |row: Record| row.damage.is_none() && row.origin.is_none();
            d != seed || !row(i, r, hash).is_some_and(back)
        });
        let forgotten: Vec<_> = held
            .keys()
            .copied()
            .filter(|&(r, hash)| row(i, r, hash).is_none())
            .collect();
        let (kept, gone): (Vec<_>, Vec<_>) = forgotten
            .into_iter()
            .partition(|&(r, hash)| (0..self.peers.len()).any(|j| self.held(j, r, hash)));
        eprintln!(
            "peer-restore seed={seed} head={}->{} returning={} gone={}",
            self.head.version,
            self.peers[i].model.head.version,
            kept.len(),
            gone.len()
        );
        let lost = (kept.iter().chain(&gone)).filter_map(|key| held[key].first());
        let pages = lost
            .filter(|post| self.features.in_page(message(post)))
            .count();
        totals.many(PAGE_OLDER, pages);
        for (r, hash) in kept {
            self.restored
                .lost
                .insert((seed, r, hash), held[&(r, hash)].clone());
        }
        // The copy has these with bad bytes. The good ones can come back, also
        // from somebody else.
        for &(r, hash) in held.keys() {
            let damaged = self.peers[i].node.record(r.a(), hash).unwrap();
            let damaged = damaged.is_some_and(|row| row.damage.is_some());
            if damaged && (0..self.peers.len()).any(|j| self.held(j, r, hash)) {
                self.restored.lost.entry((seed, r, hash)).or_default();
            }
        }
        for (r, hash) in gone {
            let original = self.originals.remove(&(r, hash)).unwrap();
            // It cannot come back to another device either.
            self.restored.lost.retain(|k, _| (k.1, k.2) != (r, hash));
            self.shared -= usize::from(original.shared);
            self.restored.gone.insert((r, hash), original);
            let events = &held[&(r, hash)];
            self.restored.dropped += usize::from(!events.is_empty());
            for &event in events {
                if !self.uncontest(event, hash) {
                    self.features.forget(named(event));
                    self.restored.gone_posts.insert(event);
                }
            }
        }
        let own = later.into_keys().filter(|(_, k)| k.0 == seed);
        let installed = &self.peers[i].model.keys;
        let forgotten = own.filter(|key| !installed.contains_key(key));
        self.restored.lost_keys.extend(forgotten);
        self.reconsider_versions();
        self.check_opened();
        self.features.put_back(&self.peers[i], copy.features);
        self.restored.samples.retain(|e, _| e.1 != id(seed));
        // A head that only this device had is gone too.
        let heads = self.peers.iter().map(|p| &p.model.head);
        self.head = heads.max_by_key(|h| h.version).unwrap().clone();
        self.credit.put_back(i, copy.credit);
        self.keep_files(i, &held_files, &known).await;
        if up {
            self.connect().await;
        }
    }

    // If only this device knew that the person confirmed the new one, they
    // have to say it again.
    async fn confirm_again(&mut self) {
        if self.head.kind(bridge::THIRD[0]) == Member(1)
            && let Some(by) = self.confirmed_by.take()
        {
            self.unconfirmed = Some((0, by));
            self.confirm_joined().await;
        }
    }

    /// The writer of this key forgot it, and nobody has the wrap that could
    /// give it to `seed`.
    pub(super) fn gone_key(&self, seed: u8, r: Room, k: Key) -> bool {
        let known = |p: &Peer| p.seed == k.0 && p.model.keys.contains_key(&(r, k));
        self.restored.lost_key(r, k)
            && !self.peers.iter().any(known)
            && !self.originals.iter().any(|(&(room, _), o)| {
                room == r && o.wrap.is_some_and(|w| (w.key, w.to) == (k, seed))
            })
    }

    /// Nobody can open what this key locks, now or later.
    pub(super) fn locked(&self, r: Room, k: Key) -> bool {
        self.peers.iter().all(|p| self.gone_key(p.seed, r, k))
    }

    // A second loss can take the only key for the higher version.
    // Both envelopes still exist, but only the other one can be read.
    fn reconsider_versions(&mut self) {
        let versions = &self.restored.versions;
        for (&(r, hash), v) in versions {
            if self.features.loses(hash) || !self.locked(r, v.key) {
                continue;
            }
            let (&(_, kept), w) = versions
                .iter()
                .find(|&(&(_, h), w)| h != hash && w.post == v.post)
                .unwrap();
            if !self.locked(r, w.key) {
                let (written, key) = self.posts.get_mut(&v.post).unwrap();
                self.features.switch_winner(hash, kept, written);
                *key = w.key;
            }
        }
    }

    /// One of two entries with this event is gone. The other one stands for
    /// the event again.
    fn uncontest(&mut self, event: Event, gone: EntryHash) -> bool {
        if self.restored.versions.remove(&(event.0, gone)).is_none() {
            return false;
        }
        let mut versions = self.restored.versions.iter();
        let found = versions.find(|(_, v)| v.post == event);
        let (r, other) = *found.unwrap().0;
        let version = self.restored.versions.remove(&(r, other)).unwrap();
        if let Some(written) = self.features.uncontest(gone, other) {
            self.posts.insert(event, (written, version.key));
        }
        true
    }

    /// No entry goes ahead of its wraps. An older copy can therefore not take
    /// a key from everybody and leave the entry that it sealed, even where a
    /// full pool refused a wrap. A sender with a damaged wrap waits for Share
    /// first (sync-3c §11). Whoever reads the entry can still get its key, and
    /// not only from a device that is no longer active. Only a helper that lost
    /// every wrap of a key gives the entry away without one.
    fn check_opened(&self) {
        for (&(r, hash), original) in &self.originals {
            if original.wrap.is_some() {
                // A device that writes here has signed it again by now. One that
                // may not write, as a helper, can keep a damaged wrap.
                for p in self.peers.iter().filter(|p| p.model.writes(r, p.seed)) {
                    let row = p.node.record(r.a(), hash).unwrap();
                    let whole = row.is_none_or(|row| row.damage.is_none());
                    assert!(whole, "a damaged wrap outlived the restore");
                }
            }
            let nodes = self.peers.iter().map(|p| &p.node);
            let rows = nodes.filter_map(|n| n.record(r.a(), hash).unwrap());
            let rows: Vec<_> = rows.collect();
            // Whatever nobody holds any more has left `originals`.
            let row = &rows[0];
            if row.kind == Kind::Entry {
                let k = self.sender_key(r, row.signer, row.event.unwrap(), hash);
                let readers = || self.peers.iter().filter(|p| self.head_reads(r, p.seed));
                if self.quiet.unsigned.contains(&(r, k))
                    && !readers().any(|p| self.given(p.seed, r, k))
                {
                    continue;
                }
                assert!(!self.locked(r, k), "nobody can open {r:?} {hash:?} {k:?}");
                for p in readers() {
                    let row = p.node.record(r.a(), hash).unwrap();
                    assert!(
                        row.is_none_or(|row| row.status != Status::Key) || self.given(p.seed, r, k),
                        "nobody can give {} the key of {r:?} {hash:?} {k:?}",
                        p.seed
                    );
                }
            }
        }
    }

    /// The newest head here. Not every device has it yet.
    pub(super) fn newest(&self) -> &Model {
        let models = self.peers.iter().map(|p| &p.model);
        models.max_by_key(|m| m.head.version).unwrap()
    }

    fn head_reads(&self, r: Room, seed: u8) -> bool {
        self.newest().reads(r, seed)
    }

    /// An active writer has this key or a wrap of it that still covers is
    /// held somewhere for a writer, who then shares it, or for `seed`.
    fn given(&self, seed: u8, r: Room, k: Key) -> bool {
        let m = self.newest();
        let has = |p: &Peer| m.writes(r, p.seed) && p.model.keys.contains_key(&(r, k));
        let opens =
            |w: Wrap| w.key == k && m.writes(r, w.by) && (w.to == seed || m.writes(r, w.to));
        let mut originals = self.originals.iter();
        self.peers.iter().any(has)
            || originals.any(|(&(room, _), o)| room == r && o.wrap.is_some_and(opens))
    }

    /// The newest own post that this device has and that `wanted` takes.
    pub(super) fn newest_post(
        &self,
        i: usize,
        r: Room,
        wanted: impl Fn(MessageRef) -> bool,
    ) -> Option<MessageRef> {
        let p = &self.peers[i];
        let snap = p.node.observe_snapshot().unwrap();
        let own = snap
            .accepted_ids(r.a(), 1000)
            .unwrap()
            .into_iter()
            .map(|(device, event_id)| MessageRef { device, event_id })
            .filter(|m| m.device == id(p.seed) && self.features.is_post((r.a(), *m)));
        let age = |m: &MessageRef| self.age(&(r, m.device, m.event_id));
        own.filter(|&m| wanted(m)).max_by_key(age)
    }

    /// The device refuses it if the message is deleted already.
    async fn in_page(&mut self, i: usize, r: Room, delete: bool, totals: &mut Seen) {
        if let Some(target) = self.newest_post(i, r, |m| self.features.in_page(m)) {
            let (event, p) = (self.next_event(), &self.peers[i]);
            let entry = (r.a(), p.message(event));
            let change = if delete {
                features::delete(entry, target)
            } else {
                features::edit(entry, target, format!("edit 1 {}", self.posts.len()), p.now)
            };
            let ask = Ask::Again(&change, false);
            self.send(i, r, Some(event), ask, totals).await;
        }
    }

    async fn edit(&mut self, i: usize, r: Room, totals: &mut Seen) {
        if let Some(target) = self.newest_post(i, r, |_| true) {
            let p = &self.peers[i];
            let event = self.next_event();
            let text = format!("edit {}", self.posts.len());
            let edit = features::edit((r.a(), p.message(event)), target, text, p.now);
            let sent = self
                .send(i, r, Some(event), Ask::Again(&edit, false), totals)
                .await;
            if sent.is_some() {
                return;
            }
            // Its writer has withdrawn that post.
        }
        self.post(i, r, totals).await;
    }

    async fn repeat(&mut self, i: usize, n: usize) {
        let node = &self.peers[i].node;
        let high = ROOMS.map(|r| node.inclusion_page(r.a(), 0, 1).unwrap().0);
        self.features.repeat(&self.peers[i], n).await;
        // Entries of others can arrive meanwhile, but none is written here.
        for (r, high) in ROOMS.into_iter().zip(high) {
            let (_, _, rows) = node.inclusion_page(r.a(), high, 1000).unwrap();
            assert!(rows.iter().all(|row| row.origin.is_some()));
        }
    }

    /// Resend over the Link to this leaf, whose records wait. If nothing is
    /// sent, they pass now.
    pub(super) async fn late(
        &mut self,
        i: usize,
        leaf: usize,
        changed: bool,
        pick: usize,
        totals: &mut Seen,
    ) {
        let other = if i == 0 { leaf } else { 0 };
        self.resend(i, Some(other), changed, pick, totals).await;
        if let Some(held) = self.features.held.take() {
            held.release.cancel();
        }
    }

    async fn resend(
        &mut self,
        i: usize,
        over: Option<usize>,
        changed: bool,
        pick: usize,
        totals: &mut Seen,
    ) {
        let p = &self.peers[i];
        let device = id(p.seed);
        let forgotten = self
            .restored
            .forgotten(p.seed)
            .chain(self.restored.gone_posts.iter().copied())
            .filter(|post| {
                let mut sent = self.restored.versions.iter();
                post.1 == device
                    // A page has no command that could be repeated.
                    && !self.features.in_page(message(post))
                    && self.features.has_writer(&self.posts[post].0)
                    && p.model.writes(post.0, p.seed)
                    && !sent.any(|(_, v)| v.post == *post)
            })
            .collect::<BTreeSet<_>>();
        // Mostly take an entry with a tick of its own.
        let made: BTreeSet<_> = forgotten
            .iter()
            .copied()
            .filter(|post| features::makes_item(&self.posts[post].0.fact))
            .collect();
        // Half of the time one that a later command can name, but not the
        // beginning of its item: without that, there is nothing to look at.
        let mut notes = forgotten.clone();
        notes.retain(|post| {
            let fact = &self.posts[post].0.fact;
            self.features.names_version(fact) && !features::makes_item(fact)
        });
        let made = if pick.is_multiple_of(2) && !notes.is_empty() {
            notes
        } else {
            made
        };
        // The original of the latest one mostly has a higher number than its
        // new version, and then wins.
        let latest = made
            .iter()
            .max_by_key(|post| self.age(post))
            .filter(|_| pick < 5);
        let any = forgotten.iter().nth(pick % forgotten.len().max(1));
        let Some(&post) = latest.or(any) else {
            return;
        };
        let (r, _, event) = post;
        let old_written = self.posts[&post].0.clone();
        let again = Ask::Again(&old_written.fact, changed);
        if let Some(before) = self.version(i, r, event) {
            // It came back. The device knows the entry but not its command.
            let sent = self.send(i, r, Some(event), again, totals).await;
            assert!(sent.is_none());
            assert!(self.version(i, r, event).unwrap().winner == before.winner);
            let made = self.features.made(named(post));
            self.features.seen.many("replayed", usize::from(made));
            return;
        }
        // Only another device can still have the first original.
        let old = self.originals.keys().copied().find(|&(room, hash)| {
            let mut rows = self
                .peers
                .iter()
                .filter_map(|p| p.node.record(room.a(), hash).unwrap());
            room == r
                && rows
                    .next()
                    .is_some_and(|row| (row.signer, row.event) == (device, Some(event)))
        });
        self.features.sends_again(old.map(|_| named(post)));
        if let Some(held) = self.features.held.get_mut() {
            let there = |&(r, hash): &(Room, EntryHash)| {
                let other = &self.peers[over.unwrap()].node;
                other.record(r.a(), hash).unwrap().is_some()
            };
            held.first = old.filter(there).map(|(r, hash)| (r.a(), hash));
        }
        let sent = self.send(i, r, Some(event), again, totals).await;
        self.features.sends_again(None);
        let Some(sent) = sent else {
            // It has just come back over a Link, or what it refers to is
            // missing here as well. `send` has checked which.
            return;
        };
        self.restored.resent += 1;
        self.features.given_twice(self.peers[i].seed);
        self.replacement(i, post, old.map(|(_, first)| first), sent, changed);
    }

    /// The restored device has signed the same event again. The sequence
    /// and the envelope hash decide which original the event names.
    pub(super) fn replacement(
        &mut self,
        i: usize,
        post: Event,
        old: Option<EntryHash>,
        (hash, new, key): (EntryHash, features::Written, Key),
        changed: bool,
    ) {
        let r = post.0;
        let sequence = self.row(i, r, hash).author_seq.unwrap();
        eprintln!(
            "peer-resend seed={} room={r:?} {} {} changed={changed} sequence={sequence} other={}",
            self.peers[i].seed,
            new.feature,
            new.command,
            old.is_some()
        );
        let Some(first) = old else {
            assert!(self.restored.gone_posts.remove(&post));
            self.posts.insert(post, (new, key));
            return;
        };
        let row = self
            .peers
            .iter()
            .find_map(|p| p.node.record(r.a(), first).unwrap())
            .unwrap();
        let old_sequence = row.author_seq.unwrap();
        let (old_written, old_key) = self.posts[&post].clone();
        // What nobody can open is never admitted, and takes no part.
        let wins = self.locked(r, old_key) || rank(sequence, hash) > rank(old_sequence, first);
        eprintln!("peer-contest old={old_sequence} new={sequence} new_wins={wins}");
        if wins {
            self.features.contest(hash, &new, (first, old_written));
            self.posts.insert(post, (new, key));
        } else {
            self.features.contest(first, &old_written, (hash, new));
        }
        for (hash, sequence, key) in [(first, old_sequence, old_key), (hash, sequence, key)] {
            let version = Version {
                post,
                sequence,
                key,
            };
            self.restored.versions.insert((r, hash), version);
        }
    }

    fn row(&self, i: usize, r: Room, hash: EntryHash) -> Record {
        self.peers[i].node.record(r.a(), hash).unwrap().unwrap()
    }

    /// Each device repeats what it forgot and has back. Where the core made the
    /// id, it finds the entry of the command, and saves nothing.
    pub(super) async fn replay(&mut self, totals: &mut Seen) {
        for i in 0..self.peers.len() {
            let p = &self.peers[i];
            let lost = self.restored.lost.iter().filter(|(k, _)| k.0 == p.seed);
            let returned: BTreeSet<_> = lost
                .flat_map(|(_, events)| events.iter().copied())
                .filter(|post| {
                    let mut twice = self.restored.versions.iter();
                    post.1 == id(p.seed)
                        && self.features.made(named(*post))
                        && p.model.writes(post.0, p.seed)
                        && !twice.any(|(_, v)| v.post == *post)
                })
                .collect();
            for post in returned {
                let (r, _, event) = post;
                let Some(before) = self.winner(i, r, event) else {
                    continue;
                };
                let fact = self.posts[&post].0.fact.clone();
                let again = Ask::Again(&fact, false);
                let sent = self.send(i, r, Some(event), again, totals).await;
                assert!(sent.is_none());
                assert!(self.winner(i, r, event) == Some(before));
                self.features.seen.count("replayed");
            }
        }
    }

    /// Own entries that came back over this very contact. It never confirms
    /// them, but at the hub the other contact does.
    pub(super) fn awaiting_contact(&self, p: &Peer, r: Room) -> u64 {
        let Some(j) = self.only_reader(self.index(p.seed), r) else {
            return 0;
        };
        let Some(start) = p.reader(id(self.peers[j].seed), r) else {
            return 0;
        };
        let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
        let returned = rows.iter().filter(|row| {
            row.signer == id(p.seed)
                && row.set == lalia_proto::sync::Set::Entries
                && row.origin == Some(start.binding.id)
                && !p
                    .node
                    .record(r.a(), row.key.id())
                    .unwrap()
                    .unwrap()
                    .delivered
        });
        returned.count().try_into().unwrap()
    }

    // When this entry was first written, among all others.
    fn age(&self, post: &Event) -> Option<usize> {
        self.order.iter().position(|other| other == post)
    }

    /// The signed bytes, even of a record that nobody has any more.
    pub(super) fn envelope(&self, r: Room, hash: EntryHash) -> &SignedEnvelope {
        let gone = || self.restored.gone.get(&(r, hash));
        &self.originals.get(&(r, hash)).or_else(gone).unwrap().env
    }

    /// Its sender can forget a record whose commit failed here.
    pub(super) fn is_gone_record(&self, r: Room, hash: EntryHash) -> bool {
        self.restored.gone.contains_key(&(r, hash))
    }

    pub(super) fn sender_key(&self, r: Room, d: DeviceId, e: EventId, hash: EntryHash) -> Key {
        match self.restored.versions.get(&(r, hash)) {
            Some(v) => v.key,
            None => self.posts[&(r, d, self.features.first(e))].1,
        }
    }

    pub(super) fn next_event(&self) -> EventId {
        seed_event(u64::try_from(self.posts.len()).unwrap() + 1)
    }

    /// Mostly the event of an entry that another device wrote in this room.
    /// Only the device then tells the two apart.
    pub(super) fn taken_event(&self, i: usize, r: Room) -> Option<EventId> {
        let own = id(self.peers[i].seed);
        let used = |e| {
            self.posts
                .keys()
                .any(|&(_, d, other)| (d, other) == (own, e))
        };
        let theirs = self
            .order
            .iter()
            .filter(|post| (post.0, post.1 == own) == (r, false));
        let free: Vec<_> = theirs.map(|post| post.2).filter(|&e| !used(e)).collect();
        self.features.takes_next(&free)
    }

    pub(super) fn is_gone(&self, post: &Event) -> bool {
        self.restored.gone_posts.contains(post)
    }

    fn winner(&self, i: usize, r: Room, event: EventId) -> Option<EntryHash> {
        let p = &self.peers[i];
        let snap = p.node.observe_snapshot().unwrap();
        let slot = snap.accepted_envelope(r.a(), id(p.seed), event);
        let raw = slot.unwrap()?;
        Some(entry_envelope_hash(
            &SignedEnvelope::from_bytes(&raw).unwrap(),
        ))
    }

    /// Of the versions of one event, the highest admitted one counts. A higher
    /// one that waits for its key does not (sync-tables-d5.md, Winners).
    pub(super) fn counting(&self, p: &Peer, r: Room) -> BTreeSet<EntryHash> {
        let mut best = BTreeMap::new();
        for (&(room, hash), v) in &self.restored.versions {
            let row = p.node.record(room.a(), hash).unwrap();
            if room == r && row.is_some_and(|row| row.status == Status::Admitted) {
                let order = rank(v.sequence, hash);
                let highest = best.entry(v.post).or_insert(order);
                *highest = (*highest).max(order);
            }
        }
        best.into_values().map(|(_, hash)| hash.0).collect()
    }

    // The winner's own flag, read before and after the tick, says what the
    // tick must be. Skip the tick only if one of the two moved meanwhile.
    fn version(&self, i: usize, r: Room, event: EventId) -> Option<Sample> {
        let p = &self.peers[i];
        let read = || {
            let winner = self.winner(i, r, event)?;
            let versions = self.restored.versions.iter();
            let others = versions
                .filter_map(|(&(_, hash), v)| (v.post == (r, id(p.seed), event)).then_some(hash));
            let hashes: BTreeSet<_> = others.chain([winner]).collect();
            let delivered: BTreeMap<_, _> = hashes
                .into_iter()
                .filter_map(|hash| {
                    let row = p.node.record(r.a(), hash).unwrap()?;
                    Some((hash, row.delivered))
                })
                .collect();
            Some((winner, delivered, self.counting(p, r)))
        };
        let (winner, delivered, counting) = read()?;
        let name = (r.a(), p.message(event));
        let stands = || self.features.stands_for(p, name, &counting);
        let tick = stands().and_then(|item| {
            let page = features::first_page(&p.node, &item);
            let row = page.rows.into_iter().find_map(|row| match row {
                WindowRow::Item {
                    item_key,
                    delivered,
                    ..
                } if item_key == item.2 => Some(delivered),
                WindowRow::Item { .. } | WindowRow::NotShown { .. } => None,
            });
            // In a Slot a later entry can have taken over since.
            row.filter(|_| stands().as_ref() == Some(&item))
        });
        let (last, flags, now) = read()?;
        let steady = last == winner && now == counting;
        let contested = self.restored.contested(r, winner);
        assert!(!steady || !contested || now.contains(&winner));
        let steady = steady && flags.get(&winner) == delivered.get(&winner);
        let tick = tick.filter(|_| steady);
        if let Some(tick) = tick {
            assert_eq!(tick, flags[&winner], "tick of another version");
        }
        let above = |hash| {
            let v = &self.restored.versions;
            rank(v[&(r, hash)].sequence, hash) > rank(v[&(r, last)].sequence, last)
        };
        let waits = |&hash: &EntryHash| {
            let row = p.node.record(r.a(), hash).unwrap();
            row.is_some_and(|row| row.status == Status::Key) && above(hash)
        };
        Some(Sample {
            winner: last,
            tick,
            waits: flags.keys().any(waits),
            delivered: flags,
        })
    }

    /// Compare every contested own post with the last look at it.
    pub(super) fn sample(&mut self, i: usize) {
        let device = id(self.peers[i].seed);
        let slots: BTreeSet<_> = self
            .restored
            .versions
            .values()
            .map(|v| v.post)
            .filter(|post| post.1 == device && self.posts.contains_key(post))
            .filter(|post| !self.unreadable(self.peers[i].seed, post.0))
            .collect();
        for slot in slots {
            if let Some(before) = self.restored.samples.get(&slot).cloned() {
                self.compare(i, slot, before);
            } else if let Some(now) = self.version(i, slot.0, slot.2) {
                self.restored.samples.insert(slot, now);
            }
        }
    }

    fn compare(&mut self, i: usize, slot: Event, before: Sample) {
        let Some(now) = self.version(i, slot.0, slot.2) else {
            return;
        };
        let confirmed = |s: &Sample, hash| s.delivered.get(&hash) == Some(&true);
        for &hash in before.delivered.keys() {
            assert!(
                !confirmed(&before, hash) || confirmed(&now, hash),
                "a confirmation was withdrawn"
            );
        }
        let events = &mut self.restored.events;
        if now.winner == before.winner && now.waits && now.tick.is_some() {
            events.push(["window", "shown", "higherWaitsForKey", "shown"]);
        }
        if now.winner != before.winner {
            let rank = |hash| rank(self.restored.versions[&(slot.0, hash)].sequence, hash);
            assert!(rank(now.winner) > rank(before.winner));
            if confirmed(&before, before.winner) && !confirmed(&now, now.winner) {
                events.push(["proofId", "delivered", "newWinner", "delivered"]);
                if (before.tick, now.tick) == (Some(true), Some(false)) {
                    events.push(["window", "tick", "replaceWithUnconfirmed", "pending"]);
                }
            }
        } else if !confirmed(&now, now.winner)
            && (before.tick, now.tick) == (Some(false), Some(false))
            && before
                .delivered
                .iter()
                .any(|(&hash, &old)| !old && confirmed(&now, hash))
        {
            events.push(["window", "pending", "nonwinner", "pending"]);
        }
        self.restored.samples.insert(slot, now);
    }
}

fn message(&(_, device, event_id): &Event) -> MessageRef {
    MessageRef { device, event_id }
}

/// A Link can return a wrap before either worker gets a turn
/// (HEGEL_SEED=205593877842, LALIA_BATCH=12).
#[test]
fn a_wrap_returns_before_the_next_job() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            for kind in [Approved(1, 1), Missing, Approved(1, 1)] {
                h.service(h.head.next().with(4, kind)).await;
            }
            for r in PRIVATE {
                h.post(1, r, &mut totals).await;
            }
            h.connect().await;
            h.drain(0).await;
            h.disconnect(&mut t).await;
            h.restore(Step::Copy(1), &mut t, &mut totals).await;

            // The writer confirms device 4 in Direct, its peer in Group.
            // Each gives it the writer's key in just that chat.
            assert_eq!(h.confirm(1, Direct, 4).await, Confirmation::Saved);
            assert_eq!(h.confirm(0, Group, 4).await, Confirmation::Saved);
            h.connect().await;
            h.drain(0).await;
            h.disconnect(&mut t).await;
            h.restore(Step::PutBack(1), &mut t, &mut totals).await;
            h.check(false);
            let key = Key(2, 0);
            for r in PRIVATE {
                assert!(h.peers[1].model.keys[&(r, key)]);
            }
            h.connect().await;
            h.quiet().await;
            h.check(false);
            for (r, by) in [(Direct, 2), (Group, 1)] {
                let p = &h.peers[1];
                assert!(p.node.readers(r.a()).unwrap().waiting.contains(&id(4)));
                let view = h.latest(1, r);
                assert!(
                    view.wraps(r)
                        .any(|(_, w)| (w.by, w.to, w.key) == (by, 4, key))
                );
                assert_eq!(p.model.keys[&(r, key)], r == Group);
            }
            h.disconnect(&mut t).await;
            assert_eq!(h.confirm(1, Direct, 4).await, Confirmation::Saved);
            for r in PRIVATE {
                h.post(1, r, &mut totals).await;
                assert_eq!(h.last_post(1, r).2 == key, r == Group);
            }
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// The writer forgets that it confirmed device 4, and sends again under the key
/// that it gave to it. The wrap comes back right after that, and takes the key
/// from the next record only. A random history of batch 7 found it.
pub(super) async fn key_taken_after(totals: &mut Seen) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = auto::Run::default();
    run.set_auto(1, true);
    let mut h = History::with(dir.path(), [3_600_000; 2], false, run).await;
    h.features.only = Some(ChatFeature::LABEL);
    let mut t = Trace::default();
    for kind in [Approved(1, 1), Missing, Approved(1, 1)] {
        h.service(h.head.next().with(4, kind)).await;
    }
    h.post(1, Direct, totals).await;
    h.restore(Step::Copy(1), &mut t, totals).await;
    assert_eq!(h.confirm(1, Direct, 4).await, Confirmation::Saved);
    h.post(1, Direct, totals).await;
    h.connect().await;
    h.drain(0).await;
    h.restore(Step::Apart, &mut t, totals).await;
    h.restore(Step::PutBack(1), &mut t, totals).await;

    let key = Key(2, 0);
    assert!(h.peers[1].model.keys[&(Direct, key)]);
    h.restore(Step::Late(1, false, 0), &mut t, totals).await;
    let versions: Vec<_> = h.restored.versions.values().map(|v| v.key).collect();
    assert_eq!(versions, [key; 2]);
    assert_eq!(totals.of(seen::KEY_TAKEN_AFTER), 1);
    assert!(!h.peers[1].model.keys[&(Direct, key)]);
    h.post(1, Direct, totals).await;
    assert_eq!(h.last_post(1, Direct).2, Key(2, 1));
    for p in &h.peers {
        live::close(p).await;
    }
}

/// Between two sign-ins the time of the service has moved on by more than a
/// device writes, so its numbers do too (HEGEL_SEED=145, LALIA_BATCH=1).
#[test]
fn a_store_given_up_twice() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            for _ in 0..2 {
                let lose = Step::Lose(0, broken::Damage::Book);
                h.restore(lose, &mut t, &mut totals).await;
                for _ in 0..4 {
                    let post = Step::Post(0, Room::Channel);
                    h.restore(post, &mut t, &mut totals).await;
                }
            }
            assert_eq!(totals.of(LOST), 2);
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// A new device joins after both stores were lost, before anybody could
/// introduce the private chats (HEGEL_SEED=670629339264, LALIA_BATCH=8).
#[test]
fn the_last_copy_of_a_private_chat() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h =
                History::with(dir.path(), [3_600_000; 2], false, auto::Run::learner()).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            for i in [1, 0] {
                h.restore(Step::Lose(i, Damage::Missing), &mut t, &mut totals)
                    .await;
                assert_eq!(h.has_to_learn(&h.peers[1]), i == 1);
            }
            h.add_peer(1, 3_600_000).await;
            h.connect().await;
            h.drain(0).await;
            h.disconnect(&mut t).await;
            for p in &h.peers {
                for r in PRIVATE {
                    assert_eq!(p.node.trust().unwrap().body(r.a()), Some(&r.body()));
                }
                live::close(p).await;
            }
        });
    });
}
