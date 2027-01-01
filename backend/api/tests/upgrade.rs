//! Every landed version has to open the profiles of the versions before it.
//! `tests/profiles/VERSION` holds synthetic ones, as `examples/write_profile.rs`
//! wrote them in that version, with what each person saw then.
//! Only the offline checker and legacy converter need Unix, along with the
//! tests that deny access by changing permissions.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use lalia_api::api::search::{SearchDto, SearchPlaceDto, search_messages};
use lalia_api::api::*;
use lalia_node::{FIRST_FORM, STORE_FORM};

#[path = "support/profile.rs"]
mod profile;
use profile::{PEOPLE, Person, file_of, shown, text_with_file};

// This pair already had form 7 when copy_parts was added.
const BEFORE_COPY_PARTS: &str = "dedcae88c";

// House reserved 8 in identity.cbor only. Its SQLite header stayed at 7.
fn earlier_database_forms() -> impl DoubleEndedIterator<Item = u32> {
    (FIRST_FORM..STORE_FORM).filter(|&form| form != 8)
}

fn has_copy_parts(dir: &Path) -> bool {
    let db = rusqlite::Connection::open(dir.join("lalia.sqlite3")).unwrap();
    let sql = "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='copy_parts'";
    db.prepare(sql).unwrap().exists([]).unwrap()
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// A message without an edit, answer or reaction, in the older form.
#[cfg(unix)]
const ALONE: &str = "SELECT e.rowid FROM entries e WHERE e.mark=0 AND length(e.payload)>0
    AND e.item=CAST(e.device||e.event AS BLOB) AND NOT EXISTS(SELECT 1 FROM entries o
        WHERE o.chat=e.chat AND o.feature=e.feature AND o.item=e.item AND o.nr<>e.nr) LIMIT 1";

/// The older app ended without closing the store, so its last write is only in
/// the WAL. So is what an earlier try at the conversion left.
#[cfg(unix)]
fn crashed(database: &Path) {
    let beside = |end: &str| database.with_file_name(format!("lalia.{end}"));
    // Such a message is found again only by the rebuild.
    let timeless = format!("UPDATE entries SET stamp=NULL WHERE rowid=({ALONE})");
    unclosed(database, Some(&timeless));
    std::fs::write(beside("new"), b"half a store").unwrap();
    std::fs::write(beside("new-wal"), b"half a store").unwrap();
}

/// `last_write`, and `more` in one row, stand only in the WAL.
fn unclosed(database: &Path, more: Option<&str>) {
    let beside = |end: &str| database.with_file_name(format!("lalia.{end}"));
    let db = rusqlite::Connection::open(database).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.execute("INSERT INTO meta VALUES ('last_write', 7)", [])
        .unwrap();
    if let Some(sql) = more {
        assert_eq!(db.execute(sql, []).unwrap(), 1);
    }
    let ends = ["sqlite3", "sqlite3-wal"];
    let saved = ends.map(|end| std::fs::read(beside(end)).unwrap());
    drop(db);
    for (end, bytes) in ends.iter().zip(saved) {
        std::fs::write(beside(end), bytes).unwrap();
    }
}

fn last_write(db: &rusqlite::Connection) -> i64 {
    let sql = "SELECT v FROM meta WHERE k='last_write'";
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The form that the database says it has. No number was there at first.
fn form(database: &Path) -> u32 {
    // `user_version` in the head of the file. So nothing opens a stored one.
    let bytes = match std::fs::read(database) {
        Ok(bytes) => bytes,
        Err(e) => panic!("{database:?}: {e}"),
    };
    u32::from_be_bytes(bytes[60..64].try_into().unwrap())
}

/// From the first form on a store changes by itself. Here the older app has
/// ended without closing it, and the first start of this one ends after it has
/// raised the number in the identity, before the database has changed.
fn interrupt(dir: &Path) {
    let database = dir.join("lalia.sqlite3");
    let identity = || std::fs::read(dir.join("identity.cbor")).unwrap();
    let (old, before_change) = (identity(), form(&database));
    let run = |sql| {
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch(sql).unwrap();
    };
    // The transaction with the changes fails near its end: the name of an
    // index is taken. Arrange this before leaving the last write in the WAL.
    run("DROP INDEX idx_sent_entry; CREATE TABLE idx_sent_entry(x)");
    unclosed(&database, None);
    let saved = || {
        let db = rusqlite::Connection::open(&database).unwrap();
        // Looking must not checkpoint the write before the app sees it.
        let keep = rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE;
        db.set_db_config(keep, true).unwrap();
        assert_eq!(last_write(&db), 7, "what stood only in the WAL");
        records(&db)
    };
    let before = saved();
    assert!(dir.join("lalia.sqlite3-wal").metadata().unwrap().len() > 32);
    let start = start_session(dir.to_str().unwrap().to_owned(), true);
    assert!(start.is_err() || start.unwrap().state != StartStateDto::Open);
    run("DROP TABLE idx_sent_entry");
    assert_eq!(identity() != old, STORE_FORM > before_change);
    assert_eq!(form(&database), before_change);
    assert_eq!(saved(), before);
}

/// The originals, byte for byte.
fn records(db: &rusqlite::Connection) -> Vec<(i64, [Option<Vec<u8>>; 3])> {
    let sql = "SELECT record_no,proof,body,raw FROM sync_records ORDER BY record_no";
    let mut all = db.prepare(sql).unwrap();
    let row = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, [r.get(1)?, r.get(2)?, r.get(3)?]));
    all.query_map([], row)
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Convert a copy, and end once before every step.
/// What is there then opens in the older version or in none, and the next run
/// goes on. The older version reads the identity first, and no key above 6.
#[cfg(unix)]
fn convert(dir: &Path) {
    let database = dir.join("lalia.sqlite3");
    let bytes = |path: &Path| std::fs::read(path).unwrap();
    let identity = bytes(&dir.join("identity.cbor"));
    crashed(&database);
    // The first step puts the last writes where they belong.
    let first = convert_profile(dir, &mut |step| match step {
        "Close the old store." => Ok(()),
        _ => Err(step.into()),
    });
    assert!(first.is_err());
    let old = bytes(&database);
    let (mut done, mut halved) = (false, false);
    let mut ended = BTreeSet::new();
    loop {
        let before = ended.len();
        let result = convert_profile(dir, &mut |step| match ended.insert(step.to_owned()) {
            true => Err(step.into()),
            false => Ok(()),
        });
        let raised = bytes(&dir.join("identity.cbor")) != identity;
        if let Err(e) = &result {
            assert!(ended.len() > before, "it fails by itself: {e:?}");
            if bytes(&database) != old {
                // Only something needless is left.
                assert!(raised && bytes(&dir.join("before-conversion/lalia.sqlite3")) == old);
                continue;
            }
            // The older version opens no database that has two names.
            assert!(raised || std::fs::metadata(&database).unwrap().nlink() == 1);
            // The app has nothing to say but that, and leaves it alone.
            let start = start_session(dir.to_str().unwrap().to_owned(), true);
            assert!(start.is_err() || start.unwrap().state != StartStateDto::Open);
            assert_eq!(bytes(&database), old, "after {ended:?} and a start");
            assert_eq!(bytes(&dir.join("identity.cbor")) != identity, raised);
            if raised && !halved {
                // The disk has lost a part of the new store. It is made again.
                let new = rusqlite::Connection::open(dir.join("lalia.new")).unwrap();
                let sql = "DELETE FROM entries WHERE nr=(SELECT max(nr) FROM entries)";
                assert!(new.execute(sql, []).unwrap() > 0);
                halved = true;
            }
        }
        if done {
            assert!(
                result
                    .unwrap()
                    .starts_with("This profile is converted already.")
            );
            break;
        }
        done = result.is_ok();
    }
    assert!(halved && ended.contains("Remove what the conversion needed."));
    assert_eq!(bytes(&dir.join("before-conversion/lalia.sqlite3")), old);
    let db = rusqlite::Connection::open(&database).unwrap();
    assert_eq!(last_write(&db), 7, "what stood only in the WAL");
    drop(db);
    let mut left: Vec<_> = std::fs::read_dir(dir).unwrap().collect();
    left.retain(|entry| {
        let name = entry.as_ref().unwrap().file_name();
        name.to_str().unwrap().starts_with("lalia.new")
    });
    assert!(left.is_empty(), "{left:?}");
}

/// Somebody puts the old store back after the conversion.
#[cfg(unix)]
#[test]
fn an_old_store_that_was_put_back_is_not_converted_again() {
    let dir = tempfile::tempdir().unwrap();
    let ada = dir.path().join("ada");
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profiles/10ced4ccb/ada"),
        &ada,
    );
    let run = || convert_profile(&ada, &mut |_| Ok(()));
    run().unwrap();
    let database = ada.join("lalia.sqlite3");
    std::fs::copy(ada.join("before-conversion/lalia.sqlite3"), &database).unwrap();
    let before = std::fs::read(&database).unwrap();
    assert!(
        run()
            .unwrap_err()
            .to_string()
            .contains("put the old store back")
    );
    let start = start_session(ada.to_str().unwrap().to_owned(), true);
    assert!(start.is_err() || start.unwrap().state != StartStateDto::Open);
    assert_eq!(std::fs::read(&database).unwrap(), before);
}

/// A text that stands only in the view of the older store, without the record
/// that says it.
#[cfg(unix)]
#[test]
fn a_text_without_its_record_stops_the_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let ada = dir.path().join("ada");
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profiles/10ced4ccb/ada"),
        &ada,
    );
    let files = ["lalia.sqlite3", "identity.cbor"].map(|name| ada.join(name));
    let db = rusqlite::Connection::open(&files[0]).unwrap();
    let nr: i64 = (db.query_row(
        &format!("SELECT nr FROM entries WHERE rowid=({ALONE})"),
        [],
        |r| r.get(0),
    ))
    .unwrap();
    let lose = format!(
        "DELETE FROM sync_winners WHERE EXISTS(SELECT 1 FROM entries e WHERE e.rowid=({ALONE})
             AND e.chat=a AND e.device=signer AND e.event=sync_winners.event)"
    );
    assert_eq!(db.execute(&lose, []).unwrap(), 1);
    db.close().unwrap();
    let before = files.each_ref().map(|file| std::fs::read(file).unwrap());
    let refused = convert_profile(&ada, &mut |_| Ok(())).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains(&format!("entry {nr} says something else")),
        "{refused}"
    );
    assert_eq!(files.map(|file| std::fs::read(file).unwrap()), before);
}

/// What a store is made of: each table with its columns, and each index with
/// its own. Asked by pragma, because ALTER spells the text of a table in its
/// own way. The text of an index says also which rows it holds.
fn made_of(database: &Path) -> BTreeSet<String> {
    let db = rusqlite::Connection::open(database).unwrap();
    let mut all = BTreeSet::new();
    for sql in [
        "SELECT 'table', t.name, t.wr, t.strict FROM pragma_table_list t WHERE t.schema='main'",
        "SELECT 'column', t.name, c.cid, c.name, c.type, c.\"notnull\", c.dflt_value, c.pk, c.hidden
            FROM pragma_table_list t, pragma_table_xinfo(t.name) c WHERE t.schema='main'",
        "SELECT 'index', t.name, i.name, i.\"unique\", i.origin, i.partial, c.seqno, c.cid, c.name,
                c.\"desc\", c.coll, c.key, s.sql
            FROM pragma_table_list t, pragma_index_list(t.name) i, pragma_index_xinfo(i.name) c
            LEFT JOIN sqlite_schema s ON s.type='index' AND s.name=i.name WHERE t.schema='main'",
    ] {
        let mut rows = db.prepare(sql).unwrap();
        let width = rows.column_count();
        let row = |r: &rusqlite::Row<'_>| {
            let cells = (0..width).map(|n| r.get::<_, rusqlite::types::Value>(n));
            Ok(format!("{:?}", cells.collect::<Result<Vec<_>, _>>()?))
        };
        all.extend(rows.query_map([], row).unwrap().map(Result::unwrap));
    }
    assert!(all.iter().any(|line| line.contains("idx_entries_event")));
    all
}

/// Every file with its bytes.
fn files(dir: &Path) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
    let entries = std::fs::read_dir(dir).unwrap().map(Result::unwrap);
    entries
        .filter(|entry| entry.path().is_file())
        .map(|entry| (entry.file_name(), std::fs::read(entry.path()).unwrap()))
        .collect()
}

/// What `examples/check_profile.rs` says. It leaves nothing behind.
#[cfg(unix)]
fn checked(dir: &Path, stop: bool) -> Result<String, String> {
    let place = tempfile::tempdir().unwrap();
    let said = check_profile(dir, place.path(), &stop.into());
    assert_eq!(std::fs::read_dir(place.path()).unwrap().count(), 0);
    said
}

/// The check leaves this file in a folder that has none, as every start does.
fn add_lock_file(dir: &Path) {
    let lock = dir.join("lalia.sqlite3.writer");
    std::fs::File::options()
        .append(true)
        .create(true)
        .open(lock)
        .unwrap();
}

#[cfg(unix)]
fn said_good(dir: &Path) {
    add_lock_file(dir);
    let before = files(dir);
    assert!(checked(dir, true).unwrap_err().starts_with("stopped"));
    let said = checked(dir, false).unwrap();
    let whole = "good: this version of Lalia opens the profile and can read all ";
    assert!(said.starts_with(whole), "{said}");
    assert!(!said.contains("records are damaged"), "{said}");
    let (old, new) = (form(&dir.join("lalia.sqlite3")), STORE_FORM);
    let steps = format!("Its database has form {old}, and all steps to form {new} fit it.");
    assert!(said.contains(&steps), "{said}");
    assert!(
        said.ends_with("go on with a new one and sign in again."),
        "{said}"
    );
    assert_eq!(files(dir), before);
}

/// A start does not read the messages, so only this finds it at once.
#[cfg(unix)]
#[test]
fn a_store_that_lacks_a_key_is_said_not_to_be_good() {
    let dir = tempfile::tempdir().unwrap();
    profile::write(dir.path());
    let ada = dir.path().join("ada");
    said_good(&ada);
    let db = rusqlite::Connection::open(ada.join("lalia.sqlite3")).unwrap();
    let made_up = "INSERT INTO names(id) SELECT zeroblob(length(id)) FROM names
         WHERE short=(SELECT max(key_id) FROM sync_records WHERE body IS NOT NULL)";
    assert_eq!(db.execute(made_up, []).unwrap(), 1);
    let needs = "UPDATE sync_records SET key_id=(SELECT max(short) FROM names)
         WHERE record_no=(SELECT min(record_no) FROM sync_records WHERE body IS NOT NULL)";
    assert_eq!(db.execute(needs, []).unwrap(), 1);
    db.close().unwrap();
    let before = files(&ada);
    let said = checked(&ada, false).unwrap_err();
    assert!(said.contains("are damaged"), "{said}");
    assert_eq!(files(&ada), before);
    // One that was killed cannot remove its copy, so the next names it.
    let left = dir.path().join(".lalia-check-left");
    std::fs::create_dir(&left).unwrap();
    assert_eq!(left_checks(dir.path()).unwrap(), [left]);
}

/// A step would add what is already there. The messages are whole, but a start
/// asks about damage, so the check has to say this before an update.
#[test]
fn a_store_that_already_has_what_a_step_adds_is_named() {
    let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profiles");
    let mut met = BTreeSet::new();
    for version in std::fs::read_dir(all).unwrap() {
        let version = version.unwrap().path();
        let old = form(&version.join("bo/lalia.sqlite3"));
        for (step, table, change, why) in [
            (
                4,
                "entries",
                "ALTER TABLE entries ADD COLUMN number INTEGER",
                "duplicate column name: number",
            ),
            (
                5,
                "file_bytes",
                "ALTER TABLE file_bytes ADD COLUMN given INTEGER",
                "duplicate column name: given",
            ),
            // The step leaves a table that is there as it is, and needs more of it.
            (
                6,
                "entries",
                "CREATE TABLE shared_files (share BLOB)",
                "no such column: hash",
            ),
            (
                7,
                "entries",
                "CREATE TABLE chosen_folders (path TEXT)",
                "table chosen_folders already exists",
            ),
            (
                9,
                "sync_records",
                "ALTER TABLE sync_records ADD COLUMN has_erase INTEGER",
                "duplicate column name: has_erase",
            ),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let bo = tmp.path().join("bo");
            copy(&version.join("bo"), &bo);
            let db = rusqlite::Connection::open(bo.join("lalia.sqlite3")).unwrap();
            let has = "SELECT 1 FROM sqlite_schema WHERE name=?1";
            let has = db.prepare(has).unwrap().exists([table]).unwrap();
            if old < FIRST_FORM || old >= step || !has {
                continue;
            }
            db.execute_batch(change).unwrap();
            db.close().unwrap();
            #[cfg(unix)]
            {
                add_lock_file(&bo);
                let before = files(&bo);
                let said = checked(&bo, false).unwrap_err();
                let named = format!("Steps to form {step}: {why}");
                assert!(said.ends_with(&named), "{said}");
                assert!(said.contains(&format!("has form {old}, but")), "{said}");
                assert_eq!(files(&bo), before);
            }
            let start = start_session(bo.to_str().unwrap().into(), true).unwrap();
            assert_eq!(start.state, StartStateDto::DatabaseUnreadable, "{why}");
            met.insert(step);
        }
    }
    assert_eq!(met, BTreeSet::from([4, 5, 6, 7, 9]));
}

/// From form 5 on a sent file is given from where it lies. It lies beside the
/// profile here. A Windows file time can represent only whole 100 ns ticks.
fn put_files_back(dir: &Path) {
    let database = dir.join("lalia.sqlite3");
    if form(&database) < 5 {
        return;
    }
    let db = rusqlite::Connection::open(database).unwrap();
    let mut paths = db.prepare("SELECT path, time FROM own_paths").unwrap();
    let row = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
    let paths: Vec<(String, i64)> = (paths.query_map([], row).unwrap())
        .map(Result::unwrap)
        .collect();
    assert!(!paths.is_empty(), "no file was sent without a copy");
    for (old, time) in paths {
        let new = dir.with_file_name(Path::new(&old).file_name().unwrap());
        let name = new.file_stem().unwrap().to_str().unwrap();
        std::fs::write(&new, file_of(name)).unwrap();
        let file = std::fs::File::options().write(true).open(&new).unwrap();
        #[cfg(windows)]
        let time = time / 100 * 100;
        let stamp = UNIX_EPOCH + Duration::from_nanos(time.try_into().unwrap());
        file.set_modified(stamp).unwrap();
        drop(file);
        assert_eq!(std::fs::metadata(&new).unwrap().modified().unwrap(), stamp);
        // Record the path as when posting. On Windows even TEMP can have
        // a short name that differs from the path of the opened file.
        let path = new.canonicalize().unwrap();
        let disk = lalia_node::sync::Node::disk_of(&path).unwrap();
        let sql = "UPDATE own_paths SET path=?1, disk=?2, time=?3 WHERE path=?4";
        let row = (path.to_str().unwrap(), disk.to_str().unwrap(), time, &old);
        let changed = db.execute(sql, row).unwrap();
        assert_eq!(changed, 1);
    }
}

/// Both people see what they saw before, can write to each other, and still
/// see everything after the next start. True if they had sent files.
fn goes_on(from: &Path, prepare: impl Fn(&Path)) -> bool {
    // A configured peer could repair a missing message before comparison.
    assert!(std::env::var_os("LALIA_V2_PEER_PORTS").is_none());
    let dir = tempfile::tempdir().unwrap();
    let folder = |name: &str| dir.path().join(name);
    let mut people = PEOPLE.map(|name| {
        copy(&from.join(name), &folder(name));
        if from.ends_with(BEFORE_COPY_PARTS) {
            assert!(!has_copy_parts(&folder(name)), "{name} is already upgraded");
        }
        prepare(&folder(name));
        #[cfg(unix)]
        said_good(&folder(name));
        let mut person = Person::open(&folder(name));
        let second = start_session(folder(name).to_str().unwrap().into(), true);
        assert!(matches!(second, Err(ApiError::ProfileInUse)));
        #[cfg(unix)]
        {
            let open = checked(&folder(name), false);
            assert_eq!(open, Err(ApiError::ProfileInUse.to_string()));
        }
        let frame = person.watch();
        let before = std::fs::read_to_string(from.join(format!("{name}.txt"))).unwrap();
        assert_eq!(shown(&frame, person.id), before, "{name} in {from:?}");
        (person, frame)
    });
    let [(ada, frame), (bo, _)] = &mut people;
    let with_files = std::fs::read_to_string(from.join("bo.txt")).unwrap();
    let with_files = with_files.contains(&text_with_file(PEOPLE[0]));
    let saves = |person: &mut Person, name: &str| {
        let path = person.get(name, Some(&folder("downloads"))).unwrap();
        assert!(std::fs::read(path).unwrap() == file_of(name));
    };
    if with_files {
        // She has this one, and nobody is there to give it.
        saves(ada, PEOPLE[1]);
    }
    // The app may ask again for what the version before it has saved.
    let again = ada.post(&frame.channels.default_chat_id_hex, "Hello Bo", None);
    assert_eq!(again, ada.sees("Hello Bo", |_| true));
    connect_sessions(ada.id, bo.id).unwrap();
    if with_files {
        // Her own one is still given, and he never had it.
        saves(bo, PEOPLE[0]);
    }
    let chats = frame.channels.channels.iter().map(|c| &c.id_hex);
    let chats: Vec<_> = chats.cloned().collect();
    assert_eq!(chats.len(), 2);
    for (n, chat) in chats.iter().enumerate() {
        let new = [format!("new from ada {n}"), format!("new from bo {n}")];
        ada.post(chat, &new[0], None);
        bo.post(chat, &new[1], None);
        for person in [&mut *ada, &mut *bo] {
            for text in &new {
                person.sees(text, |_| true);
            }
        }
    }
    // What is confirmed after the last look would be new at the next start.
    for (person, _) in &mut people {
        person.delivered();
    }
    let last = people.map(|(mut person, _)| {
        let shown = shown(&person.watch(), person.id);
        close_session(person.id).unwrap();
        shown
    });
    for (name, last) in PEOPLE.iter().zip(last) {
        let mut person = Person::open(&folder(name));
        assert_eq!(shown(&person.watch(), person.id), last, "{name} again");
        close_session(person.id).unwrap();
    }
    // However the store came to its form, it is made as a new one is.
    let new = create_profile(folder("new").to_str().unwrap().into(), "new".into(), true);
    close_session(new.unwrap().session_id).unwrap();
    let fresh = made_of(&folder("new").join("lalia.sqlite3"));
    for name in PEOPLE {
        let database = folder(name).join("lalia.sqlite3");
        assert_eq!(form(&database), STORE_FORM, "{name} in {from:?}");
        assert!(has_copy_parts(&folder(name)), "{name} in {from:?}");
        let own = made_of(&database);
        let differs: Vec<_> = own.symmetric_difference(&fresh).collect();
        assert!(differs.is_empty(), "{name} in {from:?}: {differs:#?}");
    }
    with_files
}

#[test]
fn profiles_of_earlier_versions_open_and_go_on() {
    let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profiles");
    // This pair predates copy_parts but already has form 7. A freshly written
    // profile of the same form cannot stand in for it.
    let kept = all.join(BEFORE_COPY_PARTS);
    let omitted = all.with_file_name("omitted-profiles.txt");
    if omitted.try_exists().unwrap() {
        let version = std::fs::read_to_string(omitted).unwrap();
        assert_eq!(version.trim_end(), BEFORE_COPY_PARTS);
        assert!(!kept.try_exists().unwrap());
        // Visible even when the test runner captures successful tests.
        writeln!(
            std::io::stderr(),
            "NOT CHECKED: kept form 7 profiles (dedcae88c) omitted from public snapshot"
        )
        .unwrap();
    } else {
        for name in PEOPLE {
            assert_eq!(form(&kept.join(name).join("lalia.sqlite3")), 7);
        }
    }
    let versions: Vec<_> = std::fs::read_dir(all).unwrap().collect();
    assert!(!versions.is_empty());
    let mut forms = Vec::new();
    for version in versions {
        let version = version.unwrap().path();
        let old = form(&version.join("ada/lalia.sqlite3"));
        assert_eq!(form(&version.join("bo/lalia.sqlite3")), old);
        if old < FIRST_FORM {
            // Even without the converter a start must leave this pair intact.
            let tmp = tempfile::tempdir().unwrap();
            for name in PEOPLE {
                let dir = tmp.path().join(name);
                copy(&version.join(name), &dir);
                add_lock_file(&dir);
                let before = files(&dir);
                let start = start_session(dir.to_str().unwrap().into(), true);
                assert!(matches!(start, Err(ApiError::IncompatibleStore(_))));
                assert_eq!(files(&dir), before);
            }
            #[cfg(unix)]
            goes_on(&version, convert);
            #[cfg(not(unix))]
            writeln!(
                std::io::stderr(),
                "NOT CHECKED: legacy conversion, check_profile and permission tests require Unix"
            )
            .unwrap();
        } else {
            let had_files = goes_on(&version, put_files_back);
            let interrupted = goes_on(&version, |dir| {
                put_files_back(dir);
                interrupt(dir);
            });
            assert_eq!(interrupted, had_files);
            // Form 4 is the last in which every sent file has a copy.
            assert!(had_files || old < 4, "{version:?} has no files");
        }
        forms.push(old);
    }
    // Whoever adds a form keeps a profile of the one before it.
    let missing: Vec<_> = earlier_database_forms()
        .chain([0])
        .filter(|form| !forms.contains(form))
        .collect();
    assert!(missing.is_empty(), "no profile of the forms {missing:?}");
}

/// So that the next version whose profiles matter can be written down too.
#[test]
fn profiles_of_this_version_open_and_go_on() {
    let dir = tempfile::tempdir().unwrap();
    profile::write(dir.path());
    assert!(goes_on(dir.path(), |_| {}));
}

/// What no sign-in can bring back: the newest roster of a founder, and the
/// keys of a device. The person can still sign in to another profile. Not in
/// `profile_history.rs`, where the lock of a profile was once still held after
/// it had closed. Perhaps a process that started there held it for a moment;
/// nobody has proven that.
#[test]
fn a_profile_that_cannot_come_back_stays_as_it_is() {
    type Spoil = fn(&Path);
    let spoil: [(StartStateDto, Spoil); 3] = [
        (StartStateDto::FounderUnreadable, |path| {
            let db = rusqlite::Connection::open(path.join("lalia.sqlite3")).unwrap();
            db.execute("REPLACE INTO sender_keys_store VALUES (1, x'ff')", [])
                .unwrap();
            db.close().unwrap();
        }),
        (StartStateDto::IdentityUnreadable, |path| {
            let identity = path.join("identity.cbor");
            let bytes = std::fs::read(&identity).unwrap();
            std::fs::write(&identity, &bytes[..bytes.len() / 2]).unwrap();
        }),
        (StartStateDto::IdentityUnreadable, |path| {
            std::fs::remove_file(path.join("identity.cbor")).unwrap();
        }),
    ];
    for (state, spoil) in spoil {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("founder");
        let dir = path.to_str().unwrap().to_owned();
        let made = create_profile(dir.clone(), "Ada".into(), true).unwrap();
        close_session(made.session_id).unwrap();
        #[cfg(unix)]
        {
            let said = checked(&path, false).unwrap();
            assert!(said.ends_with("only sign in to a new profile."), "{said}");
        }
        spoil(&path);
        let before = files(&path);
        // The check, which works on a copy, does not call it a new profile.
        #[cfg(unix)]
        if state == StartStateDto::IdentityUnreadable {
            let said = checked(&path, false).unwrap_err();
            assert!(said.starts_with("damaged identity"), "{said}");
            assert_eq!(files(&path), before);
        }
        assert_eq!(start_session(dir.clone(), true).unwrap().state, state);
        assert_eq!(go_on_without_database(dir.clone()).unwrap().state, state);
        let id = hex::encode([9; 32]);
        let asked = prepare_sign_in(dir, "Ada".into(), id.clone(), id.clone(), id).unwrap();
        assert_eq!(asked, None, "the sign-in takes another folder");
        // Reading it can leave a file for its readers and an empty WAL.
        let after = files(&path);
        for (name, bytes) in before {
            assert!(after[&name] == bytes, "{state:?} changed {name:?}");
        }
    }
}

fn damage_keys(database: &Path) -> [Vec<u8>; 2] {
    let db = rusqlite::Connection::open(database).unwrap();
    db.execute_batch(
        "PRAGMA writable_schema=ON;
         UPDATE sqlite_schema SET rootpage=1000000 WHERE name='sender_keys_store';
         PRAGMA schema_version=1000000;",
    )
    .unwrap();
    drop(db);
    let main = std::fs::read(database).unwrap();
    let wal = std::fs::read(database.with_extension("sqlite3-wal")).unwrap();
    assert!(!wal.is_empty());
    [main, wal]
}

/// The search reads on a connection of its own. No file is moved while
/// that is open, also if another search began after it.
#[test]
fn damage_that_a_search_finds_leads_to_the_question() {
    use std::task::Poll;

    let dir = tempfile::tempdir().unwrap();
    profile::write(dir.path());
    let ada = dir.path().join("ada");
    let person = Person::open(&ada);
    let (id, database) = (person.id, ada.join("lalia.sqlite3"));
    let ask = |number| {
        let words = "a".to_owned();
        let search = SearchDto {
            number,
            words,
            chats: Vec::new(),
            place: SearchPlaceDto::Texts,
            more: false,
        };
        search_messages(id, search)
    };
    let run = tokio::runtime::Runtime::new().unwrap();
    assert!(!run.block_on(ask(1)).unwrap().hits.is_empty());
    let before = damage_keys(&database);
    assert!(run.block_on(ask(2)).is_none());
    // The app hears it with its next frame, and closes the session. Until then
    // the person can type on, so another search begins.
    let end = loop {
        match run.block_on(next_frame(id, 0)) {
            Ok(frame) => assert!(frame.is_some(), "closed"),
            Err(end) => break end,
        }
    };
    assert_eq!(end, SessionEndDto::DatabaseUnreadable);
    let mut later = std::pin::pin!(ask(3));
    let once = std::future::poll_fn(|cx| Poll::Ready(later.as_mut().poll(cx)));
    let first = run.block_on(once);
    close_session(id).unwrap();
    check_set_aside(&ada, before);
    let answer = match first {
        Poll::Ready(answer) => answer,
        Poll::Pending => run.block_on(later),
    };
    assert!(answer.is_none());
}

#[test]
fn an_app_snapshot_must_end_before_the_profile_reopens() {
    close_with_reader(false);
}

#[test]
fn an_app_snapshot_must_end_before_the_profile_is_set_aside() {
    close_with_reader(true);
}

fn close_with_reader(damaged: bool) {
    use lalia_node::sync::Ended;
    use lalia_node::sync::app_reader::observe::Step;
    use lalia_proto::app::Root;
    use lalia_proto::ids::{AudienceId, EntryHash, EventId};
    use std::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    profile::write(dir.path());
    let ada = dir.path().join("ada");
    let mut person = Person::open(&ada);
    let chat = person.watch().channels.default_chat_id_hex;
    let node = session_node(person.id).unwrap();
    let root = Root {
        audience: AudienceId::from_bytes(hex::decode(chat).unwrap().try_into().unwrap()),
        device: node.device_id(),
        event: EventId::from_bytes([0; 16]),
        hash: EntryHash::from_bytes([0; 32]),
    };
    let (ready, held) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let reader = node.clone();
    // An external thread has no task of its own in the node's runtime.
    let reading = std::thread::spawn(move || {
        reader.app_preview_observed(root.audience, root, |step| {
            if step == Step::Root {
                ready.send(()).unwrap();
                return resume.recv().is_ok();
            }
            true
        })
    });
    held.recv().unwrap();
    let before = damaged.then(|| damage_keys(&ada.join("lalia.sqlite3")));
    if damaged {
        assert!(node.app_preview(root.audience, root).is_err());
        assert_eq!(node.ended(), Some(Ended::Unreadable));
    } else {
        assert!(node.app_preview(root.audience, root).is_ok());
        assert_eq!(node.ended(), None);
    }
    stop_session(person.id).unwrap();
    // Only the session close can start shutdown. A separate call to
    // node.shutdown() here would mask a close that forgot to wait.
    let (finished, mut closed) = tokio::sync::oneshot::channel();
    let id = person.id;
    let closing = std::thread::spawn(move || {
        let result = close_session(id);
        finished.send(()).ok();
        result
    });
    let readers = wait(async {
        tokio::select! {
            biased;
            _ = &mut closed => 0,
            count = node.remaining_readers() => count,
        }
    });
    assert_eq!(readers, 1, "external reader missing");
    let attempt = go_on_without_database(ada.to_str().unwrap().into());
    assert!(matches!(attempt, Err(ApiError::ProfileInUse)));
    release.send(()).unwrap();
    closing.join().unwrap().unwrap();
    assert!(reading.join().unwrap().is_err());
    if let Some(before) = before {
        // Unreadable stores must close even with a retained node.
        check_set_aside(&ada, before);
    } else {
        // A healthy node retains its query-only connection until the
        // last handle goes away (CoreStore::release_writer).
        drop(node);
        #[cfg(target_os = "linux")]
        check_closed(&ada);
        close_session(Person::open(&ada).id).unwrap();
    }
}

fn check_set_aside(ada: &Path, before: [Vec<u8>; 2]) {
    let ada_dir = ada.to_str().unwrap().to_owned();
    let database = ada.join("lalia.sqlite3");
    #[cfg(target_os = "linux")]
    check_closed(ada);
    let start = start_session(ada_dir.clone(), true).unwrap();
    assert_eq!(start.state, StartStateDto::DatabaseUnreadable);
    let after = go_on_without_database(ada_dir).unwrap();
    assert_eq!(after.state, StartStateDto::DatabaseLost);
    assert!(!database.exists());
    assert!(!ada.join("lalia.sqlite3-wal").exists());
    let kept = std::fs::read_dir(ada).unwrap().map(Result::unwrap);
    let mut kept = kept.map(|entry| entry.path().join("lalia.sqlite3"));
    let moved = kept.find(|file| file.exists()).expect("a kept copy");
    for (suffix, bytes) in ["sqlite3", "sqlite3-wal"].into_iter().zip(before) {
        let saved = std::fs::read(moved.with_extension(suffix)).unwrap();
        assert!(saved == bytes, "changed {suffix} while setting it aside");
    }
}

#[cfg(target_os = "linux")]
fn check_closed(ada: &Path) {
    let open = std::fs::read_dir("/proc/self/fd").unwrap();
    let open = open.filter_map(|fd| std::fs::read_link(fd.unwrap().path()).ok());
    let database_files: Vec<_> = open
        .filter(|file| file.starts_with(ada) && file.to_string_lossy().contains("sqlite3"))
        .collect();
    assert!(database_files.is_empty(), "{database_files:?}");
}

/// "Continue" could not do its work. Nothing is gone, and the next start asks
/// again or goes on where it stopped.
#[test]
fn a_failed_continue_can_be_done_again() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profiles");
    let mut all = std::fs::read_dir(all).unwrap().map(|v| v.unwrap().path());
    let previous = earlier_database_forms().next_back().unwrap();
    let last = all.find(|v| form(&v.join("bo/lalia.sqlite3")) == previous);
    let last = last.unwrap().join("bo");
    for marked in [
        #[cfg(unix)]
        false,
        true,
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let bo = tmp.path().join("bo");
        copy(&last, &bo);
        add_lock_file(&bo);
        let dir = bo.to_str().unwrap().to_owned();
        let database = bo.join("lalia.sqlite3");
        let mut bytes = std::fs::read(&database).unwrap();
        bytes[..16].fill(b'x');
        std::fs::write(&database, &bytes).unwrap();
        let start = start_session(dir.clone(), true).unwrap();
        assert_eq!(start.state, StartStateDto::DatabaseUnreadable);

        #[cfg(unix)]
        let rights = |mode| {
            std::fs::set_permissions(&bo, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let blocked = bo.join("backup-1");
        if marked {
            // It was said to be lost, and then it could not be moved.
            std::fs::write(bo.join("lost-database"), "backup-1\n").unwrap();
            std::fs::write(&blocked, "").unwrap();
        } else {
            #[cfg(unix)]
            rights(0o500);
        }
        let refused = go_on_without_database(dir.clone());
        #[cfg(unix)]
        rights(0o700);
        assert!(refused.is_err(), "{marked}");
        assert_eq!(std::fs::read(&database).unwrap(), bytes);
        if marked {
            std::fs::remove_file(&blocked).unwrap();
        } else {
            let start = start_session(dir.clone(), true).unwrap();
            assert_eq!(start.state, StartStateDto::DatabaseUnreadable);
            let after = go_on_without_database(dir.clone()).unwrap();
            assert_eq!(after.state, StartStateDto::DatabaseLost);
        }
        let start = start_session(dir, true).unwrap();
        assert_eq!(start.state, StartStateDto::DatabaseLost);
        // It is in its place until the sign-in, or in the folder for it.
        let places = std::fs::read_dir(&bo).unwrap().map(|e| e.unwrap().path());
        let kept = places
            .map(|place| place.join("lalia.sqlite3"))
            .chain([database])
            .find(|file| file.is_file());
        assert_eq!(std::fs::read(kept.unwrap()).unwrap(), bytes);
    }
}

/// What stands in the place of a file is named. Whoever has whole keys is
/// not told that they are gone.
#[test]
fn a_folder_in_the_place_of_a_file_is_named() {
    for (name, gone) in [
        ("identity.cbor", true),
        ("lalia.sqlite3", false),
        ("lalia.sqlite3-wal", false),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("founder");
        let dir = path.to_str().unwrap().to_owned();
        let made = create_profile(dir.clone(), "Ada".into(), true).unwrap();
        close_session(made.session_id).unwrap();
        std::fs::remove_file(path.join(name)).ok();
        std::fs::create_dir(path.join(name)).unwrap();
        let said = start_session(dir, true);
        if gone {
            assert_eq!(said.unwrap().state, StartStateDto::IdentityUnreadable);
        } else {
            let said = said.err().unwrap().to_string();
            assert!(
                said.contains(name) && said.ends_with("is not an ordinary file"),
                "{said}"
            );
        }
    }
}

/// Each bit of the header changed, and one bit of each byte after it in the
/// first page. Either it is of no matter, or the person gets the question and
/// all files stay. Nobody is left with a start that only fails.
#[test]
fn no_changed_byte_of_the_first_page_is_a_dead_end() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("founder");
    let dir = path.to_str().unwrap().to_owned();
    let made = create_profile(dir.clone(), "Ada".into(), true).unwrap();
    close_session(made.session_id).unwrap();
    let whole = files(&path);
    let name = std::ffi::OsString::from("lalia.sqlite3");
    let header = (0..100).flat_map(|at| (0..8).map(move |bit| (at, bit)));
    let (mut opened, mut asked) = (0, 0);
    for (at, bit) in header.chain((100..4096).step_by(5).map(|at| (at, at % 8))) {
        for entry in std::fs::read_dir(&path).unwrap() {
            let entry = entry.unwrap().path();
            if entry.is_file() {
                std::fs::remove_file(entry).unwrap();
            }
        }
        let mut spoiled = whole.clone();
        spoiled.get_mut(&name).unwrap()[at] ^= 1 << bit;
        for (name, bytes) in &spoiled {
            std::fs::write(path.join(name), bytes).unwrap();
        }
        let start = start_session(dir.clone(), true)
            .unwrap_or_else(|e| panic!("byte {at}, bit {bit}: {e}"));
        if let Some(session) = start.session {
            opened += 1;
            // The damage can still be met now.
            close_session(session.session_id).ok();
            continue;
        }
        asked += 1;
        assert_eq!(start.state, StartStateDto::FounderUnreadable, "{at} {bit}");
        let after = files(&path);
        for (name, bytes) in spoiled {
            assert!(after[&name] == bytes, "byte {at}, bit {bit}: {name:?}");
        }
    }
    assert!(opened > 0 && asked > 0, "{opened} {asked}");
}

/// A database that is whole, and only cannot be used now. The person hears the
/// reason and is not asked to give it up.
#[cfg(unix)]
#[test]
fn a_whole_database_that_cannot_be_used_now_is_not_asked_about() {
    use std::os::unix::fs::PermissionsExt;
    for reason in ["read-only", "read by nobody else", "written"] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("founder");
        let dir = path.to_str().unwrap().to_owned();
        let made = create_profile(dir.clone(), "Ada".into(), true).unwrap();
        close_session(made.session_id).unwrap();
        let database = path.join("lalia.sqlite3");
        let rights = |mode| {
            std::fs::set_permissions(&database, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let hold = |sql| {
            let db = rusqlite::Connection::open(&database).unwrap();
            db.execute_batch(sql).unwrap();
            db
        };
        let holder = match reason {
            "read-only" => {
                rights(0o400);
                None
            }
            "read by nobody else" => Some(hold(
                "PRAGMA locking_mode=EXCLUSIVE; PRAGMA journal_mode=WAL; BEGIN EXCLUSIVE",
            )),
            _ => Some(hold("PRAGMA journal_mode=WAL; BEGIN IMMEDIATE")),
        };
        let before = files(&path);
        let said = start_session(dir.clone(), true).err().expect(reason);
        assert!(
            !matches!(said, ApiError::Damaged { .. } | ApiError::DatabaseLost),
            "{reason}: {said}"
        );
        let after = files(&path);
        for (name, bytes) in before {
            assert!(after[&name] == bytes, "{reason}: {name:?} has changed");
        }
        // Nothing is wrong with it, so it opens as soon as it can be used.
        drop(holder);
        rights(0o600);
        let session = start_session(dir, true).unwrap().session.expect(reason);
        close_session(session.session_id).unwrap();
    }
}
