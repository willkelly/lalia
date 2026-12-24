//! Follow the pushed Share wrap that resolved the private entry's Key wait.
//! Only the closed file is changed. Detection, replacement and exact repair
//! use the ordinary job and stream drivers.
use super::*;
use lalia_core::sync::Record;

pub(super) struct Witness {
    pub local: u8,
    pub room: Room,
    pub key: Key,
    pub entry: EntryHash,
    pub event: EventId,
    pub wrap: EntryHash,
    pub origin: Session,
    pub sequence: i64,
}

impl Witness {
    pub(super) fn check(&self, history: &History, i: usize) -> Record {
        let p = &history.peers[i];
        assert_eq!(p.seed, self.local);
        let a = self.room.a();
        let sender = id(self.key.0);
        let key = history.keys[&(self.room, self.key)];
        let entry = p.node.record(a, self.entry).unwrap().unwrap();
        history.original(self.room, self.entry, &entry);
        assert_eq!(
            (
                entry.signer,
                entry.sender,
                entry.key_id,
                entry.event,
                entry.status
            ),
            (
                sender,
                Some(sender),
                Some(key),
                Some(self.event),
                Status::Admitted
            )
        );
        assert!(entry.sequence.is_some() && entry.damage.is_none() && !entry.unavailable);
        let snap = p.node.observe_snapshot().unwrap();
        assert!(
            snap.accepted_ids(a, 1000)
                .unwrap()
                .contains(&(sender, self.event))
        );
        assert_eq!(
            history
                .installed(&snap.key_book().unwrap())
                .get(&(self.room, self.key)),
            Some(&false)
        );
        let row = p.node.record(a, self.wrap).unwrap().unwrap();
        assert_eq!(
            (
                row.kind,
                row.status,
                row.signer,
                row.sender,
                row.recipient,
                row.key_id
            ),
            (
                Kind::Wrap,
                Status::Control,
                sender,
                Some(sender),
                Some(id(self.local)),
                Some(key)
            )
        );
        assert!(p.clocks.contains(&row.received_ms));
        let (_, ready, rows) = p.node.inclusion_page(a, 0, 1000).unwrap();
        // Until Share has replaced the lost wrap, no new session may open.
        let waits = row.damage.is_some() && history.replaces(i, self.room);
        assert_eq!(ready, !waits);
        assert_eq!(
            rows.iter()
                .find(|r| r.key.id() == self.wrap)
                .map(|r| r.sequence),
            row.sequence
        );
        row
    }
}

impl History {
    /// Does a Share job wait here that has to replace a lost wrap?
    pub(super) fn replaces(&self, i: usize, r: Room) -> bool {
        let jobs = self.peers[i].node.jobs(0).unwrap();
        let mut shares = jobs
            .iter()
            .filter(|j| (j.position.kind, j.position.audience) == (JobKind::Share, Some(r.a())));
        shares.any(|j| j.partial.records == 1)
    }

    /// Change one saved record of a closed store, then open it again.
    pub(super) async fn corrupt(&mut self, i: usize, a: AudienceId, hash: EntryHash) -> Vec<u8> {
        self.peers[i].node.shutdown().await.unwrap();
        let bytes = vec![0xff];
        assert!(SignedEnvelope::from_bytes(&bytes).is_err());
        let fault = DiskCorruption::CorruptSyncRecord {
            audience_id: a,
            id: hash,
            bytes: bytes.clone(),
        };
        self.reopen(i, Some(fault)).await;
        bytes
    }

    pub(super) async fn damage_wrap(&mut self, i: usize, w: Witness, t: &mut Trace) -> i64 {
        assert!(self.connected.is_none() && self.secondary.is_none());
        let r = w.room;
        let a = r.a();
        let sender = id(w.key.0);
        let key = self.keys[&(r, w.key)];
        let intact = w.check(self, i);
        self.original(r, w.wrap, &intact);
        assert_eq!(
            (intact.damage, intact.sequence, intact.origin),
            (None, Some(w.sequence), Some(w.origin))
        );
        Self::check_waiter(&self.peers[i], r, sender, key, w.wrap, JobKind::Wraps);
        let high = self.peers[i].node.inclusion_page(a, 0, 1).unwrap().0;
        let bytes = self.corrupt(i, a, w.wrap).await;
        let seed = self.peers[i].seed;

        // The read-only record seam must show the actual bad bytes still
        // included before a real job verifies them and commits withdrawal.
        let unmarked = w.check(self, i);
        assert_eq!(unmarked.raw, bytes);
        assert_eq!(
            (unmarked.damage, unmarked.sequence, unmarked.origin),
            (None, Some(w.sequence), Some(w.origin))
        );
        let mark = Some(*blake3::hash(&bytes).as_bytes());
        let generation = self.peers[i]
            .node
            .jobs(0)
            .unwrap()
            .iter()
            .map(|j| j.position.generation)
            .max()
            .unwrap();
        let marked = loop {
            Self::check_waiter(&self.peers[i], r, sender, key, w.wrap, JobKind::Wraps);
            assert!(self.step(i).await);
            let row = self.peers[i].node.record(a, w.wrap).unwrap().unwrap();
            if row.damage.is_some() {
                break w.check(self, i);
            }
            assert_eq!(
                (row.raw, row.sequence, row.origin),
                (bytes.clone(), Some(w.sequence), Some(w.origin))
            );
        };
        assert_eq!(marked.raw, bytes);
        assert!(self.replaces(i, r));
        assert_eq!(
            (marked.damage, marked.sequence, marked.origin),
            (mark, None, None)
        );
        let p = &self.peers[i];
        assert_eq!(p.node.inclusion_page(a, 0, 1).unwrap().0, high);
        Self::check_waiter(p, r, sender, key, w.wrap, JobKind::Wraps);
        let fresh = p.node.jobs(generation).unwrap();
        for (kind, signer) in [(JobKind::Wraps, Some(sender)), (JobKind::Share, None)] {
            assert!(fresh.iter().any(|j| {
                let pos = &j.position;
                (pos.kind, pos.audience, pos.signer) == (kind, Some(a), signer)
                    && pos.cursor.is_empty()
            }));
        }
        t.observed("SD", "share.file", "unmarked", "detectedDamage", "marked");
        eprintln!(
            "peer-damage peer={seed} room={r:?} sender={} key={key:?} entry={:?} wrap={:?} seq={} mark={mark:?}",
            w.key.0, w.entry, w.wrap, w.sequence
        );
        assert!(self.damaged.replace(w).is_none());
        self.check(false);

        // A second signer may already have covered the same tuple. Only
        // the loss of its last effective copy calls for a new local wrap.
        let needs = self.owed(&self.view(p, r, high), r);
        let need = (id(seed), sender, key);
        assert!(needs.iter().all(|n| *n == need));
        let shared = self.shared;
        while self.step(i).await {}
        assert_eq!(self.shared - shared, needs.len());
        let w = self.damaged.as_ref().unwrap();
        let still_marked = w.check(self, i);
        assert_eq!((still_marked.damage, still_marked.sequence), (mark, None));
        assert!(
            self.owed(&self.view(&self.peers[i], r, i64::MAX), r)
                .is_empty()
        );
        self.peers[i].node.inclusion_page(a, 0, 1).unwrap().0
    }

    pub(super) fn check_mark(&self, i: usize, cut: i64) {
        let w = self.damaged.as_ref().unwrap();
        let row = w.check(self, i);
        assert_eq!(row.raw, [0xff]);
        assert_eq!(row.damage, Some(*blake3::hash(&row.raw).as_bytes()));
        assert_eq!((row.sequence, row.origin), (None, None));
        assert_eq!(
            self.peers[i]
                .node
                .inclusion_page(w.room.a(), 0, 1)
                .unwrap()
                .0,
            cut
        );
    }

    pub(super) async fn repair_wrap(&self, i: usize, r: Room, cut: i64) {
        let w = self.damaged.as_ref().unwrap();
        assert_eq!((self.peers[i].seed, r), (w.local, w.room));
        let p = &self.peers[i];
        let mut progress = Moves::new([&p.node]);
        loop {
            progress.seen();
            let row = p.node.record(r.a(), w.wrap).unwrap().unwrap();
            if row.damage.is_none() {
                break;
            }
            assert_eq!((row.sequence, row.origin), (None, None));
            progress.changed().await;
        }
        let repaired = w.check(self, i);
        self.original(r, w.wrap, &repaired);
        assert_eq!(repaired.damage, None);
        assert!(repaired.sequence.unwrap() > cut && cut >= w.sequence);
        let origin = repaired.origin.unwrap();
        assert_ne!(origin, w.origin);
        assert_eq!((origin.peer, origin.audience), (id(1), r.a()));
        let traffic = if i == 1 {
            &self.traffic
        } else {
            &self.secondary_traffic
        };
        assert!(!traffic.lock().unwrap().pushed(origin, w.wrap));
        eprintln!(
            "peer-repair peer={} room={r:?} wrap={:?} seq={} origin={origin:?}",
            w.local,
            w.wrap,
            repaired.sequence.unwrap()
        );
    }
}
