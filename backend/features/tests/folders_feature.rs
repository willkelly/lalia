//! The lists of a shared folder (`doc/design/folders.md` 2.2).
use hegel::TestCase;
use hegel::generators as gs;
use lalia_contract::{RawEntryRow, default_item_key, stamp_to_beat};
use lalia_features::{FolderState, FoldersFeature, feature};
use lalia_proto::chat::{AuthorId, MAX_ORDER_TIMESTAMP_MS, MessageRef};
use lalia_proto::folders::FoldersPayload;
use lalia_proto::ids::{BlobHash, DeviceId, EventId, MemberId};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};

#[path = "../../test_common/test_payload.rs"]
mod test_payload;

/// Devices 1 and 2 belong to the person who shares, 3 to somebody else. The
/// folder lies on 1.
const OWNER: u8 = 1;

fn device(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}

fn author(by: u8) -> AuthorId {
    AuthorId::Member(MemberId::from_bytes([if by == 3 { 2 } else { 1 }; 32]))
}

fn share() -> MessageRef {
    MessageRef {
        device: device(OWNER),
        event_id: EventId::from_bytes([0; 16]),
    }
}

fn key() -> Vec<u8> {
    default_item_key(share().device, share().event_id)
}

#[derive(Clone, Debug)]
struct Entry {
    by: u8,
    nr: u8,
    stamp: i64,
    /// The device that a list names. None is the share or its end.
    list: Option<u8>,
    payload: Vec<u8>,
}

impl Entry {
    fn new(by: u8, nr: u8, stamp_ms: i64, list: Option<u8>) -> Self {
        let share = share();
        let payload = match list {
            _ if nr == 0 => FoldersPayload::Share {
                stamp_ms,
                name: "Films".into(),
            },
            None => FoldersPayload::Stop { stamp_ms, share },
            Some(named) => FoldersPayload::List {
                stamp_ms,
                share,
                hash: BlobHash::from_bytes([nr; 32]),
                size: 1,
                files: 1,
                bytes: 1,
                device: device(named),
            },
        };
        let payload = encode(&payload).unwrap();
        test_payload::written::<FoldersPayload>(&payload);
        Self {
            by,
            nr,
            stamp: stamp_ms,
            list,
            payload,
        }
    }

    fn row(&self) -> RawEntryRow<'_> {
        RawEntryRow {
            device: device(self.by),
            event_id: EventId::from_bytes([self.nr; 16]),
            author: Some(author(self.by)),
            stamp_ms: self.stamp,
            nr: i64::from(self.nr) + 1,
            mark: false,
            payload: &self.payload,
        }
    }

    fn order(&self) -> (i64, u8, u8) {
        (self.stamp, self.by, self.nr)
    }
}

fn state(entries: &[Entry]) -> FolderState {
    let rows: Vec<_> = entries.iter().map(Entry::row).collect();
    let fold = feature(FeatureLabel::Folders).unwrap().fold_row;
    decode(&fold(&key(), &rows, None).unwrap().view.data).unwrap()
}

/// What the store keeps of a long history: the share, the first end by the
/// person, and the last list of each person for each device.
fn reduced(entries: &[Entry]) -> Vec<Entry> {
    let mut kept = vec![entries[0].clone()];
    let ends = entries[1..]
        .iter()
        .filter(|e| e.list.is_none() && e.by != 3);
    kept.extend(ends.min_by_key(|e| e.order()).cloned());
    for (theirs, named) in [false, true]
        .into_iter()
        .flat_map(|t| [(t, 1), (t, 2), (t, 3)])
    {
        let lists = entries
            .iter()
            .filter(|e| e.list == Some(named) && (e.by == 3) == theirs);
        kept.extend(lists.max_by_key(|e| e.order()).cloned());
    }
    kept
}

/// The list that the device with the folder writes next, as a command would.
fn next_list(entries: &[Entry], now: i64) -> Option<Entry> {
    let rows: Vec<_> = entries.iter().map(Entry::row).collect();
    let draft = Entry::new(OWNER, 200, now, Some(OWNER));
    let beat = stamp_to_beat::<FoldersFeature>(&key(), &rows, None, author(OWNER), &draft.payload);
    let stamp = beat.map_or(now, |beat| now.max(beat + 1));
    (stamp <= MAX_ORDER_TIMESTAMP_MS).then(|| Entry::new(OWNER, 200, stamp, Some(OWNER)))
}

#[test]
fn a_wrong_list_ends_it_in_every_fold_and_the_next_right_one_brings_it_back() {
    hegel::Hegel::new(|tc: TestCase| {
        let below = |n: u8| tc.draw(gs::integers::<u8>().max_value(n - 1));
        let mut entries = vec![Entry::new(OWNER, 0, 1, None)];
        for nr in 1..=below(8) {
            let named = (below(6) > 0).then(|| below(3) + 1);
            entries.push(Entry::new(below(3) + 1, nr, i64::from(below(5)), named));
        }
        let state_now = state(&entries);
        assert_eq!(state(&reduced(&entries)), state_now, "both folds agree");

        let stopped = entries[1..].iter().any(|e| e.list.is_none() && e.by != 3);
        assert_eq!(state_now.stopped, stopped);
        // Of the lists of this person for this device the last one decides.
        let last = entries
            .iter()
            .filter(|e| e.list == Some(OWNER) && e.by != 3)
            .max_by_key(|e| e.order());
        let right = last.filter(|e| e.by == OWNER && !stopped);
        let hash = |state: &FolderState| state.list.map(|l| *l.hash.as_bytes());
        assert_eq!(hash(&state_now), right.map(|e| [e.nr; 32]));

        // Also with a clock that lags behind the wrong list.
        let next = next_list(&entries, i64::from(below(5))).unwrap();
        entries.push(next);
        for entries in [reduced(&entries), entries] {
            assert_eq!(hash(&state(&entries)), (!stopped).then_some([200; 32]));
        }
    })
    .run();
}

/// Only a faulty program of the same person signs such a time. No later list
/// can pass it, and the person can still stop the folder and share it anew.
#[test]
fn a_wrong_list_at_the_end_of_time_leaves_stop() {
    let mut entries = vec![
        Entry::new(OWNER, 0, 1, None),
        Entry::new(2, 1, MAX_ORDER_TIMESTAMP_MS, Some(OWNER)),
    ];
    assert!(next_list(&entries, 5).is_none());
    let rows: Vec<_> = entries.iter().map(Entry::row).collect();
    let stop = Entry::new(OWNER, 2, 0, None).payload;
    let beat = stamp_to_beat::<FoldersFeature>(&key(), &rows, None, author(OWNER), &stop);
    assert_eq!(beat, Some(1), "a list does not stand before the end");
    entries.push(Entry::new(OWNER, 2, 2, None));
    assert!(state(&entries).stopped);
}
