use std::{fs, io::Write};

use lalia::{Input, driver::Driver};
use serde_json::json;

fn post(id: &str) -> Input {
    serde_json::from_value(json!({"op":"submit","chat":"#dev","id":id,"text":id})).unwrap()
}

#[test]
fn editing_a_row_appends_only_that_row_and_replay_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let journal = dir.path().join("chat.journal");
    let mut driver = Driver::open(&path).unwrap();
    driver.apply(post("first")).unwrap();
    let base = fs::read(&path).unwrap();
    driver.apply(post("second")).unwrap();
    driver.apply(post("unrelated")).unwrap();
    let before = fs::read(&journal).unwrap();
    let receipt: Input = serde_json::from_value(json!({
        "op":"receipt","chat":"#dev","id":"second","kind":"history"
    }))
    .unwrap();
    driver.apply(receipt.clone()).unwrap();
    let after = fs::read(&journal).unwrap();
    assert!(after.starts_with(&base));
    let appended = std::str::from_utf8(after.strip_prefix(before.as_slice()).unwrap()).unwrap();
    assert!(appended.contains("second"));
    assert!(!appended.contains("first"));
    assert!(!appended.contains("unrelated"));
    drop(driver);

    let mut driver = Driver::open(&path).unwrap();
    assert!(Driver::open(&path).is_err());
    assert_eq!(driver.snapshot(None, None)["rows"][1]["history"], true);
    driver.apply(receipt).unwrap();
    assert_eq!(driver.writes(), 0);
    assert_eq!(fs::read(&journal).unwrap(), after);
}

#[test]
fn legacy_snapshot_and_message_extensions_survive_incremental_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let message = json!({"chat":"#dev","id":"m","text":"hi","future":{"ids":[1,2]}});
    let legacy = serde_json::to_vec_pretty(&json!({
        "future":true,
        "rows":[{
            "message":message,"author":"will","phase":"Queued","attempt":0,
            "reactions":{},"applied":[]
        }]
    }))
    .unwrap();
    fs::write(&path, &legacy).unwrap();
    for attempt in 1..=2 {
        let mut driver = Driver::open(&path).unwrap();
        let sends = driver.apply(Input::Online { value: true }).unwrap();
        assert_eq!(sends[0].attempt, attempt);
        assert_eq!(
            sends[0].post().unwrap().extensions["future"],
            message["future"]
        );
        assert!(
            !driver.snapshot(None, None)["rows"]
                .to_string()
                .contains("future")
        );
        assert!(
            fs::read(dir.path().join("chat.journal"))
                .unwrap()
                .starts_with(&legacy)
        );
    }
}

#[test]
fn unreadable_extensions_cannot_poison_a_new_or_existing_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut driver = Driver::open(&path).unwrap();
    let nested = format!("{}0{}", "[".repeat(125), "]".repeat(125));
    let incoming = Input::Incoming {
        author: "mira".into(),
        message: serde_json::from_str(&format!(
            r##"{{"chat":"#dev","id":"deep","text":"hi","future":{nested}}}"##
        ))
        .unwrap(),
    };
    assert!(driver.apply(incoming.clone()).is_err());
    driver.apply(post("ok")).unwrap();
    assert!(driver.apply(incoming).is_err());
    drop(driver);
    let mut driver = Driver::open(&path).unwrap();
    let rows = driver.snapshot(None, None)["rows"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["id"], "ok");
}

#[test]
fn only_a_durable_write_clears_a_storage_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::open(&dir.path().join("chat")).unwrap();
    driver.apply(post("a")).unwrap();
    let invalid = br##"{"op":"retry","chat":"#dev","id":"missing","seq":1}"##;
    let (rejected, _) = driver.line(invalid);
    assert!(rejected["error"].is_string());
    assert!(rejected.get("storage_error").is_none());

    // Block migration of the first post to the journal.
    let journal = dir.path().join("chat.journal");
    fs::create_dir(&journal).unwrap();
    let submit = br##"{"op":"submit","chat":"#dev","id":"b","text":"b","seq":2}"##;
    let (failed, _) = driver.line(submit);
    assert_eq!(failed["seq"], 2);
    assert!(failed["error"].is_string());
    assert_eq!(failed["storage_error"], failed["error"]);
    assert_eq!(failed["rows"], rejected["rows"]);

    for line in [
        r#"{"op":"snapshot"}"#,
        r#"{"op":"snapshot","limit":1,"seq":3}"#,
        r##"{"op":"snapshot","chat":"#dev","before":"a","limit":1,"seq":4}"##,
        r##"{"op":"submit","chat":"#dev","id":"a","text":"a","seq":5}"##,
    ] {
        let (reply, _) = driver.line(line.as_bytes());
        assert!(reply["error"].is_null(), "{reply}");
        assert_eq!(reply["storage_error"], failed["storage_error"]);
    }
    let (reply, _) = driver.line(invalid);
    assert_eq!(reply["error"], rejected["error"]);
    assert_eq!(reply["storage_error"], failed["storage_error"]);
    let (retry, _) = driver.line(submit);
    assert!(retry["error"].is_string());
    assert_eq!(retry["storage_error"], retry["error"]);

    fs::remove_dir(journal).unwrap();
    let (saved, _) = driver.line(submit);
    assert!(saved["error"].is_null());
    assert_eq!(saved["rows"][0]["id"], "b");
    assert!(saved.get("storage_error").is_none());
}

#[test]
fn failed_commit_releases_no_sends_and_recovers_the_entire_previous_batch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let head = path.clone();
    let saved = dir.path().join("saved");
    let mut driver = Driver::open(&path).unwrap();
    driver.apply(post("a")).unwrap();
    driver.apply(post("b")).unwrap();
    let queued = driver.snapshot(None, None)["rows"].clone();
    // Prevent publishing the commit after the journal append.
    fs::rename(&head, &saved).unwrap();
    fs::create_dir(&head).unwrap();
    let (result, sends) = driver.line(br#"{"op":"online","value":true}"#);
    assert!(result["error"].is_string());
    assert!(sends.is_empty());
    assert_eq!(result["rows"], queued);
    assert!(!driver.online());
    assert_eq!(driver.writes(), 2);
    drop(driver);
    fs::remove_dir(&head).unwrap();
    fs::rename(saved, head).unwrap();
    // Even a complete but uncommitted batch and a torn tail are ignored.
    fs::OpenOptions::new()
        .append(true)
        .open(dir.path().join("chat.journal"))
        .unwrap()
        .write_all(b"[[0,{")
        .unwrap();
    let mut driver = Driver::open(&path).unwrap();
    assert_eq!(driver.snapshot(None, None)["rows"], queued);
    let sends = driver.apply(Input::Online { value: true }).unwrap();
    assert_eq!(sends.len(), 2);
    assert!(sends.iter().all(|s| s.attempt == 1));
    drop(driver);

    let mut driver = Driver::open(&path).unwrap();
    let sends = driver.apply(Input::Online { value: true }).unwrap();
    assert_eq!(sends.len(), 2);
    assert!(sends.iter().all(|s| s.attempt == 2));
}

#[test]
fn damaged_or_missing_committed_data_never_rolls_back_to_the_base() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let journal = dir.path().join("chat.journal");
    let mut driver = Driver::open(&path).unwrap();
    driver.apply(post("first")).unwrap();
    driver.apply(post("second")).unwrap();
    drop(driver);
    for file in [&path, &journal] {
        let bytes = fs::read(file).unwrap();
        fs::remove_file(file).unwrap();
        assert!(Driver::open(&path).is_err());
        fs::write(file, &bytes[..bytes.len() - 1]).unwrap();
        assert!(Driver::open(&path).is_err());
        fs::write(file, bytes).unwrap();
    }
    // Valid JSON, valid row, wrong bytes.
    let changed = fs::read_to_string(&journal)
        .unwrap()
        .replace("second", "edited");
    fs::write(&journal, &changed).unwrap();
    assert!(Driver::open(&path).is_err());
    assert_eq!(fs::read_to_string(journal).unwrap(), changed);
}
