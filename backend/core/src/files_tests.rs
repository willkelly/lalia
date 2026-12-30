//! What the store may let go of (`doc/design/files.md` 6, "Bytes that nobody
//! needs"), against a second reading of the table.
use hegel::TestCase;
use hegel::generators as gs;
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, RawEntryRow, WriteWho,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::files::{FolderFile, ListedFile};
use lalia_proto::ids::{EventId, MemberId};

use super::*;
use crate::folders::{ReadFile, SharedFile};

const CHATS: u8 = 3;
/// This device may not read the last chat.
const BARRED: u8 = CHATS - 1;
const CONTENTS: u8 = 6;

fn config() -> crate::sync::Config {
    use lalia_proto::ids::NetworkId;
    let device = device(2);
    crate::sync::Config {
        network: NetworkId::from_bytes([3; 32]),
        service: device,
        local: device,
        limits: Default::default(),
    }
}

fn store() -> CoreStore {
    let registry = lalia_features::builtin_features();
    let store = CoreStore::open(crate::CoreConfig::memory(registry), config()).unwrap();
    for chat in 0..BARRED {
        let sql = "INSERT INTO chat_access(chat) VALUES(?1)";
        store.conn.execute(sql, [[chat; 32]]).unwrap();
    }
    store
}

fn number(tc: &TestCase, below: u64) -> u64 {
    tc.draw(gs::integers::<u64>().max_value(below - 1))
}

fn size(content: u8) -> u64 {
    1 << content
}

fn content(row: &FileRow) -> u8 {
    row.file.hash.as_bytes()[0]
}

/// The rows that one drawn history leaves. The answer: what this device chose
/// or sent, the contents in the order in which they were asked for, and those
/// that were lost once.
fn fill(store: &mut CoreStore, tc: &TestCase) -> (BTreeSet<u8>, Vec<u8>, BTreeSet<u8>) {
    let (mut own, mut asked, mut lost) = (BTreeSet::new(), Vec::new(), BTreeSet::new());
    for part in 0..number(tc, 12) {
        let small = |n: u8| u8::try_from(number(tc, n.into())).unwrap();
        let (chat, content) = (small(CHATS), small(CONTENTS));
        let (hash, size) = (BlobHash::from_bytes([content; 32]), size(content));
        let key = FileKey {
            chat: AudienceId::from_bytes([chat; 32]),
            feature: FeatureLabel::Chat,
            item: vec![1],
            part: part.try_into().unwrap(),
        };
        let file = FileRef {
            hash,
            size,
            name: "a".into(),
            shape: None,
        };
        let db = &store.conn;
        match number(tc, 13) {
            0 => {
                let number = store.next_draft_file().unwrap();
                store
                    .add_draft_file(number, key.chat, key.feature, &file, Chosen::default())
                    .unwrap();
                own.insert(content);
                continue;
            }
            // Sent: the draft is gone.
            9 => {
                put(db, &key, &file).unwrap();
                hold(db, hash, size, None).unwrap();
                own.insert(content);
            }
            // Its message was deleted, so nobody needs it.
            10 => {
                hold(db, hash, size, Some(key.chat)).unwrap();
                continue;
            }
            // The table had it and let it go.
            12 => {
                hold(db, hash, size, Some(key.chat)).unwrap();
                let of_messages = |store: &CoreStore| -> Vec<_> {
                    let rows = store.files().unwrap().into_iter().map(|r| r.key);
                    rows.filter(|key| !key.item.is_empty()).collect()
                };
                let before = of_messages(store);
                store.file_lost(hash).unwrap();
                assert_eq!(of_messages(store), before, "a loss takes only drafts");
                lost.insert(content);
                continue;
            }
            // A fetch that was stopped half way.
            11 => {
                store.set_file_reached(key.chat, hash, size / 2).unwrap();
                continue;
            }
            1 => {
                put(db, &key, &file).unwrap();
                store.set_file_reached(key.chat, hash, size / 2).unwrap();
            }
            2 => {
                put(db, &key, &file).unwrap();
                set_save(db, &key, Some(("d", "n")), true).unwrap();
            }
            n => {
                put(db, &key, &file).unwrap();
                hold(db, hash, size, Some(key.chat)).unwrap();
                if n < 5 {
                    set_save(db, &key, Some(("d", "n")), n == 3).unwrap();
                }
            }
        }
        if number(tc, 2) == 0 {
            store.file_shown(hash).unwrap();
            asked.retain(|&c| c != content);
            asked.push(content);
        }
    }
    (own, asked, lost)
}

/// The store has some contents that this table does not know.
fn strays(store: &mut CoreStore, tc: &TestCase) -> (BTreeSet<u8>, Vec<(BlobHash, u64)>) {
    let stored: Vec<_> = (0..CONTENTS)
        .filter(|_| number(tc, 2) == 0)
        .map(|c| (BlobHash::from_bytes([c; 32]), size(c)))
        .collect();
    let any = store.set_stored_files(&stored).unwrap();
    let known = known(store);
    let contents = stored.iter().map(|s| s.0.as_bytes()[0]);
    let strays: BTreeSet<_> = contents.filter(|c| !known.contains(c)).collect();
    assert_eq!(any, !strays.is_empty());
    (strays, stored)
}

/// What the table knows or knew in full.
fn known(store: &CoreStore) -> BTreeSet<u8> {
    let sql = "SELECT 1 FROM file_bytes WHERE hash=?1 AND reached=?2";
    let mut stmt = store.conn.prepare(sql).unwrap();
    let mut is_known = |&c: &u8| {
        let reached = i64::try_from(size(c)).unwrap();
        stmt.exists(params![[c; 32], reached]).unwrap()
    };
    (0..CONTENTS).filter(|c| is_known(c)).collect()
}

fn device(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}

/// An item whose files everybody may change. A write is one content: named
/// from now on, or not any more.
struct Shared;

impl FeatureDef for Shared {
    type State = BTreeSet<u8>;
    type Decoded = ();
    type Command = ();
    type Refuse = String;
    const LABEL: FeatureLabel = FeatureLabel::from_tag(777);
    const VIEW_VERSION: u32 = 1;
    const SHOWS_WITHOUT_CREATE: bool = true;

    fn aim(payload: &[u8]) -> (ItemAim, i64, ()) {
        (ItemAim::On(vec![1]), payload[0].into(), ())
    }
    fn who(_: &ItemEntry<'_>) -> WriteWho {
        WriteWho::Anyone
    }
    fn start(_: Option<&ItemEntry<'_>>) -> Option<Self::State> {
        Some(BTreeSet::new())
    }
    fn add(state: &mut Self::State, entry: &ItemEntry<'_>) {
        if !state.remove(&entry.payload[1]) {
            state.insert(entry.payload[1]);
        }
    }
    fn show(_: &Self::State, _: Option<AuthorId>) -> ItemRowView {
        ItemRowView {
            status: ItemStatus::Shown,
            stamp: 0,
            time: 0,
            after: None,
            unread: 0,
            count: None,
            changed: 0,
            data: Vec::new(),
            text: None,
        }
    }
    fn files(state: &Self::State) -> Vec<FileRef> {
        let file = |&c: &u8| FileRef {
            hash: BlobHash::from_bytes([c; 32]),
            size: size(c),
            name: "a".into(),
            shape: None,
        };
        state.iter().map(file).collect()
    }
    fn command_op((): &()) -> &'static str {
        "write"
    }
    fn command_target((): &()) -> CommandTarget {
        CommandTarget::New {
            draft_scope: Vec::new(),
        }
    }
    fn command_fingerprint((): &()) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
    fn decide(
        _: Option<&Self::State>,
        _: Option<&Self::State>,
        _: &CommandContext<'_>,
        (): &(),
    ) -> DecideResult<String> {
        DecideResult::Refuse("never".into())
    }
}

/// Items come that name some contents. The answer is what this device named
/// itself of those that are here.
fn name_strays(store: &CoreStore, tc: &TestCase, strays: &BTreeSet<u8>) -> BTreeSet<u8> {
    let mut own = BTreeSet::new();
    let held = whole(store);
    for chat in 0..BARRED {
        let count = u8::try_from(number(tc, 6)).unwrap();
        let mut writes = Vec::new();
        let mut named = BTreeMap::new();
        for n in 0..count {
            let content = u8::try_from(number(tc, CONTENTS.into())).unwrap();
            let by = device(if number(tc, 2) == 0 { 2 } else { 9 });
            writes.push((by, [n, content]));
            if named.remove(&content).is_none() {
                named.insert(content, by);
            }
        }
        let rows = writes.iter().map(|(device, payload)| RawEntryRow {
            device: *device,
            event_id: EventId::from_bytes([payload[0]; 16]),
            author: Some(AuthorId::Member(MemberId::from_bytes([1; 32]))),
            stamp_ms: payload[0].into(),
            nr: i64::from(payload[0]) + 1,
            mark: false,
            payload,
        });
        let rows: Vec<_> = rows.collect();
        let ops = lalia_contract::FeatureOps::of::<Shared>();
        let Some(shown) = (ops.fold_row)(&[1], &rows, None) else {
            assert_eq!(count, 0);
            continue;
        };
        let audience = AudienceId::from_bytes([chat; 32]);
        let new = number(tc, 4) > 0;
        let all = shown.named_by.values().map(|by| by.nr);
        let nrs = all.filter(|_| new).collect();
        let none = BTreeSet::new();
        let db = &store.conn;
        find_strays(db, audience, Shared::LABEL, &[1], &shown, &nrs, &none).unwrap();
        let rows = store.files().unwrap().into_iter();
        let rows = rows.filter(|row| row.key.chat == audience && row.key.feature == Shared::LABEL);
        let rows: BTreeMap<_, _> = rows.map(|row| (content(&row), row.bytes)).collect();
        // Only what this device named itself is offered in this chat, and only
        // that gets a row for bytes that are here for another use.
        let expected = named.iter().filter_map(|(&content, by)| {
            let stray = strays.contains(&content);
            if *by == device(2) {
                // Whatever the table knows of them, others are wanted.
                let here = stray || held.contains(&content);
                let bytes = if here { Bytes::Here } else { Bytes::Wanted };
                (stray || new).then_some((content, bytes))
            } else {
                stray.then_some((content, Bytes::Local))
            }
        });
        assert_eq!(rows, expected.collect());
        for (&content, _) in rows.iter().filter(|row| *row.1 == Bytes::Wanted) {
            let hash = BlobHash::from_bytes([content; 32]);
            assert!(!is_stored(&store.conn, hash, size(content)).unwrap());
            let noted = store.file_reached(audience, hash).unwrap();
            assert_eq!(noted, size(content), "as after a loss");
        }
        own.extend(rows.into_iter().filter(|r| r.1 == Bytes::Here).map(|r| r.0));
    }
    own
}

#[test]
fn an_own_file_comes_back_in_its_new_place() {
    bridge_edit(&[1, 2], &[2]);
}

#[test]
fn an_own_file_comes_back_a_second_time() {
    bridge_edit(&[1], &[1, 3]);
}

/// The bridge has an older table. It receives the post and then the edit.
/// Attachments 1 and 3 have the same content.
fn bridge_edit(before: &[u8], after: &[u8]) {
    use lalia_features::{ChatFeature, chat_item_key};
    use lalia_proto::chat::{ChatPayload, MessageRef};
    use lalia_proto::origin::{Changing, File, FileCopy, Fixed, Origin};
    use lalia_proto::wire::encode;

    let chat = AudienceId::from_bytes([0; 32]);
    let bridge = device(2);
    let target = MessageRef {
        device: bridge,
        event_id: EventId::from_bytes([1; 16]),
    };
    let item = chat_item_key(target);
    let file = |id| File {
        id,
        name: format!("{id}.bin"),
        size: 8,
        mime: None,
        width: None,
        height: None,
        length_ms: None,
        description: None,
        flags: None,
    };
    let fixed = Fixed {
        id: 10,
        files: Some(vec![file(1), file(2), file(3)]),
        ..Default::default()
    };
    let copy = |&id: &u8| FileCopy {
        id: id.into(),
        hash: BlobHash::from_bytes([if id == 3 { 1 } else { id }; 32]),
        size: 8,
        width: None,
        height: None,
    };
    let change = |files: &[u8]| Changing {
        copies: Some(files.iter().map(copy).collect()),
        ..Default::default()
    };
    let post = ChatPayload::Post {
        label: Default::default(),
        posted_time_ms: 1,
        text: "post".into(),
        reply_to: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        sent_ms: None,
        count: None,
        poll: None,
        origin: Some(Box::new(Origin {
            fixed,
            now: change(before),
        })),
    };
    let edit = ChatPayload::Edit {
        mentioned_member_ids: None,
        posted_time_ms: 2,
        target,
        text: "edit".into(),
        link_preview: None,
        origin: Some(Box::new(change(after))),
    };
    let payloads = [post, edit].map(|p| encode(&p).unwrap());
    let entries: Vec<_> = (1_u8..)
        .zip(&payloads)
        .map(|(n, payload)| RawEntryRow {
            device: bridge,
            event_id: EventId::from_bytes([n; 16]),
            author: Some(AuthorId::Device(bridge)),
            stamp_ms: n.into(),
            nr: n.into(),
            mark: false,
            payload,
        })
        .collect();
    let ops = lalia_contract::FeatureOps::of::<ChatFeature>();
    let receive = |store: &CoreStore, n: usize| {
        let shown = (ops.fold_row)(&item, &entries[..n], None).unwrap();
        let new = BTreeSet::from([i64::try_from(n).unwrap()]);
        let db = &store.conn;
        let label = FeatureLabel::Chat;
        let (_, replaced) = correct(db, chat, label, &item, &shown.files).unwrap();
        find_strays(db, chat, label, &item, &shown, &new, &replaced).unwrap();
        let rows = store.files().unwrap().into_iter();
        rows.map(|r| (r.key.part, r.file.hash))
            .collect::<BTreeMap<_, _>>()
    };
    let rows = |files: &[u8]| {
        (0..)
            .zip(files.iter().map(|id| copy(id).hash))
            .collect::<BTreeMap<_, _>>()
    };
    for stopped in [false, true] {
        let mut store = store();
        assert_eq!(receive(&store, 1), rows(before));
        let mut expected = rows(after);
        if stopped {
            let key = FileKey {
                chat,
                feature: FeatureLabel::Chat,
                item: item.clone(),
                part: 0,
            };
            store.cancel_file(&key).unwrap();
            if before[0] == after[0] {
                expected.remove(&0);
            }
        } else {
            for file in before.iter().map(copy) {
                store.file_arrived(chat, file.hash, file.size).unwrap();
            }
        }
        assert_eq!(receive(&store, 2), expected, "stopped: {stopped}");
        let bytes = if stopped { Bytes::Wanted } else { Bytes::Here };
        assert!(store.files().unwrap().iter().all(|row| row.bytes == bytes));
    }
}

/// A row whose chat had the whole file needs this note as long as no copy is
/// saved, also without the right to read. An own file always needs it.
fn notes(store: &CoreStore) -> BTreeSet<u8> {
    let from_here = "SELECT 1 FROM file_bytes WHERE hash=?1 AND chat=x''";
    let mut from_here = store.conn.prepare(from_here).unwrap();
    let mut needs = |r: &FileRow| {
        let own = from_here.exists([r.file.hash.as_bytes()]).unwrap();
        let reached = store.file_reached(r.key.chat, r.file.hash).unwrap();
        reached == r.file.size && (own || !matches!(r.save, Save::Done { .. }))
    };
    let mut rows = store.files().unwrap();
    rows.retain(|r| needs(r));
    rows.iter().map(content).collect()
}

/// Whether the bytes of this row are of any use to somebody.
fn names(row: &FileRow, whole: &BTreeSet<u8>) -> bool {
    match row.bytes {
        Bytes::Gone => false,
        Bytes::Barred => whole.contains(&content(row)),
        Bytes::Draft | Bytes::Wanted | Bytes::Here | Bytes::Local => true,
    }
}

fn whole(store: &CoreStore) -> BTreeSet<u8> {
    let stored = |&c: &u8| is_stored(&store.conn, BlobHash::from_bytes([c; 32]), size(c)).unwrap();
    (0..CONTENTS).filter(stored).collect()
}

#[test]
fn only_what_may_go_goes_and_no_more_than_needed() {
    // A limit that own files alone exceed, and a file of others beside them.
    let mut driven = 0;
    hegel::Hegel::new(|tc| driven += u32::from(collect(&tc)))
        .settings(hegel::Settings::new().test_cases(2000))
        .run();
    assert!(driven > 0, "own files were never above the limit");
}

fn collect(tc: &TestCase) -> bool {
    let mut store = store();
    let (mut own, asked, lost) = fill(&mut store, tc);
    let (strays, stored) = strays(&mut store, tc);
    own.extend(name_strays(&store, tc, &strays));
    own.retain(|c| whole(&store).contains(c));
    // A draft whose bytes were lost has no row any more. If they come back, they
    // are nobody's.
    let rows: BTreeSet<_> = store.files().unwrap().iter().map(content).collect();
    let nobodys: BTreeSet<_> = own.difference(&rows).copied().collect();
    assert!(nobodys.is_subset(&lost), "own, without a row: {nobodys:?}");
    own.retain(|c| rows.contains(c));
    let caught_up = number(tc, 2) == 0;
    let chosen = (number(tc, 4) > 0).then(|| number(tc, 1 << CONTENTS));
    let missing = if number(tc, 2) == 0 {
        0
    } else {
        number(tc, 1 << CONTENTS)
    };
    // What is in use for another reason, whether this table knows it or not.
    let mut in_use: BTreeSet<_> = (0..CONTENTS).filter(|_| number(tc, 8) == 0).collect();
    if !caught_up {
        in_use.extend(&strays);
    }
    let (before, held, noted) = (store.files().unwrap(), whole(&store), notes(&store));
    let used_now = in_use.iter().map(|&c| BlobHash::from_bytes([c; 32]));
    let mut used_now: BTreeSet<_> = used_now.collect();
    // Films are open here, some in chats that this device may not read now.
    let watched = before.iter().filter(|_| number(tc, 5) == 0);
    let watched: Vec<_> = watched.collect();
    let keys: Vec<_> = watched.iter().map(|r| r.key.clone()).collect();
    used_now.extend(store.watched_files(&keys).unwrap());
    let readable = watched.iter().filter(|r| r.bytes != Bytes::Barred);
    in_use.extend(readable.map(|r| content(r)));
    let stay: BTreeSet<_> = used_now.iter().map(|h| h.as_bytes()[0]).collect();
    assert_eq!(
        stay, in_use,
        "a film keeps what may not be read, or not enough"
    );
    let of = |c: u8| before.iter().filter(move |r| content(r) == c);
    let is_named = |&c: &u8| of(c).any(|r| names(r, &held));

    // The second reading.
    let used: BTreeSet<_> = held
        .iter()
        .copied()
        .filter(|c| of(*c).count() > 0)
        .collect();
    let may_go: BTreeSet<_> = used
        .iter()
        .copied()
        .filter(|c| chosen.is_some() && !own.contains(c))
        // An own message may still come for it.
        .filter(|c| !in_use.contains(c))
        .filter(|&c| {
            of(c).all(|r| match r.bytes {
                Bytes::Here | Bytes::Local => !matches!(r.save, Save::Asked { .. }),
                Bytes::Barred => true,
                Bytes::Draft | Bytes::Wanted | Bytes::Gone => false,
            })
        })
        .collect();
    let rank = |c: u8| {
        let barred = of(c).all(|r| r.bytes == Bytes::Barred);
        let saved = of(c).any(|r| matches!(r.save, Save::Done { .. }));
        let asked = asked.iter().position(|&a| a == c);
        (!barred, !saved, asked)
    };

    // Some of the strays have now been named. Open just the saved tables
    // again, before catch-up, and let the store report the same bytes.
    let dir;
    if !caught_up && number(tc, 2) == 0 {
        dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("again.sqlite3");
        store
            .conn
            .execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])
            .unwrap();
        let registry = lalia_features::builtin_features();
        store = CoreStore::open(crate::CoreConfig::persistent(&path, registry), config()).unwrap();
        assert_eq!(store.set_stored_files(&stored).unwrap(), !strays.is_empty());
        let pending = store.strays().unwrap();
        let expected = strays.iter().map(|&c| BlobHash::from_bytes([c; 32]));
        assert_eq!(pending, expected.collect());
    }
    let collected = store.collect_files(chosen, missing, &used_now).unwrap();
    let (after, left) = (store.files().unwrap(), whole(&store));
    let sum = |of: &BTreeSet<u8>| of.iter().map(|&c| size(c)).sum::<u64>();
    let gone: BTreeSet<_> = used.difference(&left).copied().collect();
    assert!(
        gone.is_subset(&may_go),
        "{gone:?} of {may_go:?}: {before:?}"
    );
    let room = if missing <= sum(&may_go) { missing } else { 0 };
    // Who looks at a file still has it after a run, unless the disk is full.
    // A saved one is there anyway.
    let shown = asked.last().copied();
    let shown = shown.filter(|&c| may_go.contains(&c) && of(c).any(|r| r.bytes != Bytes::Barred));
    let limit = chosen.unwrap_or(u64::MAX);
    let alone = shown.filter(|&c| size(c) > limit);
    let saved = |c: u8| of(c).any(|r| matches!(r.save, Save::Done { .. }));
    if let Some(shown) = shown.filter(|&c| alone.is_some() || !saved(c)) {
        let stays = room > 0 || !gone.contains(&shown);
        assert!(stays, "{shown} was just shown: {before:?}");
    }
    let of_own = own.iter().map(|&c| size(c)).sum::<u64>();
    assert_eq!(store.own_files().unwrap(), of_own);
    let rest: BTreeSet<_> = may_go.difference(&gone).copied().collect();
    let counted: u64 = rest
        .iter()
        .filter(|&&c| Some(c) != alone)
        .map(|&c| size(c))
        .sum();
    assert!(counted <= limit, "over the limit: {gone:?}");
    assert!(sum(&gone) >= room, "too little: {gone:?}");
    // Nothing went for nothing: before the last one it was not enough yet.
    if let Some(&last) = gone.iter().max_by_key(|&&c| rank(c)) {
        let fits = Some(last) == alone || counted + size(last) <= limit;
        assert!(
            !fits || sum(&gone) - size(last) < room,
            "too much: {gone:?}"
        );
        for &stays in rest.iter().filter(|&&c| Some(c) != alone) {
            assert!(rank(stays) >= rank(last), "{stays} before {last}");
        }
    }

    // The rows of what stays are untouched. No saved copy is forgotten, and
    // one that was still to be made is not said to be there.
    for row in &before {
        let now = after.iter().find(|r| r.key == row.key);
        if gone.contains(&content(row)) {
            assert_eq!(now.is_some(), row.save != Save::No, "{row:?}");
            assert_eq!(now.map_or(&Save::No, |r| &r.save), &row.save);
            assert!(now.is_none_or(|r| r.bytes != Bytes::Wanted), "{now:?}");
        } else {
            assert_eq!(now, Some(row));
        }
    }
    let bytes = |hashes: &BTreeSet<BlobHash>| -> BTreeSet<u8> {
        hashes.iter().map(|h| h.as_bytes()[0]).collect()
    };
    let named: BTreeSet<_> = (0..CONTENTS).filter(is_named).collect();
    let keep = bytes(&collected.keep);
    let mut stays: BTreeSet<_> = named.difference(&gone).copied().collect();
    let given_up = bytes(&collected.given_up);
    stays.extend(&in_use);
    assert!(strays.difference(&stays).all(|c| given_up.contains(c)));
    let left = bytes(&store.strays().unwrap());
    assert_eq!(left, strays.intersection(&in_use).copied().collect());
    assert_eq!(keep, stays);
    assert!(gone.is_subset(&given_up) && given_up.is_disjoint(&keep));
    let nobody = held.difference(&used).copied();
    let nobody = nobody.filter(|c| !in_use.contains(c));
    let nobody = nobody.collect::<BTreeSet<_>>();
    assert!(nobody.is_subset(&given_up), "nobody needs {nobody:?}");

    // A saved picture on the screen is fetched again and knows its copy still.
    if let Some(row) = after.iter().find(|r| r.bytes == Bytes::Gone) {
        let shown = set_saved(&store.conn, &row.key, SAVED_AND_ASKED);
        assert!(shown.unwrap());
        let again = store.file(&row.key).unwrap().unwrap();
        assert_eq!((again.bytes, &again.save), (Bytes::Wanted, &row.save));
        store.cancel_file(&row.key).unwrap();
        assert_eq!(store.file(&row.key).unwrap().as_ref(), Some(row));
    }
    // The table says so until the bytes are gone, and then forgets it, but for
    // the note that a row still needs.
    let lines = |store: &CoreStore| -> BTreeSet<u8> {
        let mut stmt = store.conn.prepare("SELECT hash FROM file_bytes").unwrap();
        let hashes = stmt.query_map([], |r| r.get::<_, [u8; 32]>(0)).unwrap();
        hashes.map(|hash| hash.unwrap()[0]).collect()
    };
    let known = given_up.difference(&strays).copied().collect();
    assert!(lines(&store).is_superset(&known), "{known:?}");
    store.files_deleted(&collected.given_up).unwrap();
    let left: BTreeSet<_> = lines(&store).intersection(&given_up).copied().collect();
    assert_eq!(
        left,
        given_up.intersection(&notes(&store)).copied().collect()
    );
    let stay: BTreeSet<_> = noted.difference(&gone).copied().collect();
    assert!(notes(&store).is_superset(&stay), "forgot one of {stay:?}");
    let next = store.collect_files(chosen, 0, &used_now).unwrap();
    assert_eq!((next.keep, next.given_up.len()), (collected.keep, 0));
    room == 0 && of_own > limit && shown.is_some()
}

/// Otherwise a file could be saved in a folder that is not known as Lalia's.
#[test]
fn the_wish_and_its_own_folder_are_one_commit() {
    let mut store = store();
    let key = |part| FileKey {
        chat: AudienceId::from_bytes([0; 32]),
        feature: FeatureLabel::Chat,
        item: vec![1],
        part,
    };
    let file = FileRef {
        hash: BlobHash::from_bytes([1; 32]),
        size: 1,
        name: "a".into(),
        shape: None,
    };
    let ask = |store: &mut CoreStore, part, folder: &str, is_own| {
        let folder = folder.to_owned();
        let to = SaveTo { folder, is_own };
        store.files_tx(|db| Ok((want(db, &key(part), &file, Some(&to), None)?, true)))
    };
    assert!(ask(&mut store, 0, "other", false).unwrap());
    assert_eq!(store.download_folders().unwrap(), [""; 0]);
    let refuse = "CREATE TEMP TRIGGER refuse BEFORE INSERT ON download_folders
                  BEGIN SELECT RAISE(ABORT, 'no room'); END";
    store.conn.raw().execute_batch(refuse).unwrap();
    assert!(ask(&mut store, 1, "own", true).is_err());
    assert_eq!(
        store.file(&key(1)).unwrap(),
        None,
        "a wish without its folder"
    );
    store
        .conn
        .raw()
        .execute_batch("DROP TRIGGER refuse")
        .unwrap();
    assert!(ask(&mut store, 1, "own", true).unwrap());
    assert_eq!(store.download_folders().unwrap(), ["own"]);
    assert!(!ask(&mut store, 1, "own", true).unwrap(), "asked again");
}

/// The app offers Cancel also for a file in a chat that this device may not
/// read any more. The right can come back, and then no copy is made.
#[test]
fn cancel_without_the_right_ends_the_copy_and_keeps_the_file() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let key = FileKey {
        chat,
        feature: FeatureLabel::Chat,
        item: vec![1],
        part: 0,
    };
    let file = FileRef {
        hash: BlobHash::from_bytes([1; 32]),
        size: 1,
        name: "a".into(),
        shape: None,
    };
    put(&store.conn, &key, &file).unwrap();
    hold(&store.conn, file.hash, file.size, Some(chat)).unwrap();
    set_save(&store.conn, &key, Some(("d", "n")), false).unwrap();
    let now = |store: &CoreStore| {
        let row = store.file(&key).unwrap().expect("the row stays");
        (row.bytes, row.save)
    };
    let access = |store: &CoreStore, sql: &'static str| {
        store.conn.execute(sql, [chat.as_bytes()]).unwrap();
    };
    let may_copy = |store: &mut CoreStore| store.name_saved_file(&key, "d", "d", "n").unwrap();
    assert!(may_copy(&mut store));
    access(&store, "DELETE FROM chat_access WHERE chat=?1");
    assert!(matches!(now(&store), (Bytes::Barred, Save::Asked { .. })));
    assert!(!may_copy(&mut store), "copied without the right");
    store.cancel_file(&key).unwrap();
    access(&store, "INSERT INTO chat_access(chat) VALUES(?1)");
    assert_eq!(now(&store), (Bytes::Here, Save::No));
    store.cancel_file(&key).unwrap();
    assert_eq!(now(&store), (Bytes::Here, Save::No), "nothing to cancel");
    let kept = store.collect_files(None, 0, &BTreeSet::new()).unwrap();
    assert_eq!(kept.keep, [file.hash].into());
}

/// A copy just got its name. Whether it stays is what a person meant: Cancel is
/// about the copy, and to delete a message is not.
#[test]
fn only_a_click_ends_a_copy_that_has_its_name() {
    for (feature, item) in [
        (FeatureLabel::Chat, vec![1]),
        (FeatureLabel::Folders, [&[4; 48][..], b"da"].concat()),
    ] {
        for click in [false, true] {
            let mut store = store();
            let chat = AudienceId::from_bytes([0; 32]);
            let part = 0;
            let key = FileKey {
                chat,
                feature,
                item: item.clone(),
                part,
            };
            let file = FileRef {
                hash: BlobHash::from_bytes([1; 32]),
                size: 1,
                name: "a".into(),
                shape: None,
            };
            put(&store.conn, &key, &file).unwrap();
            hold(&store.conn, file.hash, file.size, Some(chat)).unwrap();
            set_save(&store.conn, &key, Some(("d", "n")), false).unwrap();
            if click {
                store.cancel_file(&key).unwrap();
            } else if feature == FeatureLabel::Folders {
                store.leave_share(chat, &[4; 48]).unwrap();
            } else {
                remove(&store.conn, &key).unwrap();
            }
            let stays = store.file_saved(&key, "d", "n").unwrap();
            assert_eq!(stays, !click, "{feature:?}");
        }
    }
}

/// A device that may not read a chat for a time can lose the file meanwhile.
/// It had it there, so it offers it there again, whatever way it comes back.
#[test]
fn a_loss_without_the_right_does_not_forget_that_the_chat_had_the_file() {
    let mut store = store();
    let [chat, other] = [0, 1].map(|n| AudienceId::from_bytes([n; 32]));
    let [had, half] = [1, 2].map(|n| FileRef {
        hash: BlobHash::from_bytes([n; 32]),
        size: 8,
        name: "a".into(),
        shape: None,
    });
    let key = |part| FileKey {
        chat,
        feature: FeatureLabel::Chat,
        item: vec![1],
        part,
    };
    put(&store.conn, &key(0), &had).unwrap();
    put(&store.conn, &key(1), &half).unwrap();
    store.file_arrived(chat, had.hash, had.size).unwrap();
    store.set_file_reached(chat, half.hash, 4).unwrap();
    let access = |store: &CoreStore, sql: &'static str| {
        store.conn.execute(sql, [chat.as_bytes()]).unwrap();
    };
    access(&store, "DELETE FROM chat_access WHERE chat=?1");
    store.file_lost(had.hash).unwrap();
    // The run after this one hears that the store has deleted what went.
    for given_up in [BTreeSet::from([half.hash]), BTreeSet::new()] {
        let run = store.collect_files(None, 0, &BTreeSet::new()).unwrap();
        assert_eq!(run.given_up, given_up, "a part goes, a note stays");
        store.files_deleted(&run.given_up).unwrap();
    }
    access(&store, "INSERT INTO chat_access(chat) VALUES(?1)");
    let bytes = |store: &CoreStore| [0, 1].map(|n| store.file(&key(n)).unwrap().unwrap().bytes);
    assert_eq!(bytes(&store), [Bytes::Wanted; 2]);
    for file in [&had, &half] {
        store.file_arrived(other, file.hash, file.size).unwrap();
    }
    assert_eq!(bytes(&store), [Bytes::Here, Bytes::Local]);
}

/// A saved copy needs no bytes after a loss. But when they are here again, this
/// device offers its own file in its own chat. One of others it need not.
#[test]
fn a_saved_own_file_that_was_lost_is_offered_again_when_it_is_here() {
    for (own, back) in [(true, Bytes::Here), (false, Bytes::Local)] {
        let mut store = store();
        let [chat, other] = [0, 1].map(|n| AudienceId::from_bytes([n; 32]));
        let key = FileKey {
            chat,
            feature: FeatureLabel::Chat,
            item: vec![1],
            part: 0,
        };
        let file = FileRef {
            hash: BlobHash::from_bytes([1; 32]),
            size: 8,
            name: "a".into(),
            shape: None,
        };
        put(&store.conn, &key, &file).unwrap();
        for from in [Some(chat)].into_iter().chain(own.then_some(None)) {
            hold(&store.conn, file.hash, file.size, from).unwrap();
        }
        set_save(&store.conn, &key, Some(("d", "n")), true).unwrap();
        store.file_lost(file.hash).unwrap();
        for _ in 0..2 {
            let run = store.collect_files(None, 0, &BTreeSet::new()).unwrap();
            store.files_deleted(&run.given_up).unwrap();
        }
        let bytes = |store: &CoreStore| store.file(&key).unwrap().unwrap().bytes;
        assert_eq!(bytes(&store), Bytes::Gone, "a copy is saved");
        store.file_arrived(other, file.hash, file.size).unwrap();
        assert_eq!(bytes(&store), back, "own: {own}");
    }
}

/// Folder choices can change without any file being wanted. Looking again
/// at a choice that is already saved should leave readers asleep.
#[test]
fn folder_choices_wake_file_readers_only_when_written() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let share = &[1; 48];
    let mut files = store.watch_files();
    store.set_loaded_folder(chat, share, "Films").unwrap();
    assert!(files.has_changed().unwrap(), "no sign of the new folder");
    files.borrow_and_update();
    store.follow(chat, share, "", Some(&[])).unwrap();
    assert!(files.has_changed().unwrap(), "no sign of the follow");
    files.borrow_and_update();
    store.follow(chat, share, "", Some(&[])).unwrap();
    store.get_folder_files(chat, share, &[]).unwrap();
    assert!(!files.has_changed().unwrap(), "nothing was written");
    store.stop_follow(share, "").unwrap();
    assert!(files.has_changed().unwrap(), "no sign of the stop");
    assert!(store.files().unwrap().is_empty());
}

/// What only a film needs that nobody plays any more is not loaded on. Whatever
/// the person asked for stays wanted, also if an older version of Lalia, which
/// knows nothing of the mark, took that wish.
#[test]
fn closing_a_film_ends_only_the_wish_to_watch_it() {
    let (mut ended, mut kept) = (false, false);
    hegel::Hegel::new(|tc| {
        let (one, other) = close_films(&tc);
        ended |= one;
        kept |= other;
    })
    .settings(hegel::Settings::new().test_cases(500))
    .run();
    assert!(ended, "nothing was wanted only for a film");
    assert!(kept, "no wish outlasted a film");
}

/// Whether a wish ended with its film, and whether one that is more did not.
fn close_films(tc: &TestCase) -> (bool, bool) {
    #[derive(Clone, Copy)]
    struct Wish {
        only_watched: bool,
        /// A copy is saved, and the bytes were not asked for since.
        saved: bool,
        at_rest: bool,
    }
    let mut store = store();
    let files: Vec<_> = (0..2_u8)
        .flat_map(|chat| (0..3).map(move |content| (chat, content)))
        .map(|(chat, content)| {
            let key = FileKey {
                chat: AudienceId::from_bytes([chat; 32]),
                feature: FeatureLabel::Chat,
                item: vec![1],
                part: content.into(),
            };
            let file = FileRef {
                hash: BlobHash::from_bytes([content; 32]),
                size: size(content),
                name: "a".into(),
                shape: None,
            };
            (key, file)
        })
        .collect();
    let mut rows: BTreeMap<FileKey, Wish> = BTreeMap::new();
    let mut here = BTreeSet::new();
    let (mut ended, mut kept) = (false, false);
    for _ in 0..number(tc, 16) {
        let (key, file) = &files[usize::try_from(number(tc, 6)).unwrap()];
        let lacks = !here.contains(&file.hash);
        let what = number(tc, 9);
        tc.note(&format!("{what} {:?} {}", key.chat, key.part));
        match what {
            0..=2 => {
                store
                    .files_tx(|db| Ok((watch(db, key, file)?, true)))
                    .unwrap();
                let new = Wish {
                    only_watched: true,
                    saved: false,
                    at_rest: false,
                };
                let row = rows.entry(key.clone()).or_insert(new);
                if lacks && row.at_rest {
                    (row.only_watched, row.at_rest) = (true, false);
                }
            }
            3 | 4 => {
                // An older version leaves the mark as it was.
                let marks = "CREATE TEMP TABLE before AS SELECT * FROM only_watched";
                store.conn.raw().execute_batch(marks).unwrap();
                store
                    .files_tx(|db| Ok((want(db, key, file, None, None)?, true)))
                    .unwrap();
                let back = if what == 4 {
                    "INSERT OR REPLACE INTO only_watched SELECT * FROM before;"
                } else {
                    ""
                };
                let sql = format!("{back} DROP TABLE before");
                store.conn.raw().execute_batch(&sql).unwrap();
                let row = rows.entry(key.clone()).or_insert(Wish {
                    only_watched: false,
                    saved: false,
                    at_rest: false,
                });
                row.only_watched = false;
                row.at_rest &= !lacks;
            }
            5 => {
                store.cancel_file(key).unwrap();
                if let Some(row) = rows.get_mut(key).filter(|_| lacks) {
                    row.at_rest = row.saved;
                    if !row.saved {
                        rows.remove(key);
                    }
                }
            }
            6 => {
                if lacks {
                    store.file_arrived(key.chat, file.hash, file.size).unwrap();
                    here.insert(file.hash);
                } else {
                    store.file_lost(file.hash).unwrap();
                    here.remove(&file.hash);
                }
            }
            7 => {
                if let Some(row) = rows.get_mut(key).filter(|_| !lacks) {
                    store
                        .files_tx(|db| Ok((set_save(db, key, Some(("d", "n")), true)?, true)))
                        .unwrap();
                    (row.saved, row.at_rest) = (true, true);
                }
            }
            _ => {
                let open = files.iter().map(|f| f.0.clone());
                let open: Vec<_> = open.filter(|_| number(tc, 3) == 0).collect();
                let left = store.stop_watching(&open).unwrap();
                let mut expected = BTreeSet::new();
                for (key, file) in files.iter().filter(|f| !open.contains(&f.0)) {
                    let Some(row) = rows.get_mut(key) else {
                        continue;
                    };
                    let wanted = !here.contains(&file.hash) && !row.at_rest;
                    kept |= wanted && !row.only_watched;
                    if wanted && row.only_watched {
                        expected.insert((key.clone(), file.hash));
                        row.at_rest = row.saved;
                        if !row.saved {
                            rows.remove(key);
                            continue;
                        }
                    }
                    row.only_watched = false;
                }
                ended |= !expected.is_empty();
                assert_eq!(left.into_iter().collect::<BTreeSet<_>>(), expected);
            }
        }
        let wanted = store.files().unwrap().into_iter();
        let wanted = wanted.filter(|row| row.bytes == Bytes::Wanted);
        let wanted: BTreeSet<_> = wanted.map(|row| row.key).collect();
        let expected = files.iter().filter(|(key, file)| {
            !here.contains(&file.hash) && rows.get(key).is_some_and(|row| !row.at_rest)
        });
        assert_eq!(wanted, expected.map(|f| f.0.clone()).collect());
    }
    (ended, kept)
}

fn count_commits(store: &mut CoreStore) -> impl Fn() -> usize + use<> {
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    store.set_fault(crate::fault::StoreFault::CommitHook {
        fail_at: None,
        counter: counter.clone(),
    });
    move || counter.load(std::sync::atomic::Ordering::SeqCst)
}

#[test]
fn closing_another_film_leaves_old_folder_films_in_order() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let [first, second, picture, third] = [1, 2, 3, 4].map(|n| BlobHash::from_bytes([n; 32]));
    let play = |store: &mut CoreStore, hash| {
        let key = crate::folders::folder_film(chat, &[7; 48], hash);
        let file = FolderFile {
            path: "film.mp4".into(),
            size: 1,
            hash: Some(hash),
            date_ms: None,
        };
        store.name_folder_film(&key, &file).unwrap();
        assert_eq!(store.watch_file(&key).unwrap(), Asked::Done);
        store.file_arrived(chat, hash, 1).unwrap();
    };
    for film in [first, second] {
        play(&mut store, film);
        assert!(store.stop_watching(&[]).unwrap().is_empty());
    }
    let key = FileKey {
        chat,
        feature: FeatureLabel::Chat,
        item: vec![1],
        part: 0,
    };
    let file = FileRef {
        hash: picture,
        size: 1,
        name: "a.png".into(),
        shape: Some((1, 1)),
    };
    want(&store.conn, &key, &file, None, None).unwrap();
    store.file_arrived(chat, picture, 1).unwrap();
    play(&mut store, third);

    let order = |store: &CoreStore| may_go(&contents(&store.conn, &BTreeSet::new()).unwrap());
    let before = order(&store);
    assert_eq!(before, [first, second, picture, third].map(|h| (h, 1)));
    let changes = store.changes();
    let commits = count_commits(&mut store);
    for when in ["close", "start"] {
        assert!(store.stop_watching(&[]).unwrap().is_empty());
        assert_eq!(order(&store), before, "{when}");
        assert_eq!(store.changes(), changes, "{when}");
        assert_eq!(commits(), 0, "{when}");
    }
}

/// The disk is not asked to save what changes nothing, so nobody takes that
/// for a sign that it works.
#[test]
fn what_changes_nothing_is_no_commit() {
    let mut store = store();
    let commits = count_commits(&mut store);
    let (hash, chat) = (
        BlobHash::from_bytes([1; 32]),
        AudienceId::from_bytes([0; 32]),
    );
    store.file_arrived(chat, hash, 1).unwrap();
    assert_eq!(commits(), 1, "a file that came");
    let before = store.changes();
    store.set_stored_files(&[(hash, 1)]).unwrap();
    store
        .files_deleted(&[BlobHash::from_bytes([2; 32])].into())
        .unwrap();
    assert_eq!(store.changes(), before);
    assert_eq!(commits(), 1, "nothing changed");
}

/// Losing access stops playback but does not move the original. Whether
/// the right or the original changes next, this was only a Play.
#[test]
fn a_barred_film_keeps_its_original() {
    let chat = AudienceId::from_bytes([0; 32]);
    let key = FileKey {
        chat,
        feature: FeatureLabel::Chat,
        item: vec![1],
        part: 0,
    };
    let file = FileRef {
        hash: BlobHash::from_bytes([1; 32]),
        size: 8,
        name: "film".into(),
        shape: None,
    };
    let path = |name: &str| OwnPath {
        path: name.into(),
        disk: "/".into(),
        size: file.size,
        time: 1,
    };
    for restored in [true, false] {
        let mut store = store();
        let db = &store.conn;
        for name in ["/a", "/b"] {
            put_path(db, file.hash, &path(name)).unwrap();
        }
        watch(db, &key, &file).unwrap();
        let bytes = |s: &CoreStore| s.file(&key).unwrap().unwrap().bytes;
        assert_eq!(bytes(&store), Bytes::Local);
        db.execute("DELETE FROM chat_access WHERE chat=?1", [chat.as_bytes()])
            .unwrap();
        assert_eq!(bytes(&store), Bytes::Barred);
        assert!(store.stop_watching(&[]).unwrap().is_empty());
        assert!(watch_marked(&store.conn, &key).unwrap());
        let moved = store.path_seen(file.hash, "/a", PathState::Away, &[]);
        assert!(moved.unwrap());
        assert_eq!(bytes(&store), Bytes::Barred);
        if restored {
            let sql = "INSERT INTO chat_access(chat) VALUES(?1)";
            store.conn.execute(sql, [chat.as_bytes()]).unwrap();
            assert_eq!(bytes(&store), Bytes::Local);
        }
        let moved = store.path_seen(file.hash, "/b", PathState::Away, &[]);
        assert!(moved.unwrap());
        assert!(store.file(&key).unwrap().is_none());
    }
}

/// All these messages name one film. Only the last original going matters,
/// and each use that survives must have its own reason.
#[test]
fn a_move_ends_only_the_closed_plays() {
    use PathState::{Away, Changed};
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let file = FileRef {
        hash: BlobHash::from_bytes([3; 32]),
        size: 8,
        name: "a".into(),
        shape: None,
    };
    let [closed, playing, download, saving, saved, mine] = [1, 2, 3, 4, 5, 6].map(|n| FileKey {
        chat,
        feature: FeatureLabel::Chat,
        item: vec![n],
        part: 0,
    });
    let db = &store.conn;
    put(db, &saved, &file).unwrap();
    set_save(db, &saved, Some(("d", "n")), true).unwrap();
    // This message sent a stored copy. Losing that copy leaves it wanted.
    hold(db, file.hash, file.size, None).unwrap();
    let named = std::slice::from_ref(&file);
    sent(db, (chat, mine.feature, &mine.item), None, named, &[]).unwrap();
    store.file_lost(file.hash).unwrap();
    let db = &store.conn;
    for key in [&closed, &playing, &download, &saving, &saved, &mine] {
        watch(db, key, &file).unwrap();
    }
    for path in ["/a", "/b"] {
        let at = OwnPath {
            path: path.into(),
            disk: "/".into(),
            size: file.size,
            time: 1,
        };
        put_path(db, file.hash, &at).unwrap();
    }
    watch(db, &closed, &file).unwrap();
    want(db, &download, &file, None, None).unwrap();
    let to = SaveTo {
        folder: "chosen".into(),
        is_own: true,
    };
    want(db, &saving, &file, Some(&to), None).unwrap();
    let open = std::slice::from_ref(&playing);
    assert!(store.stop_watching(open).unwrap().is_empty());
    assert!(store.path_seen(file.hash, "/a", Away, open).unwrap());
    assert_eq!(store.file(&closed).unwrap().unwrap().bytes, Bytes::Here);
    assert!(store.path_seen(file.hash, "/b", Changed, open).unwrap());
    assert!(store.file(&closed).unwrap().is_none());
    let kept = store.file(&saved).unwrap().unwrap();
    assert_eq!(kept.bytes, Bytes::Gone);
    assert!(matches!(kept.save, Save::Done { folder, name } if folder == "d" && name == "n"));
    for key in [&playing, &download, &saving, &mine] {
        assert_eq!(store.file(key).unwrap().unwrap().bytes, Bytes::Wanted);
    }
    let left = store.stop_watching(&[]).unwrap();
    assert!(store.file(&playing).unwrap().is_none());
    assert_eq!(left, [(playing, file.hash)]);
    for key in [&download, &saving, &mine] {
        assert_eq!(store.file(key).unwrap().unwrap().bytes, Bytes::Wanted);
    }
}

/// A saved copy has a row even after the store lets go of the pieces
/// brought by Play. A download and a pin keep theirs outside the limit.
#[test]
fn closed_films_make_room_once_and_before_complete_files() {
    let [older, newer, whole, wanted, pin] = [1, 2, 3, 4, 5].map(|n| BlobHash::from_bytes([n; 32]));
    let parts = [
        (newer, 6),
        (older, 4),
        (wanted, 3),
        (pin, 7),
        (newer, 6),
        (whole, 10),
    ];
    let cases = [
        // Limit, missing, what stays of the three that may go.
        (None, 0, vec![older, newer, whole]),
        (None, 4, vec![newer, whole]),
        (None, 10, vec![whole]),
        (None, 11, vec![older, newer, whole]),
        (Some(20), 21, vec![older, newer, whole]),
        (Some(20), 4, vec![newer, whole]),
        (Some(16), 4, vec![newer, whole]),
        (Some(16), 5, vec![whole]),
        (Some(20), 10, vec![whole]),
        (Some(20), 11, vec![]),
        (Some(10), 0, vec![whole]),
        // The last complete file is too big to count.
        (Some(9), 0, vec![newer, whole]),
        (Some(0), 0, vec![whole]),
    ];
    for (limit, missing, mut expected) in cases {
        let mut store = store();
        let chat = AudienceId::from_bytes([0; 32]);
        let key = |n| FileKey {
            chat,
            feature: FeatureLabel::Chat,
            item: vec![n],
            part: 0,
        };
        for (n, hash) in [(1, older), (3, whole), (4, wanted)] {
            let file = FileRef {
                hash,
                size: 10,
                name: "film".into(),
                shape: None,
            };
            put(&store.conn, &key(n), &file).unwrap();
        }
        set_save(&store.conn, &key(1), Some(("d", "n")), true).unwrap();
        for hash in [older, newer, wanted, pin] {
            store.set_file_reached(chat, hash, 1).unwrap();
        }
        store.file_arrived(chat, whole, 10).unwrap();
        store.file_shown(whole).unwrap();
        store.set_file_limit(limit).unwrap();
        let in_use = BTreeSet::from([pin]);
        let room = store.files_may_go_with_parts(&in_use, &parts).unwrap();
        assert_eq!(room, if limit.is_some() { 20 } else { 10 });
        let saved = store.file(&key(1)).unwrap().unwrap();
        assert_eq!(saved.bytes, Bytes::Gone);
        let run = store
            .collect_files_with_parts(limit, missing, &in_use, &parts)
            .unwrap();
        expected.extend([pin, wanted]);
        let expected: BTreeSet<_> = expected.into_iter().collect();
        assert_eq!(run.keep, expected, "{limit:?} {missing}");
        assert_eq!(store.file(&key(1)).unwrap(), Some(saved));
        assert_eq!(store.file(&key(4)).unwrap().unwrap().bytes, Bytes::Wanted);
        let complete = store.file(&key(3)).unwrap().is_some();
        assert_eq!(complete, run.keep.contains(&whole));
    }
}

/// A file that was sent without a copy (`doc/design/files.md` 6, "Files that
/// stay where they are"), through the states of its place.
#[test]
fn a_file_that_stays_where_it_is_is_never_wanted_or_given_up_by_itself() {
    let mut store = store();
    let [here, other] = [0, 1].map(|n| AudienceId::from_bytes([n; 32]));
    let file = FileRef {
        hash: BlobHash::from_bytes([1; 32]),
        size: 8,
        name: "a".into(),
        shape: None,
    };
    let at = OwnPath {
        path: "/home/a".into(),
        disk: "/".into(),
        size: 8,
        time: 5,
    };
    let chat_feature = FeatureLabel::Chat;
    let key = |chat, item| FileKey {
        chat,
        feature: chat_feature,
        item: vec![item],
        part: 0,
    };
    let now = |store: &CoreStore, key: &FileKey| {
        let row = store.file(key).unwrap().expect("the row stays");
        assert_eq!(row.save, Save::No);
        (row.bytes, row.stored, row.lies.unwrap(), row.given)
    };
    // Nothing is given up for a limit or for room, whatever they are.
    let collect = |store: &mut CoreStore| {
        store.forget_paths().unwrap();
        let given_up = store.collect_files(Some(0), 1, &BTreeSet::new()).unwrap();
        store.files_deleted(&given_up.given_up).unwrap();
        given_up.given_up
    };
    use PathState::{Away, Changed, There};
    let number = store.next_draft_file().unwrap();
    let chosen = Chosen {
        at: Some(at.clone()),
        ..Chosen::default()
    };
    store
        .add_draft_file(number, here, chat_feature, &file, chosen)
        .unwrap();
    let draft = store.files().unwrap().remove(0);
    assert_eq!((draft.bytes, draft.stored), (Bytes::Draft, false));
    store
        .files_tx(|db| {
            let named = std::slice::from_ref(&file);
            let sent = sent(db, (here, chat_feature, &[1]), None, named, &[number])?;
            Ok((sent, true))
        })
        .unwrap();
    let mine = key(here, 1);
    assert_eq!(store.files().unwrap().len(), 1, "the draft is gone");
    assert_eq!(now(&store, &mine), (Bytes::Here, false, There, false));

    // The message of somebody else in another chat gives no right to it.
    let theirs = key(other, 2);
    put(&store.conn, &theirs, &file).unwrap();
    assert_eq!(now(&store, &theirs), (Bytes::Local, false, There, false));
    store.file_given(file.hash, &[here]).unwrap();
    assert_eq!(now(&store, &mine), (Bytes::Here, false, There, true));
    assert_eq!(now(&store, &theirs), (Bytes::Local, false, There, false));
    remove(&store.conn, &theirs).unwrap();
    assert_eq!(collect(&mut store), [].into());

    for state in [Changed, Away] {
        assert!(store.path_seen(file.hash, &at.path, state, &[]).unwrap());
        assert!(!store.path_seen(file.hash, &at.path, state, &[]).unwrap());
        assert_eq!(now(&store, &mine), (Bytes::Gone, false, state, true));
        assert_eq!(store.missing_on("/").unwrap(), [file.hash].into());
        // Its place and way stay known.
        assert_eq!(collect(&mut store), [].into());
        // A click fetches it, and Cancel ends that.
        let asked = store.files_tx(|db| Ok((want(db, &mine, &file, None, None)?, true)));
        assert!(asked.unwrap());
        assert_eq!(now(&store, &mine).0, Bytes::Wanted);
        store.cancel_file(&mine).unwrap();
        assert_eq!(now(&store, &mine).0, Bytes::Gone);
        assert!(store.path_seen(file.hash, &at.path, There, &[]).unwrap());
        assert_eq!(now(&store, &mine).0, Bytes::Here);
        assert_eq!(store.missing_on("/").unwrap(), [].into());
    }

    // What came from others instead is a copy like any other.
    store.path_seen(file.hash, &at.path, Changed, &[]).unwrap();
    store
        .files_tx(|db| Ok((want(db, &mine, &file, None, None)?, true)))
        .unwrap();
    store.file_arrived(here, file.hash, file.size).unwrap();
    assert_eq!(now(&store, &mine), (Bytes::Here, true, Changed, true));
    assert_eq!(collect(&mut store), [file.hash].into());
    assert_eq!(now(&store, &mine).0, Bytes::Gone);
    store.path_seen(file.hash, &at.path, There, &[]).unwrap();
    assert_eq!(now(&store, &mine).0, Bytes::Here);

    // With the last use the place is forgotten.
    remove(&store.conn, &mine).unwrap();
    collect(&mut store);
    assert_eq!(store.contents_with_paths().unwrap(), [].into());

    // One that a message names only later is not on offer before.
    store.add_own_path(&file, &at).unwrap();
    assert_eq!(store.files().unwrap(), []);
    // The other round of cleaning does not touch it.
    store.collect_files(Some(0), 1, &BTreeSet::new()).unwrap();
    let named = std::slice::from_ref(&file);
    let post = |db: &_| {
        Ok((
            sent(db, (here, chat_feature, &[3]), None, named, &[])?,
            true,
        ))
    };
    store.files_tx(post).unwrap();
    assert_eq!(
        now(&store, &key(here, 3)),
        (Bytes::Here, false, There, false)
    );
    remove(&store.conn, &key(here, 3)).unwrap();
    collect(&mut store);
    assert_eq!(store.file_reached(here, file.hash).unwrap(), 0);
}

/// The files of an old message are named later, one edit after the other, and
/// bytes that an earlier edit needed may be gone by then.
#[test]
fn an_edit_registers_only_the_files_that_it_brings() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let file = |n| FileRef {
        hash: BlobHash::from_bytes([n; 32]),
        size: 8,
        name: n.to_string(),
        shape: None,
    };
    let [a, b, c] = [1, 2, 3].map(file);
    let write = |store: &mut CoreStore, before: Option<&[FileRef]>, now: &[FileRef]| {
        store.files_tx(|db| {
            let found = sent(db, (chat, FeatureLabel::Chat, &[1]), before, now, &[])?;
            correct(db, chat, FeatureLabel::Chat, &[1], now)?;
            Ok((found, true))
        })
    };
    let rows = |store: &CoreStore| -> Vec<_> {
        let rows = store.files().unwrap().into_iter();
        let mut rows: Vec<_> = rows.map(|r| (r.key.part, r.file.hash, r.bytes)).collect();
        rows.sort_by_key(|row| row.0);
        rows
    };
    let all = |files: &[&FileRef]| files.iter().copied().cloned().collect::<Vec<_>>();
    for held in [&a, &b] {
        hold(&store.conn, held.hash, held.size, None).unwrap();
    }
    assert!(write(&mut store, None, &all(&[&a])).unwrap());
    // The person cancelled it or it was given up: its row is gone, and an edit
    // of the text does not bring it back or ask for its bytes.
    let key = store.files().unwrap().remove(0).key;
    remove(&store.conn, &key).unwrap();
    store.file_lost(a.hash).unwrap();
    assert!(!write(&mut store, Some(&all(&[&a])), &all(&[&a])).unwrap());
    assert_eq!(rows(&store), []);
    assert!(write(&mut store, Some(&all(&[&a])), &all(&[&a, &b])).unwrap());
    assert_eq!(rows(&store), [(1, b.hash, Bytes::Here)]);
    // What is new must be here, or nothing is written.
    assert!(write(&mut store, Some(&all(&[&a, &b])), &all(&[&a, &b, &c])).is_err());
    assert_eq!(rows(&store), [(1, b.hash, Bytes::Here)]);
    // Others move when one goes. One that is not here any more gets no row.
    assert!(write(&mut store, Some(&all(&[&a, &b])), &all(&[&b, &a])).unwrap());
    assert_eq!(rows(&store), [(0, b.hash, Bytes::Here)]);
    // Its bytes are still here, but the person has removed the row.
    let key = store.files().unwrap().remove(0).key;
    remove(&store.conn, &key).unwrap();
    assert!(!write(&mut store, Some(&all(&[&b, &a])), &all(&[&b, &a])).unwrap());
    assert_eq!(rows(&store), []);
    // An edit cannot take a file waiting in the message field.
    let field = FileKey {
        item: Vec::new(),
        ..key
    };
    put(&store.conn, &field, &a).unwrap();
    hold(&store.conn, a.hash, a.size, None).unwrap();
    assert!(write(&mut store, Some(&all(&[&b])), &all(&[&b, &a])).unwrap());
    assert!(store.file(&field).unwrap().is_some());
}

/// Two messages wait with the same content, and the later one goes first.
#[test]
fn a_message_takes_its_own_waiting_files_and_no_others() {
    let mut store = store();
    let [here, other] = [1, 2].map(|n| AudienceId::from_bytes([n; 32]));
    let chat = FeatureLabel::Chat;
    let file = |content, name: &str| FileRef {
        hash: BlobHash::from_bytes([content; 32]),
        size: 8,
        name: name.into(),
        shape: None,
    };
    let [one, same, second] = [file(1, "one"), file(1, "same"), file(2, "second")];
    let numbers = [&one, &same, &second].map(|file| {
        let number = store.next_draft_file().unwrap();
        let chosen = Chosen::default();
        store
            .add_draft_file(number, here, chat, file, chosen)
            .unwrap();
        number
    });
    let [first, later, last] = numbers;
    let waits = |store: &CoreStore| -> Vec<_> {
        let rows = store.files().unwrap().into_iter();
        let rows = rows.filter(|row| row.bytes == Bytes::Draft);
        rows.map(|row| (row.key.part, row.file.name)).collect()
    };
    let all = [
        (first, "one".into()),
        (later, "same".into()),
        (last, "second".into()),
    ];
    let send = |store: &mut CoreStore, (chat, feature), files: &[&FileRef], numbers: &[u32]| {
        let files: Vec<_> = files.iter().copied().cloned().collect();
        store.files_tx(|db| {
            let found = sent(db, (chat, feature, &[1]), None, &files, numbers)?;
            Ok((found, true))
        })
    };
    // After a restart the same numbers can stand for other files.
    let mine = (here, chat);
    for (to, files, numbers) in [
        (mine, vec![], vec![first]),
        (mine, vec![&one], vec![last]),
        (mine, vec![&one], vec![last + 1]),
        (mine, vec![&one, &second], vec![last, first]),
        (mine, vec![&one, &second], vec![first, later]),
        (mine, vec![&one, &same], vec![first, first]),
        (mine, vec![&one, &second], vec![first]),
        ((other, chat), vec![&one], vec![first]),
        ((here, FeatureLabel::Notes), vec![&one], vec![first]),
    ] {
        assert!(send(&mut store, to, &files, &numbers).is_err());
        assert_eq!(waits(&store), all, "a refused message took a file");
    }
    assert!(send(&mut store, mine, &[&same, &second], &[later, last]).unwrap());
    assert_eq!(waits(&store), all[..1]);
    assert!(send(&mut store, mine, &[&one], &[]).unwrap());
    assert_eq!(waits(&store), all[..1], "it named no waiting file");
    assert!(send(&mut store, mine, &[&one], &[first]).unwrap());
    assert!(waits(&store).is_empty());
}

/// On Discord the first of two equal files is taken out of the message. The
/// other one moves to its place and keeps its own name and shape, and what the
/// person did with the content there stays.
#[test]
fn an_equal_file_that_moves_up_brings_its_own_name() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let file = |name: &str, shape| FileRef {
        hash: BlobHash::from_bytes([1; 32]),
        size: 8,
        name: name.into(),
        shape,
    };
    let [first, second] = [file("a.png", None), file("b.png", Some((3, 4)))];
    let key = |part| FileKey {
        chat,
        feature: FeatureLabel::Chat,
        item: vec![1],
        part,
    };
    for (part, file) in [(0, &first), (1, &second)] {
        put(&store.conn, &key(part), file).unwrap();
    }
    ask_save(&store.conn, &key(0), "/a").unwrap();
    let named = |store: &mut CoreStore, now: &[FileRef]| {
        let told = store.files_tx(|db| {
            let (told, _) = correct(db, chat, FeatureLabel::Chat, &[1], now)?;
            Ok((told, told))
        });
        let rows = store.files().unwrap().into_iter();
        let rows: Vec<_> = rows.map(|r| (r.key.part, r.file, r.save)).collect();
        (told.unwrap(), rows)
    };
    let (told, before) = named(&mut store, &[first, second.clone()]);
    assert!(!told, "nothing has changed");
    let asked = before.into_iter().find(|row| row.0 == 0).unwrap().2;
    assert_ne!(asked, Save::No);
    let after = vec![(0, second.clone(), asked)];
    assert_eq!(
        named(&mut store, std::slice::from_ref(&second)),
        (true, after.clone())
    );
    assert_eq!(named(&mut store, &[second]), (false, after));
}

/// Whoever may read of an empty file has it, and there is nothing to fetch.
#[test]
fn an_empty_file_is_here_wherever_it_may_be_read() {
    let mut store = store();
    let empty = BlobHash::from_bytes(*blake3::hash(b"").as_bytes());
    let claimed = BlobHash::from_bytes([1; 32]);
    let key = |chat, item| FileKey {
        chat: AudienceId::from_bytes([chat; 32]),
        feature: FeatureLabel::Chat,
        item: vec![item],
        part: 0,
    };
    let now = |store: &CoreStore, key: &FileKey| {
        let row = store.file(key).unwrap().unwrap();
        (row.bytes, row.stored)
    };
    for (chat, hash, size, expected) in [
        (0, empty, 0, (Bytes::Here, true)),
        (BARRED, empty, 0, (Bytes::Barred, true)),
        (0, claimed, 0, (Bytes::Wanted, false)),
        (0, empty, 5, (Bytes::Wanted, false)),
    ] {
        let file = FileRef {
            hash,
            size,
            name: "a".into(),
            shape: None,
        };
        let key = key(chat, 1);
        put(&store.conn, &key, &file).unwrap();
        assert_eq!(now(&store, &key), expected, "{hash:?} of {size} in {chat}");
        remove(&store.conn, &key).unwrap();
    }

    // It stays here whatever the table noted of it, saved or not.
    let (key, file) = (
        key(0, 2),
        FileRef {
            hash: empty,
            size: 0,
            name: "a".into(),
            shape: None,
        },
    );
    put(&store.conn, &key, &file).unwrap();
    hold(&store.conn, empty, 0, Some(key.chat)).unwrap();
    store.file_lost(empty).unwrap();
    assert_eq!(now(&store, &key), (Bytes::Here, true));
    set_save(&store.conn, &key, Some(("d", "n")), true).unwrap();
    assert_eq!(now(&store, &key), (Bytes::Here, true));
}

#[test]
fn only_the_refused_list_goes() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let [stays, refused] = [1, 2].map(|c| BlobHash::from_bytes([c; 32]));
    for share in [b"one", b"two"] {
        for list in [stays, refused] {
            store.offer_list(chat, share, list, 1).unwrap();
        }
    }
    store.withdraw_list(chat, b"one", refused).unwrap();
    let left = |share| -> BTreeSet<_> {
        let rows = store.folder_lists(chat, share).unwrap();
        rows.iter().map(|row| row.file.hash).collect()
    };
    assert_eq!(left(b"one"), [stays].into());
    assert_eq!(left(b"two"), [stays, refused].into());
}

/// A reading of the lists begins, the person clicks, and then the reading
/// writes what it found.
#[test]
fn a_click_on_seen_outlasts_a_reading_that_began_before_it() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let share = [7; 48];
    let [first, newer] = [1, 2].map(|c| BlobHash::from_bytes([c; 32]));
    for list in [first, newer] {
        store.offer_list(chat, &share, list, 1).unwrap();
    }
    let seen = |store: &CoreStore| store.seen_lists().unwrap().get(&share[..]).copied();
    store.first_seen(chat, &share, first, None).unwrap();
    let before = seen(&store);
    assert_eq!(before, Some((first, true)));
    store.list_seen(chat, &share, first, false).unwrap();
    store.first_seen(chat, &share, newer, before).unwrap();
    assert_eq!(seen(&store), Some((first, false)), "the click is lost");
}

#[test]
fn a_disk_belongs_to_one_choice_and_then_to_its_share() {
    let mut store = store();
    let chat = AudienceId::from_bytes([0; 32]);
    let share = [4; 48];
    let disk = |s: &mut CoreStore, share: &[u8]| s.share_volume(share, None).unwrap();
    store
        .await_share(chat, "/films", Some(b"A"), &[], 1)
        .unwrap();
    store.drop_awaited_share().unwrap();
    assert_eq!(disk(&mut store, b""), None);
    store
        .await_share(chat, "/films", Some(b"B"), &[], 2)
        .unwrap();
    crate::folders::shared(&store.conn, &share).unwrap();
    assert_eq!(disk(&mut store, b""), None);
    assert_eq!(disk(&mut store, &share), Some(b"B".to_vec()));
    store
        .await_share(chat, "/films", Some(b"C"), &[], 3)
        .unwrap();
    store
        .conn
        .raw()
        .execute_batch(crate::folders::CLEAR)
        .unwrap();
    assert_eq!(disk(&mut store, b""), None);
    let found = store.share_volume(&share, Some(b"C")).unwrap();
    assert_eq!(found, Some(b"B".to_vec()));
    let late = store.share_volume(&[5; 48], Some(b"D")).unwrap();
    assert_eq!(late, None);
}

/// No message names a shared file, so only its folder keeps its place.
#[test]
fn the_place_of_a_shared_file_stays_as_long_as_its_folder() {
    let mut store = store();
    let hash = BlobHash::from_bytes([7; 32]);
    let at = OwnPath {
        path: "/films/a".into(),
        disk: "/".into(),
        size: 5,
        time: 9,
    };
    let mut file = SharedFile {
        path: "a".into(),
        size: at.size,
        time: at.time,
        hash: None,
    };
    let chat = AudienceId::from_bytes([0; 32]);
    let files = std::slice::from_ref(&file);
    store.await_share(chat, "/films", None, files, 1).unwrap();
    assert!(store.own_file(chat, b"", "a").unwrap().is_none());
    // A player asks again for each piece. Neither the other shares nor
    // the other paths of this share may be walked for it.
    {
        let sql = format!("EXPLAIN QUERY PLAN {}", crate::folders::OWN_FILE);
        let mut query = store.conn.prepare_built(&sql).unwrap();
        let args = params![&[7_u8; 48][..], chat.as_bytes(), "a"];
        let steps = query.query_map(args, |r| r.get::<_, String>(3)).unwrap();
        let plan = steps
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            plan.contains("SEARCH s USING PRIMARY KEY (share=?)"),
            "{plan}"
        );
        assert!(
            plan.contains("SEARCH f USING PRIMARY KEY (share=? AND path=?)"),
            "{plan}"
        );
    }
    file.hash = Some(hash);
    let read = ReadFile { file, at: Some(at) };
    store.files_read(b"", &[read]).unwrap();
    assert!(store.files().unwrap().is_empty());
    for _ in 0..2 {
        assert_eq!(store.forget_paths().unwrap(), BTreeSet::from([hash]));
    }
    assert_eq!(store.contents_with_paths().unwrap(), BTreeSet::from([hash]));
    store.drop_awaited_share().unwrap();
    assert_eq!(store.forget_paths().unwrap(), BTreeSet::new());
}

/// What waits for a folder that is gone goes into the one that replaces it.
#[test]
fn a_new_folder_takes_what_waits_for_the_old_one() {
    let mut store = store();
    let (chat, share) = (AudienceId::from_bytes([0; 32]), [4; 48]);
    let file = |path: &str, content| FolderFile {
        path: path.into(),
        size: 1,
        hash: Some(BlobHash::from_bytes([content; 32])),
        date_ms: None,
    };
    let files = [file("saved", 1), file("b/waits", 2)];
    store.set_loaded_folder(chat, &share, "old").unwrap();
    store.get_folder_files(chat, &share, &files).unwrap();
    let key = |store: &CoreStore, content| {
        let mut rows = store.files().unwrap().into_iter();
        rows.find(|row| self::content(row) == content).unwrap()
    };
    let saved = key(&store, 1).key;
    let hash = BlobHash::from_bytes([1; 32]);
    store.file_arrived(chat, hash, 1).unwrap();
    assert!(
        store
            .name_saved_file(&saved, "old", "old", "saved")
            .unwrap()
    );
    assert!(store.file_saved(&saved, "old", "saved").unwrap());
    store.set_loaded_folder(chat, &share, "new").unwrap();
    let done = Save::Done {
        folder: "old".into(),
        name: "saved".into(),
    };
    assert_eq!(key(&store, 1).save, done);
    let asked = Save::Asked {
        folder: "new".into(),
        name: None,
    };
    assert_eq!(key(&store, 2).save, asked);
}

/// Each follow is known by its path, so stopping one from a screen that is a
/// step behind never meets another.
#[test]
fn two_follows_of_one_folder_are_told_apart_by_their_path() {
    let mut store = store();
    let (chat, share) = (AudienceId::from_bytes([0; 32]), [4; 48]);
    store.follow(chat, &share, "", Some(&[])).unwrap();
    store.follow(chat, &share, "b", None).unwrap();
    store.follow(chat, &share, "b", Some(&[])).unwrap();
    let paths = |store: &CoreStore| {
        let follows = store.follows().unwrap().into_iter();
        follows.map(|f| (f.path, f.only_later)).collect::<Vec<_>>()
    };
    assert_eq!(paths(&store), [("".into(), true), ("b".into(), false)]);
    for path in ["c", "", ""] {
        store.stop_follow(&share, path).unwrap();
    }
    assert_eq!(paths(&store), [("b".into(), false)]);
}

/// The outer follow skips the old file. Both follows want the new one.
#[test]
fn stopping_an_inner_follow_leaves_only_what_the_outer_one_wants() {
    let mut store = store();
    let (chat, share) = (AudienceId::from_bytes([0; 32]), [4; 48]);
    let old = ListedFile {
        file: FolderFile {
            path: "b/d/old".into(),
            size: 3,
            hash: Some(BlobHash::from_bytes([1; 32])),
            date_ms: None,
        },
        newer: false,
    };
    store.set_loaded_folder(chat, &share, "Films").unwrap();
    store.follow(chat, &share, "b", Some(&[old])).unwrap();
    store.follow(chat, &share, "b/d", None).unwrap();

    // The list has asked for both copies. Stop before either can be saved.
    let [old, new] = [("old", 1), ("new", 2)].map(|(name, content)| {
        let key = FileKey {
            chat,
            feature: FeatureLabel::Folders,
            item: [&share[..], b"fb/d/", name.as_bytes()].concat(),
            part: 0,
        };
        let file = FileRef {
            hash: BlobHash::from_bytes([content; 32]),
            size: 3,
            name: name.into(),
            shape: None,
        };
        put(&store.conn, &key, &file).unwrap();
        ask_save(&store.conn, &key, "Films").unwrap();
        store.file(&key).unwrap().unwrap()
    });
    store.stop_follow(&share, "b/d").unwrap();
    assert_eq!(store.file(&old.key).unwrap(), None, "b skips the old file");
    assert_eq!(store.files().unwrap(), [new]);
}
