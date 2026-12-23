//! One change on one device while every Link is up and idle. Nothing else
//! can start a session then, so a lost trigger keeps the devices apart.
//! Damage needs a closed file: its device reconnects before the change,
//! and only reads the bad bytes after all sessions have finished.
use super::*;
use lalia_core::sync::Leave;
use lalia_node::WindowReadError;
use lalia_proto::chat::ChatPayload;
use lalia_proto::sync::pair::Demand;
use lalia_proto::trust::Left;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Entry,
    Wrap,
    Attestation,
    Body,
    /// The places of entries by one device, with their comparison keys left.
    Sequence,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Change {
    Damage(usize, Room, Part, usize),
    // The devices of a returned writer's peers finish their inclusion jobs
    // late: only the drawn one, or the returned writer itself.
    Inclusion(usize, Room, usize),
    /// What one window shows of a post goes bad, not its signed entry.
    Shown(usize, Room, usize),
    /// Another Lalia has changed how it saves what this chat shows.
    Outdated(usize, Room),
    Leave(usize),
}

pub(super) const OWNED: [[&str; 5]; 2] = [
    ["N", "quiet", "entries", "sequence", "one"],
    ["N", "quiet", "entries", "sequence", "several"],
];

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
        changes.push(match tc.draw(gs::integers::<u8>().max_value(7)) {
            0 => Change::Damage(i, SHARED[any(4)], Part::Entry, any(1000)),
            1 => Change::Damage(i, SHARED[any(4)], Part::Wrap, any(1000)),
            2 => Change::Damage(i, PRIVATE[coin()], Part::Attestation, any(1000)),
            3 => Change::Damage(i, PRIVATE[coin()], Part::Body, 0),
            4 => Change::Damage(i, CHANNELS[coin()], Part::Sequence, any(1000)),
            5 => Change::Shown(i, SHARED[any(4)], any(1000)),
            6 => Change::Outdated(i, [Personal, SHARED[any(4)]][coin()]),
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
                let done = if part == Part::Sequence {
                    h.lose_sequence(i, r, pick, t, totals).await
                } else {
                    h.damage(i, r, part, pick, t).await
                };
                if !done {
                    continue;
                }
                totals.quiet_damage[part as usize] += 1;
            }
            Change::Inclusion(i, r, late) => {
                h.late_inclusion(i, r, late, first, t, totals).await;
                totals.quiet_inclusions += 1;
            }
            Change::Shown(i, r, pick) => {
                if !h.lose_shown(i, r, pick, t).await {
                    continue;
                }
                totals.quiet_shown += 1;
            }
            Change::Outdated(i, r) => {
                if !h.outdate(i, r, t).await {
                    continue;
                }
                totals.quiet_outdated += usize::from(r == Personal);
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
            Part::Entry | Part::Sequence => Kind::Entry,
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
                self.connect().await;
                // The register still holds the same witness, so only the
                // body itself is news when it returns.
                let p = &mut self.peers[i];
                let mut progress = Moves::new([&p.node]);
                while p.node.trust().unwrap().body(a).is_none() {
                    progress.changed().await;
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
                self.connect().await;
            }
            Part::Sequence => unreachable!("has its own change"),
            Part::Entry | Part::Wrap => {
                self.quiet.missing = Some((d, r, hash));
                self.connect().await;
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

    // The device lists the entries again from its own records, once a walk has
    // read the key. Only a post of another device makes the two sides
    // differ, and so the walk read the keys at all.
    async fn lose_sequence(
        &mut self,
        i: usize,
        r: Room,
        pick: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) -> bool {
        let (a, d) = (r.a(), self.peers[i].seed);
        let other = usize::from(i == 0);
        let n = &self.peers[i].node;
        let (high, _, rows) = n.inclusion_page(a, 0, 1000).unwrap();
        let rows: Vec<_> = rows
            .iter()
            .filter(|row| row.set == lalia_proto::sync::Set::Entries)
            .map(|row| (row.key.id(), row.signer))
            .filter(|&(hash, _)| self.credit.repaired(d, r, hash).is_none())
            .collect();
        let writer = &self.peers[other];
        // With more keys the walk splits, and equal ranges are not read.
        let one_range = rows.len() + 1 < lalia_proto::sync::T;
        if rows.is_empty() || !one_range || !writer.model.writes(r, writer.seed) {
            return false;
        }
        let signer = rows[pick % rows.len()].1;
        let own = rows.iter().filter(|(_, by)| *by == signer);
        let lost: Vec<_> = own
            .take(1 + pick % 3)
            .map(|&(hash, _)| (hash, n.record(a, hash).unwrap().unwrap()))
            .collect();
        self.disconnect(t).await;
        for &(hash, _) in &lost {
            self.peers[i].node.shutdown().await.unwrap();
            let fault = DiskCorruption::LoseSyncSequence {
                audience_id: a,
                id: hash,
            };
            self.reopen(i, Some(fault)).await;
        }
        self.post(other, r, totals).await;
        let hashes: Vec<_> = lost.iter().map(|(hash, _)| *hash).collect();
        for (hash, old) in lost {
            if self.removed.contains_key(&(d, r, hash)) {
                *self.quiet.holes.entry((d, r)).or_default() += 1;
            } else {
                self.before_relist.entry((d, r)).or_insert(high);
                self.removed.insert((d, r, hash), old);
            }
        }
        self.connect().await;
        let leaves: Vec<_> = (1..self.peers.len()).collect();
        self.settle_edges(&leaves, &[]).await;
        for &hash in &hashes {
            let row = self.peers[i].node.record(a, hash).unwrap().unwrap();
            assert!(row.sequence.is_some_and(|n| n > high) && row.origin.is_none());
        }
        let count = if hashes.len() > 1 { "several" } else { "one" };
        t.observed("N", "quiet", "entries", "sequence", count);
        true
    }

    /// One chat prepares alone, the others are ready. Before the settings are,
    /// nobody knows what is unread.
    async fn outdate(&mut self, i: usize, r: Room, t: &mut Trace) -> bool {
        let p = &self.peers[i];
        if !p.model.reads(r, p.seed) {
            return false;
        }
        self.disconnect(t).await;
        while self.peers[i].node.step_due(None).await.unwrap() {}
        self.peers[i].node.shutdown().await.unwrap();
        let other = DiskCorruption::SetChatState {
            audience_id: Some(r.a()),
            version: Some(0),
            next: None,
        };
        self.reopen(i, Some(other)).await;
        let p = &self.peers[i];
        let state = |r: Room| p.node.chat_state(r.a()).unwrap().0;
        for other in p.rooms() {
            let ready = matches!(state(other), ChatStatus::Ready { .. });
            assert_eq!(ready, other != r, "{other:?} while {r:?} prepares");
        }
        self.features.check(p, Personal.a(), &[]);
        while p.node.step_due(None).await.unwrap() {
            if !matches!(state(Personal), ChatStatus::Ready { .. }) {
                self.features.check(p, Personal.a(), &[]);
            }
        }
        self.connect().await;
        true
    }

    /// The signed entry is intact, so no peer has anything to return. The
    /// device alone has to show the post again. If what it folds from is
    /// wrong too, only that post may be missing from the page.
    async fn lose_shown(&mut self, i: usize, r: Room, pick: usize, t: &mut Trace) -> bool {
        let page = |h: &Self| h.peers[i].node.window::<ChatFeature>(r.a(), None, 50);
        self.disconnect(t).await;
        while self.peers[i].node.step_due(None).await.unwrap() {}
        let before = page(self).unwrap().rows;
        let texts: Vec<_> = before
            .iter()
            .enumerate()
            .filter_map(|(at, row)| match row {
                WindowRow::Item {
                    item_key,
                    view,
                    entry: Some(entry),
                    ..
                } if view.status == ItemStatus::Shown => Some((at, item_key.clone(), *entry)),
                _ => None,
            })
            .collect();
        if texts.is_empty() {
            self.connect().await;
            return false;
        }
        let (at, item_key, (device, event_id)) = texts[pick % texts.len()].clone();
        let signed = (self.features).payload((r.a(), MessageRef { device, event_id }));
        let mut other = lalia_proto::wire::decode(&signed).unwrap();
        let ChatPayload::Post { text, .. } = &mut other else {
            panic!("a post begins with {other:?}")
        };
        text.push_str(" damaged");
        let payload = |payload| DiskCorruption::CorruptEntryPayload {
            audience_id: r.a(),
            device,
            event_id,
            payload,
        };
        for (fault, cured, undone) in [
            (
                DiskCorruption::CorruptItemText {
                    audience_id: Some(r.a()),
                    feature: Some(lalia_node::FeatureLabel::Chat),
                    item_key: Some(item_key),
                    text: "damaged".into(),
                },
                true,
                false,
            ),
            (
                payload(lalia_proto::wire::encode(&other).unwrap()),
                false,
                false,
            ),
            (payload(signed), true, true),
        ] {
            self.peers[i].node.shutdown().await.unwrap();
            self.reopen(i, Some(fault)).await;
            // The first read finds the damage. It must not stay for good.
            let first = page(self);
            // An edited post did not take over the wrong text, so it is right
            // as soon as its entry is.
            if undone && first.as_ref().is_ok_and(|page| page.rows == before) {
                continue;
            }
            assert!(
                matches!(first, Err(lalia_node::WindowReadError::StoreIntegrity(_))),
                "a wrong text was shown: {first:?}, before {before:?}"
            );
            assert!(matches!(
                page(self).unwrap().status,
                ChatStatus::Preparing { .. }
            ));
            while self.peers[i].node.step_due(None).await.unwrap() {}
            // Reading again starts no further rebuild.
            for _ in 0..2 {
                let mut after = page(self).expect("a damaged view stays damaged").rows;
                if !cured {
                    let entry = match &after[at] {
                        WindowRow::NotShown { entry, .. } => *entry,
                        row => panic!("a wrong text was shown: {row:?}"),
                    };
                    assert_eq!(entry, Some((device, event_id)));
                    after[at] = before[at].clone();
                }
                assert_eq!(after, before);
            }
        }
        self.connect().await;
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
        self.connect().await;
        for leaf in 1..self.peers.len() {
            let ends = [0, leaf];
            let mut progress = Moves::new(ends.map(|j| &self.peers[j].node));
            loop {
                progress.seen();
                if SHARED.into_iter().all(|r| {
                    let open = ends.map(|j| ready(self, j, r));
                    self.refused(leaf, r, open)
                }) {
                    break;
                }
                progress.changed().await;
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
            let mut progress = Moves::new([&p.node]);
            while p.node.record(a, receipt.id).unwrap().is_none() {
                progress.changed().await;
            }
            p.model.leaver = person;
            p.model.apply(&Depart(by), Some(&event), &[], p.now);
            assert!(p.model.departed(Group, by));
        }
    }
}
