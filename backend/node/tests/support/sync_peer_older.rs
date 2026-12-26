//! A device whose version lacks a feature must keep the records of that
//! feature, pass them on, and show them after an update.
//!
//! A sync `Node` always adds the built-in features, so in the history over
//! several devices only a test feature can be missing. This part takes the
//! signed records of that history, and stores them below the `Node`, where
//! any registered feature can be missing.
use super::super::{Join, Personal, ROOMS, Room, id, network, seed_dev};
use super::*;
use lalia_core::sync::{
    Action, Config, Inclusion, Incoming, JobKind, Kind, Limits, Plaintext, Status,
};
use lalia_core::{CoreStore, TxPlan};
use lalia_proto::ids::EntryHash;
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
        let len = self.older.next(records.len() + 1);
        // The device could have the loser of two entries with one event.
        let records = records[..len].iter().filter(|r| !self.sent_twice(r.0));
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
        core.features = ops();
        core.view_version += 1;
        core.chunk_size = self.chunk();
        let chunk = core.chunk_size;
        let mut part = Self {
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
        let feature = &self.features[self.older.next(self.features.len())];
        let (name, label) = (feature.name(), feature.ops().label);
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
        let saved = self.check_older(&older, label, &records);
        let before = Before::of(&saved, |e| e.feature != label);
        let unknown = saved.entries.iter().filter(|e| e.feature == label);
        self.seen.many(format!("{name} older"), unknown.count());

        self.part(dir, source, (&head, &keys), &records, label)
            .await;

        let current = CoreConfig::persistent(dir.join("current.sqlite"), ops());
        let mut store = begin(&current, head, &keys);
        for record in stored(&older) {
            self.receive(&mut store, &record);
        }
        drop((older, store));
        core.features = ops();
        core.view_version += 1;
        core.chunk_size = self.chunk();
        let rooms = ROOMS.map(Room::a);
        let mut fresh = Self {
            facts: self.facts.clone(),
            pages: self.pages.clone(),
            losers: self.losers.clone(),
            contests: self.contests.clone(),
            before: BTreeMap::from([(id(1), before)]),
            ..Self::default()
        };
        fresh.begin_anew();
        for core in [core, current.clone()] {
            let p = Peer::open(1, core, source.now).await;
            while p.node.step_due(None).await.unwrap() {}
            fresh.check(&p, Personal.a(), &rooms, &BTreeSet::new());
            p.node.shutdown().await.unwrap();
            // The second device had every feature from the start.
            fresh.before.clear();
        }
        self.updated(current, fresh, source.now).await;
    }

    /// The device gets the version that knows what this one only keeps. Then
    /// each note must be whole.
    async fn updated(&self, mut core: CoreConfig, mut kit: Self, now: i64) {
        let new = |f: &Fact<Payload>| (later::updated(f) != *f).then_some(f.id);
        let new: BTreeSet<_> = kit.facts.values().filter_map(new).collect();
        if new.is_empty() {
            return;
        }
        let begins = |id: &&Id| kit.facts[*id].item.as_ref().is_some_and(|k| k.2.is_empty());
        let begun = new.iter().filter(begins).count();
        self.seen.many(NOTE_BEGUN, begun);
        self.seen.many(NOTE_WHOLE, new.len() - begun);
        let store = open(&core);
        let cursor = lalia_core::snapshot(&store, None).unwrap();
        let saved = sql::read(sql::pages(cursor, 1000, None));
        drop(store);
        // What had a row of its own is read again and gets a new number.
        let known = |e: &sql::Entry| !e.item.is_empty() || !new.contains(&(e.chat, e.id));
        kit.before = BTreeMap::from([(id(1), Before::of(&saved, known))]);
        kit.updated = true;
        for fact in kit.facts.values_mut() {
            *fact = later::updated(fact);
        }
        for w in kit.losers.values_mut() {
            w.fact = later::updated(&w.fact);
        }
        core.features.retain(|f| f.label != FeatureLabel::Notes);
        core.features.push(later::note_rules());
        core.view_version += 1;
        core.chunk_size = self.chunk();
        let p = Peer::open(1, core, now).await;
        while p.node.step_due(None).await.unwrap() {}
        kit.check(&p, Personal.a(), &ROOMS.map(Room::a), &BTreeSet::new());
        p.node.shutdown().await.unwrap();
    }
}
