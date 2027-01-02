//! A device whose version lacks a feature must keep the records of that
//! feature, pass them on, and show them after an update.
//!
//! A sync `Node` always adds the built-in features, so in the history over
//! several devices only a test feature can be missing. This part takes the
//! signed records of that history, and stores them below the `Node`, where
//! any registered feature can be missing.
use super::super::{
    DiskCorruption, Join, Personal, ROOMS, Room, TestRosterBuilder, apply_disk_corruption, id,
    network, seed_aud, seed_dev, seed_event, store,
};
use super::*;
use lalia_core::sync::{
    Action, Config, Damaged, Inclusion, Incoming, JobKind, Kind, Limits, Opened, Plaintext, Status,
};
use lalia_core::{CoreStore, TxPlan};
use lalia_node::sync::app_reader::Preview;
use lalia_proto::ids::EntryHash;
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sender_keys::PersistedKeyBook;
use lalia_proto::sync::Session;
use lalia_proto::trust::{Event, SyncScope};
use lalia_proto::wire::SignedEnvelope;

pub(super) const NOTE_WHOLE: &str = "later change of a note read after an update";
pub(super) const NOTE_BEGUN: &str = "later beginning of a note read after an update";

/// With the author's number of it.
type Record = (Id, EntryHash, Vec<u8>, u64);

fn open(core: &CoreConfig) -> CoreStore {
    let config = Config {
        network: network(),
        service: seed_dev(250),
        local: id(1),
        limits: Limits::default(),
    };
    let mut store = CoreStore::open(core.clone(), config).unwrap();
    store.set_local_author(Some(fixture_author(id(1))));
    store
}

// The entries that a device lists for others, in its own order.
fn listed(
    rows: impl Fn(AudienceId) -> Vec<Inclusion>,
    record: impl Fn(AudienceId, EntryHash) -> lalia_core::sync::Record,
) -> Vec<Record> {
    let rows = ROOMS.into_iter().flat_map(|r| {
        let rows = rows(r.a()).into_iter();
        rows.map(move |row| (r.a(), row.key.id()))
    });
    rows.filter_map(|(a, hash)| {
        let r = record(a, hash);
        (r.kind == Kind::Entry).then(|| {
            assert_eq!(r.status, Status::Admitted);
            let message = MessageRef {
                device: r.signer,
                event_id: r.event.unwrap(),
            };
            ((a, message), hash, r.raw, r.author_seq.unwrap())
        })
    })
    .collect()
}

fn stored(store: &CoreStore) -> Vec<Record> {
    let db = store.sync().unwrap();
    listed(
        |a| db.inclusions(a, 0, 1000).unwrap(),
        |a, hash| db.record(a, hash).unwrap().unwrap(),
    )
}

fn sync(store: &mut CoreStore, action: Action) {
    let plan = TxPlan {
        sync: Some(action),
        ..Default::default()
    };
    store.commit_tx_plan(&plan).unwrap();
}

fn trust(store: &CoreStore, event: Event) -> Action {
    Action::Trust {
        staged: store.sync().unwrap().stage(event).unwrap(),
        origin: None,
    }
}

// Give a new store of device 1 the members and the keys, but no entries.
fn begin(core: &CoreConfig, head: SignedEnvelope, keys: &PersistedKeyBook) -> CoreStore {
    let mut store = open(core);
    let dms = ROOMS.into_iter().filter(|r| r.dm());
    let joins = dms.map(|r| Join(r, 1).event().unwrap());
    for event in std::iter::once(Event::Roster(head)).chain(joins) {
        let action = trust(&store, event);
        sync(&mut store, action);
    }
    let plan = TxPlan {
        key_base: Some(store.sync().unwrap().key_base()),
        key_book: Some(keys.clone()),
        personal: Some(Personal.a()),
        ..Default::default()
    };
    store.commit_tx_plan(&plan).unwrap();
    store
}

// Sharing work needs the keys of a running device. The rest needs none.
fn drain(store: &mut CoreStore) {
    loop {
        let jobs = store.sync().unwrap().jobs(0).unwrap();
        let Some(job) = jobs.into_iter().find(|j| j.position.kind != JobKind::Share) else {
            return;
        };
        sync(
            store,
            Action::Page {
                position: job.position,
                opened: vec![],
                seal: None,
            },
        );
    }
}

fn message(n: u64) -> MessageRef {
    MessageRef {
        device: id(2),
        event_id: seed_event(n),
    }
}

fn deliver(db: &mut CoreStore, label: FeatureLabel, fact: &Fact<Payload>, seq: u64) -> EntryHash {
    let (chat, m) = fact.id;
    let entry = store::stage(chat, m.device, m.event_id, label, &fact.value, seq).unwrap();
    let hash = entry_envelope_hash(&entry.envelope);
    let input = lalia_node::AcceptedInput {
        chat,
        device: m.device,
        event_id: m.event_id,
        author: fixture_author(m.device),
        signed_time_ms: None,
        payload: fact.value.clone(),
    };
    store::receive(db, input, entry);
    hash
}

/// Device 2 was outside the channel when its post arrived. Relisting it
/// admits the saved envelope through a recheck, without another delivery.
fn admit_later(db: &mut CoreStore, chats: &[AudienceId]) {
    let chat = chats[0];
    store::grant(db, 1, &[chat]);
    let roster = TestRosterBuilder::new(store::config().network, 250)
        .version(2)
        .member(1, Role::Founder, true)
        .member(2, Role::Member, true)
        .device(1, 1, true)
        .device(2, 2, true)
        .audience(chat, AudienceKind::Channel, &[1])
        .sign();
    let change = trust(db, Event::Roster(roster));
    sync(db, change);
    let held = post((chat, message(1)), "held".into());
    let hash = deliver(db, FeatureLabel::Chat, &held, 1);
    let record = |db: &CoreStore| db.sync().unwrap().record(chat, hash).unwrap().unwrap();
    assert_eq!(record(db).status, Status::HeldSeal);
    let before = sql::collect(lalia_core::snapshot(db, None).unwrap());
    assert!(before.entries.is_empty());
    store::grant(db, 3, chats);
    let reader = db.sync().unwrap();
    let job = reader
        .jobs(0)
        .unwrap()
        .into_iter()
        .find(|j| j.position.kind == JobKind::Recheck)
        .unwrap();
    let work = reader.work(&job.position).unwrap();
    let [(id, envelope)] = work.open.as_slice() else {
        panic!("expected the held post");
    };
    assert_eq!(*id, hash);
    sync(
        db,
        Action::Page {
            position: job.position,
            opened: vec![Opened {
                id: hash,
                raw_hash: *blake3::hash(envelope.as_bytes()).as_bytes(),
                plaintext: Plaintext::Opened(held.value),
            }],
            seal: None,
        },
    );
    assert_eq!(record(db).status, Status::Admitted);
}

#[test]
fn first_sync_finishes_with_a_held_seal_damage_or_a_newer_feature() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("first.sqlite");
    let core = CoreConfig::persistent(&path, ops());
    let mut db = store::open(core.clone());
    let chats = [1, 2, 3].map(seed_aud);
    let [held, broken, newer] = chats;
    let roster = TestRosterBuilder::new(store::config().network, 250)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        .member(3, Role::Member, true)
        .device(3, 3, true)
        .audience(held, AudienceKind::Channel, &[1, 3])
        .audience(broken, AudienceKind::Channel, &[1, 2, 3])
        .audience(newer, AudienceKind::Channel, &[1, 2, 3]);
    store::grant_with(&mut db, roster, &chats, &[1, 2, 3]);
    let due = |db: &CoreStore| db.sync().unwrap().channels_to_fetch().unwrap();
    assert_eq!(due(&db), chats.into());
    let untouched = |db: &CoreStore| chats.map(|a| db.sync().unwrap().untouched(a).unwrap());
    assert_eq!(untouched(&db), [true; 3]);
    let send = |db: &mut CoreStore, chat, feature| {
        deliver(db, feature, &post((chat, message(1)), "late".into()), 1)
    };
    let seal = send(&mut db, held, FeatureLabel::Chat);
    let hash = send(&mut db, broken, FeatureLabel::Chat);
    send(&mut db, newer, FeatureLabel::from_tag(u32::MAX));
    drop(db);
    let fault = DiskCorruption::CorruptSyncRecord {
        audience_id: broken,
        id: hash,
        bytes: vec![0xff],
    };
    assert_eq!(apply_disk_corruption(&path, fault).unwrap(), 1);
    let mut db = store::open(core.clone());
    let error = db.sync().unwrap().verified(broken, hash).unwrap_err();
    sync(
        &mut db,
        Action::Damage(*error.downcast_ref::<Damaged>().unwrap()),
    );
    // Peer 3 compared an empty prefix. The later records do not have to
    // be on both sides yet, and a refusal does not count as a comparison.
    let compare = |db: &mut CoreStore, audience, clean_through| {
        sync(
            db,
            Action::Complete {
                session: Session {
                    peer: seed_dev(3),
                    audience,
                    start: [7; 16],
                    counter: 1,
                },
                clean_through,
                full_cut: Some(0),
            },
        );
    };
    compare(&mut db, held, None);
    assert_eq!(due(&db), chats.into());
    let rev = db.state_rev();
    compare(&mut db, held, Some(0));
    assert_eq!(due(&db), [broken, newer].into(), "waiting for a seal");
    assert_ne!(rev, db.state_rev());
    compare(&mut db, broken, Some(0));
    assert_eq!(due(&db), [newer].into(), "waiting for a repair");
    db.start_chat_rebuild_version(newer, db.view_version())
        .unwrap();
    compare(&mut db, newer, Some(0));
    assert_eq!(due(&db), [newer].into(), "the view is still preparing");
    drop(db);
    let mut db = store::open(core.clone());
    assert_eq!(due(&db), [newer].into());
    lalia_core::observe::old::rebuild(&mut db).unwrap();
    assert!(due(&db).is_empty(), "waiting for an upgrade");
    let read = db.sync().unwrap();
    assert_eq!(
        read.record(held, seal).unwrap().unwrap().status,
        Status::HeldSeal
    );
    assert!(read.holds_unread(held).unwrap());
    assert!(!read.holds_damage(held).unwrap());
    assert!(read.holds_damage(broken).unwrap());
    assert!(read.holds_unread(broken).unwrap());
    assert!(db.holds_unshown(newer).unwrap());
    for chat in [held, newer] {
        assert_eq!(db.newest_message(chat).unwrap(), None);
    }
    assert_eq!(untouched(&db), [false; 3], "something is there, not shown");
    drop(db);
    assert!(due(&store::open(core)).is_empty());
}

#[test]
fn adding_chat_after_receive_matches_a_full_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let chats = [1, 2, 3, 4, 5].map(seed_aud);
    let [_, plain, replaced, repaired, withdrawn] = chats;
    let label = FeatureLabel::Chat;
    let replay =
        |name: &str, force: bool| {
            let path = dir.path().join(name);
            let current = CoreConfig::persistent(&path, ops());
            let mut older = current.clone();
            older.features.retain(|f| f.label != label);
            // Only the independent replay has another reason to rebuild.
            if force {
                older.view_version += 1;
            }
            let mut db = store::open(older.clone());
            admit_later(&mut db, &chats);
            let send = |db: &mut CoreStore, chat, text: &str, seq| {
                deliver(db, label, &post((chat, message(1)), text.into()), seq)
            };
            send(&mut db, plain, "plain", 1);
            send(&mut db, replaced, "first", 1);
            send(&mut db, replaced, "second", 2);
            send(&mut db, withdrawn, "gone", 1);
            let take_back = delete((withdrawn, message(2)), message(1));
            deliver(&mut db, label, &take_back, 2);
            let hash = send(&mut db, repaired, "repaired", 1);
            drop(db);
            let fault = DiskCorruption::CorruptSyncRecord {
                audience_id: repaired,
                id: hash,
                bytes: vec![0xff],
            };
            assert_eq!(apply_disk_corruption(&path, fault).unwrap(), 1);
            let mut db = store::open(older);
            let error = db.sync().unwrap().verified(repaired, hash).unwrap_err();
            sync(
                &mut db,
                Action::Damage(*error.downcast_ref::<Damaged>().unwrap()),
            );
            let damaged = db.sync().unwrap().record(repaired, hash).unwrap().unwrap();
            assert!(damaged.damage.is_some() && damaged.sequence.is_none());
            assert_eq!(send(&mut db, repaired, "repaired", 1), hash);
            let reader = db.sync().unwrap();
            assert!(reader.verified(repaired, hash).unwrap().is_some());
            drain(&mut db);
            let before = sql::read(sql::collect(lalia_core::snapshot(&db, None).unwrap()));
            assert!(before.items.is_empty());
            assert_eq!(before.entries.len(), 6);
            assert!(before.entries.iter().all(|e| {
                e.feature == label && e.item.is_empty() && e.stamp.is_none() && !e.mark
            }));
            assert!(db.pending_rebuild_chats().unwrap().is_empty());
            drop(db);
            let mut db = store::open(current);
            assert_eq!(db.pending_rebuild_chats().unwrap(), chats);
            lalia_core::observe::old::rebuild(&mut db).unwrap();
            sql::collect(lalia_core::snapshot(&db, None).unwrap())
        };
    let added = replay("added.sqlite", false);
    assert_eq!(added, replay("full.sqlite", true));
    let saved = sql::read(added);
    assert_eq!(saved.items.len(), chats.len());
    for (chat, text) in chats
        .into_iter()
        .zip(["held", "plain", "second", "repaired"])
    {
        let item = saved.items.iter().find(|i| i.chat == chat).unwrap();
        assert_eq!(item.text.as_deref(), Some(text));
    }
    let gone = saved.items.iter().find(|i| i.chat == withdrawn).unwrap();
    assert_eq!(gone.status, ItemStatus::Deleted);
}

/// An unknown feature has an empty item key, which is stored by number.
/// An ordinary post (NULL item) can survive from an earlier registry if
/// removal was interrupted before the walk reached it.
#[test]
fn adding_chat_restarts_an_unfinished_removal_for_an_ordinary_post_or_mark() {
    let dir = tempfile::tempdir().unwrap();
    let current = CoreConfig::persistent(dir.path().join("again.sqlite"), ops());
    let mut older = current.clone();
    older.features.retain(|f| f.label != FeatureLabel::Chat);
    let chats = [1, 2].map(seed_aud);
    let mut db = store::open(current.clone());
    store::grant(&mut db, 1, &chats);
    for chat in chats {
        let first = post((chat, message(1)), "first".into());
        deliver(&mut db, FeatureLabel::Chat, &first, 1);
    }
    let posts = sql::collect(lalia_core::snapshot(&db, None).unwrap());
    assert_eq!(posts.items.len(), 2);
    assert!(
        posts.items.iter().all(|i| i.row < 0),
        "expected ordinary posts"
    );
    drop(db);
    let mut db = store::open(older);
    assert_eq!(db.pending_rebuild_chats().unwrap(), chats);
    // Advance both chats beyond the removal's cap. In the second, the
    // new version takes the event away, leaving only a Chat departure mark.
    for (chat, event) in chats.into_iter().zip([2, 1]) {
        let other = post((chat, message(event)), "other".into());
        deliver(&mut db, FeatureLabel::from_tag(u32::MAX), &other, 2);
    }
    let cap = |db: &CoreStore, chat| db.chat_run_state(chat).unwrap().unwrap().cap;
    let before = chats.map(|chat| cap(&db, chat));
    drop(db);
    let mut db = store::open(current);
    for (chat, old) in chats.into_iter().zip(before) {
        assert!(cap(&db, chat) > old, "did not restart {chat:?}");
    }
    lalia_core::observe::old::rebuild(&mut db).unwrap();
    let saved = sql::read(sql::collect(lalia_core::snapshot(&db, None).unwrap()));
    assert_eq!(saved.items.len(), 1);
    assert_eq!(saved.items[0].chat, chats[0]);
    assert!(saved.entries.iter().any(|e| e.chat == chats[1] && e.mark));
}

impl Kit {
    /// The messages in this record.
    fn brings(&self, (a, record): Id) -> impl Iterator<Item = Id> {
        let all = self.messages(record.event_id).into_iter();
        all.map(move |event_id| (a, MessageRef { event_id, ..record }))
    }

    fn receive(&self, store: &mut CoreStore, record: &Record) {
        let (key, hash, raw, number) = record;
        let a = key.0;
        let envelope = SignedEnvelope::from_bytes(raw).unwrap();
        let value = match self.losers.get(hash) {
            Some(w) => w.fact.value.clone(),
            None => self.body(*key, *number, |own| own),
        };
        // With no other reader, the entries can only be the device's own.
        let full = |&d: &u8| {
            let db = store.sync().unwrap();
            db.trust().session(id(d), a) == SyncScope::Full
        };
        let action = Action::Record {
            audience: a,
            records: vec![Incoming {
                envelope,
                plaintext: Some(Plaintext::Opened(value)),
            }],
            origin: [2, 3].iter().find(|d| full(d)).map(|&d| Session {
                peer: id(d),
                audience: a,
                start: [7; 16],
                counter: 1,
            }),
        };
        sync(store, action);
    }

    fn check_older(
        &self,
        store: &CoreStore,
        label: FeatureLabel,
        records: &[Record],
    ) -> sql::Saved {
        let mut kept = stored(store);
        kept.sort();
        let mut wanted = records.to_vec();
        wanted.sort();
        assert!(kept == wanted, "{label:?}: records changed or not listed");
        let cursor = lalia_core::snapshot(store, None).unwrap();
        let saved = sql::read(sql::pages(cursor, 1000, None));
        let messages = records.iter().flat_map(|r| self.brings(r.0)).count();
        assert_eq!(saved.entries.len(), messages - self.losers.len());
        assert!(saved.items.iter().all(|i| i.feature != label));
        for e in saved.entries.iter().filter(|e| e.feature == label) {
            assert!(e.payload == self.facts[&(e.chat, e.id)].value);
            assert!(e.item.is_empty() && e.stamp.is_none());
        }
        saved
    }

    fn learn_feature(&self, core: &mut CoreConfig) {
        core.features = ops();
        core.chunk_size = self.chunk();
    }

    /// A device can learn the feature while it has only some of the records.
    /// It then reads changes again whose Create is not here.
    async fn part(
        &mut self,
        dir: &std::path::Path,
        source: &Peer,
        (head, keys): (&SignedEnvelope, &PersistedKeyBook),
        records: &[Record],
        label: FeatureLabel,
    ) {
        let mut len = self.older.next(records.len() + 1);
        // Keep the drawn prefix, extending it through a child if possible.
        // Delay its exact root even when the root arrived first.
        let mut delayed = None;
        if label == FeatureLabel::App {
            if let Some((i, root)) = records
                .iter()
                .enumerate()
                .find_map(|(i, r)| self.app_parent(r.0).map(|root| (i, root)))
            {
                len = len.max(i + 1);
                delayed = Some((records[i].0, root));
            } else if let Some(i) = records.iter().position(|r| self.app_ids.contains_key(&r.0)) {
                len = len.max(i + 1);
            }
        }
        // The device could have the loser of two entries with one event.
        let records = records[..len].iter().filter(|r| !self.sent_twice(r.0));
        let records = records.filter(|r| delayed.is_none_or(|(_, root)| r.1 != root.hash));
        let records: Vec<_> = records.cloned().collect();
        let mut core = CoreConfig::persistent(dir.join("part.sqlite"), ops());
        core.features.retain(|f| f.label != label);
        let mut store = begin(&core, head.clone(), keys);
        for record in &records {
            self.receive(&mut store, record);
        }
        drain(&mut store);
        let saved = sql::read(sql::pages(
            lalia_core::snapshot(&store, None).unwrap(),
            1000,
            None,
        ));
        drop(store);
        self.learn_feature(&mut core);
        let chunk = core.chunk_size;
        let mut part = Self {
            app_ids: records
                .iter()
                .filter_map(|r| self.app_ids.get(&r.0).map(|&hash| (r.0, hash)))
                .collect(),
            facts: (records.iter())
                .flat_map(|r| self.brings(r.0))
                .map(|id| (id, self.facts[&id].clone()))
                .collect(),
            pages: self.pages.clone(),
            before: BTreeMap::from([(id(1), Before::of(&saved, |e| e.feature != label))]),
            ..Self::default()
        };
        part.begin_anew();
        let p = Peer::open(1, core, source.now).await;
        while p.node.step_due(None).await.unwrap() {}
        let rooms = ROOMS.map(Room::a);
        part.check(&p, Personal.a(), &rooms, &BTreeSet::new());
        if let Some((child, root)) = delayed {
            assert!(part.app_ids.contains_key(&child));
            assert!(part.app_ids.len() < self.app_ids.len());
            assert!(p.node.record(root.audience, root.hash).unwrap().is_none());
            let answer = p.node.app_preview(root.audience, root).unwrap();
            assert_eq!(answer, Preview::Pending);
            self.seen.count("App partial upgrade");
        }
        let mut asked = 0;
        for f in (self.features.iter()).filter(|f| f.ops().shows_without_create) {
            let mut items = BTreeMap::<&Key, Vec<_>>::new();
            for fact in part.facts.values() {
                if let Some(key) = (fact.item.as_ref()).filter(|k| k.1 == f.ops().label) {
                    items.entry(key).or_default().push((0, fact));
                }
            }
            items.retain(|_, entries| !entries.iter().any(|(_, fact)| makes_item(fact)));
            let shown = |entries: &&Vec<_>| entries.len() > chunk && f.primary(entries).is_some();
            let paged = items.values().filter(shown).count();
            let items: Vec<_> = items.into_keys().cloned().collect();
            for item in items {
                for _ in 0..2 {
                    asked += 1;
                    part.orphan(&p, &rooms, &item, asked).await;
                }
            }
            part.seen.many(orphan(f.name(), PAGED), paged);
        }
        part.check(&p, Personal.a(), &rooms, &BTreeSet::new());
        p.node.shutdown().await.unwrap();
        self.seen.add_of(&part.seen, ORPHAN);
    }

    /// Device 1 has the same key as before, but a new table and no files.
    fn begin_anew(&mut self) {
        let own = self.facts.values().filter(|f| f.id.1.device == id(1));
        let asked = super::files::Asked::anew(own.filter_map(|f| Some((f.item.clone()?, f.id))));
        self.files.insert(1, asked);
    }

    /// Set up device 1 again on a version without one feature, and give it
    /// every record of the history in a drawn order. A second device
    /// receives them from there. Then both must show the same as the model.
    pub async fn older(&mut self, dir: &std::path::Path, source: &Peer, head: SignedEnvelope) {
        let label = self.readers[self.older.next(self.readers.len())]
            .ops()
            .label;
        self.without(dir, source, head, label).await;
    }

    pub async fn without(
        &mut self,
        dir: &std::path::Path,
        source: &Peer,
        head: SignedEnvelope,
        label: FeatureLabel,
    ) {
        let feature = self
            .readers
            .iter()
            .find(|f| f.ops().label == label)
            .unwrap();
        let name = feature.name();
        first::step("older", 0, Some(0), format_args!("without {name}"));
        eprintln!("peer-older without {name}");
        let node = &source.node;
        let keys = node.observe_snapshot().unwrap().key_book().unwrap();
        let mut records = listed(
            |a| node.inclusion_page(a, 0, 1000).unwrap().2,
            |a, hash| node.record(a, hash).unwrap().unwrap(),
        );
        let messages = records.iter().flat_map(|r| self.brings(r.0)).count();
        assert_eq!(messages, self.facts.len() + self.losers.len());
        let turn = |i: usize| self.picks[i % self.picks.len()].0;
        let mut order: Vec<_> = (0..records.len()).collect();
        order.sort_by_key(|&i| (turn(i), i));
        records = order.into_iter().map(|i| records[i].clone()).collect();

        let mut core = CoreConfig::persistent(dir.join("older.sqlite"), ops());
        core.features.retain(|f| f.label != label);
        let mut older = begin(&core, head.clone(), &keys);
        let half = self.older.next(records.len() + 1);
        for (i, record) in records.iter().enumerate() {
            if i == half {
                drop(older);
                older = open(&core);
            }
            self.receive(&mut older, record);
        }
        drain(&mut older);
        if label == FeatureLabel::App && !self.app_ids.is_empty() {
            self.check_older(&older, label, &records);
            drop(older);
            older = open(&core);
        }
        let saved = self.check_older(&older, label, &records);
        let before = Before::of(&saved, |e| e.feature != label);
        let unknown = saved.entries.iter().filter(|e| e.feature == label).count();
        self.seen.many(format!("{name} older"), unknown);
        if label == FeatureLabel::App {
            assert_eq!(unknown, self.app_ids.len());
            self.seen.many("App reopened opaque", unknown);
        }

        self.part(dir, source, (&head, &keys), &records, label)
            .await;

        let current = CoreConfig::persistent(dir.join("current.sqlite"), ops());
        let mut store = begin(&current, head, &keys);
        for record in stored(&older) {
            self.receive(&mut store, &record);
        }
        drop((older, store));
        self.learn_feature(&mut core);
        let rooms = ROOMS.map(Room::a);
        let mut fresh = Self {
            facts: self.facts.clone(),
            app_ids: self.app_ids.clone(),
            pages: self.pages.clone(),
            losers: self.losers.clone(),
            contests: self.contests.clone(),
            before: BTreeMap::from([(id(1), before)]),
            ..Self::default()
        };
        fresh.begin_anew();
        for (core, cell) in [
            (core, "App upgraded preview"),
            (current.clone(), "App forwarded preview"),
        ] {
            let p = Peer::open(1, core, source.now).await;
            while p.node.step_due(None).await.unwrap() {}
            let before = fresh.seen.of("App child checked");
            fresh.check(&p, Personal.a(), &rooms, &BTreeSet::new());
            if label == FeatureLabel::App {
                self.seen
                    .many(cell, fresh.seen.of("App child checked") - before);
            }
            p.node.shutdown().await.unwrap();
            // The second device had every feature from the start.
            fresh.before.clear();
        }
        self.updated(current, fresh, source.now).await;
    }

    /// Change a drawn subset of digests in either direction. The later
    /// reader of notes also understands entries this version only keeps.
    async fn updated(&self, mut core: CoreConfig, mut kit: Self, now: i64) {
        let new = |f: &Fact<Payload>| (later::updated(f) != *f).then_some(f.id);
        let new: BTreeSet<_> = kit.facts.values().filter_map(new).collect();
        let begins = |id: &&Id| kit.facts[*id].item.as_ref().is_some_and(|k| k.2.is_empty());
        let begun = new.iter().filter(begins).count();
        self.seen.many(NOTE_BEGUN, begun);
        self.seen.many(NOTE_WHOLE, new.len() - begun);
        let store = open(&core);
        let cursor = lalia_core::snapshot(&store, None).unwrap();
        let saved = sql::read(sql::pages(cursor, 1000, None));
        drop(store);
        let mut changed = BTreeSet::new();
        let index = self.pick(0).next(saved.entries.len().max(1));
        let chosen = saved.entries.get(index).map(|e| e.feature);
        for (i, feature) in core.features.iter_mut().enumerate() {
            let mut pick = self.pick(i + 1);
            if feature.label == FeatureLabel::Notes && !new.is_empty() {
                *feature = later::note_rules();
            } else if pick.next(2) == 0 && Some(feature.label) != chosen {
                continue;
            } else if pick.next(2) == 0 {
                feature.view_version = feature.view_version.wrapping_add(1);
            } else {
                feature.view_version = feature.view_version.wrapping_sub(1);
            }
            changed.insert(feature.label);
        }
        let affected: BTreeSet<_> = saved
            .entries
            .iter()
            .filter(|e| changed.contains(&e.feature))
            .map(|e| e.chat)
            .collect();
        first::step("older", 1, None, format_args!("changed {changed:?}"));
        // What had a row of its own is read again and gets a new number.
        let known = |e: &sql::Entry| !e.item.is_empty() || !new.contains(&(e.chat, e.id));
        kit.before = BTreeMap::from([(id(1), Before::of(&saved, known))]);
        if !new.is_empty() {
            kit.updated = true;
            for fact in kit.facts.values_mut() {
                *fact = later::updated(fact);
            }
            for w in kit.losers.values_mut() {
                w.fact = later::updated(&w.fact);
            }
        }
        core.chunk_size = self.chunk();
        // Copy the closed database before either reader starts. The other
        // copy has a changed core version so every chat must be rebuilt.
        let path = core.path.as_ref().unwrap();
        let copy = path.with_extension("full");
        std::fs::copy(path, &copy).unwrap();
        let mut full = core.clone();
        full.path = Some(copy);
        full.view_version += 1;
        let replay = async |config: CoreConfig, expected: BTreeSet<AudienceId>| {
            let pending = open(&config).pending_rebuild_chats().unwrap();
            assert_eq!(pending, Vec::from_iter(expected), "changed {changed:?}");
            let p = Peer::open(1, config, now).await;
            while p.node.step_due(None).await.unwrap() {}
            // Both must also match the independent window, count and
            // search models, including searches by attachment name.
            kit.check(&p, Personal.a(), &ROOMS.map(Room::a), &BTreeSet::new());
            let view = sql::read(sql::collect(p.node.observe_snapshot().unwrap()));
            let counts = ROOMS.map(|room| p.node.chat_state(room.a()).unwrap().1);
            p.node.shutdown().await.unwrap();
            (view.items, view.settings, counts)
        };
        let selective = replay(core, affected).await;
        let all = replay(full, saved.chats.keys().copied().collect()).await;
        assert!(selective == all, "changed {changed:?}");
    }
}
