//! Bind nondeterministic signed originals only after checking the signer,
//! the recipient's opening and the complete set of locally owed tuples.
use super::*;
use lalia_core::sync::Record;
use lalia_proto::sender_keys::open_key_wrap;

pub(super) fn device(d: DeviceId) -> u8 {
    DEVICES.into_iter().find(|&s| id(s) == d).unwrap()
}

// A command can run between two remote commits. Preserve the effective
// wrap edges in that exact prefix for the independent offline recount.
pub(super) fn evidence(view: &Model, r: Room, action: &str) {
    let edges: BTreeSet<_> = view
        .effective(r)
        .map(|(_, w)| (w.by, w.key.0, w.to))
        .collect();
    eprintln!(
        "peer-edges local={} room={r:?} action={action} {edges:?}",
        view.local
    );
}

pub(super) struct Original {
    pub(super) env: SignedEnvelope,
    pub(super) wrap: Option<Wrap>,
    pub(super) shared: bool,
    // The signer keeps what a command wrote at the command's own time.
    pub(super) stamp: Option<i64>,
}

impl Original {
    pub(super) fn attestation(env: SignedEnvelope) -> Self {
        Self {
            env,
            wrap: None,
            shared: false,
            stamp: None,
        }
    }

    pub(super) fn local(r: Room, hash: EntryHash, p: &Peer, row: &Record, symbol: Key) -> Self {
        let env = SignedEnvelope::from_bytes(&row.raw).unwrap();
        assert_eq!(entry_envelope_hash(&env), hash);
        assert_eq!(
            (row.signer, env.signer, row.origin),
            (id(p.seed), id(p.seed), None)
        );
        let wrap = if row.kind == Kind::Wrap {
            assert_eq!(row.status, Status::Control);
            let recipient = row.recipient.unwrap();
            let to = device(recipient);
            let (body, key) = open_key_wrap(&seed_enc(to), recipient, &env).unwrap();
            assert_eq!((body.network_id, body.audience_id), (network(), r.a()));
            assert_eq!(
                (body.recipient_device, body.sender_device, body.key_id),
                (recipient, row.sender.unwrap(), row.key_id.unwrap())
            );
            assert_eq!(key.key_id(), body.key_id);
            assert_eq!(id(symbol.0), body.sender_device);
            Some(Wrap::new(p.seed, to, symbol, 0))
        } else {
            assert_eq!(row.kind, Kind::Entry);
            None
        };
        Self {
            env,
            wrap,
            shared: false,
            stamp: None,
        }
    }

    /// A Wrap that a Share job signed, not a command.
    pub(super) fn shared(r: Room, hash: EntryHash, p: &Peer, row: &Record, symbol: Key) -> Self {
        assert_eq!((row.kind, row.status), (Kind::Wrap, Status::Control));
        Self {
            shared: true,
            ..Self::local(r, hash, p, row, symbol)
        }
    }
}

impl History {
    pub(super) fn account(&self, totals: &Seen, start: &Seen) {
        let mut relay = 0;
        let mut shares = 0;
        let mut entries = 0;
        for p in &self.peers {
            let mut attestations = 0;
            let mut posts = 0;
            let mut command = 0;
            let mut share = 0;
            for (&(r, _), original) in self
                .originals
                .iter()
                .filter(|(_, o)| o.env.signer == id(p.seed))
            {
                // What one leaf wrote reaches the other one over the hub.
                let other = |q: &&Peer| q.seed != 1 && q.seed != p.seed;
                let reads = |q: &Peer| q.model.reads(r, q.seed);
                relay +=
                    usize::from(p.seed != 1 && self.peers.iter().find(other).is_some_and(reads));
                if original.shared {
                    assert!(original.wrap.is_some());
                    share += 1;
                } else if original.wrap.is_some() {
                    command += 1;
                } else if original.env.domain == trust::DOMAIN_ATTESTATION {
                    attestations += 1;
                } else {
                    assert_eq!(original.env.domain, lalia_proto::sync_gate::DOMAIN_ENTRY);
                    posts += 1;
                }
            }
            let private = if p.seed == profile::BRIDGE {
                0
            } else {
                PRIVATE.len()
            };
            assert_eq!(attestations, private);
            shares += share;
            entries += posts;
            eprintln!(
                "peer-originals signer={} attestations={attestations} entries={posts} command_wraps={command} share_wraps={share}",
                p.seed
            );
        }
        assert_eq!(shares, self.shared);
        let (resent, dropped) = (self.restored.resent, self.restored.dropped);
        let beside = self.features.beside();
        assert_eq!(entries, self.posts.len() + resent - dropped - beside);
        let since = |cell| totals.of(cell) - start.of(cell);
        let (confirmations, rotations, walk, push, relayed) = (
            since(seen::CONFIRMATIONS),
            since(seen::ROTATIONS),
            since(seen::WALK),
            since(seen::PUSH),
            since(seen::RELAYED),
        );
        let others = |r| {
            self.peers
                .iter()
                .filter(|p| p.model.reads(r, p.seed))
                .count()
                - 1
        };
        let expected: usize = self.originals.keys().map(|&(r, _)| others(r)).sum();
        assert_eq!(walk + push + since(seen::LEARNED), expected);
        assert_eq!(relay, relayed + since(seen::LEARNED_RELAYS));
        assert_eq!(entries, since(seen::POSTS) - dropped);
        let losses = usize::from(self.unsent.is_some()) + self.restored.unsent;
        assert_eq!(since(seen::WRITER_LOSSES), losses);
        assert_eq!(since(seen::WRITER_REGAINS), losses);
        let damaged = usize::from(self.damaged.is_some()) + self.restored.damaged;
        assert_eq!(since(seen::DAMAGED_WRAPS), damaged);
        assert_eq!(since(seen::REPAIRED_WRAPS), damaged);
        if let Some((d, r, h)) = self.unsent {
            let writer = &self.peers[self.index(d)];
            assert!(writer.node.record(r.a(), h).unwrap().unwrap().delivered);
        }
        assert_eq!(
            rotations,
            self.keys.keys().filter(|(_, k)| k.1 != 0).count()
        );
        eprintln!(
            "peer-account peers={} confirmations={confirmations} rotations={rotations} walk={walk} push={push} relayed={relayed}",
            self.peers.len()
        );
    }

    // A symbol names the sender and the generation of its outbound key.
    // Random ids are bound only by the first command of that generation.
    fn symbol(&self, r: Room, sender: DeviceId, key: KeyId) -> Key {
        self.bound(r, sender, key).expect("unknown sender key")
    }

    pub(super) fn bound(&self, r: Room, sender: DeviceId, key: KeyId) -> Option<Key> {
        self.keys.iter().find_map(|(&(room, k), &bound)| {
            (room == r && id(k.0) == sender && bound == key).then_some(k)
        })
    }

    pub(super) fn installed(&self, book: &PersistedKeyBook) -> BTreeMap<(Room, Key), bool> {
        let mut keys = BTreeMap::new();
        for k in &book.keys {
            let r = ROOMS.into_iter().find(|r| r.a() == k.audience_id).unwrap();
            let symbol = self.symbol(r, k.sender_device, k.key_id);
            assert_eq!(SymmetricKey::from_bytes(*k.key_bytes).key_id(), k.key_id);
            assert!(keys.insert((r, symbol), k.is_outbound).is_none());
        }
        keys
    }

    pub(super) fn original(&self, r: Room, hash: EntryHash, row: &Record) -> &Original {
        let Some(original) = self.originals.get(&(r, hash)) else {
            panic!(
                "unknown original {r:?} {hash:?}: kind={:?} signer={:?} origin={:?} tuple={:?} status={:?}",
                row.kind,
                row.signer,
                row.origin,
                (row.recipient, row.sender, row.key_id),
                row.status
            );
        };
        assert_eq!(row.raw, original.env.as_bytes());
        assert_eq!(row.signer, original.env.signer);
        if let Some(w) = original.wrap {
            assert_eq!(row.kind, Kind::Wrap);
            assert_eq!(row.recipient, Some(id(w.to)));
            assert_eq!(row.sender, Some(id(w.key.0)));
            assert_eq!(row.key_id, Some(self.keys[&(r, w.key)]));
        } else if original.env.domain == trust::DOMAIN_ATTESTATION {
            assert_eq!(row.kind, Kind::Attestation);
        } else if original.env.domain == trust::DOMAIN_LEFT {
            assert_eq!(row.kind, Kind::Left);
        } else if original.env.domain == lalia_proto::seal::DOMAIN_HISTORY_SEAL {
            assert_eq!(row.kind, Kind::Seal);
        } else {
            assert_eq!(row.kind, Kind::Entry);
        }
        original
    }

    /// Every saved wrap before this sequence counts, whoever signed it.
    pub(super) fn give_up(&mut self, i: usize, end: i64) {
        let p = &self.peers[i];
        let sending = p.model.keys.iter().filter(|(_, out)| **out);
        let given_up: Vec<_> = sending
            .map(|(&key, _)| key)
            .filter(|&(r, k)| {
                let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
                rows.iter().take_while(|row| row.sequence < end).any(|row| {
                    let w = p.node.record(r.a(), row.key.id()).unwrap().unwrap();
                    if w.kind != Kind::Wrap
                        || w.sender != Some(id(k.0))
                        || w.key_id != Some(self.keys[&(r, k)])
                    {
                        return false;
                    }
                    let to = share::device(w.recipient.unwrap());
                    p.model.barred(r, share::device(w.signer), to)
                })
            })
            .collect();
        for key in given_up {
            self.peers[i].model.keys.insert(key, false);
        }
    }

    /// This book was read after `give_up`. A wrap that came in since then
    /// counts only if the book shows it.
    pub(super) fn give_up_by(&mut self, i: usize, book: &BTreeMap<(Room, Key), bool>) {
        let sure = self.peers[i].model.keys.clone();
        self.give_up(i, i64::MAX);
        for (key, out) in &mut self.peers[i].model.keys {
            *out |= sure[key] && book.get(key) == Some(&true);
        }
    }

    // Reconstruct exactly the prefix visible to the job. A concurrent
    // incoming batch either precedes the entire local commit or follows it.
    pub(super) fn prefix(&self, mut m: Model, p: &Peer, r: Room, through: i64) -> Model {
        let (_, _, rows) = p.node.inclusion_page(r.a(), 0, 1000).unwrap();
        for row in rows.into_iter().take_while(|row| row.sequence <= through) {
            let hash = row.key.id();
            // A session can find these bad bytes at any time.
            let unread = self.quiet.unread.contains(&(p.seed, r, hash));
            let original = if unread {
                &self.originals[&(r, hash)]
            } else {
                let saved = p.node.record(r.a(), hash).unwrap().unwrap();
                assert_eq!(saved.damage, None);
                self.original(r, hash, &saved)
            };
            if let Some(w) = original.wrap {
                m.save(r, w.by, Some(w), original.env.clone(), row.origin, p.now);
            }
        }
        m
    }

    pub(super) fn view(&self, p: &Peer, r: Room, through: i64) -> Model {
        let m = self.prefix(p.model.clone(), p, r, through);
        for &(a, k) in m.keys.keys() {
            if a == r && k.0 != p.seed {
                assert!(
                    m.effective(r).any(|(_, w)| w.to == p.seed && w.key == k)
                        || m.wraps(r).any(|(_, w)| w.to == p.seed
                            && w.key == k
                            && (!m.reads(r, p.seed)
                                || !m.head.listed(k.0)
                                || !m.head.listed(w.by)))
                        // Installation precedes this exact wrap's withdrawal.
                        // The key survives but the wrap supplies no coverage.
                        || self.damaged.as_ref().is_some_and(|w|
                            (w.local,w.room,w.key)==(p.seed,r,k) && !m.saved.contains_key(&(r,w.wrap)))
                        || self.quiet.missing.is_some_and(|(d, room, hash)|
                            (d, room) == (p.seed, r) && !m.saved.contains_key(&(r, hash))),
                    "installed remote key without a wrap for this device"
                );
            }
        }
        m
    }

    pub(super) fn owed(&self, m: &Model, r: Room) -> BTreeSet<Need> {
        m.owed(r)
            .into_values()
            .map(|(to, k)| {
                let sender = id(k.0);
                (id(to), sender, self.keys[&(r, k)])
            })
            .collect()
    }

    // The wraps of this device with bad bytes that still cover.
    fn covering_unread(&self, p: &Peer) -> Vec<(Room, EntryHash, Option<Session>)> {
        let own = self.quiet.unread.iter().filter(|(d, ..)| *d == p.seed);
        own.filter_map(|&(_, r, hash)| {
            let row = p.node.record(r.a(), hash).unwrap().unwrap();
            row.sequence.map(|_| (r, hash, row.origin))
        })
        .collect()
    }

    pub(super) async fn step(&mut self, i: usize) -> bool {
        self.check_acks();
        self.learn_chats();
        // The automatic worker takes every turn itself.
        if self.peers[i].auto {
            self.absorb();
            return false;
        }
        self.sample(i);
        self.look(i);
        let p = &self.peers[i];
        let before = ROOMS.map(|r| (r, p.node.inclusion_page(r.a(), 0, 1).unwrap().0));
        let pending = p.node.jobs(0).unwrap();
        let pages = self.before_pages(i, &pending);
        let unread = self.covering_unread(p);
        let mark = p.mark();
        let result = p.node.step_due(None).await;
        // A failed page keeps its work and still uses up the turn.
        let ran = p.attempt(mark, result).unwrap_or(true);
        if ran && !pages.is_empty() {
            let after = p.node.jobs(0).unwrap();
            for page in pages {
                page.check(i, self, &after);
            }
        }
        self.give_up(i, i64::MAX);
        let book = self.peers[i].node.observe_snapshot().unwrap();
        let installed = self.installed(&book.key_book().unwrap());
        self.give_up_by(i, &installed);
        let p = &self.peers[i];
        // Name the output of this turn first. An automatic peer may have
        // received it already, and may have signed originals of its own.
        let mut outputs = Vec::new();
        for (r, high) in before {
            let (_, _, rows) = p.node.inclusion_page(r.a(), high, 1000).unwrap();
            let local: Vec<_> = rows
                .into_iter()
                .filter(|row| {
                    // An introduction brings the attestation of another
                    // device. A learner's own is known before it is signed.
                    let known = self.originals.get(&(r, row.key.id()));
                    row.origin.is_none()
                        && !self.removed.contains_key(&(p.seed, r, row.key.id()))
                        && !((self.learning() || row.signer != id(p.seed))
                            && known.is_some_and(|o| o.env.domain == trust::DOMAIN_ATTESTATION))
                })
                .collect();
            for row in &local {
                let hash = row.key.id();
                let saved = p.node.record(r.a(), hash).unwrap().unwrap();
                if saved.kind != Kind::Wrap {
                    continue; // Checked by its kind below.
                }
                let (sender, key) = (saved.sender.unwrap(), saved.key_id.unwrap());
                let original = Original::shared(r, hash, p, &saved, self.symbol(r, sender, key));
                assert!(self.originals.insert((r, hash), original).is_none());
            }
            outputs.push((r, local));
        }
        self.absorb();
        let p = &self.peers[i];
        for (key, out) in &p.model.keys {
            assert_eq!(installed.get(key), Some(out));
        }
        // Only a Wraps step can add an inbound key. Require its exact
        // addressed original even when a receive raced the manual step.
        let mut additions = Vec::new();
        if installed.len() != p.model.keys.len() {
            let &(room, sender_key) = installed
                .keys()
                .find(|&key| !p.model.keys.contains_key(key))
                .unwrap();
            assert!(ran && (sender_key.0 != p.seed || self.restored.lost_key(room, sender_key)));
            let view = self.latest(i, room);
            let addressed: BTreeSet<_> = view
                .effective(room)
                .filter_map(|(_, w)| (w.to == p.seed && w.key.0 == sender_key.0).then_some(w.key))
                .collect();
            for k in addressed {
                if !p.model.keys.contains_key(&(room, k)) && installed.contains_key(&(room, k)) {
                    additions.push((room, k, false));
                }
            }
        }
        for (r, local) in outputs {
            let Some(first) = local.first() else { continue };
            let p = &self.peers[i];
            let saved = p.node.record(r.a(), first.key.id()).unwrap().unwrap();
            if saved.kind == Kind::Attestation {
                // The chat became known after `work` looked for one.
                assert!(ran && local.len() == 1);
                self.attested(i, r);
                continue;
            }
            if saved.kind == Kind::Seal {
                assert!(ran && local.len() == 1);
                self.check_seal(i, r, &saved);
                let seal = SignedEnvelope::from_bytes(&saved.raw).unwrap();
                let key = (r, first.key.id());
                let original = Original::attestation(seal);
                assert!(self.originals.insert(key, original).is_none());
                continue;
            }
            assert!(
                ran && pending.iter().any(|job| {
                    let pos = &job.position;
                    pos.kind == JobKind::Share
                        && pos.audience == Some(r.a())
                        && pos.cursor.is_empty()
                }),
                "no Share job in {r:?} at {} for {local:?} since {before:?} in {pending:?}",
                p.seed
            );
            assert_eq!(installed, p.model.keys);
            let mut view = self.view(p, r, first.sequence - 1);
            // Share opens the chat again, and a new session can then find
            // the next bad wrap. The job itself still counted it.
            for &(_, hash, origin) in unread.iter().filter(|(room, ..)| *room == r) {
                let o = &self.originals[&(r, hash)];
                view.save(r, o.wrap.unwrap().by, o.wrap, o.env.clone(), origin, p.now);
            }
            let mut owed = self.owed(&view, r);
            // These histories fit on one page. Every obligation is due in
            // this commit, in tuple order, without an intervening receive.
            for (offset, row) in local.iter().enumerate() {
                assert_eq!(
                    row.sequence,
                    first.sequence + i64::try_from(offset).unwrap()
                );
                let hash = row.key.id();
                let saved = p.node.record(r.a(), hash).unwrap().unwrap();
                let tuple = (saved.recipient, saved.sender, saved.key_id);
                assert_eq!(
                    (saved.kind, saved.signer, saved.origin, saved.status),
                    (Kind::Wrap, id(p.seed), None, Status::Control),
                    "unexpected job output {r:?} {hash:?} tuple={tuple:?}"
                );
                let need = (
                    saved.recipient.unwrap(),
                    saved.sender.unwrap(),
                    saved.key_id.unwrap(),
                );
                assert_eq!(
                    owed.pop_first(),
                    Some(need),
                    "unexpected local Wrap signer={} origin=None tuple={need:?} status=Control {r:?} {hash:?}",
                    p.seed
                );
                self.shared += 1;
                eprintln!(
                    "peer-share local={} room={r:?} seq={} kind=Wrap origin=None status=Control recipient={} sender={} key={} linked={}",
                    p.seed,
                    row.sequence,
                    device(need.0),
                    device(need.1),
                    hex::encode(need.2.as_bytes()),
                    self.connected.is_some()
                );
            }
            assert!(owed.is_empty());
        }
        if !additions.is_empty() {
            let p = &mut self.peers[i];
            p.model.apply(&Install(additions), None, &[], p.now);
        }
        assert_eq!(self.peers[i].model.keys, installed);
        self.sample(i);
        self.look(i);
        ran
    }
}
