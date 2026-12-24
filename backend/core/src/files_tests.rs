//! What the store may let go of (`doc/design/files.md` 6, "Bytes that nobody
//! needs"), against a second reading of the table.
use hegel::TestCase;
use hegel::generators as gs;
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, RawEntryRow, WriteWho,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{EventId, MemberId};

use super::*;

const CHATS: u8 = 3;
/// This device may not read the last chat.
const BARRED: u8 = CHATS - 1;
const CONTENTS: u8 = 6;

fn store() -> CoreStore {
    use lalia_proto::ids::NetworkId;
    let device = device(2);
    let config = crate::sync::Config {
        network: NetworkId::from_bytes([3; 32]),
        service: device,
        local: device,
        limits: Default::default(),
    };
    let registry = lalia_features::builtin_features();
    let store = CoreStore::open(crate::CoreConfig::memory(registry), config).unwrap();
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
                store
                    .add_draft_file(key.chat, key.feature, &file, None, None)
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
fn strays(store: &mut CoreStore, tc: &TestCase) -> BTreeSet<u8> {
    let stored: Vec<_> = (0..CONTENTS)
        .filter(|_| number(tc, 2) == 0)
        .map(|c| (BlobHash::from_bytes([c; 32]), size(c)))
        .collect();
    let any = store.set_stored_files(&stored).unwrap();
    let known = known(store);
    let stored = stored.iter().map(|s| s.0.as_bytes()[0]);
    let strays: BTreeSet<_> = stored.filter(|c| !known.contains(c)).collect();
    assert_eq!(any, !strays.is_empty());
    strays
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
        let noted = |c: u8| {
            let hash = BlobHash::from_bytes([c; 32]);
            store.file_reached(audience, hash).unwrap()
        };
        let before: Vec<_> = (0..CONTENTS).map(noted).collect();
        find_strays(&store.conn, audience, Shared::LABEL, &[1], &shown, new).unwrap();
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
            let before = before[usize::from(content)];
            assert_eq!(noted(content), before, "noted before it came");
        }
        own.extend(rows.into_iter().filter(|r| r.1 == Bytes::Here).map(|r| r.0));
    }
    own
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
    let is_held = |&c: &u8| is_held(&store.conn, BlobHash::from_bytes([c; 32]), size(c)).unwrap();
    (0..CONTENTS).filter(is_held).collect()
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
    let strays = strays(&mut store, tc);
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
    let (before, held) = (store.files().unwrap(), whole(&store));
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

    let used_now = in_use.iter().map(|&c| BlobHash::from_bytes([c; 32]));
    let used_now = used_now.collect();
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
    // The table says so until the bytes are gone, and then forgets it.
    let lines = |store: &CoreStore| -> BTreeSet<u8> {
        let mut stmt = store.conn.prepare("SELECT hash FROM file_bytes").unwrap();
        let hashes = stmt.query_map([], |r| r.get::<_, [u8; 32]>(0)).unwrap();
        hashes.map(|hash| hash.unwrap()[0]).collect()
    };
    let known = given_up.difference(&strays).copied().collect();
    assert!(lines(&store).is_superset(&known), "{known:?}");
    store.files_deleted(&collected.given_up).unwrap();
    assert!(lines(&store).is_disjoint(&given_up));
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
        store.files_tx(|db| Ok((want(db, &key(part), &file, Some(&to))?, true)))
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
