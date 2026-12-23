//! Match a change of flag to a single possible cause. A continuing Full
//! pair with one reader separates pre-cut proof pages from post-cut Acks.
use super::*;
use lalia_core::sync::{Job, Record};
use lalia_proto::sync::pair::Start;
use lalia_proto::sync::{Ack, Outcome, Set};

#[derive(Default)]
pub(super) struct Ledger {
    pub(super) pushes: BTreeMap<(usize, Room), Push>,
    // The one own entry lost from disk, and the copy that replaced it.
    pub(super) damaged: Option<(u8, Room)>,
    pub(super) repair: Option<(EntryHash, Session)>,
    earned: Vec<(Entry, usize)>,
    events: Vec<[&'static str; 4]>,
}

/// What the ledger knows about one writer when its store is copied.
pub(super) struct Saved {
    earned: Vec<(Entry, usize)>,
    damaged: Option<(u8, Room)>,
    repair: Option<(EntryHash, Session)>,
}

impl Ledger {
    pub(super) fn emit(&self, t: &mut Trace) {
        for &[axis, before, event, after] in &self.events {
            t.observed("N", axis, before, event, after);
        }
    }

    pub(super) fn repaired(&self, seed: u8, r: Room, hash: EntryHash) -> Option<Session> {
        let (id, origin) = self.repair?;
        (self.damaged == Some((seed, r)) && id == hash).then_some(origin)
    }

    pub(super) fn saved(&self, i: usize) -> Saved {
        let own = self.earned.iter().filter(|(entry, _)| entry.writer == i);
        Saved {
            earned: own.copied().collect(),
            damaged: self.damaged,
            repair: self.repair,
        }
    }

    /// An older store is back. It has seen neither the later answers nor
    /// later damage.
    pub(super) fn put_back(&mut self, i: usize, saved: Saved) {
        self.pushes.retain(|&(writer, _), _| writer != i);
        self.earned.retain(|(entry, _)| entry.writer != i);
        self.earned.extend(saved.earned);
        if self.damaged.is_some_and(|(d, _)| usize::from(d) == i + 1) {
            self.damaged = saved.damaged;
            self.repair = saved.repair;
        }
    }

    fn earned(&mut self, entry: Entry, reader: usize, event: &'static str) {
        self.earned.push((entry, reader));
        self.events
            .push(["proofId", "unconfirmed", event, "delivered"]);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Entry {
    pub(super) writer: usize,
    pub(super) room: Room,
    pub(super) hash: EntryHash,
}

impl Entry {
    pub(super) fn own(self, p: &Peer) -> Record {
        assert_eq!(usize::from(p.seed), self.writer + 1);
        let row = p.node.record(self.room.a(), self.hash).unwrap().unwrap();
        assert_eq!(
            (row.kind, row.signer, row.status),
            (Kind::Entry, id(p.seed), Status::Admitted)
        );
        assert_eq!(
            entry_envelope_hash(&SignedEnvelope::from_bytes(&row.raw).unwrap()),
            self.hash
        );
        row
    }

    // Resolve the item's primary through the accepted slot. Only compare
    // windows that actually expose this exact local winner on both sides.
    // `item` names the item that this entry stands for, if it does now.
    pub(super) fn tick(
        self,
        p: &Peer,
        delivered: bool,
        item: impl Fn() -> Option<features::Key>,
    ) -> Option<bool> {
        let row = self.own(p);
        assert_eq!(row.delivered, delivered);
        let key = item()?;
        let page = features::first_page(&p.node, &key);
        if !matches!(page.status, ChatStatus::Ready { .. }) || item().as_ref() != Some(&key) {
            return None;
        }
        let tick = page.rows.into_iter().find_map(|row| match row {
            WindowRow::Item {
                item_key,
                delivered,
                ..
            } if item_key == key.2 => Some(delivered),
            _ => None,
        });
        if tick.is_none() && page.has_more {
            return None;
        }
        let winner = p
            .node
            .observe_snapshot()
            .unwrap()
            .accepted_envelope(self.room.a(), row.signer, row.event.unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(winner, row.raw);
        assert_eq!(
            tick,
            Some(delivered && p.node.clock_skew_seconds().is_none())
        );
        tick
    }

    pub(super) fn after_revocation(self, peers: &[Peer], reader: usize, ledger: &mut Ledger) {
        let p = &peers[self.writer];
        assert!(
            !p.node
                .trust()
                .unwrap()
                .rights(id(peers[reader].seed), self.room.a())
                .reads
        );
        assert!(self.own(p).delivered);
        ledger
            .events
            .push(["proofId", "delivered", "revocation", "delivered"]);
    }
}

impl Peer {
    pub(super) fn reader(&self, remote: DeviceId, room: Room) -> Option<Start> {
        let a = room.a();
        self.node.inspect_sync(|keeper, trust, _, pairs| {
            let pair = pairs.get(&(remote, a))?;
            match pair.state() {
                PairState::Open(start, _)
                    if pair.in_sync(keeper, trust)
                        && trust.session(remote, a) == SyncScope::Full
                        && trust.rights(remote, a).reads =>
                {
                    Some(start)
                }
                _ => None,
            }
        })
    }
}

impl History {
    /// The tick of the item that an own entry of any feature stands for.
    pub(super) fn tick(&self, entry: Entry, delivered: bool) -> Option<bool> {
        let p = &self.peers[entry.writer];
        entry.tick(p, delivered, || {
            let row = entry.own(p);
            let id = MessageRef {
                device: row.signer,
                event_id: row.event.unwrap(),
            };
            self.features.stands_for(p, (entry.room.a(), id))
        })
    }

    /// The one peer that can confirm what this one writes. With two of them
    /// nothing tells which was the first.
    pub(super) fn only_reader(&self, i: usize, r: Room) -> Option<usize> {
        if i != 0 {
            return Some(0);
        }
        let mut leaves = (1..self.peers.len()).filter(|&j| self.peers[j].keeps(r));
        leaves.next().filter(|_| leaves.next().is_none())
    }

    pub(super) fn before_revocation(&self, reader: usize) -> Vec<Entry> {
        self.credit
            .earned
            .iter()
            .filter_map(|&(entry, source)| {
                if source != reader {
                    return None;
                }
                let p = &self.peers[entry.writer];
                assert!(
                    p.node
                        .trust()
                        .unwrap()
                        .rights(id(self.peers[reader].seed), entry.room.a())
                        .reads
                );
                assert!(entry.own(p).delivered);
                Some(entry)
            })
            .collect()
    }

    pub(super) fn before_prefix(&self, i: usize, r: Room, event: EventId) -> EntryHash {
        let (hash, posted, _) = self.last_post(i, r);
        assert_eq!(posted, event);
        assert!(
            !self.peers[i]
                .node
                .record(r.a(), hash)
                .unwrap()
                .unwrap()
                .delivered
        );
        assert!(
            self.peers[1 - i]
                .node
                .record(r.a(), hash)
                .unwrap()
                .is_none()
        );
        self.check_no_answer(i, r, hash);
        hash
    }

    pub(super) fn check_no_answer(&self, i: usize, r: Room, hash: EntryHash) {
        assert!(!self.traffic.lock().unwrap().answers.iter().any(|answer| {
            answer.session.peer == id(self.peers[1 - i].seed)
                && answer.session.audience == r.a()
                && answer.acks.iter().any(|ack| ack.id == hash)
        }));
    }

    // The returning reader still lacks the key. Its walk must already have
    // committed this exact entry and answered Stored on that same stream.
    pub(super) fn check_walk_answer(&self, i: usize, r: Room, hash: EntryHash, t: &mut Trace) {
        let p = &self.peers[i];
        let saved = p.node.record(r.a(), hash).unwrap().unwrap();
        self.original(r, hash, &saved);
        assert_eq!(saved.status, Status::Key);
        let start = self.peers[0].reader(id(p.seed), r).unwrap();
        let session = start.binding.id;
        let origin = Session {
            peer: id(1),
            ..session
        };
        assert_eq!(saved.origin, Some(origin));
        let traffic = if i == 1 {
            &self.traffic
        } else {
            &self.secondary_traffic
        };
        let traffic = traffic.lock().unwrap();
        assert!(!traffic.pushed(origin, hash));
        assert!(traffic.answers.iter().any(|a| {
            a.session == session
                && !a.push
                && a.written
                && a.read
                && a.acks.contains(&Ack {
                    id: hash,
                    outcome: Outcome::Stored,
                })
        }));
        t.observed("N", "handoff", "awaiting", "committedPossession", "stored");
    }
}

pub(super) struct Clock {
    entry: Entry,
    tick: bool,
}

impl History {
    pub(super) fn before_hello(&self, p: &Peer, skew: u64) -> Option<Clock> {
        let writer = usize::from(p.seed) - 1;
        for (entry, _) in self
            .credit
            .earned
            .iter()
            .filter(|(e, _)| e.writer == writer)
        {
            let row = if self.unreadable(p.seed, entry.room) {
                p.node.record(entry.room.a(), entry.hash).unwrap().unwrap()
            } else {
                entry.own(p)
            };
            assert!(row.delivered);
        }
        let good = p.node.clock_skew_seconds().is_none();
        if good == (skew <= 300_000) {
            return None;
        }
        ROOMS.into_iter().find_map(|room| {
            if self.unreadable(p.seed, room) {
                return None;
            }
            let (_, _, rows) = p.node.inclusion_page(room.a(), 0, 1000).unwrap();
            rows.iter().rev().find_map(|row| {
                let hash = row.key.id();
                if row.signer != id(p.seed)
                    || row.set != Set::Entries
                    || self.restored.contested(room, hash)
                    || !p.node.record(room.a(), hash).unwrap().unwrap().delivered
                {
                    return None;
                }
                let entry = Entry { writer, room, hash };
                Some(Clock {
                    entry,
                    tick: self.tick(entry, true)?,
                })
            })
        })
    }
}

impl Clock {
    pub(super) fn after_hello(self, h: &History, t: &mut Trace) {
        if let Some(tick) = h.tick(self.entry, true) {
            assert_ne!(tick, self.tick);
            if tick {
                t.observed("N", "window", "pending", "clockRecoversAfterCredit", "tick");
            } else {
                t.observed("N", "window", "tick", "clockLost", "pending");
            }
        }
    }
}

pub(super) struct Page {
    generation: i64,
    reader: usize,
    room: Room,
    start: Start,
    covered: Vec<(Entry, i64, Status)>,
    returned: u64,
    visible: Option<Entry>,
    clock_ok: bool,
}

impl History {
    pub(super) fn before_pages(&self, i: usize, jobs: &[Job]) -> Vec<Page> {
        let p = &self.peers[i];
        let mut pages = Vec::new();
        for job in jobs {
            let Some(proof) = job.proof else { continue };
            let a = proof.session.audience;
            assert_eq!(job.position.kind, JobKind::Proof);
            assert_eq!(job.position.audience, Some(a));
            assert!(job.position.cursor.is_empty());
            let Some(room) = ROOMS.into_iter().find(|r| r.a() == a) else {
                continue;
            };
            // A leaf can only receive Acks from the hub. At the hub a second
            // reader counts, even when its Link looks quiet.
            let Some(reader) = self.only_reader(i, room) else {
                continue;
            };
            let other = &self.peers[reader];
            // A Want on its way would replace the session during the step.
            // Ask before reading the session, or it can already be the old one.
            if !p.settled(other, a) || !other.settled(p, a) {
                continue;
            }
            let Some(start) = p.reader(id(other.seed), room) else {
                continue;
            };
            if start.binding.id != proof.session {
                continue;
            }
            assert_eq!(start.cut, proof.cut);
            assert_eq!(
                (proof.version, Some(proof.body_hash)),
                (p.model.head.version, p.model.hash)
            );
            let count = p.node.unconfirmed(a).unwrap();
            if count == 0 {
                continue;
            }
            let (_, _, rows) = p.node.inclusion_page(a, 0, 1000).unwrap();
            let mut covered = Vec::new();
            let mut returned = 0;
            for row in rows {
                if row.signer != id(p.seed) || row.set != Set::Entries {
                    continue;
                }
                // This contact brought it, so only a later one confirms it.
                let hash = row.key.id();
                if row.origin == Some(proof.session) {
                    assert!(row.sequence > proof.cut);
                    let saved = p.node.record(a, hash).unwrap().unwrap();
                    returned += u64::from(!saved.delivered);
                }
                if row.sequence > proof.cut {
                    continue;
                }
                let entry = Entry {
                    writer: i,
                    room,
                    hash,
                };
                // Only a returned entry can still wait for its key.
                let before = p.node.record(a, hash).unwrap().unwrap();
                if before.status == Status::Admitted || !self.restored.lost(p.seed, room, hash) {
                    entry.own(p);
                }
                assert_eq!(before.sequence, Some(row.sequence));
                if !before.delivered {
                    let remote = other.node.record(a, hash).unwrap().unwrap();
                    self.original(room, hash, &remote);
                    assert_eq!(remote.raw, before.raw);
                    covered.push((entry, row.sequence, before.status));
                }
            }
            // A post-cut id might still receive an Ack in this very turn.
            // Require the entire outstanding count to be inside this page.
            if u64::try_from(covered.len()).unwrap() + returned == count {
                let mut shown = covered.iter().filter(|(entry, _, status)| {
                    *status == Status::Admitted && !self.restored.contested(room, entry.hash)
                });
                let visible = shown.find(|(entry, ..)| self.tick(*entry, false) == Some(false));
                let visible = visible.map(|&(entry, ..)| entry);
                pages.push(Page {
                    generation: job.position.generation,
                    reader,
                    room,
                    start,
                    covered,
                    returned,
                    visible,
                    clock_ok: p.node.clock_skew_seconds().is_none(),
                });
            }
        }
        pages
    }
}

impl Page {
    pub(super) fn check(self, i: usize, h: &mut History, after: &[Job]) {
        let p = &h.peers[i];
        if after
            .iter()
            .any(|j| j.position.generation == self.generation)
        {
            return;
        }
        assert_eq!(
            p.reader(self.start.binding.id.peer, self.room),
            Some(self.start)
        );
        assert_eq!(p.node.unconfirmed(self.room.a()).unwrap(), self.returned);
        for (entry, sequence, status) in self.covered {
            let row = if status == Status::Admitted {
                entry.own(p)
            } else {
                p.node.record(self.room.a(), entry.hash).unwrap().unwrap()
            };
            assert_eq!((row.sequence, row.delivered), (Some(sequence), true));
            if status == Status::Admitted {
                h.credit.earned(entry, self.reader, "coveredPage");
            }
        }
        if let Some(entry) = self.visible
            && let Some(tick) = h.tick(entry, true)
        {
            assert_eq!(tick, self.clock_ok);
            h.credit.events.push(if self.clock_ok {
                ["window", "pending", "currentWinnerClockOK", "tick"]
            } else {
                ["window", "pending", "clockBad", "pending"]
            });
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Push {
    entry: Entry,
    reader: usize,
    start: Start,
    delivered: bool,
    missing: bool,
}

impl History {
    // Take the binding before the command. A walk in flight at post time
    // can send the id twice (walk, then push) on the same stream.
    pub(super) fn push_readers(&self, i: usize, r: Room) -> Vec<(usize, Start)> {
        if self.credit.pushes.contains_key(&(i, r)) {
            return Vec::new();
        }
        self.peers
            .iter()
            .enumerate()
            .filter(|(j, _)| (i == 0) != (*j == 0))
            .filter_map(|(j, other)| Some((j, self.peers[i].reader(id(other.seed), r)?)))
            .collect()
    }

    pub(super) fn before_ack(
        &self,
        i: usize,
        room: Room,
        hash: EntryHash,
        row: &Record,
        readers: &[(usize, Start)],
    ) -> Option<Push> {
        // At the three-way hub a second Ack can only witness a duplicate;
        // never attribute a first credit to one of two racing readers.
        if (row.delivered && readers.len() != 2)
            || (!row.delivered && self.only_reader(i, room).is_none())
        {
            return None;
        }
        let mut pending = None;
        let mut credited = false;
        for &(reader, start) in readers {
            assert!(start.cut < row.sequence.unwrap());
            let push = Push {
                entry: Entry {
                    writer: i,
                    room,
                    hash,
                },
                reader,
                start,
                delivered: row.delivered,
                missing: self.peers[reader]
                    .node
                    .record(room.a(), hash)
                    .unwrap()
                    .is_none(),
            };
            match push.answer(self) {
                Some(true) => credited = true,
                Some(false) | None => pending = Some(push),
            }
        }
        if credited == row.delivered {
            pending
        } else {
            None
        }
    }

    pub(super) fn check_acks(&mut self) {
        for (key, push) in std::mem::take(&mut self.credit.pushes) {
            let p = &self.peers[push.entry.writer];
            let answer = push.answer(self);
            if !push.current(p) || (!push.delivered && self.only_reader(key.0, key.1).is_none()) {
                continue;
            }
            if answer != Some(true) {
                self.credit.pushes.insert(key, push);
                continue;
            }
            // The final read and application run under the same writer
            // lock. This read acquires it after the entire Ack turn.
            push.check_possession(self);
            assert!(push.entry.own(p).delivered);
            if push.missing {
                self.credit
                    .events
                    .push(["handoff", "awaiting", "committedPossession", "stored"]);
            }
            if push.delivered {
                self.credit
                    .events
                    .push(["proofId", "delivered", "duplicate", "delivered"]);
            } else {
                self.credit.earned(push.entry, push.reader, "pushAck");
            }
        }
    }

    pub(super) fn before_loss(&self, leaf: usize) -> Vec<Push> {
        self.credit
            .pushes
            .values()
            .copied()
            .filter(|push| {
                let p = &self.peers[push.entry.writer];
                !push.delivered
                    && push.entry.writer.max(push.reader) == leaf
                    && push.current(p)
                    && !push.entry.own(p).delivered
                    && push.answer(self) == Some(false)
            })
            .collect()
    }
}

impl Push {
    /// The other reader has already credited this entry.
    pub(super) fn again(entry: Entry, reader: usize, start: Start) -> Self {
        Self {
            entry,
            reader,
            start,
            delivered: true,
            missing: false,
        }
    }

    fn current(self, p: &Peer) -> bool {
        p.reader(self.start.binding.id.peer, self.entry.room) == Some(self.start)
    }

    fn answer(self, h: &History) -> Option<bool> {
        let traffic = if self.entry.writer == 2 || self.reader == 2 {
            &h.secondary_traffic
        } else {
            &h.traffic
        };
        let traffic = traffic.lock().unwrap();
        let session = self.start.binding.id;
        let answer = traffic.answers.iter().rev().find(|answer| {
            answer.session == session
                && answer.push
                && answer.written
                && answer.acks.iter().any(|ack| ack.id == self.entry.hash)
        })?;
        let ack = answer
            .acks
            .iter()
            .find(|ack| ack.id == self.entry.hash)
            .unwrap();
        assert_eq!(ack.outcome, Outcome::Stored);
        let origin = Session {
            peer: id(h.peers[self.entry.writer].seed),
            ..session
        };
        assert!(traffic.pushed(origin, self.entry.hash));
        Some(answer.read)
    }

    fn check_possession(self, h: &History) {
        let Entry { writer, room, hash } = self.entry;
        let saved = h.peers[self.reader]
            .node
            .record(room.a(), hash)
            .unwrap()
            .unwrap();
        h.original(room, hash, &saved);
        assert_eq!(
            saved.origin,
            Some(Session {
                peer: id(h.peers[writer].seed),
                ..self.start.binding.id
            })
        );
    }

    pub(super) fn after_loss(self, h: &History, t: &mut Trace) {
        if self.answer(h) == Some(false) {
            self.check_possession(h);
            assert!(!self.entry.own(&h.peers[self.entry.writer]).delivered);
            t.observed("N", "proofId", "unconfirmed", "lostAck", "unconfirmed");
        }
    }
}
