//! General notes have their own revisions and handoffs, independent of posts.
use super::{Peer, SAFE, chain, current_peer, pairing};
use lalia_core::{GENERAL_CHAT as GENERAL, document::Splice};
use serde_json::{Value, json};
use std::{fs, io::Write, thread};

fn edit(chat: &str, base: u64, text: &str, token: &str) -> Value {
    json!({"op":"edit","chat":chat,"id":"notes","base":base,"text":text,"edit_token":token})
}

fn create(title: &str, token: &str) -> Value {
    json!({"op":"create_note","chat":GENERAL,"title":title,"edit_token":token})
}

fn document<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|doc| doc["id"] == id)
        .unwrap_or(&Value::Null)
}

#[test]
fn continuing_general_freezes_offline_edits_and_renews_the_shared_budget() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(root.path(), &binary, ["alice", "bob"]);
    #[cfg(target_os = "linux")]
    alice.select_sqlite();
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        b.send(edit(GENERAL, 0, "offline work", "late"));
        b.stop();
        let mut a = alice.start(scope);
        a.send(create("Schedule", "title"));
        let named = a.view["created_note"].as_str().unwrap().to_owned();
        // Fill a real prefix with alternating insertions and deletions.
        // Newest-first delivery must release the whole dependency chain.
        let text = "a".repeat(16_384);
        for rev in 0..31 {
            let draft = if rev % 2 == 0 { &text[..] } else { "" };
            a.send(edit(GENERAL, rev, draft, &format!("draft{rev}")));
        }
        let prefix = a.view["note_budget"]["continue"].clone();
        assert!(prefix.is_string(), "{:?}", a.view["note_budget"]);
        a.stop();
        let mut a = alice.start(scope);
        assert_eq!(a.view["note_budget"]["continue"], prefix);
        let roll = json!({"op":"continue_notes","chat":GENERAL,"prefix":prefix});
        a.send(roll.clone());
        assert_eq!(a.view["notes_continuing"], true);
        assert_eq!(a.view["docs"], json!([]));
        // Terminate immediately after publication. The follow-up projection
        // is disposable and must be reconstructed from the signed link.
        a.stop();
        let mut a = alice.start(scope);
        a.until(|s| document(s, "notes")["successor"].is_string());
        let old = document(&a.view, "notes");
        assert_eq!(old["editable"], false);
        let next = old["successor"].as_str().unwrap().to_owned();
        let second = document(&a.view, &named)["successor"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(document(&a.view, &second)["text"], "# Schedule\n\n");
        assert_eq!(document(&a.view, &next)["text"], text);
        assert_eq!(a.view["note_budget"]["operations"], 524_288);
        assert_eq!(a.view["note_budget"]["documents"], 30);
        assert_eq!(a.view["note_budget"]["account_documents"], 15);
        refuse(&mut a, roll);
        assert_eq!(
            a.view["error"],
            "Notes changed. Check the current notes before continuing."
        );
        reject(
            &mut a,
            edit(GENERAL, 31, "stale", "stale"),
            "unknown_document",
        );
        let mut change = edit(GENERAL, 1, "updated", "fresh");
        change["id"] = json!(second);
        a.send(change);
        let mut b = bob.start(scope);
        b.until(|s| document(s, &second)["text"] == "updated");
        let original = document(&b.view, "notes");
        assert_eq!(original["text"], text);
        assert_eq!(original["recovery_text"], "offline work");
        assert_eq!(original["successor"], next);
        assert!(original["last_edit"].is_null());
        assert_eq!(document(&b.view, &next)["text"], text);
        assert!(document(&b.view, &next)["recovery_text"].is_null());
        b.stop();
        a.stop();
    });
}

#[test]
fn same_title_notes_keep_separate_edits_and_local_tokens_through_restart() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(root.path(), &binary, ["alice", "bob"]);
    #[cfg(target_os = "linux")]
    alice.select_sqlite();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        assert_eq!(a.view["can_create_note"], true);
        a.send(edit(GENERAL, 0, "Original", "default"));
        let [first, second] = ["first", "second"].map(|token| {
            a.send(create("Rehearsal", token));
            let id = a.view["created_note"].as_str().unwrap().to_owned();
            let doc = document(&a.view, &id);
            assert_eq!(doc["last_edit"], token);
            assert_eq!(doc["text"], "# Rehearsal\n\n");
            assert_eq!(doc["pending"], true);
            id
        });
        assert_ne!(first, second);
        #[cfg(target_os = "linux")]
        assert!(!fs::read_dir(&alice.dir).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .as_encoded_bytes()
                .starts_with(b"network.note-copy")
        }));
        let budget = a.view["note_budget"].clone();
        a.send(create("Rehearsal", "first"));
        assert_eq!(a.view["created_note"], first);
        assert_eq!(a.view["note_budget"], budget);
        reject(&mut a, create("Other title", "first"), "edit_token");
        let mut rename = edit(GENERAL, 1, "# Stage\n\nLights", "renamed");
        rename["id"] = json!(first);
        a.send(rename.clone());
        assert!(a.view.get("created_note").is_none());
        reject(&mut a, create("Rehearsal", "first"), "edit_token");
        reject(&mut a, rename.clone(), "edit_token");
        rename["id"] = json!(format!("note-{}", "0".repeat(32)));
        reject(&mut a, rename, "unknown_document");
        a.stop();
        let mut a = alice.start(scope);
        a.send(create("Rehearsal", "second"));
        assert_eq!(a.view["created_note"], second);
        assert_eq!(a.view["docs"].as_array().unwrap().len(), 3);
        let mut b = bob.start(scope);
        b.until(|s| {
            document(s, &first)["revision"] == 2
                && document(s, &second)["revision"] == 1
                && document(s, "notes")["revision"] == 1
        });
        for (id, text, token) in [
            ("notes", "Original", "default"),
            (&first, "# Stage\n\nLights", "renamed"),
            (&second, "# Rehearsal\n\n", "second"),
        ] {
            assert_eq!(document(&a.view, id)["text"], text);
            assert_eq!(document(&a.view, id)["last_edit"], token);
            assert_eq!(document(&b.view, id)["text"], text);
            assert!(document(&b.view, id).get("last_edit").is_none());
        }
        let mut change = edit(GENERAL, 1, "# Rehearsal\n\nSound", "guest");
        change["id"] = json!(second);
        b.send(change);
        a.until(|s| document(s, &second)["revision"] == 2);
        assert_eq!(document(&a.view, &second)["text"], "# Rehearsal\n\nSound");
        assert_eq!(document(&a.view, &second)["last_edit"], "second");
        a.send(create("Rehearsal", "second"));
        assert_eq!(a.view["created_note"], second);
        assert_eq!(document(&a.view, &second)["text"], "# Rehearsal\n\nSound");
        assert_eq!(document(&a.view, &first)["title"], "Stage");
        assert_eq!(a.view["rows"], json!([]));
        b.stop();
        a.until(|s| s["online"] == false);
        // Even an exact heading match cannot turn an edit or a no-op
        // into a receipt for creating a document.
        for token in ["ordinary", "no-op"] {
            let base = document(&a.view, &first)["revision"].as_u64().unwrap();
            let mut action = edit(GENERAL, base, "# Stage\n\n", token);
            action["id"] = json!(first);
            a.send(action);
            reject(&mut a, create("Stage", token), "edit_token");
        }
        a.stop();
    });
}

#[test]
#[ignore = "requires LALIA_PRE_IMPORT_PEER from b724e3c4"]
fn single_note_reader_never_merges_another_document_into_notes() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice] = chain(root.path(), &binary, ["alice"]);
    let old = std::path::PathBuf::from(std::env::var_os("LALIA_PRE_IMPORT_PEER").unwrap());
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        a.send(edit(GENERAL, 0, "Original", "first"));
        a.send(create("Separate", "second"));
        let id = a.view["created_note"].as_str().unwrap().to_owned();
        a.stop();
        let earlier = super::Profile {
            dir: alice.dir.clone(),
            binary: &old,
        };
        let mut command = earlier.command();
        command.env("LALIA_RELAY", "direct");
        let mut reader = earlier.start_with(scope, command);
        let [gap] = reader.view["rows"].as_array().unwrap().as_slice() else {
            panic!("expected a single unsupported event");
        };
        assert_eq!(gap["gap"], "unsupported");
        assert_eq!(gap["text"], "");
        assert_eq!(reader.view["docs"].as_array().unwrap().len(), 1);
        let original = document(&reader.view, "notes");
        assert_eq!(original["text"], "Original");
        assert_eq!(original["revision"], 1);
        assert_eq!(original["last_edit"], "first");
        reader.send(edit(GENERAL, 1, "Original updated", "third"));
        reader.stop();
        let a = alice.start(scope);
        assert_eq!(document(&a.view, "notes")["text"], "Original updated");
        assert_eq!(document(&a.view, &id)["text"], "# Separate\n\n");
        assert_eq!(document(&a.view, &id)["last_edit"], "second");
        a.stop();
    });
}

#[test]
fn the_last_slot_stops_creation_without_freezing_the_existing_notes() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(root.path(), &binary, ["alice", "bob"]);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut wrong_chat = create("Not in Safe", "wrong");
        wrong_chat["chat"] = SAFE.into();
        reject(&mut a, wrong_chat, "permission");
        reject(&mut a, create("New", ""), "edit_token");
        let mut previous = a.view["note_budget"].clone();
        // Put Alice's last creation strictly after Bob's last position.
        a.send(edit(GENERAL, 0, "First", "default"));
        for n in 1..=16 {
            a.send(create("Page", &format!("new-{n}")));
            let budget = &a.view["note_budget"];
            assert_eq!(budget["documents"], 31 - n);
            assert_eq!(budget["account_documents"], 16 - n);
            assert_eq!(budget["events"], 16383 - n);
            for key in ["operations", "bytes"] {
                assert!(budget[key].as_u64().unwrap() < previous[key].as_u64().unwrap());
            }
            previous = budget.clone();
        }
        assert_eq!(a.view["can_create_note"], false);
        let last = a.view["created_note"].clone();
        a.send(create("Page", "new-16"));
        assert_eq!(a.view["created_note"], last);
        reject(&mut a, create("One more", "excess"), "permission");
        a.send(edit(GENERAL, 1, "Still editable", "first"));
        let mut change = edit(GENERAL, 1, "# Last page", "last");
        change["id"] = last.clone();
        a.send(change);
        a.stop();
        let a = alice.start(scope);
        assert_eq!(a.view["can_create_note"], false);
        assert_eq!(a.view["note_budget"]["full"], false);
        assert_eq!(document(&a.view, "notes")["text"], "Still editable");
        assert_eq!(
            document(&a.view, last.as_str().unwrap())["title"],
            "Last page"
        );
        a.stop();

        // Both accounts used their own allowance offline. Their 32
        // creations compete for 31 slots when the histories meet.
        let mut b = bob.start(scope);
        for n in 1..=16 {
            b.send(create("Earlier", &format!("offline-{n}")));
        }
        let mut a = alice.start(scope);
        let last = last.as_str().unwrap();
        a.until(|s| s["note_budget"]["omitted"] == true);
        b.until(|s| s["note_budget"]["omitted"] == true);
        assert!(document(&b.view, last).is_null());
        b.stop();
        let check_copy = |peer: &Peer| {
            let copy = document(&peer.view, last);
            assert_eq!(copy["editable"], false);
            assert_eq!(copy["recovery_only"], true);
            assert_eq!(copy["text"], "");
            assert_eq!(copy["recovery_text"], "# Last page");
            assert!(copy["last_edit"].is_null());
            assert_eq!(peer.view["note_budget"]["documents"], 0);
        };
        check_copy(&a);
        a.stop();
        let mut a = alice.start(scope);
        check_copy(&a);
        reject(&mut a, create("Page", "new-16"), "edit_token");
        let mut stale = edit(GENERAL, 2, "No longer listed", "late");
        stale["id"] = last.into();
        reject(&mut a, stale, "unknown_document");
        a.stop();
    });
}

#[track_caller]
fn check(peer: &Peer, text: &str, revision: u64, pending: bool, shared: u64, token: Option<&str>) {
    let view = &peer.view;
    assert_eq!(view["rows"], json!([]));
    let [doc] = view["docs"].as_array().unwrap().as_slice() else {
        panic!("expected only General notes: {view}");
    };
    assert_eq!(doc["chat"], GENERAL);
    assert_eq!(doc["id"], "notes");
    assert_eq!(doc["text"], text);
    assert_eq!(doc["revision"], revision);
    assert_eq!(doc["editable"], true);
    assert_eq!(doc["saved"], true);
    assert_eq!(doc["pending"], pending);
    assert_eq!(doc["shared"], shared);
    assert_eq!(doc["retained"], 0);
    assert!(doc["editors"].is_array());
    assert_eq!(doc["selections"], json!([]));
    assert_eq!(doc["edit_tokens"], true);
    assert_eq!(doc.get("last_edit"), token.map(Value::from).as_ref());
}

#[track_caller]
fn settled(peer: &mut Peer, text: &str, revision: u64, shared: u64, token: Option<&str>) {
    peer.until(|s| {
        let doc = &s["docs"][0];
        doc["revision"].as_u64().unwrap() >= revision && doc["pending"] == false
    });
    check(peer, text, revision, false, shared, token);
}

#[track_caller]
fn reject(peer: &mut Peer, command: Value, kind: &str) {
    refuse(peer, command);
    assert_eq!(peer.view["error_kind"], kind);
}

#[track_caller]
fn refuse(peer: &mut Peer, mut command: Value) {
    peer.send(json!({"op":"snapshot"}));
    let before = peer.view["docs"].clone();
    peer.seq += 1;
    command["seq"] = peer.seq.into();
    writeln!(peer.child.stdin.as_mut().unwrap(), "{command}").unwrap();
    // Peer::until accepts only file and network-wide errors.
    loop {
        peer.view = serde_json::from_str(&peer.updates.recv().unwrap()).unwrap();
        if !peer.view["seq"].is_null() {
            break;
        }
        assert!(peer.view["error"].is_null(), "{}", peer.view);
    }
    assert_eq!(peer.view["seq"], peer.seq);
    assert!(peer.view["error"].is_string(), "{}", peer.view);
    assert_eq!(peer.view["docs"], before);
    assert_eq!(peer.view["rows"], json!([]));
}

#[test]
fn concurrent_offline_edits_merge_through_a_restarted_relay() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["alice", "bob", "carol"]);
    let seed = "# Walk\n🧭\nWater";
    let left = "# Hike\n🧭\nWater";
    let right = "# Walk\n🧭\nWater and tea";
    let merged = "# Hike\n🧭\nWater and tea";
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        check(&a, "", 0, false, 0, None);
        a.send(edit(GENERAL, 0, seed, "seed"));
        check(&a, seed, 1, true, 0, Some("seed"));
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let [aid, bid, cid] =
            [&a, &b, &c].map(|p| p.view["local_endpoint"].as_str().unwrap().to_owned());
        a.connected(&[(&bid, None)]);
        b.connected(&[(&aid, None), (&cid, None)]);
        c.connected(&[(&bid, None)]);
        settled(&mut a, seed, 1, 1, Some("seed"));
        settled(&mut b, seed, 1, 0, None);
        settled(&mut c, seed, 1, 0, None);

        // With Bob stopped neither author can observe the other's draft.
        b.stop();
        a.until(|s| s["online"] == false);
        c.until(|s| s["online"] == false);
        a.send(edit(GENERAL, 1, left, "alice"));
        c.send(edit(GENERAL, 1, right, "carol"));
        check(&a, left, 2, true, 1, Some("alice"));
        check(&c, right, 2, true, 0, Some("carol"));
        c.stop();
        let mut b = bob.start(scope);
        settled(&mut b, left, 2, 0, None);
        settled(&mut a, left, 2, 2, Some("alice"));
        a.stop();
        b.stop();

        // Only Bob's durable copy can supply Alice's change to Carol.
        let mut c = carol.start(scope);
        check(&c, right, 2, true, 0, Some("carol"));
        let mut b = bob.start(scope);
        settled(&mut b, merged, 3, 0, None);
        settled(&mut c, merged, 3, 2, Some("carol"));
        let mut a = alice.start(scope);
        settled(&mut a, merged, 3, 2, Some("alice"));

        // Bob typed against the seed. Apply the reply to his latest view,
        // not the stale draft base, including the compass's two UTF-16 units.
        b.send(edit(GENERAL, 1, "# Walk\n🧭 north\nWater", "bob"));
        let doc = &b.view["docs"][0];
        assert_eq!(doc["from"], 3);
        assert_eq!(doc["title"], "Hike");
        let mut units: Vec<_> = merged.encode_utf16().collect();
        let splices: Vec<Splice> = serde_json::from_value(doc["splices"].clone()).unwrap();
        for splice in splices {
            units.splice(
                splice.at..splice.at + splice.delete,
                splice.insert.encode_utf16(),
            );
        }
        let final_text = "# Hike\n🧭 north\nWater and tea";
        assert_eq!(String::from_utf16(&units).unwrap(), final_text);
        check(&b, final_text, 4, true, 0, Some("bob"));
        settled(&mut b, final_text, 4, 4, Some("bob"));
        settled(&mut a, final_text, 4, 2, Some("alice"));
        settled(&mut c, final_text, 4, 2, Some("carol"));
        a.connected(&[(&bid, None)]);
        c.connected(&[(&bid, None)]);
        a.stop();
        b.stop();
        c.stop();
    });
}

#[test]
fn diverging_restores_withdraw_both_edits_and_retain_private_work() {
    use std::path::Path;

    fn copy(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dest = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &dest);
            } else {
                fs::copy(entry.path(), dest).unwrap();
            }
        }
    }

    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["alice", "bob", "carol"]);
    let restored = super::Profile {
        binary: &binary,
        dir: root.path().join("backup"),
    };
    #[cfg(target_os = "linux")]
    bob.select_sqlite();
    copy(&alice.dir, &restored.dir);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        a.send(edit(GENERAL, 0, "Left", "left"));
        let mut b = bob.start(scope);
        settled(&mut b, "Left", 1, 0, None);
        a.stop();
        b.until(|s| s["online"] == false);
        b.send(edit(GENERAL, 1, "Left with my own work", "dependent"));
        b.stop();

        // The restored writer signs the same channel and Automerge positions.
        // Each peer sees its own branch first. Neither may pick that branch.
        let mut a = restored.start(scope);
        a.send(edit(GENERAL, 0, "Right", "right"));
        let mut b = bob.start(scope);
        let disputed = |peer: &mut Peer, local: &str| {
            peer.until(|s| s["docs"][0]["disputed"] == true);
            let doc = &peer.view["docs"][0];
            assert_eq!(doc["text"], "");
            assert_eq!(doc["recovery_text"], local);
            let mut alternatives: Vec<_> = doc["alternatives"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["text"].as_str().unwrap())
                .collect();
            alternatives.sort();
            assert_eq!(alternatives, ["Left", "Right"]);
            assert_eq!(doc["editable"], true);
            assert!(doc["last_edit"].is_null());
            assert_eq!(peer.view["rows"], json!([]));
        };
        disputed(&mut a, "Right");
        disputed(&mut b, "Left with my own work");
        a.stop();
        b.stop();
        let mut b = bob.start(scope);
        disputed(&mut b, "Left with my own work");
        // An unrelated device can keep working from the common base.
        let mut c = carol.start(scope);
        c.until(|s| s["docs"][0]["disputed"] == true);
        assert_eq!(c.view["docs"][0]["editable"], true);
        let base = c.view["docs"][0]["revision"].as_u64().unwrap();
        c.send(edit(GENERAL, base, "New shared text", "continue"));
        b.until(|s| s["docs"][0]["text"] == "New shared text");
        assert_eq!(b.view["docs"][0]["recovery_text"], "Left with my own work");
        assert_eq!(
            b.view["docs"][0]["alternatives"],
            c.view["docs"][0]["alternatives"]
        );
        // Neither a restored signer nor an innocent dependent has to
        // discard their private text or resume the excluded actor.
        let mut a = restored.start(scope);
        a.until(|s| s["docs"][0]["text"] == "New shared text");
        let append = |peer: &mut Peer, text: &str, token: &str, private: &str| {
            let base = peer.view["docs"][0]["revision"].as_u64().unwrap();
            peer.send(edit(GENERAL, base, text, token));
            let doc = &peer.view["docs"][0];
            assert_eq!(doc["last_edit"], token);
            assert_eq!(doc["text"], text);
            assert_eq!(doc["recovery_text"], private);
            assert_eq!(doc["disputed"], true);
        };
        append(&mut a, "New shared text A", "fresh-a", "Right");
        b.until(|s| s["docs"][0]["text"] == "New shared text A");
        let private = "Left with my own work";
        append(&mut b, "New shared text AB", "fresh-b", private);
        let text = "New shared text AB!";
        append(&mut b, text, "more-b", private);
        for peer in [&mut a, &mut c] {
            peer.until(|s| s["docs"][0]["text"] == text);
            assert_eq!(
                peer.view["docs"][0]["alternatives"],
                b.view["docs"][0]["alternatives"]
            );
        }
        assert!(c.view["docs"][0]["recovery_text"].is_null());
        a.stop();
        c.stop();
        b.stop();
        let b = bob.start(scope);
        assert_eq!(b.view["docs"][0]["text"], text);
        assert_eq!(b.view["docs"][0]["last_edit"], "more-b");
        assert_eq!(b.view["docs"][0]["recovery_text"], private);
        b.stop();
    });
}

#[test]
fn only_authorized_general_edits_commit_a_recoverable_local_token() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(root.path(), &binary, ["alice", "bob"]);
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        reject(
            &mut b,
            edit(SAFE, 0, "Unsupported", "safe"),
            "unknown_document",
        );
        check(&b, "", 0, false, 0, None);

        // Close the client without consuming the edit reply.
        let mut draft = edit(GENERAL, 0, "Bring a map", "private-1");
        draft["seq"] = (b.seq + 1).into();
        writeln!(b.child.stdin.as_mut().unwrap(), "{draft}").unwrap();
        b.stop();
        let mut b = bob.start(scope);
        check(&b, "Bring a map", 1, true, 0, Some("private-1"));
        reject(&mut b, draft, "edit_token");
        let mut a = alice.start(scope);
        settled(&mut a, "Bring a map", 1, 0, None);
        settled(&mut b, "Bring a map", 1, 1, Some("private-1"));
        a.send(edit(GENERAL, 1, "", "delete"));
        settled(&mut b, "", 2, 1, Some("private-1"));
        settled(&mut a, "", 2, 2, Some("delete"));
        b.stop();
        a.stop();

        alice.network(&["remove", &bid]);
        let mut b = bob.start(scope);
        check(&b, "", 2, false, 1, Some("private-1"));
        let a = alice.start(scope);
        b.until(|s| s["network_read_only"].is_string());
        assert!(
            b.view["network_read_only"]
                .as_str()
                .unwrap()
                .contains("membership")
        );
        let doc = &b.view["docs"][0];
        assert_eq!(doc["editable"], false);
        let base = doc["revision"].as_u64().unwrap();
        reject(
            &mut b,
            edit(GENERAL, base, "After removal", "private-2"),
            "permission",
        );
        b.stop();
        a.stop();
    });
}

#[test]
fn a_running_writer_rotates_the_note_epoch_when_a_member_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [owner, writer, guest] = pairing::paired(root.path(), &binary);
    let shares = ["before", "after"].map(|name| root.path().join(name));
    let [before, after] = shares.each_ref().map(|p| p.to_str().unwrap());
    let station = "Meet at the station";
    let platform = "Meet at the station, platform 4";
    thread::scope(|scope| {
        let mut a = owner.start(scope);
        let mut b = writer.start(scope);
        let mut c = guest.start(scope);
        let removed = c.view["local_endpoint"].as_str().unwrap().to_owned();
        b.send(edit(GENERAL, 0, "Meet", "plan"));
        settled(&mut c, "Meet", 1, 0, None);
        c.stop();
        b.send(edit(GENERAL, 1, station, "station"));
        settled(&mut a, station, 2, 0, None);
        settled(&mut b, station, 2, 2, Some("station"));
        a.stop();
        owner.network(&["share-archive", before]);
        assert_eq!(fs::read_dir(shares[0].join("epochs")).unwrap().count(), 1);
        owner.network(&["remove", &removed]);

        // A restart alone changes the sender key. Keep the same writer alive
        // and wait until it has applied the owner's membership decision.
        let mut a = owner.start(scope);
        b.until(|s| s["network_member_count"] == 1);
        assert_eq!(b.view["docs"][0]["editors"], json!(["You"]));
        b.send(edit(GENERAL, 2, platform, "platform"));
        settled(&mut a, platform, 3, 0, None);
        settled(&mut b, platform, 3, 3, Some("platform"));
        a.stop();
        b.stop();
        assert_eq!(
            writer.network(&["share-archive", after]),
            b"Archived 3 General messages. Skipped 0.\n"
        );
        assert_eq!(fs::read_dir(shares[1].join("epochs")).unwrap().count(), 2);
        // Consecutive edits from one writer pack together under one key.
        // The old segment must end at the cut, even in the new share.
        let mut sizes = Vec::new();
        for file in fs::read_dir(&shares[1]).unwrap() {
            let file = file.unwrap();
            if file.file_name() == "epochs" || file.file_name() == "general.share" {
                continue;
            }
            let bytes = fs::read(file.path()).unwrap();
            assert_eq!(file.file_name(), blake3::hash(&bytes).to_string().as_str());
            let original = shares[0].join(file.file_name()).try_exists().unwrap();
            sizes.push((original, bytes[0]));
        }
        sizes.sort_unstable();
        assert_eq!(sizes, [(false, 1), (true, 2)]);

        // The guest has not received the removal notice. Its local grant
        // still works for the old share, but not for the very next edit.
        assert_eq!(
            guest.network(&["read-archive", before]),
            b"Recovered 1 missing General messages.\n"
        );
        pairing::reject(&guest, &["read-archive", after]);
        owner.network(&["read-archive", after]);
        let mut c = guest.start(scope);
        check(&c, station, 2, false, 0, None);
        let a = owner.start(scope);
        check(&a, platform, 3, false, 0, None);
        c.check_removed();
        assert_eq!(c.view["docs"][0]["text"], station);
        assert_eq!(c.view["docs"][0]["editable"], false);
        c.stop();
        a.stop();
        pairing::reject(&guest, &["read-archive", after]);
    });
}

#[test]
fn shared_archive_recovers_note_changes_without_the_writers_edit_token() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(root.path(), &binary, ["alice", "bob"]);
    let share = root.path().join("share");
    let path = share.to_str().unwrap();
    let text = "Shopping\nBread\nApples";
    let token = "private-grocery-edit";
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        a.send(edit(GENERAL, 0, "Shopping\nBread", "bread"));
        a.send(edit(GENERAL, 1, text, token));
        check(&a, text, 2, true, 0, Some(token));
        a.stop();
        alice.network(&["share-archive", path]);

        let read = ["read-archive", path];
        assert_eq!(
            bob.network(&read),
            b"Recovered 2 missing General messages.\n"
        );
        let mut b = bob.start(scope);
        assert_eq!(b.view["online"], false);
        check(&b, text, 2, false, 0, None);
        // The writer's token is available for a new local edit on Bob.
        let reply = "Shopping\nBread\nApples\nTea";
        b.send(edit(GENERAL, 2, reply, token));
        check(&b, reply, 3, true, 0, Some(token));
        b.stop();
        assert_eq!(
            bob.network(&read),
            b"Recovered 0 missing General messages.\n"
        );
        let b = bob.start(scope);
        check(&b, reply, 3, true, 0, Some(token));
        b.stop();
    });
}

#[test]
fn paired_note_writers_merge_offline_edits_and_keep_device_local_receipts() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [old, new, guest] = pairing::paired(root.path(), &binary);
    let seed = "Trip\nMonday\nTrain";
    let left = "Trip\nTuesday\nTrain";
    let right = "Trip\nMonday\nBus";
    let merged = "Trip\nTuesday\nBus";
    thread::scope(|scope| {
        let mut c = guest.start(scope);
        c.send(edit(GENERAL, 0, seed, "guest"));
        let mut a = old.start(scope);
        let mut b = new.start(scope);
        settled(&mut c, seed, 1, 1, Some("guest"));
        settled(&mut a, seed, 1, 0, None);
        settled(&mut b, seed, 1, 0, None);
        c.stop();
        b.stop();
        a.until(|s| s["online"] == false);
        a.send(edit(GENERAL, 1, left, "day"));
        check(&a, left, 2, true, 0, Some("day"));
        a.stop();

        let mut b = new.start(scope);
        check(&b, seed, 1, false, 0, None);
        b.send(edit(GENERAL, 1, right, "transport"));
        check(&b, right, 2, true, 0, Some("transport"));
        let mut a = old.start(scope);
        settled(&mut a, merged, 3, 2, Some("day"));
        settled(&mut b, merged, 3, 2, Some("transport"));
        let mut c = guest.start(scope);
        settled(&mut c, merged, 3, 1, Some("guest"));
        let editors = c.view["docs"][0]["editors"].as_array().unwrap();
        assert_eq!(editors.len(), 2);
        assert!(editors.contains(&json!("You")));
        assert!(editors.contains(&json!("Avery")));

        // Only the added device's handoff and token should advance.
        let confirmed = "Trip\nTuesday\nBus at noon";
        b.send(edit(GENERAL, 3, confirmed, "time"));
        settled(&mut b, confirmed, 4, 4, Some("time"));
        settled(&mut a, confirmed, 4, 2, Some("day"));
        settled(&mut c, confirmed, 4, 1, Some("guest"));
        a.stop();
        b.stop();
        c.stop();

        // Restart one at a time so no other device can repair the journal.
        let devices = [(&old, 2, "day"), (&new, 4, "time"), (&guest, 1, "guest")];
        for (profile, shared, token) in devices {
            let peer = profile.start(scope);
            assert_eq!(peer.view["online"], false);
            check(&peer, confirmed, 4, false, shared, Some(token));
            peer.stop();
        }
    });
}
