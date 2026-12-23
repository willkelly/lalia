//! Lose the Link while receiving the second wrap of a new sender key.
//! The stream commits only whole Records frames, never a batch prefix.
use super::*;
use lalia_proto::sync::{Outcome, T};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Walk,
    Push,
}

impl History {
    pub(super) async fn receive_prefix(
        &mut self,
        i: usize,
        r: Room,
        position: usize,
        t: &mut Trace,
    ) -> link::Prefix {
        let push = self.connected.is_some();
        if !push {
            self.connect(t).await;
        }
        let cut = self.connected.take().unwrap();
        let mut progress = self.peers[i].node.watch_progress();
        while !cut.is_cancelled() {
            progress.borrow_and_update();
            self.check_transfer(i, r);
            tokio::select! {
                _ = cut.cancelled() => break,
                result = progress.changed() => result.unwrap(),
            }
        }
        for p in &self.peers[..2] {
            p.unlinked(p.remote()).await;
        }
        let prefix = self.traffic.lock().unwrap().prefix.take().unwrap();
        assert_eq!(prefix.len, link::prefix_len(position, prefix.frame));
        assert!(prefix.len > 0 && prefix.len < prefix.frame);
        assert_eq!(prefix.push, push);
        prefix
    }

    // A blocked Ack prevents the reverse push from scanning. Hold one
    // batch back at the sender, then block its answer while the receiver
    // commits its first local wraps. Leave room for one wrap or none.
    async fn fill_page(
        &mut self,
        backlog: usize,
        r: Room,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) -> usize {
        self.connect(t).await;
        self.drain(first).await;
        let low = usize::from(id(1) > id(2));
        let high = 1 - low;
        let node = self.peers[low].node.clone();
        let reverse = self.peers[high].node.clone();
        let a = r.a();
        let before = node.live_streams();
        let other = reverse.live_streams();
        let mut forward = before.clone();
        let mut back = other.clone();
        let key = (reverse.device_id(), a);
        forward.get_mut(&key).unwrap().1 = true;
        let rev = (node.device_id(), a);
        back.get_mut(&rev).unwrap().1 = true;
        let session = before[&key].0.id;
        assert_eq!(
            other[&rev].0.id,
            Session {
                peer: node.device_id(),
                ..session
            }
        );
        let mut acks = self.traffic.lock().unwrap().hold_acks(session);
        let check = |acks: Vec<lalia_proto::sync::Ack>, after: i64, count: usize| {
            let (end, _, rows) = reverse.inclusion_page(a, after, T).unwrap();
            assert_eq!(rows.len(), count);
            assert_eq!(end, after + i64::try_from(count).unwrap());
            assert_eq!(acks.len(), count);
            for (ack, row) in acks.iter().zip(rows) {
                assert_eq!(row.origin, Some(other[&rev].0.id));
                assert_eq!((ack.id, ack.outcome), (row.key.id(), Outcome::Stored));
            }
            assert_eq!(node.live_streams(), forward);
            assert_eq!(reverse.live_streams(), back);
            end
        };
        assert_eq!(node.inclusion_page(a, 0, 1).unwrap().0, 0);
        assert_eq!(reverse.inclusion_page(a, 0, 1).unwrap().0, 0);
        self.post(low, r, totals).await;
        let end = check(acks.recv().await.unwrap(), 0, 3);
        assert_eq!(node.inclusion_page(a, 0, 1).unwrap().0, end);
        assert_eq!(node.unconfirmed(a).unwrap(), 1);
        t.observed("N", "queue", "idle", "commit", "draining");
        self.traffic.lock().unwrap().release_ack(false);
        self.drain(first).await;
        assert_eq!(node.live_streams(), before);
        assert_eq!(reverse.live_streams(), other);
        assert_eq!(node.inclusion_page(a, 0, 1).unwrap().0, end);
        t.observed("N", "queue", "draining", "caughtUp", "idle");
        self.post(low, r, totals).await;
        let end = check(acks.recv().await.unwrap(), end, 1);
        assert_eq!(node.inclusion_page(a, 0, 1).unwrap().0, end);
        t.observed("N", "queue", "idle", "commitAfterRetire", "draining");
        for seq in 1..=backlog {
            self.post(low, r, totals).await;
            assert_eq!(node.live_streams(), forward);
            assert_eq!(reverse.live_streams(), back);
            assert_eq!(
                node.inclusion_page(a, 0, 1).unwrap().0,
                end + i64::try_from(seq).unwrap()
            );
            assert_eq!(reverse.inclusion_page(a, 0, 1).unwrap().0, end);
            t.observed("N", "queue", "draining", "commitBeforeRetire", "draining");
        }
        self.traffic.lock().unwrap().release_ack(false);
        let end = check(acks.recv().await.unwrap(), end, backlog);
        self.post(high, r, totals).await;
        assert_eq!(reverse.live_streams(), back);
        assert_eq!(reverse.inclusion_page(a, 0, 1).unwrap().0, end + 3);
        assert_eq!(node.live_streams(), forward);
        high
    }

    pub(super) async fn skipped_tail(
        &mut self,
        r: Room,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        let i = self.fill_page(T, r, first, t, totals).await;
        let writer = &self.peers[i];
        let reader = &self.peers[1 - i];
        let a = r.a();
        let before = writer.node.live_streams();
        let other = reader.node.live_streams();
        let (binding, dirty) = before[&(writer.remote(), a)];
        let (remote, pending) = other[&(reader.remote(), a)];
        assert!(dirty && pending);
        let (end, _, skipped) = writer.node.inclusion_page(a, 4, T).unwrap();
        assert_eq!(skipped.len(), T);
        assert!(skipped.iter().all(|row| row.origin == Some(binding.id)));
        let cursor = skipped.last().unwrap().sequence;
        assert_eq!(cursor, 4 + i64::try_from(T).unwrap());
        assert_eq!(end, cursor + 3);
        let (_, _, tail) = writer.node.inclusion_page(a, cursor, T).unwrap();
        assert_eq!(tail.len(), 3);
        for row in &tail {
            assert_eq!(row.origin, None);
            assert!(reader.node.record(a, row.key.id()).unwrap().is_none());
        }
        // Hold the answer in the opposite direction. No store work, new
        // post or reconnect can wake the writer between these two pages.
        let mut answers = {
            let mut traffic = self.traffic.lock().unwrap();
            traffic.release_ack(true);
            traffic.hold_acks(binding.id)
        };
        let acks = answers.recv().await.unwrap();
        assert_eq!(acks.len(), tail.len());
        let (high, _, arrived) = reader.node.inclusion_page(a, cursor, T).unwrap();
        assert_eq!(high, end);
        assert_eq!(arrived.len(), tail.len());
        for ((ack, sent), received) in acks.iter().zip(&tail).zip(arrived) {
            assert_eq!((ack.id, ack.outcome), (sent.key.id(), Outcome::Stored));
            assert_eq!((received.key, received.origin), (sent.key, Some(remote.id)));
            let row = reader.node.record(a, ack.id).unwrap().unwrap();
            self.original(r, ack.id, &row);
        }
        assert_eq!(writer.node.inclusion_page(a, 0, 1).unwrap().0, end);
        assert_eq!(writer.node.live_streams(), before);
        assert_eq!(reader.node.live_streams(), other);
        assert_eq!(writer.node.unconfirmed(a).unwrap(), 1);
        // Check the matching driver's actual two scans after detachment.
        self.peers[i].wiring.tail = Some(wire_push::Tail(binding, skipped, tail));
        self.traffic.lock().unwrap().release_ack(true);
        self.drain(first).await;
        self.disconnect(t).await;
    }

    fn wraps(&self, i: usize, r: Room, mode: Mode) -> [(EntryHash, DeviceId); 2] {
        let p = &self.peers[i];
        let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
        let mut wraps: Vec<_> = rows
            .iter()
            .filter(|row| row.origin.is_none())
            .filter_map(|row| {
                let hash = row.key.id();
                let record = p.node.record(r.a(), hash).unwrap().unwrap();
                record.recipient.map(|to| (hash, to))
            })
            .collect();
        if mode == Mode::Walk {
            wraps.sort_by_key(|&(hash, _)| std::cmp::Reverse(hash));
        }
        wraps.try_into().unwrap()
    }

    pub(super) async fn wrap_cut(
        &mut self,
        mode: Mode,
        r: Room,
        position: usize,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        assert!(self.posts.is_empty() && self.connected.is_none());
        let i = match mode {
            Mode::Push => self.fill_page(T - 1, r, first, t, totals).await,
            Mode::Walk => {
                self.post(first, r, totals).await;
                self.post(1 - first, r, totals).await;
                // A key from the other writer between these two hashes
                // forces a turn in the merge. Prefer a split that delivers
                // the recipient wrap first. Keep every other draw too.
                let wraps = [self.wraps(0, r, mode), self.wraps(1, r, mode)];
                [1 - first, first]
                    .into_iter()
                    .max_by_key(|&side| {
                        let [(hi, to), (lo, _)] = wraps[side];
                        let split = wraps[1 - side].iter().any(|&(k, _)| lo < k && k < hi);
                        (split, to == self.peers[side].remote())
                    })
                    .unwrap()
            }
        };
        let [(earlier, to), (target, _)] = self.wraps(i, r, mode);
        self.traffic
            .lock()
            .unwrap()
            .arm(link::Target::Wrap(target), position);
        if mode == Mode::Push {
            self.traffic.lock().unwrap().release_ack(true);
        }
        let prefix = self.receive_prefix(i, r, position, t).await;
        assert_eq!((prefix.hash, prefix.push), (target, mode == Mode::Push));
        let receiver = 1 - i;
        let p = &self.peers[receiver];
        let reader = id(p.seed);
        let sender = p.remote();
        let a = r.a();
        let key = self.keys[&(r, Key(self.peers[i].seed, 0))];
        let together = prefix.batch.contains(&earlier);
        if mode == Mode::Push {
            assert!(!together, "the skipped page must end at the first wrap");
        }
        let held = p.node.record(a, earlier).unwrap();
        assert_eq!(held.is_none(), together);
        if let Some(row) = held {
            self.original(r, earlier, &row);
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
                    Some(to),
                    Some(key)
                )
            );
            assert_eq!(row.origin.unwrap().peer, sender);
        }
        for &hash in &prefix.batch {
            assert!(p.node.record(a, hash).unwrap().is_none());
            assert!(
                !self.peers[i]
                    .node
                    .record(a, hash)
                    .unwrap()
                    .unwrap()
                    .delivered
            );
        }
        let installed = |p: &Peer| {
            p.node
                .observe_snapshot()
                .unwrap()
                .key_book()
                .unwrap()
                .keys
                .into_iter()
                .filter(|k| k.audience_id == a)
                .map(|k| (r, k.sender_device))
                .collect::<BTreeSet<_>>()
        };
        assert!(!installed(p).contains(&(r, sender)));
        let reached = !together && to == reader;
        let before = self.shared;
        let mut saw_install = false;
        while self.step(receiver).await {
            let p = &self.peers[receiver];
            let keys = installed(p);
            if !saw_install && keys.contains(&(r, sender)) {
                assert!(reached);
                assert_eq!(self.shared, before);
                let high = p.node.inclusion_page(a, 0, 1).unwrap().0;
                assert_eq!(
                    self.owed(&self.view(p, r, high), r),
                    BTreeSet::from([(sender, sender, key)])
                );
                saw_install = true;
            }
        }
        assert_eq!(saw_install, reached);
        assert_eq!(self.shared - before, usize::from(reached));
        let p = &self.peers[receiver];
        assert!(self.owed(&self.view(p, r, i64::MAX), r).is_empty());
        assert!(p.node.record(a, target).unwrap().is_none());
        eprintln!(
            "peer-wrap mode={mode:?} room={r:?} reader={} len={} frame={} together={together} recipient_first={} installed={saw_install} shared={}",
            p.seed,
            prefix.len,
            prefix.frame,
            to == reader,
            self.shared - before
        );
        match (mode, reached) {
            (Mode::Push, true) => totals.push_split += 1,
            (Mode::Push, false) => totals.push_missed += 1,
            (Mode::Walk, true) => totals.walk_split += 1,
            (Mode::Walk, false) => totals.walk_missed += 1,
        }
    }
}
