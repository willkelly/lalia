//! Compare public facts to the independent history before classifying any
//! transitions. Inspect refused and rolled-back ids as well as saved ones.
use super::*;
use lalia_contract::DamageItemData;
use lalia_core::sync::{Charge, Inclusion, Job, JobKind, Kind, Waiting};
use lalia_node::{
    ChatItemData, ChatStatus, ItemRowView, ItemStatus, WindowCursor, WindowPage, WindowPart,
};
use lalia_proto::chat::MessageRef;
use lalia_test_fixtures::corrupt_open_store;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Observed {
    pub snapshot: CoreSnapshot,
    pub book: PersistedKeyBook,
    pub head: u64,
    pub blind: bool,
    pub generation: i64,
    pub jobs: BTreeMap<Due, Job>,
    pub shares: sharing::Shares,
    pub waiting: BTreeMap<(AudienceId, DeviceId, DeviceId), Waiting>,
    pub rows: BTreeMap<EntryHash, Fact>,
    pub high: BTreeMap<AudienceId, i64>,
    pub visible: BTreeMap<EntryHash, bool>,
    pub allowed: BTreeSet<AudienceId>,
    pub ready: BTreeSet<AudienceId>,
    pub listed: BTreeSet<DeviceId>,
    pub writers: BTreeSet<(AudienceId, DeviceId)>,
    pub distrusted: BTreeSet<(AudienceId, DeviceId)>,
    pub full: BTreeSet<AudienceId>,
    pub full_pairs: BTreeSet<(AudienceId, DeviceId)>,
    pub sealers: BTreeSet<(AudienceId, DeviceId)>,
    pub required: BTreeSet<EntryHash>,
    pub coverage: BTreeMap<EntryHash, BTreeSet<EntryHash>>,
    pub body: bool,
    pub slots: BTreeMap<(DeviceId, Option<MemberId>), Option<EntryHash>>,
    pub leave: Option<Receipt>,
    pub remaining: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Fact {
    pub audience: AudienceId,
    /// The number of its row.
    pub n: i64,
    pub kind: Kind,
    pub damaged: bool,
    pub slot: Option<(DeviceId, EventId)>,
    pub author_seq: Option<u64>,
    pub signer: DeviceId,
    pub status: Status,
    pub sequence: Option<i64>,
    pub delivered: bool,
    pub origin: Option<Session>,
    pub charge: i64,
    pub raw_len: usize,
    pub unavailable: bool,
    pub installed: bool,
    pub hour: Option<i64>,
    // Sender intent survives even when the receiver could not open it.
    pub target: Option<(DeviceId, EventId)>,
}

fn item(d: DeviceId, e: EventId) -> Vec<u8> {
    let mut bytes = d.as_bytes().to_vec();
    bytes.extend_from_slice(e.as_bytes());
    bytes
}

fn post_view(r: &model::Saved, nr: i64) -> ItemRowView {
    let ChatPayload::Post {
        label,
        posted_time_ms,
        text,
        count,
        ..
    } = decode(&r.post.input.payload).unwrap()
    else {
        panic!("aimed operation entered the fold");
    };
    let author = r.author.unwrap();
    ItemRowView {
        status: ItemStatus::Shown,
        stamp: posted_time_ms,
        // These posts have no separate shown time.
        time: posted_time_ms,
        after: None,
        unread: if author == AuthorId::Member(seed_member(1)) {
            0
        } else {
            nr
        },
        count: (author != AuthorId::Member(seed_member(1))).then_some(count.unwrap().now),
        changed: nr,
        text: Some(text),
        data: encode(&ChatItemData {
            label,
            author,
            edited: false,
            reactions: BTreeMap::new(),
            post_nr: u64::try_from(nr).unwrap(),
            files: Vec::new(),
            mentions_me: false,
            newer: false,
            origin: None,
            text_newer: false,
            poll: None,
        })
        .unwrap(),
    }
}

fn projection(store: &CoreStore, m: &Model, s: &CoreSnapshot, preparing: Option<AudienceId>) {
    assert_eq!(s.next_nr, m.nr);
    assert_eq!(s.entry_count, m.winners.len() + m.departures.len());
    assert_eq!(s.accepted_entry_count, m.winners.len());
    assert_eq!(s.entries.len(), s.entry_count);
    assert_eq!(s.items.len(), m.winners.len());
    assert_eq!(s.item_count, s.items.len());
    // A rebuild reports the entries whose record it could not read.
    for d in &s.store_damage {
        let unread = |(slot, (id, nr, _)): (&_, &(EntryHash, i64, i64))| {
            let (a, device, event): &(AudienceId, DeviceId, EventId) = slot;
            m.saved[id].damaged
                && (d.chat_raw.as_slice(), d.nr) == (a.as_bytes().as_slice(), *nr)
                && d.device_raw == device.as_bytes()
                && d.event_raw == event.as_bytes()
        };
        assert!(m.winners.iter().any(unread), "{d:?}");
    }
    assert!(!s.entries_truncated && !s.items_truncated);
    let mut seen = BTreeSet::new();
    let mut marks = m.departures.clone();
    let mut items: BTreeMap<_, _> = s.items.iter().map(|i| (i.changed, i)).collect();
    assert_eq!(items.len(), s.items.len());
    let feature = FeatureLabel::Chat;
    for e in &s.entries {
        let slot = (
            AudienceId::from_bytes(e.chat.as_slice().try_into().unwrap()),
            DeviceId::from_bytes(e.device.as_slice().try_into().unwrap()),
            EventId::from_bytes(e.event.as_slice().try_into().unwrap()),
        );
        assert_eq!(e.feature, i64::from(feature.to_tag()));
        let key = item(slot.1, slot.2);
        if e.mark == 1 {
            let (nr, first) = marks.remove(&slot).expect("extra departure mark");
            assert_eq!((e.nr, e.first), (nr, first));
            assert_eq!(e.item, key);
            assert_eq!(e.version, SnapshotVersion::Mark);
            assert!(e.author.is_empty() && e.payload.is_empty() && e.stamp.is_none());
            assert!(
                !store
                    .can_reconstruct_base(slot.0, feature, &key, first)
                    .unwrap()
            );
            assert!(
                store
                    .can_reconstruct_base(slot.0, feature, &key, nr)
                    .unwrap()
            );
            assert_eq!(
                store.item_changed_nr(slot.0, feature, &key).unwrap(),
                Some(nr)
            );
            assert_eq!(
                store
                    .reconstruct_item_at_base(slot.0, feature, &key, nr, None)
                    .unwrap(),
                None
            );
            continue;
        }
        assert!(seen.insert(slot));
        let (id, nr, first) = m.winners[&slot];
        let r = &m.saved[&id];
        assert_eq!((e.nr, e.first, e.mark), (nr, first, 0));
        assert_eq!(e.version, r.post.version());
        if r.post.unavailable || r.damaged {
            assert!(e.payload.is_empty());
        } else {
            assert_eq!(e.payload, r.post.input.payload);
        }
        assert_eq!(e.author, encode(&r.author.unwrap()).unwrap());
        assert_eq!(r.author, Some(r.post.input.author));
        let row = items.remove(&nr).expect("missing projection");
        assert_eq!(row.chat, e.chat);
        assert_eq!(row.feature, e.feature);
        assert!(row.after.is_none());
        assert_eq!((row.place, row.time), (row.stamp, row.stamp));
        if let Some(place) = r.post.notice() {
            assert!(e.item.is_empty());
            assert_eq!(e.stamp, Some(place));
            assert!(row.is_damage && row.text.is_none());
            assert_eq!(row.item, nr.to_be_bytes());
            assert_eq!(ItemStatus::from_i64(row.status), Some(ItemStatus::Damaged));
            assert_eq!((row.stamp, row.unread), (place, 0));
            assert_eq!(
                decode::<DamageItemData>(&row.data).unwrap(),
                DamageItemData {
                    nr,
                    reason: "damaged payload".into()
                }
            );
        } else {
            assert_eq!(e.item, key);
            assert_eq!(e.stamp, r.post.input.signed_time_ms);
            assert!(!row.is_damage);
            assert_eq!(row.item, key);
            let view = post_view(r, nr);
            let status = ItemStatus::from_i64(row.status);
            assert_eq!(
                (row.stamp, row.unread, row.count),
                (view.stamp, view.unread, view.count)
            );
            // Marking the record leaves a saved row untouched until refold.
            // An ordinary message is made afresh. The checked window below
            // must show damage from the first read in either case.
            let retained = row.row > 0 && status == Some(ItemStatus::Shown);
            if r.damaged && !retained {
                assert_eq!(status, Some(ItemStatus::Failed));
                assert!(row.data.is_empty() && row.text.is_none());
            } else {
                assert_eq!(status, Some(view.status));
                assert_eq!(row.data, view.data);
                assert_eq!(row.text, view.text);
            }
            if preparing != Some(slot.0) {
                assert_eq!(
                    store.item_changed_nr(slot.0, feature, &key).unwrap(),
                    Some(nr)
                );
                assert_eq!(
                    store
                        .can_reconstruct_base(slot.0, feature, &key, first)
                        .unwrap(),
                    first == nr
                );
                assert_eq!(
                    store
                        .reconstruct_item_at_base(slot.0, feature, &key, nr, None)
                        .unwrap(),
                    (!r.damaged).then_some(view)
                );
            }
        }
    }
    assert!(marks.is_empty() && items.is_empty());
    assert_eq!(seen.len(), m.winners.len());
    let mut chats: BTreeSet<_> = m.winners.keys().map(|slot| slot.0).collect();
    chats.extend(&m.viewed);
    assert_eq!(s.chats.len(), chats.len());
    for chat in chats {
        let run = s.chats.iter().find(|r| r.chat == chat.as_bytes()).unwrap();
        assert_eq!(run.version, i64::from(store.view_version()));
        assert_eq!(run.next.is_some(), preparing == Some(chat));
        if run.next.is_none() {
            assert_eq!(run.held, 0);
            assert_eq!(run.done_rows, run.total_rows);
        }
        let posts = m
            .winners
            .iter()
            .filter(|(slot, (id, _, _))| slot.0 == chat && m.saved[id].post.notice().is_none())
            .count();
        assert_eq!(run.post_count, u64::try_from(posts).unwrap());
    }
    let seq: BTreeMap<_, _> = m
        .saved
        .values()
        .map(|r| {
            let (a, d, _) = r.slot();
            ((a, d), m.next(a, d))
        })
        .collect();
    assert_eq!(s.next_author_seq, seq);
    assert_eq!(s.sent.len(), m.receipts.len());
    for ((a, action), &(event, nr)) in &m.receipts {
        let sent = s
            .sent
            .iter()
            .find(|s| s.chat == a.as_bytes() && s.action_id == *action)
            .unwrap();
        assert_eq!(sent.operation, "post");
        assert_eq!(sent.device, seed_dev(1).as_bytes());
        assert_eq!(sent.event, event.as_bytes());
        assert_eq!(sent.nr, nr);
    }
}

fn checked_page(
    store: &CoreStore,
    a: AudienceId,
    before: Option<&WindowCursor>,
    limit: usize,
) -> WindowPage {
    let ctx = WindowVerifyCtx {
        network_id: network(),
        // Whoever compares the rows sees each one that is damaged.
        show_damaged: true,
    };
    let worker = RebuildWorker::default();
    let part = before.map_or(WindowPart::Newest, WindowPart::Before);
    store
        .window_with_worker::<ChatFeature>(a, &worker, None, part, limit, Some(ctx))
        .unwrap()
}

/// A row that this run has written, and that no longer matches its signed
/// entries: the page begins behind it until the walk decides.
pub(super) fn differs_while_prepared(
    store: &CoreStore,
    db: &Path,
    a: AudienceId,
    trace: &mut Trace,
) {
    let page = checked_page(store, a, None, 50);
    if !matches!(page.status, ChatStatus::Preparing { .. }) {
        return;
    }
    let texts: Vec<_> = page
        .rows
        .iter()
        .enumerate()
        .filter_map(|(at, row)| match row {
            WindowRow::Item { entry, view, .. } if view.text.is_some() => {
                Some((at, (*entry)?, view))
            }
            WindowRow::Item { .. } | WindowRow::NotShown { .. } => None,
        })
        .collect();
    // The two ends: behind the oldest one the newer rows stay, and before the
    // newest one the older rows go. Every post here is all there is of its
    // item, so its entry stands for it.
    let ends: BTreeMap<_, _> = [texts.first(), texts.last()]
        .into_iter()
        .flatten()
        .map(|(at, id, view)| (*at, (*id, *view)))
        .collect();
    for (at, ((device, event_id), view)) in ends {
        let write = |count| {
            let change = DiskCorruption::SetMessageCount {
                audience_id: a,
                id: MessageRef { device, event_id },
                count,
            };
            assert_eq!(corrupt_open_store(db, change).unwrap(), 1);
        };
        write(Some(view.count.unwrap_or(0) + 1));
        let without = checked_page(store, a, None, 50);
        assert_eq!(without.status, page.status);
        assert_eq!(
            without.rows,
            page.rows[at + 1..],
            "a page that is not ready begins behind a row that differs"
        );
        if at > 0 {
            trace.same("view", "preparing", "olderThanDiffers");
        }
        if at + 1 < page.rows.len() {
            trace.same("view", "preparing", "newerThanDiffers");
        }
        // Nothing is saved for a count that equals the time, and 0 for none.
        write(match view.count {
            Some(count) => (count != view.stamp).then_some(count),
            None => Some(0),
        });
        assert_eq!(checked_page(store, a, None, 50).rows, page.rows);
    }
}

fn windows(
    store: &CoreStore,
    m: &Model,
    preparing: Option<AudienceId>,
    items: &[lalia_node::SnapshotItem],
) -> BTreeMap<EntryHash, bool> {
    let mut shown = BTreeMap::new();
    for a in audiences() {
        let mut expected = BTreeMap::new();
        let allowed = m.writes(a, seed_dev(1));
        if allowed {
            for (&(chat, d, e), &(id, nr, _)) in &m.winners {
                if chat != a {
                    continue;
                }
                let saved = &m.saved[&id];
                if let Some(place) = saved.post.notice() {
                    let row = WindowRow::NotShown {
                        nr,
                        entry: Some((d, e)),
                        item_key: Vec::new(),
                        place,
                        why: lalia_node::NotShown::Damaged,
                        reason: "damaged payload".into(),
                    };
                    assert!(
                        expected
                            .insert((place, true, nr.to_be_bytes().to_vec()), row)
                            .is_none()
                    );
                } else {
                    let view = post_view(saved, nr);
                    let place = view.stamp;
                    let client_id = m.receipts.iter().find_map(|((chat, action), &(event, _))| {
                        (*chat == a && d == seed_dev(1) && e == event).then(|| action.clone())
                    });
                    let key = item(d, e);
                    let row = if saved.damaged {
                        WindowRow::NotShown {
                            nr,
                            entry: Some((d, e)),
                            item_key: key.clone(),
                            place,
                            why: lalia_node::NotShown::Damaged,
                            reason: "missing or invalid signed envelope".into(),
                        }
                    } else {
                        WindowRow::Item {
                            item_key: key.clone(),
                            place,
                            view,
                            author: Some(profile::fixture_author(d)),
                            entry: Some((d, e)),
                            client_id,
                            delivered: saved.delivered,
                            can_erase: preparing != Some(a)
                                && profile::fixture_author(d)
                                    == profile::fixture_author(seed_dev(1)),
                            recipients: None,
                            mentioned: None,
                        }
                    };
                    assert!(expected.insert((place, false, key), row).is_none());
                }
            }
        }
        let mut expected: Vec<_> = expected.into_iter().collect();
        if allowed && preparing == Some(a) {
            // Which rows are written yet is the store's own word: a row it left out
            // too long only makes the page shorter here. What stands in the rows,
            // and that the page has no gap, is checked against the history.
            let run = store.rows_of_run(a).unwrap();
            let written: BTreeSet<_> = items
                .iter()
                .filter(|r| run.contains(&r.row))
                .map(|r| (r.place, r.is_damage, r.item.clone()))
                .collect();
            let stands = |r: &((i64, bool, Vec<u8>), WindowRow)| {
                let readable = r.0.1 || matches!(r.1, WindowRow::Item { .. });
                readable && written.contains(&r.0)
            };
            expected = window::prepared(expected.into_iter(), 50, |r| r.0.1, stands);
        }
        let page = window::pages(expected.len(), 50, |cursor, limit| {
            checked_page(store, a, cursor, limit)
        });
        if !allowed {
            assert_eq!(page.status, ChatStatus::Denied);
        } else if preparing == Some(a) {
            let run = store.chat_run_state(a).unwrap().unwrap();
            assert_eq!(
                page.status,
                ChatStatus::Preparing {
                    version: run.version,
                    next_nr: run.next.unwrap(),
                    done: run.done_rows,
                    total: run.total_rows
                }
            );
        } else {
            assert_eq!(
                page.status,
                ChatStatus::Ready {
                    version: store.view_version()
                }
            );
        }
        assert!(!page.has_more && page.older_cursor.is_none());
        assert_eq!(
            page.rows,
            expected.into_iter().map(|r| r.1).collect::<Vec<_>>()
        );
        for row in page.rows {
            if let WindowRow::Item {
                item_key,
                delivered,
                ..
            } = row
            {
                let d = DeviceId::from_bytes(item_key[..32].try_into().unwrap());
                let e = EventId::from_bytes(item_key[32..].try_into().unwrap());
                let id = m.winners[&(a, d, e)].0;
                assert!(shown.insert(id, delivered).is_none());
            }
        }
    }
    shown
}

pub(super) fn observe(
    store: &CoreStore,
    m: &Model,
    attempted: &BTreeMap<EntryHash, AudienceId>,
    verification_keys: &PersistedKeyBook,
) -> Observed {
    inspect(store, m, attempted, verification_keys, None)
}

pub(super) fn during_rebuild(
    store: &CoreStore,
    m: &Model,
    attempted: &BTreeMap<EntryHash, AudienceId>,
    verification_keys: &PersistedKeyBook,
    a: AudienceId,
) -> Observed {
    inspect(store, m, attempted, verification_keys, Some(a))
}

fn inspect(
    store: &CoreStore,
    m: &Model,
    attempted: &BTreeMap<EntryHash, AudienceId>,
    verification_keys: &PersistedKeyBook,
    preparing: Option<AudienceId>,
) -> Observed {
    let db = store.sync().unwrap();
    let leave = group::check(store, m);
    let body = db.trust().body(dm()).is_some();
    // Exact marks were compared through the opaque Trust above.
    let mut slots: BTreeMap<_, _> = m.marks.iter().map(|&(s, p)| ((s, Some(p)), None)).collect();
    let snapshot = small_snapshot(store);
    projection(store, m, &snapshot, preparing);
    let head = db.trust().roster().version();
    assert_eq!(head, m.head);
    let blind = db.trust().roster().is_blind_peer(seed_dev(1));
    assert_eq!(blind, m.roles.blind);
    assert_eq!(db.trust().roster().body_hash(), Some(m.head_hash));
    let book = store.load_key_book().unwrap();
    assert_eq!(book, m.book);
    for k in &verification_keys.keys {
        assert_eq!(
            db.installed(k.audience_id, k.sender_device, k.key_id)
                .unwrap(),
            m.book.keys.iter().any(|v| v.audience_id == k.audience_id
                && v.sender_device == k.sender_device
                && v.key_id == k.key_id)
        );
    }
    for k in &book.keys {
        assert!(
            db.installed(k.audience_id, k.sender_device, k.key_id)
                .unwrap()
        );
    }
    let mut rows = BTreeMap::new();
    let mut coverage = BTreeMap::<EntryHash, BTreeSet<EntryHash>>::new();
    for (&id, &a) in attempted {
        let actual = db.record(a, id).unwrap();
        if let Some(c) = m.controls.get(&id) {
            let r = actual.expect("missing control");
            assert_eq!(r.raw, c.env.as_bytes());
            assert_eq!(
                db.verified(a, id)
                    .unwrap()
                    .as_ref()
                    .map(|env| env.as_bytes()),
                (!c.damaged && (!c.fact.membership() || body)).then_some(c.env.as_bytes())
            );
            assert_eq!(r.signer, c.env.signer);
            assert_eq!(r.status, Status::Control);
            assert_eq!(r.n, m.rows[&id]);
            assert_eq!(
                r.damage,
                c.damaged
                    .then(|| *blake3::hash(c.env.as_bytes()).as_bytes())
            );
            assert_eq!(r.charge, i64::try_from(c.charge).unwrap());
            assert_eq!(r.sequence, c.inclusion.map(|p| p.0));
            assert_eq!(r.origin, c.inclusion.and_then(|p| p.1));
            assert!(
                !r.delivered
                    && !r.unavailable
                    && r.event.is_none()
                    && r.hour.is_none()
                    && r.author_seq.is_none()
            );
            match &c.fact {
                ControlFact::Witness | ControlFact::Left(_) => {
                    let person = if let ControlFact::Left(person) = c.fact {
                        assert_eq!(r.kind, Kind::Left);
                        let env = SignedEnvelope::from_bytes(&r.raw).unwrap();
                        let actual: lalia_proto::trust::Left = decode(&env.payload).unwrap();
                        assert_eq!((actual.audience, actual.person), (a, person));
                        Some(person)
                    } else {
                        assert_eq!(r.kind, Kind::Attestation);
                        None
                    };
                    assert_eq!((r.sender, r.key_id), (None, None));
                    assert!(slots.insert((r.signer, person), Some(id)).is_none());
                }
                ControlFact::Wrap(k, recipient) => {
                    assert_eq!(r.kind, Kind::Wrap);
                    assert_eq!(r.recipient, Some(*recipient));
                    assert_eq!(r.sender, Some(k.sender_device));
                    assert_eq!(r.key_id, Some(k.key_id));
                }
                ControlFact::Seal(pairs) => {
                    assert_eq!(r.kind, Kind::Seal);
                    assert_eq!((r.sender, r.key_id), (None, None));
                    let env = SignedEnvelope::from_bytes(&r.raw).unwrap();
                    let seal: HistorySealBody = decode(&env.payload).unwrap();
                    assert_eq!(seal.network_id, network());
                    assert_eq!((seal.audience_id, seal.revoked_device), (a, seed_dev(2)));
                    assert_eq!(&seal.sealed_entries, pairs);
                    if r.damage.is_none() && db.trust().can_seal(r.signer, a, seal.revoked_device) {
                        for (event, target) in seal.sealed_entries {
                            if let Some(entry) = db.record(a, target).unwrap()
                                && (entry.signer, entry.event) == (seal.revoked_device, Some(event))
                            {
                                coverage.entry(target).or_default().insert(id);
                            }
                        }
                    }
                }
            }
            rows.insert(
                id,
                Fact {
                    audience: a,
                    n: r.n,
                    kind: r.kind,
                    damaged: r.damage.is_some(),
                    signer: r.signer,
                    status: r.status,
                    slot: None,
                    author_seq: None,
                    sequence: r.sequence,
                    origin: r.origin,
                    delivered: r.delivered,
                    charge: r.charge,
                    raw_len: r.raw.len(),
                    unavailable: r.unavailable,
                    installed: false,
                    hour: None,
                    target: None,
                },
            );
            continue;
        }
        let Some(expected) = m.saved.get(&id) else {
            assert!(
                actual.is_none(),
                "refused or failed input persisted: {id:?}"
            );
            continue;
        };
        let r = actual.expect("lost original");
        let p = &expected.post;
        let body: EncryptedEntryBody = decode(&p.envelope.payload).unwrap();
        assert_eq!(r.kind, Kind::Entry);
        assert_eq!(r.signer, p.input.device);
        assert_eq!(r.sender, Some(r.signer));
        assert_eq!(r.event, Some(p.input.event_id));
        assert_eq!(r.author_seq, Some(p.sequence));
        assert_eq!(r.key_id, Some(body.key_id));
        assert_eq!(
            db.installed(a, r.signer, body.key_id).unwrap(),
            m.installed(p)
        );
        assert_eq!(r.hour.unwrap().value(), p.rank.0.unwrap());
        assert_eq!(r.raw, p.envelope.as_bytes());
        assert_eq!(
            db.verified(a, id)
                .unwrap()
                .as_ref()
                .map(|env| env.as_bytes()),
            (!expected.damaged).then_some(p.envelope.as_bytes())
        );
        assert_eq!(
            r.damage,
            expected
                .damaged
                .then(|| *blake3::hash(p.envelope.as_bytes()).as_bytes())
        );
        assert_eq!(r.n, m.rows[&id]);
        assert_eq!(
            r.unavailable,
            p.unavailable && expected.status == Status::Admitted
        );
        assert_eq!(r.delivered, expected.delivered);
        assert_eq!(r.status, expected.status);
        assert_eq!(r.charge, i64::try_from(expected.charge()).unwrap());
        assert_eq!(r.sequence, expected.inclusion.map(|p| p.0));
        assert_eq!(r.origin, expected.inclusion.and_then(|p| p.1));
        rows.insert(
            id,
            Fact {
                audience: a,
                n: r.n,
                kind: r.kind,
                damaged: r.damage.is_some(),
                slot: r.event.map(|e| (r.signer, e)),
                author_seq: r.author_seq,
                signer: r.signer,
                status: r.status,
                sequence: r.sequence,
                delivered: r.delivered,
                origin: r.origin,
                charge: r.charge,
                raw_len: r.raw.len(),
                unavailable: r.unavailable,
                installed: db.installed(a, r.signer, body.key_id).unwrap(),
                hour: r.hour.map(|h| h.value()),
                target: match decode::<ChatPayload>(&p.input.payload).unwrap() {
                    ChatPayload::Edit { target, .. } | ChatPayload::Reaction { target, .. } => {
                        Some((target.device, target.event_id))
                    }
                    _ => None,
                },
            },
        );
    }
    assert_eq!(rows.len(), m.saved.len() + m.controls.len());
    let generation = db.generation().unwrap();
    let mut jobs = BTreeMap::new();
    let mut required = BTreeSet::new();
    let all_jobs = db.jobs(0).unwrap();
    let shares = sharing::check(store, m, &all_jobs);
    for j in all_jobs {
        let p = &j.position;
        assert!((1..=generation).contains(&p.generation));
        let key = match (p.kind, p.audience, p.signer) {
            (JobKind::Share, Some(a), None) => {
                assert_eq!(j.partial.records == 1, m.uncovered.contains(&a));
                continue;
            }
            (JobKind::Enumerate, None, Some(d)) => Due::Enumerate(d),
            (JobKind::Inclusion, Some(a), Some(d)) => Due::Inclusion(a, d),
            (JobKind::Recount, Some(a), Some(d)) => Due::Recount(a, d),
            (JobKind::Wraps, Some(a), Some(d)) => Due::Wraps(a, d),
            (JobKind::Proof, Some(a), None) => Due::Proof(a),
            (JobKind::Recheck, Some(a), Some(d)) => Due::Recheck(a, d),
            (JobKind::Seals, Some(a), Some(d)) => Due::Seals(a, d),
            _ => panic!("unexpected work: {j:?}"),
        };
        let mut partial = Charge::default();
        if let Due::Seals(a, d) = key {
            let expected = m.seal_page(a, d, &p.cursor);
            let work = db.work(p).unwrap();
            assert_eq!(work.seal, expected);
            for (_, id) in work.seal {
                assert!(required.insert(id));
            }
        }
        if let Due::Recount(a, d) = key {
            assert!(m.frozen.contains_key(&(a, d)));
            for row in rows.values() {
                if (row.audience, row.signer) == (a, d)
                    && row.n.to_be_bytes().as_slice() <= p.cursor.as_slice()
                {
                    partial.records += u64::from(row.charge > 0);
                    partial.bytes += u64::try_from(row.charge).unwrap();
                }
            }
        }
        assert_eq!(j.partial, partial);
        if let Due::Proof(a) = key {
            assert!(j.proof.is_some());
            assert_eq!(j.proof.map(|v| (v, j.next)), m.proofs.get(&a).copied());
        } else {
            assert!(j.proof.is_none());
        }
        if j.proof.is_none() {
            assert!(j.next.is_none());
        }
        assert!(jobs.insert(key, j).is_none());
    }
    for &a in m.proofs.keys() {
        assert!(jobs.contains_key(&Due::Proof(a)), "lost undrained proof");
    }
    for &(a, d) in m.frozen.keys() {
        assert!(jobs.contains_key(&Due::Recount(a, d)), "lost pending total");
    }
    let ahead = |key: Due, target: &[u8]| {
        jobs.get(&key)
            .is_some_and(|job| job.position.cursor.as_slice() < target)
    };
    let mut blocked: BTreeSet<_> = jobs
        .keys()
        .filter_map(|key| match key {
            Due::Inclusion(a, _) => Some(*a),
            _ => None,
        })
        .chain(m.uncovered.iter().copied())
        .collect();
    for (&id, r) in &rows {
        let (a, d) = (r.audience, r.signer);
        let enumerating = ahead(Due::Enumerate(d), a.as_bytes());
        if enumerating {
            blocked.insert(a);
        }
        if r.sequence.is_some() != (m.listed(d) && !r.damaged) {
            assert!(
                enumerating || ahead(Due::Inclusion(a, d), &r.n.to_be_bytes()),
                "uncovered inclusion discrepancy: {id:?}"
            );
        }
        if let Some(c) = m.controls.get(&id) {
            if !c.fact.membership() && (r.charge > 0) != m.distrusted(a, d) {
                assert!(
                    ahead(Due::Recount(a, d), &r.n.to_be_bytes()),
                    "charge discrepancy behind cursor: {id:?}"
                );
            }
            if let ControlFact::Wrap(k, recipient) = &c.fact
                && *recipient == seed_dev(1)
                && m.usable_wrap(c)
                && m.saved.values().any(|e| {
                    let body: EncryptedEntryBody = decode(&e.post.envelope.payload).unwrap();
                    !e.damaged
                        && e.status == Status::Key
                        && e.slot().0 == a
                        && e.slot().1 == k.sender_device
                        && body.key_id == k.key_id
                })
            {
                assert!(
                    ahead(Due::Wraps(a, k.sender_device), id.as_bytes()),
                    "unserved key wait: {id:?}"
                );
            }
        } else {
            assert_eq!(
                coverage.get(&id).cloned().unwrap_or_default(),
                m.sources(&m.saved[&id].post),
                "effective seal sources"
            );
            if r.damaged {
                continue;
            }
            if m.status(&m.saved[&id].post) != r.status {
                assert!(
                    ahead(Due::Recheck(a, d), &m.recheck_key(id)),
                    "changed eligibility without a recheck ahead: {id:?}"
                );
            }
            if m.needs_seal(id) {
                assert!(
                    ahead(Due::Seals(a, d), &r.n.to_be_bytes()),
                    "missing seal work: {id:?}"
                );
            }
        }
    }
    let mut waiting = BTreeMap::new();
    let mut allowed = BTreeSet::new();
    let mut ready = BTreeSet::new();
    let mut writers = BTreeSet::new();
    let mut distrusted = BTreeSet::new();
    let mut listed = BTreeSet::new();
    let mut full = BTreeSet::new();
    let mut full_pairs = BTreeSet::new();
    let mut sealers = BTreeSet::new();
    for a in audiences() {
        let available = db.ready(a).unwrap();
        assert_eq!(available, !blocked.contains(&a));
        if available {
            ready.insert(a);
        }
        let access = db.trust().rights(seed_dev(1), a).syncs == lalia_proto::trust::SyncScope::Full;
        assert_eq!(
            access,
            m.writes(a, seed_dev(1)) || blind && (!a.is_group_dm_id() || m.established())
        );
        if access {
            full.insert(a);
        }
        for d in [seed_dev(1), seed_dev(2), seed_dev(3), seed_dev(4)] {
            let known = db.trust().roster().is_known_device(d);
            assert_eq!(known, m.listed(d));
            if known {
                listed.insert(d);
            }
            let rights = db.trust().rights(d, a);
            let pair = db.trust().session(d, a) == lalia_proto::trust::SyncScope::Full;
            assert_eq!(pair, m.full_pair(a, d));
            if pair {
                full_pairs.insert((a, d));
            }
            let effective = db.trust().can_seal(d, a, seed_dev(2));
            assert_eq!(effective, m.sealer(a, d));
            if effective {
                sealers.insert((a, d));
            }
            let needs = db.trust().needs_seal(a, d);
            assert_eq!(needs, m.distrusted(a, d));
            if needs {
                distrusted.insert((a, d));
            }
            if rights.writes {
                writers.insert((a, d));
            }
            assert_eq!(
                (rights.reads, rights.writes),
                (m.writes(a, d), m.writes(a, d))
            );
            assert_eq!(db.charge(a, d).unwrap(), m.charge(a, d));
            if d == seed_dev(1) && rights.writes {
                allowed.insert(a);
            }
        }
        for w in db.waiting(a, None).unwrap() {
            let k = (a, w.signer, w.peer);
            assert!(
                full_pairs.contains(&(a, w.peer)),
                "wait outside Full: {w:?}"
            );
            assert!((1..=generation).contains(&w.observed));
            assert!(w.restart.is_none_or(|n| (1..=generation).contains(&n)));
            assert_eq!(w.restart.is_some(), m.waiting[&k]);
            assert!(waiting.insert(k, w).is_none());
        }
        let mut pending = 0;
        let mut included = vec![];
        let mut ranks = vec![];
        let mut keys = vec![];
        let mut members = vec![];
        for (&id, c) in &m.controls {
            if c.a == a
                && let Some((sequence, origin)) = c.inclusion
            {
                let rank = (None, *id.as_bytes());
                let set = if c.fact.membership() {
                    members.push(rank);
                    Set::Membership
                } else {
                    keys.push(rank);
                    Set::Keys
                };
                included.push(Inclusion {
                    sequence,
                    origin,
                    set,
                    key: order::key(rank),
                    signer: c.env.signer,
                });
            }
        }
        check_range(store, a, Set::Keys, &keys, None, None, K);
        check_range(store, a, Set::Membership, &members, None, None, K);
        for r in m.saved.values().filter(|r| r.slot().0 == a) {
            pending += u64::from(!r.delivered && r.slot().1 == seed_dev(1));
            if let Some((sequence, origin)) = r.inclusion {
                ranks.push(r.post.rank);
                included.push(Inclusion {
                    sequence,
                    origin,
                    set: Set::Entries,
                    key: order::key(r.post.rank),
                    signer: r.slot().1,
                });
            }
        }
        assert_eq!(db.unconfirmed(a).unwrap(), pending);
        assert_eq!(
            db.untouched(a).unwrap(),
            m.saved.values().all(|r| r.slot().0 != a)
        );
        included.sort_by_key(|x| x.sequence);
        assert_eq!(db.inclusions(a, 0, K).unwrap(), included);
        if let Some(mid) = included.get(included.len() / 2) {
            assert_eq!(
                db.inclusions(a, mid.sequence, K).unwrap(),
                included[included.len() / 2 + 1..]
            );
        }
        ranks.sort();
        check_range(store, a, Set::Entries, &ranks, None, None, K);
    }
    assert_eq!(waiting.len(), m.waiting.len());
    let high = scopes().map(|a| (a, db.high_water(a).unwrap())).collect();
    assert_eq!(high, m.high);
    allowed.extend(own_home(m));
    assert_eq!(store.access_grants().unwrap(), allowed);
    let visible = windows(store, m, preparing, &snapshot.items);
    Observed {
        body,
        slots,
        leave,
        remaining: db.unconfirmed(dm()).unwrap(),
        snapshot,
        book,
        head,
        blind,
        generation,
        jobs,
        shares,
        waiting,
        rows,
        high,
        visible,
        allowed,
        ready,
        listed,
        writers,
        distrusted,
        full,
        full_pairs,
        sealers,
        required,
        coverage,
    }
}
