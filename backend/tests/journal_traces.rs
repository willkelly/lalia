use std::{fs, path::Path};

use hegel::{TestCase, generators as gs};
use lalia::driver::Driver;
use serde_json::{Value, json};

const LINK: &str = "https://example.org/";

fn command(tc: &TestCase, view: &Value, op: &str, chat: &str, seq: usize) -> Value {
    let doc = view["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|doc| doc["chat"] == chat)
        .unwrap();
    let revision = doc["revision"].as_u64().unwrap();
    let target = || {
        let ids: Vec<_> = view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["chat"] == chat && (op != "receipt" || r["author"] == "will"))
            .map(|r| r["id"].clone())
            .collect();
        tc.draw(gs::sampled_from(ids))
    };
    match op {
        "submit" | "incoming" => json!({"op":op,"chat":chat,"id":seq.to_string(),
            "author":"mira","text":format!("post {seq} {LINK}")}),
        "receipt" => {
            let kinds: &[&str] = if chat == "@mira" {
                &["peer", "history", "device"]
            } else {
                &["peer", "history"]
            };
            json!({"op":op,"chat":chat,"id":target(),"kind":tc.draw(gs::sampled_from(kinds))})
        }
        "react" | "reacted" => json!({"op":op,"chat":chat,"msg":target(),"member":"mira",
            "emoji":"👍","want":tc.draw(gs::booleans()),
            "opid":tc.draw(gs::sampled_from(&["a","b","c"]))}),
        "preview" => json!({"op":op,"chat":chat,"id":target(),"url":LINK,
            "title":"Example","description":"A site"}),
        "edit" => json!({"op":op,"chat":chat,"id":"notes","text":format!("# Plan {seq}\n🌱"),
            "base":tc.draw(gs::integers::<u64>().max_value(revision))}),
        "edited" => json!({"op":op,"chat":chat,"id":"notes","author":"mira",
            "at":0,"delete":0,"insert":"📌"}),
        "doc_access" => {
            json!({"op":op,"chat":chat,"id":"notes","editable":doc["editable"] == false})
        }
        "doc_receipt" => json!({"op":op,"chat":chat,"id":"notes",
            "revision":tc.draw(gs::integers::<u64>().min_value(1).max_value(revision)),
            "kind":tc.draw(gs::sampled_from(&["peer","history"]))}),
        _ => unreachable!(),
    }
}

fn run(driver: &mut Driver, cmd: &Value) -> Value {
    let (mut view, sends) = driver.line(cmd.to_string().as_bytes());
    assert!(sends.is_empty(), "{cmd}");
    assert_eq!(view["online"], false);
    assert!(view.get("storage_error").is_none(), "{cmd}: {view}");
    // Only the response counter is process-local. Keep document revisions,
    // splice bases and even refusals of edits or receipts in the comparison.
    view.as_object_mut().unwrap().remove("rev");
    view
}

fn recover(tc: &TestCase, path: &Path, mut disk: Driver) -> Driver {
    let journal = path.with_extension("journal");
    let head = fs::read(path).unwrap();
    let committed = usize::try_from(fs::metadata(&journal).unwrap().len()).unwrap();

    // Roll back just the publication, leaving real later batches (possibly
    // torn mid-record) and arbitrary bytes beyond the saved commit.
    for cmd in [
        json!({"op":"submit","chat":"#dev","id":"lost","text":"unpublished"}),
        json!({"op":"edited","chat":"@mira","id":"notes","author":"mira",
               "at":0,"delete":0,"insert":"unpublished"}),
    ] {
        assert_eq!(run(&mut disk, &cmd)["error"], Value::Null);
    }
    drop(disk);
    fs::write(path, head).unwrap();
    let mut bytes = fs::read(&journal).unwrap();
    let end = tc.draw(
        gs::integers::<usize>()
            .min_value(committed)
            .max_value(bytes.len()),
    );
    bytes.truncate(end);
    bytes.extend(tc.draw(gs::binary().min_size(1).max_size(128)));

    // A queued post may already have been attempted. Changing its counter
    // preserves valid JSON and row identity, so only the checksum catches it.
    let counter = b"\"attempt\":0";
    let digit = bytes[..committed]
        .windows(counter.len())
        .position(|window| window == counter)
        .unwrap()
        + counter.len()
        - 1;
    bytes[digit] = b'1';
    fs::write(&journal, &bytes).unwrap();
    assert!(Driver::open(path).is_err(), "accepted changed attempt");
    bytes[digit] = b'0';

    // The very same tail must not hide even one damaged committed bit.
    let index = tc.draw(gs::integers::<usize>().max_value(committed - 1));
    let bit = 1_u8 << tc.draw(gs::integers::<u8>().max_value(7));
    tc.note(&format!(
        "reopen {committed} committed bytes, {} tail bytes; flip {bit:#x} at {index}",
        bytes.len() - committed
    ));
    bytes[index] ^= bit;
    fs::write(&journal, &bytes).unwrap();
    assert!(Driver::open(path).is_err(), "accepted damage at {index}");
    bytes[index] ^= bit;
    fs::write(journal, bytes).unwrap();
    Driver::open(path).unwrap()
}

#[hegel::test]
fn mixed_journal_prefixes_behave_like_uninterrupted_execution(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut disk = Driver::open(&path).unwrap();
    let mut memory = Driver::default();
    let snapshot = json!({"op":"snapshot"});
    let mut view = run(&mut memory, &snapshot);
    assert_eq!(run(&mut disk, &snapshot), view);
    let ops = gs::sampled_from(&[
        "submit",
        "incoming",
        "receipt",
        "react",
        "reacted",
        "preview",
        "edit",
        "edited",
        "doc_access",
        "doc_receipt",
    ]);
    let steps = gs::tuples!(ops, gs::sampled_from(&["#dev", "@mira"]));
    let trace = tc.draw(gs::vecs(steps).min_size(4).max_size(24));
    // Give each chat an outgoing row and a local edit that can receive a receipt.
    let mut seed = [
        ("submit", "#dev"),
        ("edit", "#dev"),
        ("submit", "@mira"),
        ("edit", "@mira"),
    ];
    if tc.draw(gs::booleans()) {
        seed.swap(0, 1);
    }
    let cut = tc.draw(gs::integers::<usize>().max_value(trace.len())) + seed.len();
    // Always commit a different branch over the discarded tail.
    let steps = seed.into_iter().chain(trace).chain([("submit", "#dev")]);
    for (seq, (op, chat)) in steps.enumerate() {
        if seq == cut {
            disk = recover(&tc, &path, disk);
            // A second snapshot on the live side has no outstanding splices,
            // just like the first snapshot of the newly opened driver.
            assert_eq!(run(&mut disk, &snapshot), run(&mut memory, &snapshot));
        }
        let cmd = command(&tc, &view, op, chat, seq);
        tc.note(&cmd.to_string());
        view = run(&mut memory, &cmd);
        // A draft can be read-only, or a receipt can name a remote edit.
        assert!(
            view["error"].is_null()
                || (op == "edit" && view["error_kind"] == "permission")
                || (op == "doc_receipt" && view["error"] == "unknown local revision"),
            "{cmd}: {view}"
        );
        assert_eq!(run(&mut disk, &cmd), view, "{cmd}");
    }
    drop(disk);
    let mut reopened = Driver::open(&path).unwrap();
    assert_eq!(run(&mut reopened, &snapshot), run(&mut memory, &snapshot));
}
