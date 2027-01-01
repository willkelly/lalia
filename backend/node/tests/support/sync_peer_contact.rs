//! NS: a clean handoff between the node and the sole core writer.
use super::*;
use lalia_core::sync::{Config, Inclusion};
use lalia_core::{
    AcceptedEntryWrite, CoreSnapshot, CoreStore, SnapshotCursor, SnapshotVersion,
    StagedEnvelopeWrite, snapshot,
};
use lalia_node::{ChatCommand, CommandActor};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::Nonce;
use lalia_proto::sender_keys::SenderKeyState;
use lalia_proto::sync::{Hour, Key as ComparisonKey, Set};
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};

#[derive(Debug, PartialEq, Eq)]
struct Saved {
    page: CoreSnapshot,
    rows: Vec<Inclusion>,
}

impl Saved {
    fn read(mut cursor: SnapshotCursor, (high, ready, rows): (i64, bool, Vec<Inclusion>)) -> Self {
        assert!(ready);
        assert_eq!(usize::try_from(high).unwrap(), rows.len());
        let mut page = cursor.next_page(1000).unwrap().unwrap();
        assert!(cursor.next_page(1000).unwrap().is_none());
        // The worker belongs to the live process, outside the saved state.
        page.worker = None;
        Self { page, rows }
    }

    fn node(n: &Node, a: AudienceId) -> Self {
        Self::read(
            n.observe_snapshot().unwrap(),
            n.inclusion_page(a, 0, 1000).unwrap(),
        )
    }

    fn core(store: &CoreStore, a: AudienceId) -> Self {
        let db = store.sync().unwrap();
        Self::read(
            snapshot(store, None).unwrap(),
            (
                db.high_water(a).unwrap(),
                db.ready(a).unwrap(),
                db.inclusions(a, 0, 1000).unwrap(),
            ),
        )
    }
}

struct Post {
    seed: u8,
    event: EventId,
    seq: u64,
    now: i64,
    // The signed time, above everything this device held.
    stamp: i64,
    key: KeyId,
    request: CommandRequest<ChatCommand>,
}

impl Post {
    fn commit(&self, store: &mut CoreStore, nr: i64) -> SignedEnvelope {
        let a = self.request.chat;
        let device = id(self.seed);
        let actor = CommandActor {
            device,
            event_key: lalia_node::EventKey::of(seed_sk(self.seed).as_bytes()),
            author: AuthorId::Member(seed_member(self.seed)),
            action_id: self.request.action_id.clone(),
        };
        store.set_local_author(Some(actor.author));
        let stream_id = store
            .load_or_create_stream_id(|| panic!("missing writer stream"))
            .unwrap();
        let mut keys = SenderKeyState::new_device(seed_sk(self.seed), seed_enc(self.seed));
        keys.restore_persisted_key_book(store.load_key_book().unwrap());
        let token = store.chat_token(a);
        let (answer, envelope, changes) = store.execute_command_tx::<ChatFeature, _>(
            &self.request,
            lalia_core::tx::CommandSource::Ordinary,
            &[],
            &actor,
            self.now,
            |event_id, payload, seq, erase| {
                assert_eq!((event_id, seq), (self.event, self.seq));
                let nonce = Nonce::from_bytes([91; 12]);
                let (key_id, ciphertext) = keys
                    .encrypt_payload(network(), a, event_id, nonce, payload)
                    .unwrap();
                assert_eq!(key_id, self.key);
                let body = EncryptedEntryBody {
                    network_id: network(),
                    audience_id: a,
                    event_id,
                    key_id,
                    nonce,
                    ciphertext: ciphertext.into(),
                    blob_hash: None,
                    feature: Some(FeatureLabel::Chat),
                    author_seq: Some(seq),
                    stream_id: Some(stream_id),
                    hour: Some(self.stamp.div_euclid(3_600_000)),
                    erase: erase.clone(),
                };
                let envelope = sign_encrypted_entry(&seed_sk(self.seed), &body).unwrap();
                Ok(StagedEnvelopeWrite {
                    key_book: None,
                    wraps: vec![],
                    entry: AcceptedEntryWrite {
                        envelope: envelope.clone(),
                    },
                    extra: envelope,
                })
            },
        );
        assert_eq!(
            answer,
            CommandOutcome::Done {
                device,
                event_id: self.event,
                nr,
                replayed: false
            }
        );
        assert!(changes.applied);
        assert_eq!(changes.sync.committed, Some(a));
        assert_eq!(changes.sync.included, BTreeSet::from([a]));
        assert_eq!(changes.visible_changed_chats, BTreeSet::from([a]));
        assert_eq!(changes.assigned_nrs, [(a, device, self.event, nr)]);
        assert_eq!(store.chat_token(a), token + 1);
        envelope.unwrap()
    }

    // Each store has its own numbering and inclusion order. The receipt
    // belongs only to the author; the winning signed bytes must match.
    fn appended(&self, before: &Saved, after: &Saved, hash: EntryHash, origin: Option<Session>) {
        let a = self.request.chat;
        let d = id(self.seed);
        let nr = before.page.next_nr + 1;
        let s = &after.page;
        assert_eq!(s.next_nr, nr);
        assert_eq!(s.entry_count, before.page.entry_count + 1);
        assert_eq!(s.accepted_entry_count, before.page.accepted_entry_count + 1);
        assert_eq!(s.item_count, before.page.item_count + 1);
        assert_eq!(s.next_author_seq[&(a, d)], self.seq + 1);
        let entry = s.entries.iter().find(|e| e.nr == nr).unwrap();
        assert_eq!(entry.chat, a.as_bytes());
        assert_eq!(entry.device, d.as_bytes());
        assert_eq!(entry.event, self.event.as_bytes());
        assert_eq!(
            entry.version,
            SnapshotVersion::Entry {
                author_seq: Some(self.seq),
                entry_hash: hash
            }
        );
        if origin.is_none() {
            assert_eq!(s.sent.len(), before.page.sent.len() + 1);
            let receipt = s
                .sent
                .iter()
                .find(|r| {
                    r.chat == a.as_bytes()
                        && r.operation == "post"
                        && r.action_id == self.request.action_id
                })
                .unwrap();
            assert_eq!(receipt.device, d.as_bytes());
            assert_eq!(receipt.event, self.event.as_bytes());
            assert_eq!(receipt.nr, nr);
        } else {
            assert_eq!(s.sent, before.page.sent);
        }
        let (last, prefix) = after.rows.split_last().unwrap();
        assert_eq!(prefix, before.rows.as_slice());
        assert_eq!(
            *last,
            Inclusion {
                sequence: i64::try_from(before.rows.len()).unwrap() + 1,
                origin,
                set: Set::Entries,
                key: ComparisonKey::Entry(Hour::from_stamp(self.stamp).unwrap(), hash),
                signer: d,
            }
        );
    }

    fn credit(&self, n: &Node, hash: EntryHash, expected: bool) {
        let a = self.request.chat;
        assert_eq!(n.record(a, hash).unwrap().unwrap().delivered, expected);
        assert_eq!(n.unconfirmed(a).unwrap(), u64::from(!expected));
        let page = n.window::<ChatFeature>(a, None, 50).unwrap();
        let key = [
            id(self.seed).as_bytes().as_slice(),
            self.event.as_bytes().as_slice(),
        ]
        .concat();
        assert!(page.rows.iter().any(|row| matches!(row, WindowRow::Item {
            item_key, client_id: Some(action), delivered, ..
        } if *item_key == key && action == &self.request.action_id && *delivered == expected)));
    }
}

// Keep audience streams pending until both real Hellos have completed.
// Otherwise the reader can already own the entry when we inspect the Link.
async fn hello(h: &mut History) -> CancellationToken {
    let (a, b) = (&h.peers[0], &h.peers[1]);
    let release = CancellationToken::new();
    let cut = a
        .route
        .connect(&a.node, &b.node, h.traffic.clone(), release.clone());
    let version = h.head.version;
    tokio::select! {
        _ = cut.cancelled() => panic!("lost contact during Hello"),
        _ = async { tokio::join!(a.agreed(id(2), version), b.agreed(id(1), version)); } => {}
    }
    assert!(a.handle(id(2)).is_some() && b.handle(id(1)).is_some());
    assert!(h.connected.replace(cut).is_none());
    release
}

async fn handoff(h: &mut History, i: usize, room: Room, first: usize, t: &mut Trace) {
    let a = room.a();
    let j = 1 - i;
    let p = &h.peers[i];
    let d = id(p.seed);
    let reader = id(h.peers[j].seed);
    let key = Key(p.seed, 0);
    let nr = i64::try_from(h.posts.len()).unwrap() + 1;
    let event = seed_event(u64::try_from(nr).unwrap());
    let prior_posts = h
        .expected(room)
        .into_iter()
        .filter(|(author, _)| *author == d)
        .count();
    let text = format!("offline {} in {room:?}", h.posts.len());
    let message = MessageRef {
        device: d,
        event_id: event,
    };
    let written = h.features.next_post(p, (a, message), text.clone());
    let post = Post {
        seed: p.seed,
        event,
        now: p.now,
        stamp: written.stamp,
        key: h.keys[&(room, key)],
        seq: u64::try_from(prior_posts).unwrap() + 1,
        request: CommandRequest {
            chat: a,
            action_id: hex::encode(event.as_bytes()),
            explicit_event_id: Some(event),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::native(text, None),
        },
    };
    assert!(p.node.readers(a).unwrap().eligible.contains(&reader));
    assert!(p.model.keys[&(room, key)]);
    assert!(!h.peers[j].model.keys[&(room, key)]);
    let prior = Saved::node(&p.node, a);
    let remote = Saved::node(&h.peers[j].node, a);
    for saved in [&prior, &remote] {
        assert_eq!(saved.page.next_nr, nr - 1);
        assert_eq!(saved.page.next_author_seq[&(a, d)], post.seq);
        assert!(!saved.page.entries.iter().any(|e| e.chat == a.as_bytes()
            && e.device == d.as_bytes()
            && e.event == event.as_bytes()));
        assert!(
            !saved
                .page
                .sent
                .iter()
                .any(|r| r.chat == a.as_bytes() && r.action_id == post.request.action_id)
        );
    }

    let Peer {
        seed,
        core,
        model,
        now,
        node,
        ..
    } = h.peers.remove(i);
    node.shutdown().await.unwrap();
    drop(node);
    assert!(h.connected.take().unwrap().is_cancelled());
    let other = &h.peers[0];
    other.unlinked(d).await;
    let mut store = CoreStore::open(
        core.clone(),
        Config {
            local: d,
            network: network(),
            service: seed_dev(SERVICE),
            limits: Default::default(),
        },
    )
    .unwrap();
    assert_eq!(Saved::core(&store, a), prior);
    assert_eq!(Saved::node(&other.node, a), remote);
    let db = store.sync().unwrap();
    assert_eq!(db.winner(a, d, event).unwrap(), None);
    assert_eq!(db.unconfirmed(a).unwrap(), 0);
    assert!(db.installed(a, d, post.key).unwrap());
    t.observed("NS", "contact", "settled", "closeWriter", "offline");

    let envelope = post.commit(&mut store, nr);
    let hash = entry_envelope_hash(&envelope);
    let durable = Saved::core(&store, a);
    post.appended(&prior, &durable, hash, None);
    let db = store.sync().unwrap();
    assert_eq!(db.winner(a, d, event).unwrap(), Some(hash));
    assert_eq!(
        db.verified(a, hash).unwrap().unwrap().as_bytes(),
        envelope.as_bytes()
    );
    assert!(!db.record(a, hash).unwrap().unwrap().delivered);
    assert_eq!(db.unconfirmed(a).unwrap(), 1);
    assert_eq!(Saved::node(&other.node, a), remote);
    assert!(other.node.record(a, hash).unwrap().is_none());
    t.observed("NS", "contact", "offline", "coreOnlyCommit", "durable");

    store.release_writer().unwrap();
    drop(store);
    let mut reopened = Peer::open(seed, core, now).await;
    reopened.model = model;
    let row = reopened.node.record(a, hash).unwrap().unwrap();
    assert_eq!(row.raw, envelope.as_bytes());
    let original = share::Original::local(room, hash, &reopened, &row, key);
    assert!(h.originals.insert((room, hash), original).is_none());
    h.features.record(&written);
    assert!(h.posts.insert((room, d, event), (written, key)).is_none());
    h.peers.insert(i, reopened);
    let release = hello(h).await;
    assert_eq!(Saved::node(&h.peers[i].node, a), durable);
    assert_eq!(Saved::node(&h.peers[j].node, a), remote);
    assert!(h.peers[j].node.record(a, hash).unwrap().is_none());
    post.credit(&h.peers[i].node, hash, false);
    let author_token = h.peers[i].node.timeline_token(a).unwrap().chat;
    let reader_token = h.peers[j].node.timeline_token(a).unwrap().chat;
    t.observed(
        "NS",
        "contact",
        "durable",
        "releaseStoreAndOpenNode",
        "connected",
    );

    release.cancel();
    h.drain(first).await;
    let writer = &h.peers[i].node;
    let receiver = &h.peers[j].node;
    let received = receiver.record(a, hash).unwrap().unwrap();
    let origin = received.origin.unwrap();
    assert_eq!((origin.peer, origin.audience), (d, a));
    assert!(!h.traffic.lock().unwrap().pushed(origin, hash));
    assert_eq!(received.raw, envelope.as_bytes());
    let current = Saved::node(receiver, a);
    post.appended(&remote, &current, hash, Some(origin));
    assert_eq!(Saved::node(writer, a), durable);
    assert!(writer.readers(a).unwrap().eligible.contains(&reader));
    post.credit(writer, hash, true);
    let published = writer.timeline_token(a).unwrap();
    assert_eq!(published.chat, author_token + 1);
    assert_eq!(receiver.timeline_token(a).unwrap().chat, reader_token + 1);
    t.observed(
        "NS",
        "contact",
        "connected",
        "convergeBeforeReplay",
        "current",
    );

    let answer = writer
        .command::<ChatFeature>(post.request.clone())
        .await
        .unwrap();
    assert_eq!(
        answer,
        CommandOutcome::Done {
            device: d,
            event_id: event,
            nr,
            replayed: true
        }
    );
    assert_eq!(Saved::node(writer, a), durable);
    assert_eq!(Saved::node(receiver, a), current);
    assert_eq!(writer.timeline_token(a).unwrap(), published);
    assert_eq!(receiver.timeline_token(a).unwrap().chat, reader_token + 1);
    post.credit(writer, hash, true);
    assert!(h.converged());
    h.check(true);
    t.observed("NS", "contact", "current", "identicalAction", "current");
}

#[test]
fn core_commit_reaches_reader_before_replay() {
    evidence::histories("peer-contact", 100, |tc, t| {
        let side = || usize::from(tc.draw(gs::booleans()));
        let writer = side();
        let room = CHANNELS[side()];
        let first = side();
        let early = tc.draw(gs::booleans());
        let clock = || {
            tc.draw(
                gs::integers::<i64>()
                    .min_value(3_000_000)
                    .max_value(4_200_000),
            )
        };
        let clocks = [clock(), clock()];
        // Establish the target key. Vary both the global and per-author
        // numbering with earlier commands on either side and audience.
        let mut prefix = vec![(writer, room)];
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(7)) {
            prefix.push((side(), CHANNELS[side()]));
        }
        eprintln!("peer-contact {prefix:?} first={first} early={early} clocks={clocks:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), clocks, early).await;
            let mut totals = Seen::default();
            for (i, r) in prefix {
                h.post(i, r, &mut totals).await;
            }
            h.connect().await;
            h.drain(first).await;
            handoff(&mut h, writer, room, first, t).await;
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
        });
    });
}

// A different writer can already put key 12 on a Withdraw. Use the
// device's real key book while the node is stopped, then let the normal
// comparison, offer and delivery paths carry it across the Link.
async fn erase(
    h: &mut History,
    i: usize,
    room: Room,
    target: MessageRef,
    other: MessageRef,
) -> SignedEnvelope {
    use lalia_core::sync::{Action, Incoming, Plaintext};
    use lalia_proto::chat::ChatPayload;
    use lalia_proto::sync_gate::Erase;
    let a = room.a();
    let Peer {
        seed,
        core,
        model,
        node,
        now,
        ..
    } = h.peers.remove(i);
    node.shutdown().await.unwrap();
    drop(node);
    let mut store = CoreStore::open(
        core.clone(),
        Config {
            network: network(),
            service: seed_dev(SERVICE),
            local: id(seed),
            limits: Limits::default(),
        },
    )
    .unwrap();
    store.set_local_author(Some(AuthorId::Member(seed_member(seed))));
    let stream = store
        .load_or_create_stream_id(|| panic!("missing stream"))
        .unwrap();
    let mut keys = SenderKeyState::new_device(seed_sk(seed), seed_enc(seed));
    keys.restore_persisted_key_book(store.load_key_book().unwrap());
    let event_id = seed_event(900);
    let nonce = Nonce::from_bytes([97; 12]);
    let payload = lalia_proto::wire::encode(&ChatPayload::Withdraw {
        posted_time_ms: now,
        target,
    })
    .unwrap();
    let (key_id, ciphertext) = keys
        .encrypt_payload(network(), a, event_id, nonce, &payload)
        .unwrap();
    let body = EncryptedEntryBody {
        network_id: network(),
        audience_id: a,
        event_id,
        key_id,
        nonce,
        ciphertext: ciphertext.into(),
        blob_hash: None,
        feature: Some(FeatureLabel::Chat),
        author_seq: Some(3),
        stream_id: Some(stream),
        hour: Some(now.div_euclid(3_600_000)),
        erase: Erase::new([
            (target.device, target.event_id),
            (other.device, other.event_id),
        ])
        .unwrap(),
    };
    let envelope = sign_encrypted_entry(&seed_sk(seed), &body).unwrap();
    let result = store
        .commit_tx_plan(&lalia_core::TxPlan {
            sync: Some(Action::Record {
                audience: a,
                origin: None,
                records: vec![Incoming {
                    envelope: envelope.clone(),
                    plaintext: Some(Plaintext::Opened(payload)),
                }],
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(result.sync.outcomes, [lalia_proto::sync::Outcome::Stored]);
    assert!(
        store
            .sync()
            .unwrap()
            .winner(a, target.device, target.event_id)
            .unwrap()
            .is_none()
    );
    store.release_writer().unwrap();
    drop(store);
    let mut peer = Peer::open(seed, core, now).await;
    peer.model = model;
    h.peers.insert(i, peer);
    envelope
}

#[test]
fn signed_erase_converges_with_an_offline_reader_and_an_unrelated_post() {
    evidence::histories("peer-erase", 8, |tc, t| {
        let i = usize::from(tc.draw(gs::booleans()));
        let j = 1 - i;
        let room = CHANNELS[usize::from(tc.draw(gs::booleans()))];
        let already_received = tc.draw(gs::booleans());
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_700_000; 2], false).await;
            let a = room.a();
            let mut totals = Seen::default();
            let mut write = async |index: usize, text: &str| {
                let event = h.next_event();
                let message = h.peers[index].message(event);
                let post = features::post((a, message), text.into());
                let (hash, _, _) = h
                    .send(
                        index,
                        room,
                        Some(event),
                        Ask::Again(&post, false),
                        &mut totals,
                    )
                    .await
                    .unwrap();
                let raw = h.peers[index].node.record(a, hash).unwrap().unwrap().raw;
                (message, hash, raw)
            };
            let (target, gone, _) = write(i, "erase me").await;
            let (foreign, keep_theirs, theirs) = write(j, "theirs").await;
            let (_, keep_mine, mine) = write(i, "mine").await;
            if already_received {
                h.connect().await;
                h.drain(j).await;
                h.disconnect(t).await;
            }
            assert_eq!(
                h.peers[j].node.record(a, gone).unwrap().is_some(),
                already_received
            );
            let signed = erase(&mut h, i, room, target, foreign).await;
            let erased = entry_envelope_hash(&signed);
            h.connect().await;
            // Finishing a walk can queue a proof after the last manual step.
            stream::settle(&h, |h| {
                h.peers.iter().all(|p| p.node.jobs(0).unwrap().is_empty())
            })
            .await;
            for peer in &h.peers {
                lalia_test_fixtures::check_erased_bodies(peer.core.path.as_deref().unwrap())
                    .unwrap();
                let n = &peer.node;
                assert!(n.record(a, gone).unwrap().is_none());
                assert_eq!(n.unconfirmed(a).unwrap(), 0);
                for (hash, raw) in [
                    (keep_mine, mine.as_slice()),
                    (keep_theirs, theirs.as_slice()),
                    (erased, signed.as_bytes()),
                ] {
                    assert_eq!(n.record(a, hash).unwrap().unwrap().raw, raw);
                }
                let entries: BTreeSet<_> = n
                    .inclusion_page(a, 0, 1000)
                    .unwrap()
                    .2
                    .into_iter()
                    .filter_map(|row| {
                        if let ComparisonKey::Entry(_, hash) = row.key {
                            Some(hash)
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(entries, BTreeSet::from([keep_mine, keep_theirs, erased]));
                assert_eq!(n.window::<ChatFeature>(a, None, 50).unwrap().rows.len(), 2);
            }
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            t.observed("NS", "erase", "offline", "reconnect", "converged");
        });
    });
}

#[test]
fn offline_sibling_edit_is_erased_only_by_its_author() {
    evidence::histories("peer-erase-edit", 8, |tc, t| {
        let room = CHANNELS[usize::from(tc.draw(gs::booleans()))];
        let first = usize::from(tc.draw(gs::booleans()));
        let later = tc.draw(gs::integers::<i64>().min_value(1).max_value(3_600_000));
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_700_000; 2], false).await;
            h.connect().await;
            h.add_peer(0, 3_700_000 + later).await;
            let mut totals = Seen::default();
            let a = room.a();
            let mut post = async |i: usize, text: &str| {
                let event = h.next_event();
                let message = h.peers[i].message(event);
                let fact = features::post((a, message), text.into());
                let (hash, _, _) = h
                    .send(i, room, Some(event), Ask::Again(&fact, false), &mut totals)
                    .await
                    .unwrap();
                (message, hash)
            };
            let (target, original) = post(0, "tea").await;
            let (other, foreign) = post(1, "coffee").await;
            let (milk, keep) = post(0, "milk").await;
            h.drain(first).await;
            h.disconnect(t).await;
            let event = h.next_event();
            let sibling = &h.peers[2];
            let edit = sibling.message(event);
            let change = features::edit((a, edit), target, "lemon tea".into(), sibling.now);
            let (edited, _, _) = h
                .send(
                    2,
                    room,
                    Some(event),
                    Ask::Again(&change, false),
                    &mut totals,
                )
                .await
                .unwrap();
            assert!(h.peers[0].node.record(a, edited).unwrap().is_none());
            let signed = erase(&mut h, 0, room, target, other).await;
            let deletion = entry_envelope_hash(&signed);
            assert!(h.peers[2].node.record(a, deletion).unwrap().is_none());
            h.connect().await;
            stream::settle(&h, |h| {
                let ids = stream::ids(&h.peers[0].node, room);
                h.peers.iter().all(|p| {
                    p.node.jobs(0).unwrap().is_empty() && stream::ids(&p.node, room) == ids
                })
            })
            .await;
            for p in &h.peers {
                lalia_test_fixtures::check_erased_bodies(p.core.path.as_deref().unwrap()).unwrap();
                let n = &p.node;
                for missing in [original, edited] {
                    assert!(n.record(a, missing).unwrap().is_none());
                }
                let mut entries = n
                    .inclusion_page(a, 0, 1000)
                    .unwrap()
                    .2
                    .into_iter()
                    .filter_map(|row| {
                        if let ComparisonKey::Entry(_, hash) = row.key {
                            Some(hash)
                        } else {
                            None
                        }
                    })
                    .collect::<BTreeSet<_>>();
                for kept in [deletion, foreign, keep] {
                    assert!(entries.remove(&kept));
                }
                // Both devices can discover the leftover before either
                // receives the other one's erase. Neither signs twice.
                let mut signers = BTreeSet::new();
                assert!(!entries.is_empty());
                for hash in entries {
                    let record = n.record(a, hash).unwrap().unwrap();
                    let env = SignedEnvelope::from_bytes(&record.raw).unwrap();
                    let body: EncryptedEntryBody = env
                        .verify_and_decode(lalia_proto::sync_gate::DOMAIN_ENTRY)
                        .unwrap();
                    assert!([target.device, edit.device].contains(&env.signer));
                    assert!(signers.insert(env.signer));
                    assert_eq!(body.feature, Some(FeatureLabel::Chat));
                    assert_eq!(body.erase.names().unwrap(), [(edit.device, edit.event_id)]);
                }
                assert_eq!(n.window::<ChatFeature>(a, None, 50).unwrap().rows.len(), 2);
                assert_eq!(n.unconfirmed(a).unwrap(), 0);
            }
            // The sibling can also initiate a real Delete for good. This
            // time the author has seen both edits before asking.
            let request = |op: &str, command| CommandRequest {
                chat: a,
                action_id: op.into(),
                base_nr: None,
                base_fingerprint: None,
                explicit_event_id: None,
                command,
            };
            let remove = |for_good| {
                request(
                    "remove",
                    ChatCommand::Delete {
                        target: milk,
                        for_good,
                    },
                )
            };
            for (i, peer) in h.peers.iter().enumerate() {
                let rows = peer.node.window::<ChatFeature>(a, None, 50).unwrap().rows;
                assert!(rows.iter().any(|row| matches!(row,
                    WindowRow::Item {entry: Some(key), can_erase, ..}
                    if *key == (milk.device, milk.event_id) && *can_erase == (i != 1))));
            }
            let reader = &h.peers[1].node;
            let prior = stream::ids(reader, room);
            assert!(matches!(
                reader.command::<ChatFeature>(remove(true)).await.unwrap(),
                CommandOutcome::Refused(CommandRefusal::Feature(
                    lalia_node::ChatRefuse::NotCreator
                ))
            ));
            assert_eq!(stream::ids(reader, room), prior);
            let writer = &h.peers[2].node;
            let mut names = vec![(milk.device, milk.event_id)];
            for word in ["one", "two"] {
                let ask = request(word, chat_command::edit(milk, word.into()));
                let CommandOutcome::Done {
                    device, event_id, ..
                } = writer.command::<ChatFeature>(ask).await.unwrap()
                else {
                    panic!("own edit")
                };
                names.push((device, event_id));
            }
            stream::settle(&h, |_| true).await;
            let CommandOutcome::Done {
                event_id,
                nr,
                replayed: false,
                ..
            } = writer.command::<ChatFeature>(remove(true)).await.unwrap()
            else {
                panic!("own deletion")
            };
            assert!(
                matches!(writer.command::<ChatFeature>(remove(true)).await.unwrap(),
                CommandOutcome::Done { event_id: same, nr: saved, replayed: true, .. }
                    if same == event_id && saved == nr)
            );
            assert!(matches!(
                writer.command::<ChatFeature>(remove(false)).await.unwrap(),
                CommandOutcome::Refused(CommandRefusal::Conflict(_))
            ));
            stream::settle(&h, |_| true).await;
            names.sort();
            for peer in &h.peers {
                let node = &peer.node;
                let entries = node.inclusion_page(a, 0, 1000).unwrap().2;
                let mut seen = false;
                for row in entries {
                    let ComparisonKey::Entry(_, hash) = row.key else {
                        continue;
                    };
                    let record = node.record(a, hash).unwrap().unwrap();
                    let env = SignedEnvelope::from_bytes(&record.raw).unwrap();
                    let body: EncryptedEntryBody = env
                        .verify_and_decode(lalia_proto::sync_gate::DOMAIN_ENTRY)
                        .unwrap();
                    assert!(!names.contains(&(env.signer, body.event_id)));
                    if env.signer == writer.device_id() && body.event_id == event_id {
                        assert!(!seen);
                        assert_eq!(body.erase.names().unwrap(), names);
                        seen = true;
                    }
                }
                assert!(seen);
                assert!(node.record(a, keep).unwrap().is_none());
                assert!(node.record(a, foreign).unwrap().is_some());
                assert_eq!(
                    node.window::<ChatFeature>(a, None, 50).unwrap().rows.len(),
                    1
                );
                lalia_test_fixtures::check_erased_bodies(peer.core.path.as_deref().unwrap())
                    .unwrap();
            }
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
            t.observed("NS", "erase", "offline edit", "reconnect", "converged");
        });
    });
}
