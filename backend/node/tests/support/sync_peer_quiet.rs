//! One change on one device while every Link is up and idle. Nothing else
//! can start a session then, so a lost trigger keeps the devices apart.
//! Damage needs a closed file: its device reconnects before the change,
//! and only reads the bad bytes after all sessions have finished.
use super::edges::changed;
use super::*;
use lalia_core::sync::Leave;
use lalia_node::WindowReadError;
use lalia_proto::sync::pair::Demand;
use lalia_proto::trust::Left;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Entry,
    Wrap,
    Attestation,
    Body,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Change {
    Damage(usize, Room, Part, usize),
    // The devices of a returned writer's peers finish their inclusion jobs
    // late: only the drawn one, or the returned writer itself.
    Inclusion(usize, Room, usize),
    Leave(usize),
}

#[derive(Default)]
pub(super) struct Ledger {
    // Withdrawn inclusions leave a gap in the local sequence.
    pub holes: BTreeMap<(u8, Room), usize>,
    pub missing: Option<(u8, Room, EntryHash)>,
}

pub(super) fn draw(peers: usize, tc: &hegel::TestCase) -> Vec<Change> {
    let coin = || usize::from(tc.draw(gs::booleans()));
    let any = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let mut changes = Vec::new();
    for _ in 0..=coin() {
        let i = any(peers);
        changes.push(match tc.draw(gs::integers::<u8>().max_value(4)) {
            0 => Change::Damage(i, SHARED[any(4)], Part::Entry, any(1000)),
            1 => Change::Damage(i, SHARED[any(4)], Part::Wrap, any(1000)),
            2 => Change::Damage(i, PRIVATE[coin()], Part::Attestation, any(1000)),
            3 => Change::Damage(i, PRIVATE[coin()], Part::Body, 0),
            _ => Change::Inclusion(1 + any(peers - 1), CHANNELS[coin()], i),
        });
    }
    // Leaving is final, and the chat then differs between the devices.
    if tc.draw(gs::integers::<u8>().max_value(2)) == 2 {
        changes.push(Change::Leave(any(peers)));
    }
    changes
}

pub(super) async fn run(
    h: &mut History,
    changes: &[Change],
    first: usize,
    t: &mut Trace,
    totals: &mut Totals,
) {
    for &change in changes {
        eprintln!("peer-quiet {change:?}");
        match change {
            Change::Damage(i, r, part, pick) => {
                if !h.damage(i, r, part, pick, t).await {
                    continue;
                }
                totals.quiet_damage[part as usize] += 1;
            }
            Change::Inclusion(i, r, late) => {
                h.late_inclusion(i, r, late, first, t, totals).await;
                totals.quiet_inclusions += 1;
            }
            Change::Leave(i) => {
                h.leave(i).await;
                totals.quiet_leaves += 1;
            }
        }
        let leaves: Vec<_> = (1..h.peers.len()).collect();
        h.settle_edges(&leaves, &[]).await;
        for p in &h.peers {
            p.node.barrier().await.unwrap();
        }
        h.check(true);
    }
}

impl History {
    /// Until its repair a damaged entry fails the whole window read. Its
    /// ordinary reader must also be the first to meet the bad bytes.
    pub(super) fn unreadable(&self, d: u8, r: Room) -> bool {
        (self.credit.repair.is_none() && self.credit.damaged == Some((d, r)))
            || self.quiet.missing.is_some_and(|(local, room, hash)| {
                (local, room) == (d, r) && self.originals[&(r, hash)].wrap.is_none()
            })
    }

    // A record that was already listed again has one gap from that too.
    fn hole(&mut self, d: u8, r: Room, hash: EntryHash) {
        let relisted = self.removed.remove(&(d, r, hash)).is_some();
        *self.quiet.holes.entry((d, r)).or_default() += 1 + usize::from(relisted);
    }

    async fn damage(&mut self, i: usize, r: Room, part: Part, pick: usize, t: &mut Trace) -> bool {
        let leaves: Vec<_> = (1..self.peers.len()).collect();
        let a = r.a();
        let d = self.peers[i].seed;
        let kind = match part {
            Part::Entry => Kind::Entry,
            Part::Wrap => Kind::Wrap,
            Part::Attestation | Part::Body => Kind::Attestation,
        };
        let (_, _, rows) = self.peers[i].node.inclusion_page(a, 0, 1000).unwrap();
        let rows: Vec<_> = rows
            .iter()
            .map(|row| (row.key.id(), row.signer))
            .filter(|&(hash, _)| {
                let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
                // A window only reads the signed bytes of its posts.
                row.kind == kind && (kind != Kind::Entry || self.shows(r, hash, &row))
            })
            .collect();
        if rows.is_empty() {
            return false;
        }
        let (hash, signer) = rows[pick % rows.len()];
        self.disconnect(t).await;
        if part == Part::Wrap {
            // Queue a real scan of the saved wraps, for this device only.
            self.service(self.head.next()).await;
            for j in (0..self.peers.len()).filter(|&j| j != i) {
                while self.step(j).await {}
            }
        }
        let bytes = vec![0xff];
        self.peers[i].node.shutdown().await.unwrap();
        let fault = if part == Part::Body {
            DiskCorruption::CorruptDmBody {
                audience_id: a,
                bytes: bytes.clone(),
            }
        } else {
            DiskCorruption::CorruptSyncRecord {
                audience_id: a,
                id: hash,
                bytes: bytes.clone(),
            }
        };
        self.reopen(i, Some(fault)).await;
        match part {
            Part::Body => {
                let p = &mut self.peers[i];
                assert!(p.node.trust().unwrap().body(a).is_none());
                p.model.apply(&LoseBody(r), None, &[], p.now);
                self.connect(t).await;
                // The register still holds the same witness, so only the
                // body itself is news when it returns.
                let p = &mut self.peers[i];
                let mut progress = p.node.watch_progress();
                while p.node.trust().unwrap().body(a).is_none() {
                    progress.changed().await.unwrap();
                }
                let join = Join(r, share::device(signer));
                p.model.apply(&join, join.event().as_ref(), &[], p.now);
            }
            Part::Attestation => {
                // Opening the file has withdrawn it. Every device attested
                // each chat, so the chat itself stays available.
                let p = &mut self.peers[i];
                p.model
                    .witnesses
                    .extend(rows.iter().map(|&(_, s)| (r, share::device(s))));
                p.model.witnesses.remove(&(r, share::device(signer)));
                assert!(p.model.available(r));
                assert!(p.node.record(a, hash).unwrap().is_none());
                self.hole(d, r, hash);
                self.connect(t).await;
            }
            Part::Entry | Part::Wrap => {
                self.quiet.missing = Some((d, r, hash));
                self.connect(t).await;
                self.settle_edges(&leaves, &[i]).await;
                let unread = self.peers[i].node.record(a, hash).unwrap().unwrap();
                assert_eq!((unread.raw, unread.damage), (bytes.clone(), None));
                self.peers[i].model.saved.remove(&(r, hash));
                self.hole(d, r, hash);
                self.find(i, r, hash, part, &bytes).await;
            }
        }
        self.settle_edges(&leaves, &[]).await;
        self.quiet.missing = None;
        let p = &mut self.peers[i];
        p.model
            .witnesses
            .extend((kind == Kind::Attestation).then_some((r, share::device(signer))));
        let repaired = p.node.record(a, hash).unwrap().unwrap();
        assert_eq!(repaired.damage, None);
        assert!(repaired.sequence.is_some());
        if matches!(part, Part::Entry | Part::Wrap) {
            // A device cannot restore even its own record by itself.
            assert!(repaired.origin.is_some());
        }
        true
    }

    // Is this entry a post? The window reads it even after an edit or a
    // withdrawal, but not if another entry with the same event wins.
    fn shows(&self, r: Room, hash: EntryHash, row: &lalia_core::sync::Record) -> bool {
        let id = MessageRef {
            device: row.signer,
            event_id: row.event.unwrap(),
        };
        self.features.is_post((r.a(), id)) && !self.features.loses(hash)
    }

    // Let the ordinary reader of this record meet the bad bytes.
    async fn find(&mut self, i: usize, r: Room, hash: EntryHash, part: Part, bytes: &[u8]) {
        let a = r.a();
        if part == Part::Wrap {
            loop {
                let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
                if row.damage.is_some() || row.raw != bytes {
                    return;
                }
                assert!(self.step(i).await, "no job reads the damaged wrap");
            }
        }
        let n = &self.peers[i].node;
        let mut cursor = None;
        loop {
            match n.window::<ChatFeature>(a, cursor.as_ref(), 50) {
                Err(WindowReadError::StoreIntegrity(rows)) => {
                    assert_eq!(rows.len(), 1);
                    return;
                }
                Err(error) => panic!("unexpected window error {error}"),
                Ok(page) => {
                    assert!(page.has_more, "no window shows the damaged entry");
                    cursor = page.older_cursor;
                }
            }
        }
    }

    // All sessions of a returned writer's rooms wait for the late device.
    // Its last inclusion page is then the only thing that can start them.
    async fn late_inclusion(
        &mut self,
        i: usize,
        r: Room,
        late: usize,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        self.disconnect(t).await;
        for (d, room, hash) in self.removed.keys().copied().collect::<Vec<_>>() {
            let old = &self.removed[&(d, room, hash)];
            let row = self.peers[usize::from(d - 1)]
                .node
                .record(room.a(), hash)
                .unwrap()
                .unwrap();
            assert_ne!(row.sequence, old.sequence);
            *self.quiet.holes.entry((d, room)).or_default() += 1;
        }
        self.removed.clear();
        self.before_relist.clear();
        self.post(i, r, totals).await;
        self.remove_writer(i, r, totals).await;
        for j in 0..self.peers.len() {
            while self.step(j).await {}
        }
        self.restore_writer(i, totals).await;
        for j in (0..self.peers.len()).filter(|&j| j != late) {
            while self.step(j).await {}
        }
        let ready =
            |h: &Self, j: usize, r: Room| h.peers[j].node.inclusion_page(r.a(), 0, 1).unwrap().1;
        assert!(SHARED.iter().any(|&r| !ready(self, late, r)));
        self.connect(t).await;
        for leaf in 1..self.peers.len() {
            let ends = [0, leaf];
            let mut watches = ends.map(|j| self.peers[j].node.watch_progress()).to_vec();
            watches.push(self.wire_of(leaf).lock().unwrap().reads.subscribe());
            loop {
                for watch in &mut watches {
                    watch.borrow_and_update();
                }
                if SHARED.into_iter().all(|r| {
                    let open = ends.map(|j| ready(self, j, r));
                    self.refused(leaf, r, open)
                }) {
                    break;
                }
                changed(watches.iter_mut()).await;
            }
        }
        // Both ends are idle. Let the late jobs finish, then nothing else.
        for j in [first, 1 - first, 2] {
            if j == late {
                while self.step(j).await {}
            }
        }
    }

    // Both ends have spent every demand of this pair, or it is in sync.
    fn refused(&self, leaf: usize, r: Room, open: [bool; 2]) -> bool {
        let mut demand = [(0, open[0]), (leaf, open[1])].map(|(j, ready)| {
            let p = &self.peers[j];
            let remote = id(self.peers[leaf - j].seed);
            p.node.inspect_sync(|keeper, trust, _, pairs| {
                let pair = pairs.get(&(remote, r.a()))?;
                let idle = matches!(pair.state(), PairState::Idle(_));
                Some((
                    pair.demand().clone(),
                    idle,
                    pair.in_sync(keeper, trust),
                    ready,
                ))
            })
        });
        demand.sort_by_key(|pair| matches!(pair, Some((Demand::High { .. }, ..))));
        let [Some((low, a, done, ready)), Some((high, b, also, _))] = demand else {
            return false;
        };
        // The first record of the returned writer can arrive in a room that
        // had none. Its saved job then covers this room too, but the open
        // session is complete and stays so.
        if done && also {
            return true;
        }
        if open == [true; 2] {
            return false;
        }
        let (
            Demand::Low {
                wanted,
                attempted,
                local_pending,
            },
            Demand::High { generation, .. },
        ) = (low, high)
        else {
            panic!("two pairs with the same role");
        };
        // An opener that is not ready keeps its demand for later.
        a && b && wanted == generation && (!ready || (attempted == wanted && !local_pending))
    }

    async fn leave(&mut self, i: usize) {
        let a = Group.a();
        let p = &self.peers[i];
        let person = p.model.head.kind(p.seed).member().unwrap();
        assert!(p.model.writes(Group, p.seed));
        let request = Leave {
            operation: "leave".into(),
            action_id: "leave".into(),
            fingerprint: [7; 32],
        };
        let receipt = p.node.leave(a, request).await.unwrap();
        assert_eq!(receipt.unconfirmed, 0);
        let raw = p.node.record(a, receipt.id).unwrap().unwrap().raw;
        let envelope = SignedEnvelope::from_bytes(&raw).unwrap();
        assert_eq!(envelope.signer, id(p.seed));
        assert_eq!(
            lalia_proto::wire::decode::<Left>(&envelope.payload).unwrap(),
            Left {
                audience: a,
                person: seed_member(person),
            }
        );
        let by = p.seed;
        let original = share::Original::attestation(envelope.clone());
        assert!(
            self.originals
                .insert((Group, receipt.id), original)
                .is_none()
        );
        let event = Event::DmControl {
            audience: a,
            envelope,
        };
        for p in &mut self.peers {
            let mut progress = p.node.watch_progress();
            while p.node.record(a, receipt.id).unwrap().is_none() {
                progress.changed().await.unwrap();
            }
            p.model.leaver = person;
            p.model.apply(&Depart(by), Some(&event), &[], p.now);
            assert!(p.model.departed(Group, by));
        }
    }
}
