//! A writer goes missing with an unsent entry. Comparison is reversible;
//! admission, first receipt, installed keys and earned credit survive it.
use super::*;
use lalia_core::sync::Record;
use lalia_node::CommandRefusal;

pub(super) fn connected(prefix: &[Change]) -> bool {
    prefix.iter().fold(false, |up, change| match change {
        Change::Link => !up,
        Change::Full(_) => true,
        Change::Restart(0 | 1) | Change::Interrupt(..) | Change::WrapCut(..) => false,
        Change::SkippedTail(_)
        | Change::AddPeer(..)
        | Change::Roster(..)
        | Change::RemoveWriter(..)
        | Change::RestoreWriter(_)
        | Change::AwaitKey(..)
        | Change::Resume(..)
        | Change::RefreshRoster
        | Change::DamageWrap(..)
        | Change::RepairWrap(..)
        | Change::Private(..)
        | Change::Text(..)
        | Change::Confirm(..)
        | Change::Post(..)
        | Change::Clock(..)
        | Change::Restart(_)
        | Change::Work(_)
        | Change::Drain
        | Change::Fail(_)
        | Change::Outage(_)
        | Change::Idle
        | Change::Credit(_)
        | Change::Restore(_)
        | Change::Only(_)
        | Change::Tie(_)
        | Change::File(..)
        | Change::Play(..)
        | Change::TakeFiles(..)
        | Change::FileFault(..)
        | Change::UnreadFile(_)
        | Change::FileLimit(..)
        | Change::FreeRoom(..)
        | Change::OwnFile(..)
        | Change::LoseFiles(_)
        | Change::Overtake(_)
        | Change::Later(_)
        | Change::Click(_)
        | Change::Closing(_)
        | Change::Voice(..) => up,
    })
}

pub(super) fn draw(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    if !tc.draw(gs::booleans()) {
        return;
    }
    let coin = || usize::from(tc.draw(gs::booleans()));
    let third = changes
        .iter()
        .position(|c| matches!(c, Change::AddPeer(..)));
    let peers = if third.is_some() { 3 } else { 2 };
    let at = tc.draw(
        gs::integers::<usize>()
            .min_value(third.unwrap_or(0) + 1)
            .max_value(changes.len()),
    );
    let tail = changes.split_off(at);
    let up = connected(changes);
    if up {
        changes.push(Change::Link);
    }
    let i = if peers == 3 { 1 + coin() } else { 1 };
    let d = u8::try_from(i + 1).unwrap();
    let room = CHANNELS[coin()];
    changes.push(Change::Post(i, room));
    changes.push(Change::RemoveWriter(i, room));
    let who = || tc.draw(gs::integers::<usize>().max_value(peers - 1));
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(6)) {
        changes.push(match tc.draw(gs::integers::<u8>().max_value(5)) {
            0 => Change::Restart(who()),
            1 => Change::Drain,
            2 => Change::Post(0, CHANNELS[coin()]),
            3 => Change::Confirm(who(), PRIVATE[coin()], d),
            _ => Change::Work(who()),
        });
    }
    // A new key while absent must not reach the returning device until
    // someone actually confirms it. Keep the original schedule's Link state.
    let private = PRIVATE[coin()];
    // A search that is asked before the key comes has to find this message with
    // its next answer. The group is always the first chat that it looks into, so
    // there the message can be anything else too.
    changes.push(if private == Direct {
        Change::Text(0, private)
    } else {
        Change::Private(0, private)
    });
    changes.push(Change::Drain);
    if tc.draw(gs::booleans()) {
        changes.push(Change::Restart(i));
    }
    changes.push(Change::RestoreWriter(i));
    changes.push(Change::Drain);
    changes.push(Change::Link);
    changes.push(Change::AwaitKey(i, private));
    changes.push(Change::Confirm(0, private, d));
    changes.push(Change::Resume(i, private));
    // Prove the returned writer can actually sign again under a fresh key.
    changes.push(Change::Post(i, room));
    for j in 0..peers {
        if j != i {
            for r in PRIVATE {
                if (j, r) != (0, private) {
                    changes.push(Change::Confirm(j, r, d));
                }
            }
            if (i, j) == (2, 0) {
                // The removal ended the approval that joined the two devices
                // of this person. Each now waits for a click on the other.
                changes.push(Change::Confirm(j, Personal, d));
                changes.push(Change::Confirm(i, Personal, 1));
            }
        }
    }
    if tc.draw(gs::booleans()) {
        changes.extend([
            Change::Drain,
            Change::Link,
            Change::RefreshRoster,
            Change::DamageWrap(i, private),
            Change::Restart(i),
            Change::Link,
            Change::RepairWrap(i, private),
        ]);
    }
    if !up {
        changes.push(Change::Link);
    }
    changes.extend(tail);
}

impl History {
    // The removed device cannot learn either transition over its own
    // Link. Deliver the signed service heads to every disconnected node.
    pub(super) async fn service(&mut self, head: Head) {
        assert!(self.connected.is_none() && self.secondary.is_none());
        // A revoked giver stays listed, but its files will say Barred.
        if self.peers.iter().any(|p| {
            let old = &p.model.head;
            old.devices != head.devices || old.inactive != head.inactive
        }) {
            self.check_ways_with(BTreeSet::new());
        }
        for p in &mut self.peers {
            if p.model.head.version != head.version {
                p.hear(&head).await;
            }
            assert_eq!(p.node.trust().unwrap().roster().body_hash(), p.model.hash);
        }
        self.head = head;
        self.finish(&[]).await;
    }

    pub(super) fn last_post(&self, i: usize, r: Room) -> (EntryHash, EventId, Key) {
        let p = &self.peers[i];
        let post = *self.order.last().unwrap();
        let event = post.2;
        assert_eq!(post, (r, id(p.seed), event));
        let key = self.posts[&post].1;
        let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
        let record = self.features.record_of(p.message(event));
        let row = rows
            .iter()
            .find(|row| {
                row.signer == id(p.seed)
                    && p.node.record(r.a(), row.key.id()).unwrap().unwrap().event == Some(record)
            })
            .unwrap();
        (row.key.id(), event, key)
    }

    pub(super) async fn remove_writer(&mut self, i: usize, r: Room, totals: &mut Seen) {
        assert!(self.removed.is_empty());
        self.service(self.head.clone()).await;
        let d = self.peers[i].seed;
        let (hash, event, _) = self.last_post(i, r);
        self.unsent = Some((d, r, hash));
        for p in &mut self.peers {
            let trust = p.node.trust().unwrap();
            assert!(trust.rights(id(d), r.a()).writes);
            let fresh = p.node.record(r.a(), hash).unwrap();
            if p.seed == d {
                let fresh = fresh.unwrap();
                assert_eq!(
                    (fresh.status, fresh.event, fresh.delivered),
                    (
                        Status::Admitted,
                        Some(self.features.record_of(p.message(event))),
                        false
                    )
                );
                assert!(p.node.unconfirmed(r.a()).unwrap() > 0);
            } else {
                assert!(fresh.is_none());
            }
            // Freeze the real pre-removal evidence. Loss of an inclusion
            // must not erase a wrap, an attestation or its original origin.
            for room in p.rooms() {
                let (_, ready, rows) = p.node.inclusion_page(room.a(), 0, 1000).unwrap();
                assert!(ready);
                for row in rows {
                    let h = row.key.id();
                    let saved = p.node.record(room.a(), h).unwrap().unwrap();
                    let original = &self.originals[&(room, h)];
                    assert_eq!(saved.raw, original.env.as_bytes());
                    assert_eq!(saved.signer, original.env.signer);
                    let by = share::device(saved.signer);
                    if saved.kind == Kind::Attestation {
                        p.model.witnesses.insert((room, by));
                    }
                    if original.wrap.is_some() {
                        p.model.save(
                            room,
                            by,
                            original.wrap,
                            original.env.clone(),
                            row.origin,
                            p.now,
                        );
                    }
                    if by == d {
                        assert_eq!(saved.sequence, Some(row.sequence));
                        assert!(self.removed.insert((p.seed, room, h), saved).is_none());
                    }
                }
            }
        }
        let credited = self.before_revocation(i);
        self.service(self.head.next().with(d, Missing)).await;
        for entry in credited {
            entry.after_revocation(&self.peers, i, &mut self.credit);
        }
        let writer = &self.peers[i];
        for p in &self.peers {
            let trust = p.node.trust().unwrap();
            assert!(!trust.roster().is_known_device(id(d)));
            assert!(!trust.rights(id(d), r.a()).writes);
            assert!(p.model.spent.contains(&d));
            if p.seed != d {
                for room in ROOMS {
                    assert_eq!(trust.session(id(d), room.a()), SyncScope::None);
                }
                for (from, to) in [(writer, p), (p, writer)] {
                    let ending = link::Route::rejected(&from.node, &to.node).await;
                    let met = ["heard out", "met an old Link that ends"];
                    totals.count(format!("removed device {}", met[usize::from(ending)]));
                }
            }
        }
        let n = &writer.node;
        assert!(!n.inclusion_page(r.a(), 0, 1).unwrap().1);
        let request = CommandRequest {
            chat: r.a(),
            action_id: "removed".into(),
            explicit_event_id: Some(seed_event(u64::MAX)),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::native("denied".into(), None),
        };
        let before = n.inclusion_page(r.a(), 0, 1).unwrap().0;
        assert!(matches!(
            n.command::<ChatFeature>(request).await.unwrap(),
            CommandOutcome::Refused(CommandRefusal::NoAccess)
        ));
        assert_eq!(n.inclusion_page(r.a(), 0, 1).unwrap().0, before);
        assert!(!n.record(r.a(), hash).unwrap().unwrap().delivered);
        eprintln!(
            "peer-loss signer={d} room={r:?} unsent={hash:?} held={}",
            self.removed.len()
        );
        totals.count("rosters");
        totals.count(seen::WRITER_LOSSES);
    }

    pub(super) fn check_inclusion(
        &self,
        p: &Peer,
        r: Room,
        high: i64,
        ready: bool,
        len: usize,
        accepted: &BTreeSet<(DeviceId, EventId)>,
    ) {
        if let Some((d, room, h)) = self.unsent
            && room == r
            && !p.model.head.listed(d)
        {
            let saved = p.node.record(r.a(), h).unwrap();
            if p.seed == d {
                assert!(!saved.unwrap().delivered);
                assert!(p.node.unconfirmed(r.a()).unwrap() > 0);
            } else {
                assert!(saved.is_none());
            }
        }
        let mut holes = usize::from(
            self.damaged
                .as_ref()
                .is_some_and(|w| (w.local, w.room) == (p.seed, r)),
        );
        // Damaged own entries lost their sequence. Their repair got a new one.
        holes += usize::from(self.credit.damaged == Some((p.seed, r)));
        holes += self.quiet.holes.get(&(p.seed, r)).copied().unwrap_or(0);
        for (&(local, room, h), old) in &self.removed {
            if (local, room) != (p.seed, r) {
                continue;
            }
            let row = p.node.record(r.a(), h).unwrap().unwrap();
            self.original(r, h, &row);
            assert_eq!(
                (row.event, row.author_seq, row.key_id),
                (old.event, old.author_seq, old.key_id)
            );
            assert!(!old.delivered || row.delivered);
            if old.status == Status::Admitted {
                assert_eq!(row.status, Status::Admitted);
                let all = self.features.messages(old.event.unwrap());
                assert!(all.iter().all(|&e| accepted.contains(&(old.signer, e))));
            }
            let listed = p.model.head.listed(share::device(old.signer));
            if !listed && old.kind == Kind::Entry {
                assert_eq!((row.status, row.charge), (old.status, old.charge));
            }
            if ready {
                assert_eq!(row.sequence.is_some(), listed);
            }
            if row.sequence != old.sequence {
                holes += 1;
                assert!(row.origin.is_none());
                if let Some(seq) = row.sequence {
                    assert!(listed && seq > self.before_relist[&(local, room)]);
                }
            } else {
                assert!(!listed);
                assert_eq!(row.origin, old.origin);
            }
        }
        assert_eq!(usize::try_from(high).unwrap(), len + holes);
    }

    pub(super) async fn restore_writer(&mut self, i: usize, totals: &mut Seen) {
        let d = self.peers[i].seed;
        for p in &self.peers {
            for r in ROOMS {
                let (high, ready, _) = p.node.inclusion_page(r.a(), 0, 1).unwrap();
                assert!(ready);
                assert!(self.before_relist.insert((p.seed, r), high).is_none());
                assert!(!p.node.trust().unwrap().rights(id(d), r.a()).writes);
            }
        }
        for (&(local, r, h), old) in &self.removed {
            let p = &self.peers[self.index(local)];
            let row = p.node.record(r.a(), h).unwrap().unwrap();
            assert_eq!(
                (row.sequence, row.origin, row.status),
                (None, None, old.status)
            );
            if old.kind == Kind::Wrap {
                assert!(row.charge > 0);
            }
        }
        // It has records in this room, which must be listed again first.
        let (kind, waits) = match d {
            2 => (Member(2), Direct),
            profile::BRIDGE => (Bridge, Bridged),
            _ => (Approved(1, 1), Direct),
        };
        self.service(self.head.next().with(d, kind)).await;
        for p in &self.peers {
            let trust = p.node.trust().unwrap();
            for r in ROOMS.into_iter().filter(|&r| p.model.reads(r, d)) {
                let rights = trust.rights(id(d), r.a());
                assert!(rights.reads && rights.writes);
                if r.private() && p.seed != d && p.model.reads(r, p.seed) {
                    assert!(p.node.readers(r.a()).unwrap().waiting.contains(&id(d)));
                }
            }
        }
        assert!(
            !self.peers[i]
                .node
                .inclusion_page(waits.a(), 0, 1)
                .unwrap()
                .1
        );
        totals.count("rosters");
        totals.count(seen::WRITER_REGAINS);
    }

    async fn received(&self, i: usize, r: Room, h: EntryHash) -> Record {
        let n = &self.peers[i].node;
        let mut progress = Moves::new([n]);
        loop {
            progress.seen();
            if let Some(row) = n.record(r.a(), h).unwrap() {
                self.original(r, h, &row);
                assert_eq!(row.origin.unwrap().peer, id(1));
                return row;
            }
            progress.changed().await;
        }
    }

    fn waiting_entry(
        &self,
        i: usize,
        r: Room,
        h: EntryHash,
        e: EventId,
        k: Key,
        installed: bool,
    ) -> Record {
        let p = &self.peers[i];
        let a = r.a();
        let row = p.node.record(a, h).unwrap().unwrap();
        self.original(r, h, &row);
        assert_eq!(
            (row.kind, row.signer, row.event, row.key_id, row.status),
            (
                Kind::Entry,
                id(k.0),
                Some(e),
                Some(self.keys[&(r, k)]),
                Status::Key
            )
        );
        let snap = p.node.observe_snapshot().unwrap();
        assert_eq!(
            self.installed(&snap.key_book().unwrap())
                .contains_key(&(r, k)),
            installed
        );
        assert!(!snap.accepted_ids(a, 1000).unwrap().contains(&(id(k.0), e)));
        assert!(p.node.waiting(a, None).unwrap().is_empty());
        row
    }

    pub(super) async fn await_key(&self, i: usize, r: Room) {
        let (h, e, k) = self.last_post(0, r);
        let d = self.peers[i].seed;
        assert!(
            self.peers[0]
                .node
                .readers(r.a())
                .unwrap()
                .waiting
                .contains(&id(d))
        );
        assert!(!self.originals.iter().any(|(&(room, _), o)| {
            room == r && o.wrap.is_some_and(|w| w.to == d && w.key == k)
        }));
        self.received(i, r, h).await;
        self.waiting_entry(i, r, h, e, k, false);
        // The outstanding entry must coexist with a complete Full walk.
        // Thus the new wrap can only arrive on the subsequent push.
        for (j, remote) in [(0, d), (i, 1)] {
            let n = &self.peers[j].node;
            let mut progress = Moves::new([n]);
            while !n.inspect_sync(|keeper, trust, _, pairs| {
                assert_eq!(trust.session(id(remote), r.a()), SyncScope::Full);
                pairs
                    .get(&(id(remote), r.a()))
                    .is_some_and(|pair| pair.in_sync(keeper, trust))
            }) {
                progress.changed().await;
            }
        }
    }

    pub(super) async fn resume(&mut self, i: usize, r: Room, t: &mut Trace) -> damage::Witness {
        let (h, e, k) = self.last_post(0, r);
        let d = self.peers[i].seed;
        let key = self.keys[&(r, k)];
        let before = self.waiting_entry(i, r, h, e, k, false);
        let nodes = [i, 0].map(|i| &self.peers[i].node);
        let late = search::Late::ask(nodes[0], nodes[1], r.a(), (id(k.0), e));
        let need = (id(d), id(k.0), key);
        assert!(
            self.owed(&self.view(&self.peers[0], r, i64::MAX), r)
                .contains(&need)
        );
        self.finish(&[0]).await;
        let mut matches = self.originals.iter().filter_map(|(&(room, hash), o)| {
            (room == r && o.wrap.is_some_and(|w| w.by == 1 && w.to == d && w.key == k))
                .then_some(hash)
        });
        let wrap = matches.next().unwrap();
        assert!(matches.next().is_none());
        let saved = self.received(i, r, wrap).await;
        let traffic = if i == 1 {
            &self.traffic
        } else {
            &self.secondary_traffic
        };
        assert!(traffic.lock().unwrap().pushed(saved.origin.unwrap(), wrap));
        assert_eq!((saved.kind, saved.status), (Kind::Wrap, Status::Control));
        assert_eq!(
            (
                saved.recipient.unwrap(),
                saved.sender.unwrap(),
                saved.key_id.unwrap()
            ),
            need
        );
        let after = self.waiting_entry(i, r, h, e, k, false);
        assert_eq!(
            (before.sequence, before.origin),
            (after.sequence, after.origin)
        );
        Self::check_waiter(&self.peers[i], r, id(k.0), key, wrap, JobKind::Wraps);
        t.observed("S", "share.wait", "key", "wrapStored", "key");
        while !self.peers[i].model.keys.contains_key(&(r, k)) {
            assert!(self.step(i).await);
        }
        self.waiting_entry(i, r, h, e, k, true);
        Self::check_waiter(&self.peers[i], r, id(k.0), key, h, JobKind::Recheck);
        while self.peers[i].node.record(r.a(), h).unwrap().unwrap().status == Status::Key {
            assert!(self.step(i).await);
        }
        let p = &self.peers[i];
        let admitted = p.node.record(r.a(), h).unwrap().unwrap();
        self.original(r, h, &admitted);
        assert_eq!(
            (
                admitted.sequence,
                admitted.origin,
                admitted.event,
                admitted.key_id,
                admitted.status
            ),
            (
                before.sequence,
                before.origin,
                Some(e),
                Some(key),
                Status::Admitted
            )
        );
        assert!(
            p.node
                .observe_snapshot()
                .unwrap()
                .accepted_ids(r.a(), 1000)
                .unwrap()
                .contains(&(id(k.0), e))
        );
        if let Some(late) = late {
            late.go_on(&p.node, &self.features.seen);
        }
        let witness = damage::Witness {
            local: d,
            room: r,
            key: k,
            entry: h,
            event: e,
            wrap,
            origin: saved.origin.unwrap(),
            sequence: saved.sequence.unwrap(),
        };
        let intact = witness.check(self, i);
        self.original(r, wrap, &intact);
        assert_eq!(
            (intact.damage, intact.sequence, intact.origin),
            (None, saved.sequence, saved.origin)
        );
        t.observed("S", "share.wait", "key", "installAndRecheck", "admitted");
        eprintln!(
            "peer-resume peer={d} room={r:?} sender={} key={key:?} entry={h:?} wrap={wrap:?}",
            k.0
        );
        witness
    }
}
