//! Settle some Links of the hub while its other devices stay offline or
//! keep saved work back. `History::drain` needs every device on a Link.
use super::*;
use lalia_node::sync::Class;

// The scope both devices negotiate, from the model of one of them.
pub(super) fn scope(m: &Model, r: Room, pair: [u8; 2]) -> SyncScope {
    let own = |d: u8| {
        if !m.available(r) || !m.head.active(d) {
            SyncScope::None
        } else if m.reads(r, d) || m.head.kind(d) == Blind {
            SyncScope::Full
        } else if m.departed(r, d) {
            SyncScope::Controls
        } else {
            SyncScope::None
        }
    };
    own(pair[0]).min(own(pair[1]))
}

impl History {
    pub(super) fn helper(&self) -> bool {
        self.head.kind(1) == Blind
    }

    pub(super) fn wire_of(&self, leaf: usize) -> &Arc<Mutex<link::Traffic>> {
        if leaf == 1 {
            &self.traffic
        } else {
            &self.secondary_traffic
        }
    }

    pub(super) fn held(&self, i: usize, r: Room, hash: EntryHash) -> bool {
        self.peers[i].node.record(r.a(), hash).unwrap().is_some()
    }

    // A learned DM asks this device for its own attestation. It is the one
    // job whose output `step` does not know.
    pub(super) async fn work(&mut self, i: usize) -> bool {
        for r in PRIVATE {
            let p = &self.peers[i];
            if !p.node.trust().unwrap().needs_attestation(r.a()) {
                continue;
            }
            while p.node.trust().unwrap().needs_attestation(r.a()) {
                // A peer can return a lost attestation before this runs.
                p.node.step_due(Some(Class::Attest)).await.unwrap();
            }
            self.attested(i, r);
            return true;
        }
        self.step(i).await
    }

    pub(super) fn attested(&mut self, i: usize, r: Room) {
        let p = &mut self.peers[i];
        let attestation = trust::sign_attestation(&seed_sk(p.seed), r.a()).unwrap();
        let hash = entry_envelope_hash(&attestation);
        let saved = p.node.record(r.a(), hash).unwrap().unwrap();
        assert_eq!((saved.kind, saved.damage), (Kind::Attestation, None));
        p.model.witnesses.insert((r, p.seed));
        self.originals
            .entry((r, hash))
            .or_insert_with(|| share::Original::attestation(attestation));
    }

    fn edge_current(&self, leaf: usize) -> bool {
        let seeds = [0, leaf].map(|i| self.peers[i].seed);
        let clean = [0, leaf].into_iter().all(|i| {
            let n = &self.peers[i].node;
            assert!(n.stalled_work().is_empty());
            n.live_streams().values().all(|&(_, dirty)| !dirty)
        });
        clean
            && ROOMS.into_iter().all(|r| {
                let mut same = true;
                for (i, j) in [(0, leaf), (leaf, 0)] {
                    let (p, remote) = (&self.peers[i], id(self.peers[j].seed));
                    same &= p.node.inspect_sync(|keeper, trust, _, pairs| {
                        let needed = trust.session(remote, r.a());
                        assert_eq!(needed, scope(&p.model, r, seeds));
                        needed == SyncScope::None
                            || pairs
                                .get(&(remote, r.a()))
                                .is_some_and(|pair| pair.in_sync(keeper, trust))
                    });
                }
                if !same {
                    return self.refusing(leaf, r);
                }
                scope(&self.peers[0].model, r, seeds) != SyncScope::Full
                    || self.originals.keys().all(|&(room, hash)| {
                        room != r || self.held(0, r, hash) == self.held(leaf, r, hash)
                    })
            })
    }

    // Devices in `idle` keep their saved jobs but still answer their Links.
    pub(super) async fn settle_edges(&mut self, leaves: &[usize], idle: &[usize]) {
        let active: Vec<_> = std::iter::once(0).chain(leaves.iter().copied()).collect();
        let mut nodes: Vec<_> = active
            .iter()
            .map(|&i| self.peers[i].node.watch_progress())
            .collect();
        let mut wires: Vec<_> = leaves
            .iter()
            .map(|&j| self.wire_of(j).lock().unwrap().reads.subscribe())
            .collect();
        loop {
            for watch in nodes.iter_mut().chain(&mut wires) {
                watch.borrow_and_update();
            }
            let mut advanced = false;
            for &i in &active {
                if !idle.contains(&i) {
                    advanced |= self.work(i).await;
                }
            }
            if advanced {
                continue;
            }
            if leaves.iter().all(|&j| self.edge_current(j))
                && nodes.iter().all(|watch| !watch.has_changed().unwrap())
            {
                return;
            }
            for &i in &active {
                for r in SHARED {
                    self.check_transfer(i, r);
                }
            }
            changed(nodes.iter_mut().chain(&mut wires)).await;
        }
    }
}

// Resolve on the first change of any of these channels.
pub(super) async fn changed(watches: impl Iterator<Item = &mut tokio::sync::watch::Receiver<()>>) {
    let mut waits: Vec<_> = watches.map(|watch| Box::pin(watch.changed())).collect();
    std::future::poll_fn(|cx| {
        let ready = waits.iter_mut().any(|wait| match wait.as_mut().poll(cx) {
            std::task::Poll::Ready(result) => {
                result.unwrap();
                true
            }
            std::task::Poll::Pending => false,
        });
        if ready {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
}
