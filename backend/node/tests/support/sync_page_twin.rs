//! A page against the same messages sent singly. Two stores get the same
//! history, one with pages. Nobody who reads them may see a difference.
use super::*;
use hegel::{TestCase, generators as gs};
use lalia_proto::chat::{Count, MessageRef, ReactionState};
use lalia_proto::page::{Message, pack};
use lalia_test_fixtures::{EntryChange, SyncPart, old_view};
use std::collections::{BTreeMap, BTreeSet};

const HOUR: i64 = 3_600_000;
/// A message of a kind that nobody knows, and a map with a part that must be
/// understood and is not, packed as one stored block.
const NEWER: [u8; 7] = [0x82, 0x1a, 0xff, 0xff, 0xff, 0xff, 0xa0];
const NEWER_PAGE: [u8; 8] = [1, 3, 0, 252, 255, 0xa1, 5, 0];

/// What is wrong with a page as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Garbage,
    Newer,
    /// Its bytes cannot be opened, though the key is here.
    Closed,
    /// A message is from a later hour than the page.
    HourBefore,
    /// All messages are from earlier hours.
    HourAfter,
    /// A message has the number of the page, or a later one.
    Number,
}

/// One message, and the hour in which it says that it was written.
#[derive(Clone)]
struct Drawn {
    message: Message,
    hour: Option<i64>,
}

struct Twin {
    chat: AudienceId,
    writers: bulk::Writers,
    dir: tempfile::TempDir,
    /// The store with pages, then the one with singles.
    stores: [Option<CoreStore>; 2],
    next: BTreeMap<u8, u64>,
    /// For each version of an event, the record in either store.
    used: BTreeMap<(EventKey, u64), Vec<[EntryHash; 2]>>,
    events: Vec<EventKey>,
    /// What was sent, as it went to either store.
    sent: Vec<[Vec<(SignedEnvelope, Plaintext)>; 2]>,
    broken: BTreeSet<usize>,
    /// The pages that can be shown.
    good: BTreeSet<usize>,
    seen: Trace,
}
type EventKey = (u8, u64);

fn target((device, event): EventKey) -> MessageRef {
    MessageRef {
        device: seed_dev(device),
        event_id: seed_event(event),
    }
}

/// Whether the entry stands for its own message, and not for a part of another.
fn is_own(entry: &lalia_core::SnapshotEntry) -> bool {
    [&entry.device[..], &entry.event].concat() == entry.item
}

impl Twin {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let chat = seed_aud(1);
        let mut writers = None;
        let stores = [0, 1].map(|side| {
            let mut store = open(Self::config(&dir, side));
            writers = Some(prepare(&mut store, &[chat], true).0);
            Some(store)
        });
        Self {
            chat,
            writers: writers.unwrap(),
            dir,
            stores,
            next: BTreeMap::new(),
            used: BTreeMap::new(),
            events: Vec::new(),
            sent: Vec::new(),
            broken: BTreeSet::new(),
            good: BTreeSet::new(),
            seen: Trace::default(),
        }
    }

    fn config(dir: &tempfile::TempDir, side: usize) -> CoreConfig {
        let path = dir.path().join(format!("{side}.sqlite"));
        CoreConfig::persistent(path, builtin_features())
    }

    fn plain(sequence: u64) -> Vec<u8> {
        let payload = ChatPayload::Edit {
            mentioned_member_ids: None,
            posted_time_ms: i64::try_from(sequence).unwrap(),
            target: target((2, sequence)),
            text: "a text".into(),
            link_preview: None,
            origin: None,
        };
        encode(&payload).unwrap()
    }

    fn incoming(&self, feature: FeatureLabel, number: u64, payload: Vec<u8>) -> Incoming {
        Incoming {
            envelope: self.sign(feature, (2, number), number, 0, payload.clone()),
            plaintext: Some(Plaintext::Opened(payload)),
        }
    }

    /// A page of plain messages with these numbers. Its own comes after them.
    fn plain_page(&self, numbers: std::ops::Range<u64>) -> Incoming {
        let own = numbers.end;
        let message = |sequence| Message {
            event: seed_event(sequence),
            sequence,
            feature: FeatureLabel::Chat,
            payload: Self::plain(sequence),
        };
        let packed = pack(&numbers.map(message).collect::<Vec<_>>()).unwrap();
        self.incoming(FeatureLabel::Page, own, packed)
    }

    fn plain_single(&self, number: u64) -> Incoming {
        self.incoming(FeatureLabel::Chat, number, Self::plain(number))
    }

    /// The store with pages gets these from another device.
    fn receive(&mut self, records: Vec<Incoming>) {
        let plan = action(Action::Record {
            audience: self.chat,
            records,
            origin: Some(session(self.chat)),
        });
        let store = self.stores[0].as_mut().unwrap();
        let done = store.commit_tx_plan(&plan).unwrap();
        assert!(done.sync.outcomes.iter().all(|o| *o == Outcome::Stored));
    }

    fn number(&mut self, device: u8) -> u64 {
        let next = self.next.entry(device).or_insert(1);
        *next += 1;
        *next - 1
    }

    fn sign(
        &self,
        feature: FeatureLabel,
        (device, event): EventKey,
        sequence: u64,
        hour: i64,
        payload: Vec<u8>,
    ) -> SignedEnvelope {
        let input = AcceptedInput {
            chat: self.chat,
            device: seed_dev(device),
            event_id: seed_event(event),
            author: AuthorId::Member(seed_member(device)),
            signed_time_ms: None,
            payload,
        };
        let writer = &self.writers[&input.device];
        let entry = writer.entry(feature, &input, sequence);
        let mut body: EncryptedEntryBody = decode(&entry.envelope.payload).unwrap();
        body.hour = Some(hour);
        sign_encrypted_entry(&writer.signer, &body).unwrap()
    }

    /// A single for this version. Of two with one number the lower id counts,
    /// so its id lies to the others as that of the page does.
    fn twin(
        &mut self,
        id: EntryHash,
        event: EventKey,
        sequence: u64,
        hour: i64,
        payload: &[u8],
    ) -> SignedEnvelope {
        let key = (event, sequence);
        let others = self.used.get(&key).cloned().unwrap_or_default();
        let single = (0..10_000)
            .map(|_| self.sign(FeatureLabel::Chat, event, sequence, hour, payload.to_vec()))
            .find(|single| {
                let own = record_id(single);
                let same = |[page, single]: &[EntryHash; 2]| (id < *page) == (own < *single);
                others.iter().all(same)
            })
            .expect("a copy in this order");
        let pair = [id, record_id(&single)];
        self.used.entry(key).or_default().push(pair);
        single
    }

    fn payload(&mut self, tc: &TestCase, sequence: u64, event: EventKey) -> (Vec<u8>, Option<i64>) {
        let hour = tc.draw(gs::integers::<i64>().min_value(0).max_value(3));
        let posted_time_ms = hour * HOUR + i64::try_from(sequence).unwrap();
        // Also its own event, and one that never comes.
        let mut targets = self.events.clone();
        targets.extend([event, (2, 999)]);
        let of = target(tc.draw(gs::sampled_from(targets)));
        let kind = tc.draw(gs::integers::<u8>().max_value(8));
        let payload = match kind {
            0..=2 => ChatPayload::Post {
                label: Default::default(),
                posted_time_ms,
                text: format!("post {sequence}"),
                reply_to: tc.draw(gs::booleans()).then_some(of),
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                origin: None,
                sent_ms: None,
                count: tc.draw(gs::booleans()).then(|| Count {
                    now: i64::try_from(sequence).unwrap(),
                    prev: 0,
                }),
                poll: None,
            },
            3 | 4 => ChatPayload::Edit {
                mentioned_member_ids: None,
                posted_time_ms,
                target: of,
                text: format!("edit {sequence}"),
                link_preview: None,
                origin: None,
            },
            5 => ChatPayload::Withdraw {
                posted_time_ms,
                target: of,
            },
            6 => ChatPayload::Reaction {
                posted_time_ms,
                target: of,
                emoji: "👍".into(),
                desired: if tc.draw(gs::booleans()) {
                    ReactionState::Present
                } else {
                    ReactionState::Absent
                },
            },
            7 => return (NEWER.to_vec(), None),
            _ => return (vec![0xff], None),
        };
        (encode(&payload).unwrap(), Some(hour))
    }

    /// An event of this device: a new one, or a later version of an old one.
    fn event(&mut self, tc: &TestCase, device: u8, not: &BTreeSet<EventKey>) -> EventKey {
        let old: Vec<_> = (self.events.iter().copied())
            .filter(|e| e.0 == device && !not.contains(e))
            .collect();
        if !old.is_empty() && tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
            return tc.draw(gs::sampled_from(old));
        }
        self.new_event(device)
    }

    fn new_event(&mut self, device: u8) -> EventKey {
        let new = u64::try_from(self.events.len()).unwrap() + 1;
        self.events.push((device, new));
        (device, new)
    }

    fn single(&mut self, tc: &TestCase) {
        let device = tc.draw(gs::integers::<u8>().min_value(2).max_value(3));
        let event = self.event(tc, device, &BTreeSet::new());
        let sequence = self.number(device);
        let (payload, hour) = self.payload(tc, sequence, event);
        self.send_single(event, sequence, payload, hour.unwrap_or(1));
    }

    fn send_single(&mut self, event: EventKey, sequence: u64, payload: Vec<u8>, hour: i64) {
        let feature = FeatureLabel::Chat;
        let one = self.sign(feature, event, sequence, hour, payload.clone());
        let other = self.twin(record_id(&one), event, sequence, hour, &payload);
        let opened = Plaintext::Opened(payload);
        self.seen.same("twin", "single", "sent");
        self.send([vec![(one, opened.clone())], vec![(other, opened)]]);
    }

    fn page(&mut self, tc: &TestCase) {
        let mut drawn: Vec<Drawn> = Vec::new();
        let mut here = BTreeSet::new();
        // A bridge that lost its store may use its old numbers once more.
        let high = self.next.get(&2).copied().unwrap_or(1);
        let again = high > 1 && tc.draw(gs::integers::<u8>().max_value(3)) == 0;
        if again {
            let from = tc.draw(gs::integers::<u64>().min_value(1).max_value(high - 1));
            self.next.insert(2, from);
        }
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(5)) {
            let event = self.event(tc, 2, &here);
            here.insert(event);
            let sequence = self.number(2);
            let (payload, hour) = self.payload(tc, sequence, event);
            let foreign = tc.draw(gs::integers::<u8>().max_value(7)) == 0;
            let message = Message {
                event: seed_event(event.1),
                sequence,
                feature: if foreign {
                    FeatureLabel::Notes
                } else {
                    FeatureLabel::Chat
                },
                payload,
            };
            let hour = hour.filter(|_| !foreign);
            drawn.push(Drawn { message, hour });
        }
        let sequence = self.number(2);
        let known = drawn.iter().all(|d| d.hour.is_some());
        let newest = drawn.iter().filter_map(|d| d.hour).max();
        let mut faults = vec![Fault::None; 6];
        faults.extend([Fault::Garbage, Fault::Newer, Fault::Closed, Fault::Number]);
        faults.extend(newest.map(|_| Fault::HourBefore));
        faults.extend(known.then_some(Fault::HourAfter));
        let fault = tc.draw(gs::sampled_from(faults));
        let newest = newest.unwrap_or(2);
        let hour = match fault {
            Fault::HourBefore => newest - 1,
            Fault::HourAfter => newest + 1,
            Fault::None | Fault::Garbage | Fault::Newer | Fault::Closed | Fault::Number
                if known =>
            {
                newest
            }
            Fault::None | Fault::Garbage | Fault::Newer | Fault::Closed | Fault::Number => {
                newest + tc.draw(gs::integers::<i64>().min_value(0).max_value(1))
            }
        };
        let messages: Vec<_> = drawn.iter().map(|d| d.message.clone()).collect();
        let packed = match fault {
            Fault::Garbage | Fault::Closed => vec![7],
            Fault::Newer => NEWER_PAGE.to_vec(),
            Fault::None | Fault::HourBefore | Fault::HourAfter | Fault::Number => {
                pack(&messages).unwrap()
            }
        };
        let own = if fault == Fault::Number {
            sequence - 1
        } else {
            sequence
        };
        // Its own event is one that others may name.
        let event = (2, u64::try_from(self.events.len()).unwrap() + 1);
        self.events.push(event);
        let page = self.sign(FeatureLabel::Page, event, own, hour, packed.clone());
        let id = record_id(&page);
        let mut singles = Vec::new();
        if fault == Fault::None {
            for Drawn { message, hour: at } in drawn {
                let mut payload = message.payload;
                if message.feature != FeatureLabel::Chat {
                    payload = NEWER.to_vec();
                }
                let event = *here
                    .iter()
                    .find(|e| seed_event(e.1) == message.event)
                    .unwrap();
                let at = at.unwrap_or(hour);
                let single = self.twin(id, event, message.sequence, at, &payload);
                singles.push((single, Plaintext::Opened(payload)));
            }
        } else {
            let payload = if fault == Fault::Newer {
                NEWER.to_vec()
            } else {
                Vec::new()
            };
            let single = self.twin(id, event, own, hour, &payload);
            singles.push((single, Plaintext::Opened(payload)));
        }
        let mut opened = Plaintext::Opened(packed);
        if fault == Fault::Closed {
            opened = Plaintext::Unavailable;
            singles[0].1 = Plaintext::Unavailable;
        }
        self.seen.same(
            "twin",
            fault.name(),
            if again { "numbers again" } else { "sent" },
        );
        if fault == Fault::None {
            self.good.insert(self.sent.len());
        }
        self.send([vec![(page, opened)], singles]);
        self.next.entry(2).and_modify(|n| *n = high.max(*n));
    }

    fn commit(&mut self, records: &[Vec<(SignedEnvelope, Plaintext)>; 2]) {
        let results = [0, 1].map(|side| {
            let records = records[side]
                .iter()
                .map(|(envelope, plaintext)| Incoming {
                    envelope: envelope.clone(),
                    plaintext: Some(plaintext.clone()),
                })
                .collect();
            let plan = action(Action::Record {
                audience: self.chat,
                records,
                origin: Some(session(self.chat)),
            });
            let store = self.stores[side].as_mut().unwrap();
            let done = store.commit_tx_plan(&plan).unwrap();
            assert!(done.sync.damaged.is_empty());
            (done.assigned_nrs, done.visible_changed_chats)
        });
        assert_eq!(results[0], results[1], "what a commit says");
    }

    fn send(&mut self, records: [Vec<(SignedEnvelope, Plaintext)>; 2]) {
        self.commit(&records);
        self.sent.push(records);
        self.check();
    }

    /// The disk loses what was sent once, and a peer notices it.
    fn damage(&mut self, tc: &TestCase) {
        let whole: Vec<_> = (0..self.sent.len())
            .filter(|n| !self.broken.contains(n))
            .collect();
        if whole.is_empty() {
            return;
        }
        let n = tc.draw(gs::sampled_from(whole));
        let gone = tc.draw(gs::booleans());
        let bad = vec![0xff, 0];
        let mut parts = vec![None];
        if (self.sent[n].iter().flatten()).all(|(_, p)| matches!(p, Plaintext::Opened(_))) {
            parts.extend([SyncPart::Body(bad.clone()), SyncPart::Signature([9; 64])].map(Some));
            // The number of a page that is shown says nothing about a message.
            if self.good.contains(&n) {
                parts.push(Some(SyncPart::Number(1_000_000)));
            }
        }
        let part = tc.draw(gs::sampled_from(parts));
        for side in [0, 1] {
            drop(self.stores[side].take());
            let config = Self::config(&self.dir, side);
            for (envelope, _) in &self.sent[n][side] {
                let (audience_id, id) = (self.chat, record_id(envelope));
                let part = match &part {
                    Some(SyncPart::Number(_)) if side == 1 => Some(SyncPart::Body(bad.clone())),
                    part => part.clone(),
                };
                let fault = match part {
                    Some(part) => DiskCorruption::CorruptSyncPart {
                        audience_id,
                        id,
                        part,
                    },
                    None => DiskCorruption::CorruptSyncRecord {
                        audience_id,
                        id,
                        bytes: bad.clone(),
                    },
                };
                corrupt(&config, fault);
            }
            let mut store = open(config);
            for (envelope, _) in &self.sent[n][side] {
                let read = store
                    .sync()
                    .unwrap()
                    .verified(self.chat, record_id(envelope));
                let failure = read.unwrap_err();
                let report = *failure.downcast_ref::<Damaged>().expect("a report");
                store
                    .commit_tx_plan(&action(Action::Damage(report)))
                    .unwrap();
            }
            if gone {
                store.rebuild_view(self.chat, store.view_version()).unwrap();
                lalia_core::observe::old::rebuild(&mut store).unwrap();
            }
            self.stores[side] = Some(store);
        }
        self.broken.insert(n);
        let what = match part {
            None => "all of it",
            Some(SyncPart::Body(_)) => "body",
            Some(SyncPart::Signature(_)) => "signature",
            Some(SyncPart::Number(_)) => "number",
        };
        self.seen.same("twin", "on disk", what);
        self.seen
            .same("twin", "damaged", if gone { "rebuilt" } else { "kept" });
        self.check();
    }

    fn repair(&mut self, tc: &TestCase) {
        let broken: Vec<_> = self.broken.iter().copied().collect();
        if broken.is_empty() {
            return;
        }
        let n = tc.draw(gs::sampled_from(broken));
        self.commit(&self.sent[n].clone());
        self.broken.remove(&n);
        self.seen.same("twin", "damaged", "repaired");
        self.check();
    }

    /// The records of the pages that can be shown.
    fn pages(&self) -> Vec<EntryHash> {
        let page = |&n: &usize| record_id(&self.sent[n][0][0].0);
        self.good.iter().map(page).collect()
    }

    /// A reaction comes to a message that came in a page and is alone.
    fn join_in_page(&mut self, tc: &TestCase) -> Option<i64> {
        let entries = small_snapshot(self.stores[0].as_ref().unwrap()).entries;
        let pages = self.pages();
        let alone = entries.iter().filter(|e| {
            let paged = matches!(&e.version,
                SnapshotVersion::Entry { entry_hash, .. } if pages.contains(entry_hash));
            paged && is_own(e) && entries.iter().filter(|o| o.item == e.item).count() == 1
        });
        let alone: Vec<_> = alone.map(|e| (e.nr, e.event.clone())).collect();
        if alone.is_empty() {
            return None;
        }
        let (nr, own) = tc.draw(gs::sampled_from(alone));
        let of = (self.events.iter().copied()).find(|e| seed_event(e.1).as_bytes()[..] == own)?;
        let event = self.new_event(3);
        let sequence = self.number(3);
        let payload = ChatPayload::Reaction {
            posted_time_ms: HOUR,
            target: target(of),
            emoji: "👍".into(),
            desired: ReactionState::Present,
        };
        self.send_single(event, sequence, encode(&payload).unwrap(), 1);
        Some(nr)
    }

    /// An older version may have read another time or count in some messages.
    fn rebuild(&mut self, tc: &TestCase) {
        let joined = tc
            .draw(gs::booleans())
            .then(|| self.join_in_page(tc))
            .flatten();
        let before = self.read(0).0;
        let entries = small_snapshot(self.stores[0].as_ref().unwrap()).entries;
        let pages = self.pages();
        let mut older = Vec::new();
        for entry in &entries {
            let SnapshotVersion::Entry { entry_hash, .. } = &entry.version else {
                continue;
            };
            let most = if Some(entry.nr) == joined { 2 } else { 5 };
            let (stamp, count, what) = match tc.draw(gs::integers::<u8>().max_value(most)) {
                0 => (Some(Some(9)), Some(None), "another time"),
                1 => (Some(Some(9)), Some(Some(1)), "another time and count"),
                2 => (None, Some(Some(0)), "no count"),
                _ => continue,
            };
            let change = EntryChange {
                stamp,
                count,
                ..Default::default()
            };
            older.push((change, entry.nr));
            let own = is_own(entry);
            let shared = entries.iter().filter(|e| e.item == entry.item).count() > 1;
            let which = match (pages.contains(entry_hash), own, shared) {
                (true, true, true) => "page, joined",
                (true, true, false) => "page, alone",
                (true, false, _) => "page, part of another",
                (false, true, true) => "single, joined",
                (false, true, false) => "single, alone",
                (false, false, _) => "single, part of another",
            };
            self.seen
                .observed("S", "twin", "older version", what, which);
        }
        for side in [0, 1] {
            drop(self.stores[side].take());
            let config = Self::config(&self.dir, side);
            if !older.is_empty() {
                old_view(config.path.as_ref().unwrap(), self.chat, &older).unwrap();
            }
            let mut store = open(config);
            store.rebuild_view(self.chat, store.view_version()).unwrap();
            lalia_core::observe::old::rebuild(&mut store).unwrap();
            self.stores[side] = Some(store);
        }
        // A rebuild may be the first to find what is damaged. A damaged message
        // has no content, so it never takes the short way of one that is alone.
        if self.broken.is_empty() {
            assert_eq!(self.read(0).0, before, "the window of an older version");
        }
        self.seen.same("twin", "any", "rebuilt");
        self.check();
    }

    fn check(&self) {
        let [pages, singles] = [0, 1].map(|side| self.read(side));
        assert_eq!(pages.0, singles.0, "the window");
        assert_eq!(pages.1, singles.1, "unread and the last message");
        assert_eq!(pages.2.entries, singles.2.entries, "the entries");
        assert_eq!(pages.2, singles.2, "the store");
    }

    /// All that is shown, and the store without what may differ: the ids of
    /// the records, and the highest number, which a page has itself.
    fn read(&self, side: usize) -> (Vec<WindowRow>, String, CoreSnapshot) {
        let store = self.stores[side].as_ref().unwrap();
        let worker = RebuildWorker::from_store(store).unwrap();
        let shown = window::pages(200, 7, |before, limit| {
            let part = before.map_or(WindowPart::Newest, WindowPart::Before);
            let verify = WindowVerifyCtx {
                network_id: network(),
                show_damaged: true,
            };
            store
                .window_with_worker::<ChatFeature>(
                    self.chat,
                    &worker,
                    None,
                    part,
                    limit,
                    Some(verify),
                )
                .unwrap()
        });
        let summary = worker.chat_summary(store, self.chat).unwrap();
        let mut snapshot = small_snapshot(store);
        for entry in &mut snapshot.entries {
            if let SnapshotVersion::Entry { entry_hash, .. } = &mut entry.version {
                *entry_hash = EntryHash::from_bytes([0; 32]);
            }
        }
        snapshot.next_author_seq.clear();
        (shown.rows, format!("{summary:?}"), snapshot)
    }
}

impl Fault {
    fn name(self) -> &'static str {
        match self {
            Self::None => "good page",
            Self::Garbage => "garbage",
            Self::Newer => "newer page",
            Self::Closed => "closed page",
            Self::HourBefore => "message after its page",
            Self::HourAfter => "page after its messages",
            Self::Number => "number of the page",
        }
    }
}

/// An older version could not show this page. The present one can.
fn updated(tc: &TestCase, trace: &mut Trace) {
    let mut twin = Twin::new();
    // With old numbers it can lose every event to another record.
    let n = loop {
        twin.page(tc);
        let entries = small_snapshot(twin.stores[0].as_ref().unwrap()).entries;
        let has = |id| {
            (entries.iter()).any(
                |e| matches!(e.version, SnapshotVersion::Entry { entry_hash, .. } if entry_hash == id),
            )
        };
        let mut good = twin.good.iter().copied();
        if let Some(n) = good.find(|&n| has(record_id(&twin.sent[n][0][0].0))) {
            break n;
        }
    };
    let id = record_id(&twin.sent[n][0][0].0);
    let Plaintext::Opened(body) = twin.sent[n][0][0].1.clone() else {
        unreachable!("a good page")
    };
    let audience_id = twin.chat;
    let config = Twin::config(&twin.dir, 0);
    let part = |body| DiskCorruption::CorruptSyncPart {
        audience_id,
        id,
        part: SyncPart::Body(body),
    };
    drop(twin.stores[0].take());
    for fault in [DiskCorruption::HidePage { audience_id, id }, part(vec![7])] {
        apply_disk_corruption(config.path.as_deref().unwrap(), fault).unwrap();
    }
    let rebuild = |store: &mut CoreStore| {
        store
            .rebuild_view(audience_id, store.view_version())
            .unwrap();
        lalia_core::observe::old::rebuild(store).unwrap();
    };
    let events = |store: &CoreStore| -> Vec<Vec<u8>> {
        let entries = small_snapshot(store).entries;
        entries.into_iter().map(|e| e.event).collect()
    };
    let mut store = open(config.clone());
    rebuild(&mut store);
    let waiting = events(&store);
    let by_repair = tc.draw(gs::booleans());
    if by_repair {
        let read = store.sync().unwrap().verified(audience_id, id);
        let report = *read.unwrap_err().downcast_ref::<Damaged>().unwrap();
        store
            .commit_tx_plan(&action(Action::Damage(report)))
            .unwrap();
        let (envelope, plaintext) = twin.sent[n][0][0].clone();
        let records = vec![Incoming {
            envelope,
            plaintext: Some(plaintext),
        }];
        let origin = Some(session(audience_id));
        let repair = action(Action::Record {
            audience: audience_id,
            records,
            origin,
        });
        store.commit_tx_plan(&repair).unwrap();
    } else {
        drop(store);
        apply_disk_corruption(config.path.as_deref().unwrap(), part(body)).unwrap();
        store = open(config);
        rebuild(&mut store);
    }
    assert_ne!(events(&store), waiting, "it still waits");
    twin.stores[0] = Some(store);
    let [pages, singles] = [0, 1].map(|side| twin.read(side));
    // The numbers of their arrival are new, all else is as if nothing was.
    let shown = |rows: Vec<WindowRow>| -> Vec<WindowRow> {
        rows.into_iter()
            .map(|mut row| {
                match &mut row {
                    WindowRow::NotShown { nr, .. } => *nr = 0,
                    // Its number is also in the data, and in `unread` of a row
                    // that counts. The text is beside the data.
                    WindowRow::Item { view, .. } => {
                        (view.changed, view.data) = (0, Vec::new());
                        view.unread = view.unread.signum();
                    }
                }
                row
            })
            .collect()
    };
    assert_eq!(shown(pages.0), shown(singles.0), "the window");
    assert_eq!(pages.1, singles.1, "unread");
    let entries = |snapshot: CoreSnapshot| {
        let rows = snapshot.entries.into_iter().filter(|e| e.mark == 0);
        let mut rows: Vec<_> = rows
            .map(|e| (e.event, e.item, e.stamp, e.payload))
            .collect();
        rows.sort();
        rows
    };
    assert_eq!(entries(pages.2), entries(singles.2), "the entries");
    trace.same(
        "twin",
        "updated",
        if by_repair { "repair" } else { "rebuild" },
    );
}

/// The largest statement of a page's commit, in a chat with so many messages.
fn page_steps(before: u64) -> u64 {
    let mut twin = Twin::new();
    for from in (0..before).step_by(100) {
        let ten = (0..10).map(|n| twin.plain_page(from + n * 10 + 1..from + n * 10 + 10));
        twin.receive(ten.collect());
    }
    let last = twin.plain_page(before + 1..before + 10);
    let store = twin.stores[0].as_ref().unwrap();
    store.start_live_measurement().unwrap();
    twin.receive(vec![last]);
    let store = twin.stores[0].as_ref().unwrap();
    store
        .finish_live_measurement()
        .unwrap()
        .max_statement_vm_steps
}

/// A bridge that lost its store waits until all its numbers are back. Those of
/// an import are in pages.
#[test]
fn a_device_finds_its_numbers_in_its_pages() {
    let mut twin = Twin::new();
    let last = |twin: &Twin| {
        let read = twin.stores[0].as_ref().unwrap().sync().unwrap();
        read.last_without_hole(twin.chat, seed_dev(2)).unwrap()
    };
    // They have the numbers 1 to 4, 5 and 6, and 7 to 9. The last one was
    // signed after a loss, under 1 to 3.
    let [first, gap, second, again] =
        [1..4, 5..6, 7..9, 1..3].map(|numbers| twin.plain_page(numbers));
    let single = twin.plain_single(10);
    twin.receive(vec![first]);
    assert_eq!(last(&twin), Some(4));
    twin.receive(vec![second]);
    assert_eq!(last(&twin), None, "5 and 6 are missing");
    twin.receive(vec![gap]);
    assert_eq!(last(&twin), Some(9));
    twin.receive(vec![again]);
    assert_eq!(last(&twin), Some(9));
    let id = record_id(&single.envelope);
    twin.receive(vec![single]);
    assert_eq!(last(&twin), Some(10));
    // A page alone does not hide that its first messages are gone.
    let early = twin.plain_page(12..14);
    twin.receive(vec![early]);
    assert_eq!(last(&twin), None, "11 is missing");
    let late = twin.plain_single(11);
    twin.receive(vec![late]);
    assert_eq!(last(&twin), Some(14));
    let fault = DiskCorruption::CorruptSyncPart {
        audience_id: twin.chat,
        id,
        part: SyncPart::Body(vec![0xff, 0]),
    };
    drop(twin.stores[0].take());
    let config = Twin::config(&twin.dir, 0);
    corrupt(&config, fault);
    let mut store = open(config);
    let read = store.sync().unwrap().verified(twin.chat, id);
    let report = *read.unwrap_err().downcast_ref::<Damaged>().unwrap();
    let plan = action(Action::Damage(report));
    store.commit_tx_plan(&plan).unwrap();
    twin.stores[0] = Some(store);
    assert_eq!(last(&twin), None, "one is damaged");
}

/// An import writes thousands of pages into one chat.
#[test]
fn a_page_costs_the_same_in_a_long_chat() {
    let [short, long] = [200, 4_000].map(page_steps);
    eprintln!("steps of the largest statement: {short} and {long}");
    assert!(long < 2 * short, "{short} and {long}");
}

#[test]
fn a_page_that_waited_for_an_update_is_shown() {
    evidence::histories("page-update", 60, |tc, trace| updated(&tc, trace));
}

#[test]
fn a_page_is_what_its_messages_are_singly() {
    let owned = ["another time", "another time and count", "no count"].map(|what| {
        ["page, joined", "page, alone"].map(|which| ["S", "twin", "older version", what, which])
    });
    evidence::owning("page-twin", 300, owned.as_flattened(), |tc, trace| {
        let mut twin = Twin::new();
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(2).max_value(9)) {
            match tc.draw(gs::integers::<u8>().max_value(9)) {
                0..=4 => twin.page(&tc),
                5..=6 => twin.single(&tc),
                7 => twin.damage(&tc),
                8 => twin.repair(&tc),
                _ => twin.rebuild(&tc),
            }
        }
        std::mem::swap(trace, &mut twin.seen);
    });
}
