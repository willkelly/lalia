//! Put an older copy of a device's closed store back, as after a disk failure
//! or a copied profile. The device forgets what it did since then and can use
//! the same sequence numbers again. Everything another device has must return
//! to it. What no other device has is gone with the replaced file.
use super::*;
use features::Ask;
use lalia_core::sync::Record;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    /// Close the store, copy it and open it again.
    Copy(usize),
    /// Close the store, replace it by the copy and open that.
    PutBack(usize),
    /// Cut the Links, if they are up.
    Apart,
    /// Only this leaf meets the hub, until both have the same.
    Meet(usize),
    Post(usize, Room),
    /// Change an own post. Without one, post.
    Edit(usize, Room),
    /// Repeat the command of a forgotten entry. Its action id is in the copy.
    /// The flag asks for another text. The number picks an entry.
    Resend(usize, bool, usize),
    /// The same over a new Link, which lets no record pass until the device
    /// has saved the new version. Then the first one comes back at once.
    Late(usize, bool, usize),
    /// Repeat a command that the device still knows, the nth last one.
    Repeat(usize, usize),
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
                round.push(if coin() {
                    Step::Post(i, r)
                } else {
                    Step::Edit(i, r)
                });
            }
            round.extend(coin().then_some(Step::Meet(first)));
        }
        round.push(Step::PutBack(i));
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
    // In the rounds above, a first version seldom comes back and wins while
    // its command is saved again. Here nothing can come between: the others
    // get both posts, and the second one has a higher number than its new
    // version.
    if up_to(2) == 0 {
        let last = (devices - 1).min(*writers.end());
        let i = writers.start() + up_to(last - writers.start());
        let room = SHARED[up_to(3)];
        let mut round = vec![Step::Apart, Step::Copy(i)];
        round.extend([Step::Post(i, room), Step::Post(i, room)]);
        // The hub does not know here which leaf it will meet.
        let leaves = if i == 0 { 1..=2 } else { i..=i };
        round.extend(leaves.map(Step::Meet));
        round.extend([Step::PutBack(i), Step::Late(i, coin(), up_to(4))]);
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
    lost: BTreeMap<(u8, Room, EntryHash), Option<Event>>,
    lost_keys: BTreeSet<(Room, Key)>,
    /// Nobody has these any more.
    gone: BTreeMap<(Room, EntryHash), share::Original>,
    gone_posts: BTreeSet<Event>,
    pub(super) dropped: usize,
    pub(super) resent: usize,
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
            .filter_map(|(_, event)| *event)
    }
    pub(super) fn lost_post(&self, seed: u8, r: Room, e: EventId) -> bool {
        let own = Some((r, id(seed), e));
        self.lost
            .iter()
            .any(|(k, event)| k.0 == seed && *event == own)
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

/// A closed store with its side files.
pub(super) struct Files(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Files {
    pub(super) fn read(path: &Path) -> Self {
        let files = ["", "-wal", "-shm"].map(|end| {
            let file = PathBuf::from(format!("{}{end}", path.display()));
            let bytes = file.exists().then(|| std::fs::read(&file).unwrap());
            (file, bytes)
        });
        Self(files.into())
    }

    pub(super) fn put_back(self) {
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
pub(super) async fn reopen(p: Peer, disk: impl FnOnce(&Path)) -> (Peer, wire::Process) {
    let Peer {
        seed,
        model,
        rights_changes,
        opened,
        core,
        limits,
        now,
        clocks,
        node,
        wiring,
        ..
    } = p;
    node.shutdown().await.unwrap();
    drop(node);
    disk(core.path.as_deref().unwrap());
    let mut reopened = Peer::open_with(seed, core, now, limits).await;
    reopened.model = model;
    reopened.rights_changes = rights_changes;
    reopened.opened = opened + 1;
    reopened.clocks = clocks;
    (reopened, wiring)
}

impl History {
    pub(super) async fn restore(&mut self, step: Step, t: &mut Trace, totals: &mut Seen) {
        match step {
            Step::Copy(i) if i >= self.peers.len() => {}
            Step::Copy(i) => {
                let mut copy = None;
                let up = self.closed(i, t, |path| copy = Some(Files::read(path)));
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
                    self.put_back(i, copy, t).await;
                }
            }
            Step::Apart if self.connected.is_none() => {}
            Step::Apart => self.disconnect(t).await,
            Step::Meet(leaf) => self.meet_only(leaf, t).await,
            Step::Post(i, r) | Step::Edit(i, r) if !self.may_write(i, r) => {}
            Step::Post(i, r) => self.post(i, r, totals).await,
            Step::Edit(i, r) => self.edit(i, r, totals).await,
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

    /// Whether the Links were up. They are down now.
    async fn closed(&mut self, i: usize, t: &mut Trace, disk: impl FnOnce(&Path)) -> bool {
        let up = self.connected.is_some();
        if up {
            self.disconnect(t).await;
        }
        let (reopened, wiring) = reopen(self.peers.remove(i), disk).await;
        self.retired.push(wiring);
        self.peers.insert(i, reopened);
        up
    }

    fn may_write(&self, i: usize, r: Room) -> bool {
        let p = self.peers.get(i);
        p.is_some_and(|p| p.model.writes(r, p.seed))
    }

    async fn put_back(&mut self, i: usize, copy: Saved, t: &mut Trace) {
        let seed = self.peers[i].seed;
        // The others learn nothing new after this point.
        let up = self.connected.is_some();
        if up {
            self.disconnect(t).await;
        }
        self.check_order();
        // What the file held until now, with the event of each entry.
        let held: BTreeMap<_, _> = self
            .originals
            .keys()
            .filter_map(|&(r, hash)| {
                let row = self.peers[i].node.record(r.a(), hash).unwrap()?;
                let event = row.event.filter(|_| row.kind == Kind::Entry);
                Some(((r, hash), event.map(|e| (r, row.signer, e))))
            })
            .collect();
        let pages = ROOMS.map(|r| {
            let node = &self.peers[i].node;
            (r.a(), node.inclusion_page(r.a(), 0, 1000).unwrap())
        });
        let pages = Arc::new(wire::Pages::from(pages));
        let held_files = self.held_files(i).await;
        let mut known = BTreeSet::new();
        self.closed(i, t, |db| {
            copy.files.put_back();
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
        let later = std::mem::replace(&mut self.peers[i].model, copy.model).keys;
        let row = |j: usize, r: Room, hash| self.peers[j].node.record(r.a(), hash).unwrap();
        // The copy itself can hold what had come back before it was made. What
        // was missing all the time still is.
        self.restored.lost.retain(|&(d, r, hash), _| {
            d != seed || row(i, r, hash).is_none_or(|row| row.origin.is_some())
        });
        let forgotten: Vec<_> = held
            .keys()
            .copied()
            .filter(|&(r, hash)| row(i, r, hash).is_none())
            .collect();
        let (kept, gone): (Vec<_>, Vec<_>) = forgotten
            .into_iter()
            .partition(|&(r, hash)| (0..self.peers.len()).any(|j| row(j, r, hash).is_some()));
        eprintln!(
            "peer-restore seed={seed} head={}->{} returning={} gone={}",
            self.head.version,
            self.peers[i].model.head.version,
            kept.len(),
            gone.len()
        );
        for (r, hash) in kept {
            self.restored.lost.insert((seed, r, hash), held[&(r, hash)]);
        }
        for (r, hash) in gone {
            let original = self.originals.remove(&(r, hash)).unwrap();
            // It cannot come back to another device either.
            self.restored.lost.retain(|k, _| (k.1, k.2) != (r, hash));
            self.shared -= usize::from(original.shared);
            self.restored.gone.insert((r, hash), original);
            if let Some(event) = held[&(r, hash)] {
                self.restored.dropped += 1;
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
    /// a key from everybody and leave the entry that it sealed. A sender with a
    /// damaged wrap waits for Share first (sync-3c §11). A wrap that a full pool
    /// refused is still open in §12, so no copy is restored while there is one.
    fn check_opened(&self) {
        assert!(self.tight.is_none(), "sync-3c §12 is open for a full pool");
        for (&(r, hash), original) in &self.originals {
            let nodes = self.peers.iter().map(|p| &p.node);
            let rows = nodes.filter_map(|n| n.record(r.a(), hash).unwrap());
            let rows: Vec<_> = rows.collect();
            let damaged = original.wrap.is_some() && rows.iter().any(|row| row.damage.is_some());
            assert!(!damaged, "a damaged wrap outlived the restore");
            // Whatever nobody holds any more has left `originals`.
            let row = &rows[0];
            if row.kind == Kind::Entry {
                let k = self.sender_key(r, row.signer, row.event.unwrap(), hash);
                assert!(
                    !self.peers.iter().all(|p| self.gone_key(p.seed, r, k)),
                    "nobody can open {r:?} {hash:?} {k:?}"
                );
            }
        }
    }

    async fn edit(&mut self, i: usize, r: Room, totals: &mut Seen) {
        let p = &self.peers[i];
        let snap = p.node.observe_snapshot().unwrap();
        let own = snap
            .accepted_ids(r.a(), 1000)
            .unwrap()
            .into_iter()
            .map(|(device, event_id)| MessageRef { device, event_id })
            .filter(|m| m.device == id(p.seed) && self.features.is_post((r.a(), *m)));
        let age = |m: &MessageRef| self.age(&(r, m.device, m.event_id));
        if let Some(target) = own.max_by_key(age) {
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
        let Some((hash, new, key)) = sent else {
            // It has just come back over a Link, or what it refers to is
            // missing here as well. `send` has checked which.
            return;
        };
        self.restored.resent += 1;
        self.features.given_twice(self.peers[i].seed);
        let sequence = self.row(i, r, hash).author_seq.unwrap();
        eprintln!(
            "peer-resend seed={} room={r:?} {} {} changed={changed} sequence={sequence} other={}",
            self.peers[i].seed,
            new.feature,
            new.command,
            old.is_some()
        );
        let Some((_, first)) = old else {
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
        let old_key = self.posts[&post].1;
        let wins = rank(sequence, hash) > rank(old_sequence, first);
        eprintln!("peer-contest old={old_sequence} new={sequence} new_wins={wins}");
        if wins {
            self.features.contest(&new, (first, old_written));
            self.posts.insert(post, (new, key));
        } else {
            self.features.contest(&old_written, (hash, new));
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
                .filter_map(|(_, event)| *event)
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
        let Some(j) = self.only_reader(usize::from(p.seed) - 1, r) else {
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
            None => self.posts[&(r, d, e)].1,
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
