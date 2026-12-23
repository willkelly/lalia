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
    clock_ok: bool,
    key: KeyId,
    request: CommandRequest<ChatCommand>,
}

impl Post {
    fn commit(&self, store: &mut CoreStore, nr: i64) -> SignedEnvelope {
        let a = self.request.chat;
        let device = id(self.seed);
        let actor = CommandActor {
            device,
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
            &actor,
            self.now,
            |event_id, payload, seq| {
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
                    hour: Some(self.now.div_euclid(3_600_000)),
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
                key: ComparisonKey::Entry(Hour::from_stamp(self.now).unwrap(), hash),
                signer: d,
            }
        );
    }

    fn credit(&self, n: &Node, hash: EntryHash, expected: bool) {
        let a = self.request.chat;
        assert_eq!(n.record(a, hash).unwrap().unwrap().delivered, expected);
        assert_eq!(n.unconfirmed(a).unwrap(), u64::from(!expected));
        assert_eq!(n.clock_skew_seconds().is_none(), self.clock_ok);
        let visible = expected && self.clock_ok;
        let page = n.window::<ChatFeature>(a, None, 50).unwrap();
        let key = [
            id(self.seed).as_bytes().as_slice(),
            self.event.as_bytes().as_slice(),
        ]
        .concat();
        assert!(page.rows.iter().any(|row| matches!(row, WindowRow::Item {
            item_key, client_id: Some(action), delivered, ..
        } if *item_key == key && action == &self.request.action_id && *delivered == visible)));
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
    let post = Post {
        seed: p.seed,
        event,
        now: p.now,
        clock_ok: p.now.abs_diff(h.peers[j].now) <= 300_000,
        key: h.keys[&(room, key)],
        seq: u64::try_from(prior_posts).unwrap() + 1,
        request: CommandRequest {
            chat: a,
            action_id: hex::encode(event.as_bytes()),
            explicit_event_id: Some(event),
            base_nr: None,
            base_fingerprint: None,
            command: chat_command::post_body(text.clone(), None, p.now),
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
    let message = MessageRef {
        device: d,
        event_id: event,
    };
    let written = features::Written::post((a, message), text, now);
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
    assert_eq!(published.chat, author_token + u64::from(post.clock_ok));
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
    assert!(h.peers.iter().all(|p| h.complete(p)));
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
            let mut totals = Totals::default();
            for (i, r) in prefix {
                h.post(i, r, &mut totals).await;
            }
            h.connect(t).await;
            h.drain(first).await;
            handoff(&mut h, writer, room, first, t).await;
            for p in &h.peers {
                p.node.shutdown().await.unwrap();
            }
        });
    });
}
