//! What the store may let go of (`doc/design/files.md` 6, "Bytes that nobody
//! needs"), against a second reading of the table.
use hegel::TestCase;
use hegel::generators as gs;

use super::*;

const CHATS: u8 = 3;
/// This device may not read the last chat.
const BARRED: u8 = CHATS - 1;
const CONTENTS: u8 = 6;

fn store() -> CoreStore {
    use lalia_proto::ids::{DeviceId, NetworkId};
    let device = DeviceId::from_bytes([2; 32]);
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

/// The rows that one drawn history leaves, and the contents in the order in
/// which they were asked for.
fn fill(store: &mut CoreStore, tc: &TestCase) -> (BTreeSet<u8>, Vec<u8>) {
    let (mut own, mut asked) = (BTreeSet::new(), Vec::new());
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
        match number(tc, 11) {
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
    (own, asked)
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
    let (own, asked) = fill(&mut store, tc);
    let chosen = (number(tc, 4) > 0).then(|| number(tc, 1 << CONTENTS));
    let missing = if number(tc, 2) == 0 {
        0
    } else {
        number(tc, 1 << CONTENTS)
    };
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

    let collected = store.collect_files(chosen, missing).unwrap();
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
    assert_eq!(keep, named.difference(&gone).copied().collect());
    let given_up = bytes(&collected.given_up);
    assert!(gone.is_subset(&given_up) && given_up.is_disjoint(&keep));
    let nobody = held.difference(&used).copied().collect::<BTreeSet<_>>();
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
    let next = store.collect_files(chosen, 0).unwrap();
    assert_eq!((next.keep, next.given_up.len()), (collected.keep, 0));
    room == 0 && of_own > limit && shown.is_some()
}
