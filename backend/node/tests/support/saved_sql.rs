//! One observation of the saved rows, independent of the production fold
//! and of the expected state. Preserve duplicates and ordering.
use lalia_node::{
    AlertLevel, ChatItemData, CoreSnapshot, ItemRowView, ItemStatus, NotShown, SnapshotItem,
    WindowRow,
};
use lalia_proto::chat::{AuthorId, MessageRef};
use lalia_proto::ids::{AudienceId, DeviceId, EventId};
use lalia_proto::origin::Origin;
use lalia_proto::sync_gate::FeatureLabel;
use std::collections::{BTreeMap, BTreeSet};

// Only for small generated fixtures. Large profiles stream summary pages.
pub fn collect(cursor: lalia_core::SnapshotCursor) -> CoreSnapshot {
    pages(cursor, 50, None)
}

fn check_page(page: &CoreSnapshot, limit: usize) {
    let (queue, workers) = page
        .worker
        .as_ref()
        .map_or((0, 0), |w| (w.queue.len(), w.chats.len()));
    for len in [
        page.entries.len(),
        page.items.len(),
        page.sent.len(),
        page.chats.len(),
        page.drafts.len(),
        page.store_damage.len(),
        page.read_marks.len(),
        page.alerts.len(),
        page.dimmed.len(),
        page.next_author_seq.len(),
        page.last_counts.len(),
        queue,
        workers,
    ] {
        assert!(len <= limit, "P1 snapshot page {len} > {limit}");
    }
}

pub fn pages(
    mut cursor: lalia_core::SnapshotCursor,
    limit: usize,
    first: Option<CoreSnapshot>,
) -> CoreSnapshot {
    let mut all =
        first.unwrap_or_else(|| cursor.next_page(limit).unwrap().expect("empty snapshot"));
    check_page(&all, limit);
    while let Some(page) = cursor.next_page(limit).unwrap() {
        check_page(&page, limit);
        assert_eq!(all.entries_truncated, all.entries.len() < all.entry_count);
        assert_eq!(all.items_truncated, all.items.len() < all.item_count);
        assert_eq!(page.next_nr, all.next_nr);
        assert_eq!(page.entry_count, all.entry_count);
        assert_eq!(page.item_count, all.item_count);
        assert_eq!(page.accepted_entry_count, all.accepted_entry_count);
        all.entries_truncated = page.entries_truncated;
        all.items_truncated = page.items_truncated;
        all.entries.extend(page.entries);
        all.items.extend(page.items);
        all.sent.extend(page.sent);
        all.chats.extend(page.chats);
        all.drafts.extend(page.drafts);
        all.store_damage.extend(page.store_damage);
        append(&mut all.next_author_seq, page.next_author_seq);
        append(&mut all.last_counts, page.last_counts);
        append(&mut all.read_marks, page.read_marks);
        append(&mut all.alerts, page.alerts);
        append(&mut all.dimmed, page.dimmed);
        match (&mut all.worker, page.worker) {
            (Some(first), Some(mut next)) => {
                let queue = std::mem::take(&mut first.queue);
                let chats = std::mem::take(&mut first.chats);
                let more_jobs = std::mem::take(&mut next.queue);
                let more_chats = std::mem::take(&mut next.chats);
                assert_eq!(*first, next, "worker changed between pages");
                first.queue = queue;
                first.queue.extend(more_jobs);
                first.chats = chats;
                append(&mut first.chats, more_chats);
            }
            (None, None) => {}
            _ => panic!("worker missing from part of snapshot"),
        }
    }
    assert!(!all.entries_truncated && !all.items_truncated);
    assert_eq!(all.entries.len(), all.entry_count);
    assert_eq!(all.items.len(), all.item_count);
    // Rows and ordinary messages come one list after the other.
    all.items.sort_by_cached_key(|r| {
        let tie = match lalia_contract::decode_default_item_key(&r.item) {
            Some((device, event)) => [&device.as_bytes()[..4], event.as_bytes()].concat(),
            None => r.item.clone(),
        };
        (r.chat.clone(), r.feature, r.place, r.is_damage, tie)
    });
    unique(all.chats.iter().map(|r| &r.chat));
    unique(all.items.iter().map(|r| r.row));
    unique(
        all.entries
            .iter()
            .map(|r| (&r.chat, &r.device, &r.event, r.feature, &r.item, r.nr)),
    );
    unique(
        all.sent
            .iter()
            .map(|r| (&r.chat, &r.operation, &r.action_id)),
    );
    unique(
        all.drafts
            .iter()
            .map(|r| (r.chat, r.feature, &r.item, &r.action_id)),
    );
    unique(
        all.store_damage
            .iter()
            .map(|r| (&r.chat_raw, &r.device_raw, &r.event_raw, r.nr)),
    );
    all
}

fn unique<K: Ord>(keys: impl ExactSizeIterator<Item = K>) {
    let n = keys.len();
    assert_eq!(
        keys.collect::<BTreeSet<_>>().len(),
        n,
        "repeated snapshot row"
    );
}

fn append<K: Ord, V>(all: &mut BTreeMap<K, V>, page: BTreeMap<K, V>) {
    for (key, value) in page {
        assert!(all.insert(key, value).is_none(), "repeated snapshot key");
    }
}

pub struct Entry {
    pub chat: AudienceId,
    pub id: MessageRef,
    pub feature: FeatureLabel,
    pub item: Vec<u8>,
    pub mark: bool,
    pub first: u64,
    pub nr: u64,
    pub author: Vec<u8>,
    pub payload: Vec<u8>,
    pub stamp: Option<i64>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct Item {
    pub chat: AudienceId,
    pub feature: FeatureLabel,
    pub key: Vec<u8>,
    pub changed: u64,
    pub unread: u64,
    /// Not in a window row.
    pub count: Option<i64>,
    pub place: i64,
    pub status: ItemStatus,
    pub data: Vec<u8>,
    pub text: Option<String>,
    pub parent: Option<Vec<u8>>,
    pub stamp: i64,
    pub time: i64,
}

// Only portable fields participate in window and second-device equality.
// Validate local metadata before discarding it.
#[derive(Debug, Eq, PartialEq)]
pub struct Visible {
    pub label: lalia_proto::chat::PostLabel,
    pub author: AuthorId,
    pub stamp: i64,
    pub place: i64,
    pub time: i64,
    pub text: String,
    pub edited: bool,
    pub deleted: bool,
    pub parent: Option<Vec<u8>>,
    pub reactions: BTreeSet<(AuthorId, String)>,
    pub files: Vec<lalia_proto::chat::AttachmentRef>,
    pub newer: bool,
    pub origin: Option<Box<Origin>>,
    pub text_newer: bool,
    pub poll: Option<Poll>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Poll {
    pub choices: Vec<String>,
    pub most: usize,
    // The numbers of the choices that each person took.
    pub votes: BTreeMap<AuthorId, BTreeSet<usize>>,
    pub closed: bool,
    pub seen: Option<Vec<u32>>,
    pub newer: bool,
}

// The numbers of the bits that are set.
pub fn bits(vote: u32) -> BTreeSet<usize> {
    (0..32).filter(|n| vote >> n & 1 == 1).collect()
}

impl Item {
    pub fn from_window(chat: AudienceId, feature: FeatureLabel, row: WindowRow) -> Self {
        let WindowRow::Item {
            item_key,
            place,
            view:
                ItemRowView {
                    status,
                    stamp,
                    time,
                    after,
                    unread,
                    count: _,
                    changed,
                    data,
                    text,
                },
            ..
        } = row
        else {
            panic!("T3 {chat:?} {feature:?}: saved item became {row:?}")
        };
        Self {
            chat,
            feature,
            key: item_key,
            status,
            stamp,
            place,
            time,
            parent: after,
            unread: number(unread),
            count: None,
            changed: number(changed),
            data,
            text,
        }
    }

    /// The rules of the feature failed on the whole item. If they fail on
    /// one entry, that entry has a row of its own.
    pub fn failed(&self) -> bool {
        self.status == ItemStatus::Failed && self.data.is_empty()
    }

    /// The row of an entry that cannot be shown, with its number and place.
    pub fn own_row(&self) -> Option<(NotShown, u64, i64)> {
        let why = match self.status {
            ItemStatus::Shown | ItemStatus::Deleted => return None,
            ItemStatus::Failed if self.failed() => return None,
            ItemStatus::Failed => NotShown::Failed,
            ItemStatus::Damaged => NotShown::Damaged,
            ItemStatus::Newer => NotShown::Newer,
        };
        assert_eq!(self.unread, 0);
        assert!(self.text.is_none() && self.parent.is_none());
        let nr = u64::from_be_bytes(self.key.as_slice().try_into().unwrap());
        assert!(nr > 0);
        assert_eq!(self.changed, nr);
        Some((why, nr, self.place))
    }

    pub fn chat(&self, arrival: u64) -> Visible {
        let data: ChatItemData = lalia_proto::wire::decode(&self.data).unwrap();
        assert_eq!(data.post_nr, arrival);
        let deleted = match self.status {
            ItemStatus::Shown => false,
            ItemStatus::Deleted => true,
            other @ (ItemStatus::Damaged | ItemStatus::Newer | ItemStatus::Failed) => {
                panic!("unexpected status {other:?}")
            }
        };
        assert_eq!(self.text.is_none(), deleted);
        let mut reactions = BTreeSet::new();
        for (emoji, authors) in data.reactions {
            assert!(!authors.is_empty());
            for author in authors {
                assert!(
                    reactions.insert((author, emoji.clone())),
                    "duplicate reaction"
                );
            }
        }
        Visible {
            label: data.label,
            author: data.author,
            stamp: self.stamp,
            place: self.place,
            time: self.time,
            text: self.text.clone().unwrap_or_default(),
            edited: data.edited,
            deleted,
            parent: self.parent.clone(),
            reactions,
            files: data.files,
            newer: data.newer,
            origin: data.origin,
            text_newer: data.text_newer,
            poll: data.poll.map(|p| Poll {
                choices: p.choices,
                most: p.most.try_into().unwrap(),
                votes: p.votes.into_iter().map(|(a, v)| (a, bits(v))).collect(),
                closed: p.closed,
                seen: p.seen,
                newer: p.newer,
            }),
        }
    }
}

// Compare the complete READY window in saved order before reducing either
// observation to portable feature values. Damage shares the same timeline.
pub fn window_rows<'a>(
    chat: AudienceId,
    feature: FeatureLabel,
    items: &[Item],
    rows: Vec<WindowRow>,
    client: impl Fn(&Item) -> Option<&'a str>,
) -> Vec<Item> {
    let mut displayed = rows.into_iter();
    let mut healthy = Vec::new();
    for item in items
        .iter()
        .filter(|r| r.chat == chat && r.feature == feature)
    {
        let row = displayed.next().expect("window omitted a saved row");
        if let Some((why, nr, place)) = item.own_row() {
            assert!(
                matches!(row, WindowRow::NotShown { nr: n, place: p, why: w, ref reason, .. }
                if number(n) == nr && p == place && w == why && !reason.is_empty()),
                "T3 {chat:?} {feature:?}: expected saved damage nr {nr} at {place}"
            );
        } else if item.failed() {
            assert!(
                matches!(row, WindowRow::NotShown { nr, entry: Some(_), place, why, .. }
                if number(nr) == item.changed && place == item.place
                    && why == lalia_node::NotShown::Failed),
                "T3 {chat:?} {feature:?}: a failed item became {row:?}"
            );
        } else {
            if let WindowRow::Item { client_id, .. } = &row {
                assert_eq!(
                    client_id.as_deref(),
                    client(item),
                    "T2 {chat:?} {feature:?}: wrong action for {:?}",
                    item.key
                );
            }
            let actual = Item::from_window(chat, feature, row);
            let shown = Item {
                count: None,
                ..item.clone()
            };
            assert!(
                actual == shown,
                "window differs from saved item {chat:?} {feature:?} {:?}",
                item.key
            );
            healthy.push(actual);
        }
    }
    assert!(displayed.next().is_none(), "window added an unsaved row");
    healthy
}

pub struct Chat {
    pub next: Option<u64>,
    pub held: u64,
    pub version: u32,
    pub cap: u64,
    pub progress: (u64, u64),
}

#[derive(Default, Debug, Eq, PartialEq)]
pub struct Settings {
    pub marks: BTreeMap<(AudienceId, DeviceId), i64>,
    pub alerts: BTreeMap<AudienceId, AlertLevel>,
    pub dimmed: BTreeMap<AudienceId, bool>,
}

pub struct Saved {
    pub nr: u64,
    pub last_counts: BTreeMap<(AudienceId, DeviceId), i64>,
    pub entries: Vec<Entry>,
    pub items: Vec<Item>,
    pub chats: BTreeMap<AudienceId, Chat>,
    pub settings: Settings,
    pub sent: BTreeMap<Action, Sent>,
}

pub type Action = (AudienceId, String, String);
pub type Sent = ((MessageRef, u64), Vec<u8>);
pub type Global = (Vec<u8>, i64, MessageRef);

fn number(value: i64) -> u64 {
    u64::try_from(value).expect("negative saved number")
}

pub fn read(raw: CoreSnapshot) -> Saved {
    let (saved, global) = snapshot(raw);
    assert!(global.is_empty(), "unexpected global damage: {global:?}");
    saved
}

fn message(device: Vec<u8>, event: Vec<u8>) -> MessageRef {
    MessageRef {
        device: DeviceId::from_bytes(device.try_into().unwrap()),
        event_id: EventId::from_bytes(event.try_into().unwrap()),
    }
}

pub fn snapshot(raw: CoreSnapshot) -> (Saved, Vec<Global>) {
    let mut global = Vec::new();
    let entries = raw
        .entries
        .into_iter()
        .filter_map(|r| {
            let chat = r.chat;
            let nr = r.nr;
            let id = message(r.device, r.event);
            if chat.len() != 32 || nr < 1 {
                global.push((chat, nr, id));
                return None;
            }
            Some(Entry {
                chat: AudienceId::from_bytes(chat.try_into().unwrap()),
                id,
                feature: FeatureLabel::from_tag(r.feature.try_into().unwrap()),
                item: r.item,
                nr: number(nr),
                first: number(r.first),
                mark: match r.mark {
                    0 => false,
                    1 => true,
                    other => panic!("invalid mark {other}"),
                },
                payload: r.payload,
                author: r.author,
                stamp: r.stamp,
            })
        })
        .collect();
    let items = items(raw.items);
    // A device that makes an item starts from its last count, at first from 0.
    for i in items.iter().filter(|i| i.count.is_some()) {
        let device = DeviceId::from_bytes(i.key[..32].try_into().unwrap());
        let last = raw.last_counts.get(&(i.chat, device)).copied();
        assert!(
            last.or(Some(0)) >= i.count,
            "{last:?} is below {:?}",
            i.count
        );
    }
    let chats = raw
        .chats
        .into_iter()
        .map(|r| {
            let next = r.next;
            let progress = (number(r.done_rows), number(r.total_rows));
            if next.is_none() {
                assert_eq!(r.held, 0, "READY with unreleased page credits");
                assert_eq!(
                    progress.0, progress.1,
                    "READY before completing the saved workload"
                );
            }
            (
                AudienceId::from_bytes(r.chat.try_into().unwrap()),
                Chat {
                    next: next.map(number),
                    held: number(r.held),
                    version: r.version.try_into().unwrap(),
                    cap: number(r.cap),
                    progress,
                },
            )
        })
        .collect();
    let mut sent = BTreeMap::new();
    for r in raw.sent {
        let action = (
            AudienceId::from_bytes(r.chat.try_into().unwrap()),
            r.operation,
            r.action_id,
        );
        let msg = message(r.device, r.event);
        assert_eq!(r.fingerprint.len(), 32);
        assert!(
            sent.insert(action, ((msg, number(r.nr)), r.fingerprint))
                .is_none(),
            "duplicate saved action"
        );
    }
    (
        Saved {
            nr: number(raw.next_nr),
            entries,
            items,
            chats,
            settings: Settings {
                marks: raw.read_marks,
                alerts: raw.alerts,
                dimmed: raw.dimmed,
            },
            sent,
            last_counts: raw.last_counts,
        },
        global,
    )
}

// Malformed persisted inputs cannot be decoded as typed entries. Their
// projection must nevertheless have well-formed IDs and revisions.
pub fn items(raw: Vec<SnapshotItem>) -> Vec<Item> {
    raw.into_iter()
        .map(|r| {
            let status = ItemStatus::from_i64(r.status).unwrap();
            let item = Item {
                chat: AudienceId::from_bytes(r.chat.try_into().unwrap()),
                feature: FeatureLabel::from_tag(r.feature.try_into().unwrap()),
                key: r.item,
                changed: number(r.changed),
                unread: number(r.unread),
                count: r.count,
                place: r.place,
                status,
                data: r.data,
                text: r.text,
                parent: r.after,
                stamp: r.stamp,
                time: r.time,
            };
            assert_eq!(r.is_damage, item.own_row().is_some());
            item
        })
        .collect()
}
