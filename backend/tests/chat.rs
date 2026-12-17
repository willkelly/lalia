use std::collections::BTreeSet;

use hegel::{TestCase, generators as gs};
use lalia::{Input, State, driver::Driver};
use serde_json::{Value, json};

fn command(value: Value) -> Input {
    serde_json::from_value(value).unwrap()
}

fn post(chat: &str) -> Value {
    json!({"op":"submit","id":"m42","chat":chat,"text":format!("hello {chat}"),"ts":17})
}

#[hegel::test]
fn delivery_survives_reordering_replay_and_interleaved_chats(tc: TestCase) {
    // Deliberately reuse the client ID across audiences. Model evidence as
    // the union of observations, independently of the machine's phases.
    let chats = ["#dev", "@mira"];
    let mut state = State::default();
    let mut facts = [BTreeSet::new(), BTreeSet::new()];
    let mut attempts = [0_u64; 2];
    for chat in chats {
        let (next, sends) = state.step(command(post(chat))).unwrap();
        assert!(sends.is_empty());
        state = next;
    }
    let trace = tc.draw(
        gs::vecs(gs::tuples!(
            gs::booleans(),
            gs::integers::<u8>().max_value(10)
        ))
        .min_size(6)
        .max_size(64),
    );
    for (dm, action) in trace {
        let index = usize::from(dm);
        let chat = chats[index];
        let attempt = attempts[index];
        let event = match action {
            0 => json!({"op":"online","value":true}),
            1 => json!({"op":"online","value":false}),
            2 => post(chat),
            3 => json!({"op":"retry","chat":chat,"id":"m42"}),
            4 | 5 => json!({"op":"timeout","chat":chat,"id":"m42",
                            "attempt":if action == 4 { attempt } else { attempt.saturating_sub(1) }}),
            6 => json!({"op":"reject","chat":chat,"id":"m42","attempt":attempt,"reason":"denied"}),
            _ => {
                let kind = match action {
                    7 => "history",
                    8 => "device",
                    _ => "peer",
                };
                if dm || kind != "device" {
                    facts[index].insert(kind);
                }
                json!({"op":"receipt","chat":chat,"id":"m42","kind":kind})
            }
        };
        let result = state.step(command(event.clone()));
        if action == 8 && !dm {
            assert!(result.is_err());
            continue;
        }
        let (next, sends) = result.unwrap();
        if action == 5 || action == 2 {
            assert_eq!(next, state);
        }
        if action >= 2 {
            assert_eq!(next.rows()[1 - index], state.rows()[1 - index]);
        }
        for send in sends {
            let message = send.post().unwrap();
            let i = chats.iter().position(|c| *c == message.chat).unwrap();
            assert!(next.online() && facts[i].is_empty());
            assert_eq!(message.id, "m42");
            assert_eq!(message.text, post(chats[i])["text"]);
            attempts[i] += 1;
            assert_eq!(send.attempt, attempts[i]);
        }
        assert_eq!(next.rows().len(), 2);
        for (i, row) in next.rows().iter().enumerate() {
            let view = row.view();
            assert_eq!(view["chat"], chats[i]);
            assert_eq!(view["attempt"], attempts[i]);
            assert_eq!(view["id"], "m42");
            for key in ["history", "peer", "device"] {
                assert_eq!(view[key], facts[i].contains(key));
            }
            if let Some((_, status)) = [
                ("device", "delivered"),
                ("history", "retained"),
                ("peer", "sent"),
            ]
            .into_iter()
            .find(|(key, _)| facts[i].contains(key))
            {
                assert_eq!(view["status"], status);
                assert!(view["reason"].is_null());
            }
        }
        // Immediately duplicating any of these events cannot issue work twice.
        let (again, sends) = next.step(command(event)).unwrap();
        assert_eq!(again, next);
        assert!(sends.is_empty());
        state = next;
    }
}

#[hegel::test]
fn reaction_replays_never_toggle_or_erase_other_members(tc: TestCase) {
    let (mut state, _) = State::default().step(command(post("#dev"))).unwrap();
    let mut applied = BTreeSet::new();
    let mut active = [false; 2];
    let mut settled = false;
    let trace = tc.draw(
        gs::vecs(gs::tuples!(
            gs::integers::<u8>().max_value(2),
            gs::booleans(),
            gs::integers::<u8>().max_value(4)
        ))
        .min_size(5)
        .max_size(40),
    );
    for (who, want, id) in trace {
        let event = if who == 2 {
            if want {
                settled = active[0];
            }
            json!({"op":"online","value":want})
        } else {
            if applied.insert((who, id)) {
                active[usize::from(who)] = want;
                if state.online() {
                    settled = active[0];
                }
            }
            json!({"op": if who == 0 { "react" } else { "reacted" }, "member":"mira",
                   "chat":"#dev","msg":"m42","emoji":"❤️","want":want,"opid":id.to_string()})
        };
        (state, _) = state.step(command(event)).unwrap();
        let row = state.rows()[0].view();
        let heart = &row["reactions"]["❤️"];
        let members = heart["members"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        assert_eq!(members.len(), active.iter().filter(|&&a| a).count());
        assert_eq!(members.contains(&json!("will")), active[0]);
        assert_eq!(members.contains(&json!("mira")), active[1]);
        assert_eq!(heart["pending"] == true, settled != active[0]);
    }
}

#[test]
fn restart_requeues_interrupted_sends_without_reusing_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut driver = Driver::open(&path).unwrap();
    assert!(Driver::open(&path).is_err());
    driver.apply(command(post("#dev"))).unwrap();
    drop(driver);
    let mut driver = Driver::open(&path).unwrap();
    assert_eq!(
        driver.apply(Input::Online { value: true }).unwrap()[0].attempt,
        1
    );
    drop(driver);
    let mut driver = Driver::open(&path).unwrap();
    let sends = driver.apply(Input::Online { value: true }).unwrap();
    assert_eq!(sends[0].attempt, 2);
    let (snapshot, _) = driver.line(br##"{"op":"timeout","chat":"#dev","id":"m42","attempt":1}"##);
    assert_eq!(snapshot["rows"][0]["status"], "sending");
    driver
        .apply(command(
            json!({"op":"receipt","chat":"#dev","id":"m42","kind":"history"}),
        ))
        .unwrap();
    drop(driver);
    let mut driver = Driver::open(&path).unwrap();
    assert!(
        driver
            .apply(Input::Online { value: true })
            .unwrap()
            .is_empty()
    );
    assert_eq!(driver.snapshot(None, None)["rows"][0]["status"], "retained");
}

#[test]
fn failed_save_releases_neither_row_nor_send() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut driver = Driver::open(&path).unwrap();
    driver.apply(Input::Online { value: true }).unwrap();
    std::fs::create_dir(path).unwrap(); // cannot replace a directory with a file
    let (snapshot, effects) = driver.line(post("#dev").to_string().as_bytes());
    assert!(snapshot["error"].is_string());
    assert_eq!(snapshot["rows"], json!([]));
    assert!(effects.is_empty());
}

#[test]
fn malformed_commands_and_cross_chat_replies_leave_the_snapshot_intact() {
    let mut driver = Driver::default();
    let (snapshot, _) = driver
        .line(br##"{"op":"submit","chat":"#dev","id":"m","text":"hello","seq":9,"future":true}"##);
    assert_eq!(snapshot["seq"], 9);
    assert!(snapshot["error"].is_null());
    for line in [
        "{",
        r#"{"op":"online","value":true,"seq":-1}"#,
        r#"{"op":"submit","chat":"@mira","id":"reply","text":"dm","reply":"m"}"#,
        r##"{"op":"submit","chat":"#dev","id":"m","text":"overwrite"}"##,
        r##"{"op":"incoming","chat":"#dev","id":"m","author":"mira","text":"hello"}"##,
    ] {
        let (failed, sends) = driver.line(line.as_bytes());
        assert!(failed["error"].is_string(), "{line}");
        assert_eq!(failed["rows"], snapshot["rows"]);
        assert_eq!(failed["online"], false);
        assert!(sends.is_empty());
    }
}

#[test]
fn paired_driver_confines_the_outbox_and_excludes_simulated_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pair");
    let peer = lalia::Peer::new("a".into(), "b".into());
    let mut driver = Driver::paired(&path, peer.clone()).unwrap();
    let (snapshot, _) = driver.line(post("#dev").to_string().as_bytes());
    assert_eq!(snapshot["simulated"], false);
    assert_eq!(snapshot["reactions"], true);
    assert_eq!(
        snapshot["chats"],
        json!([{"id":"#dev","name":"#dev","kind":"channel"}])
    );
    for input in [
        post("@mira"),
        json!({"op":"online","value":true}),
        json!({"op":"connected"}),
        json!({"op":"submit","chat":"#dev","id":"b:m42","text":"hi"}),
        json!({"op":"submit","chat":"#dev","id":"large","text":"x".repeat(lalia::MAX_ENVELOPE)}),
        json!({"op":"receipt","chat":"#dev","id":"m42","kind":"peer"}),
        json!({"op":"incoming","chat":"#dev","id":"m43","author":"mira","text":"hi"}),
    ] {
        let (failed, sends) = driver.line(input.to_string().as_bytes());
        assert!(failed["error"].is_string());
        assert_eq!(failed["rows"], snapshot["rows"]);
        assert!(sends.is_empty());
    }
    drop(driver);
    let mut simulated = Driver::open(&path).unwrap();
    assert!(simulated.snapshot(None, None).get("reactions").is_none());
    simulated.apply(command(post("@mira"))).unwrap();
    drop(simulated);
    assert!(Driver::paired(&path, peer).is_err());
}

#[test]
fn invalid_stores_are_never_replayed_or_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut driver = Driver::open(&path).unwrap();
    driver.apply(Input::Online { value: true }).unwrap();
    driver.apply(command(post("#dev"))).unwrap();
    drop(driver);
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let row = &saved["rows"][0];
    let mut wrong_author = row.clone();
    wrong_author["author"] = json!("mira");
    let mut unknown = row.clone();
    unknown["message"]["chat"] = json!("#missing");
    let mut no_facts = row.clone();
    no_facts["phase"] = json!({"Confirmed":{"peer":false,"history":false,"device":false}});
    let mut future = row.clone();
    future["phase"] = json!("Unknown");
    for data in [
        String::new(),
        json!({"rows":[row,row]}).to_string(),
        json!({"rows":[wrong_author]}).to_string(),
        json!({"rows":[unknown]}).to_string(),
        json!({"rows":[no_facts]}).to_string(),
        json!({"rows":[future]}).to_string(),
    ] {
        std::fs::write(&path, &data).unwrap();
        assert!(Driver::open(&path).is_err(), "{data}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
    }
}

#[test]
fn editing_a_store_preserves_extensions_without_publishing_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let saved = json!({
        "private": [1,2],
        "rows": [{
            "message":{"chat":"#dev","id":"m","text":"hi"},
            "author":"will","attempt":1,"applied":[], "private":true,
            "phase":{"Confirmed":{"peer":true,"history":false,"device":false,"private":42}},
            "reactions":{"x":{"members":[],"settled":false,"private":"local"}}
        }]
    });
    std::fs::write(&path, saved.to_string()).unwrap();
    let mut driver = Driver::open(&path).unwrap();
    let (result, _) = driver.line(br##"{"op":"receipt","chat":"#dev","id":"m","kind":"history"}"##);
    assert_eq!(result["rows"][0]["history"], true);
    assert!(!result.to_string().contains("private"));
    drop(driver);
    let mut restored = Driver::open(&path).unwrap();
    assert_eq!(restored.snapshot(None, None)["rows"][0]["history"], true);
    let bytes = std::fs::read(dir.path().join("chat.journal")).unwrap();
    let mut updated: Value = serde_json::from_slice(&bytes[..saved.to_string().len()]).unwrap();
    let batch: Value = serde_json::from_slice(&bytes[saved.to_string().len()..]).unwrap();
    updated["rows"][0] = batch[0][1].clone();
    for key in [
        "/private",
        "/rows/0/private",
        "/rows/0/phase/Confirmed/private",
        "/rows/0/reactions/x/private",
    ] {
        assert_eq!(updated.pointer(key), saved.pointer(key));
    }
}

#[test]
fn local_metadata_never_reaches_the_peer_but_peer_extensions_survive_a_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut driver = Driver::open(&path).unwrap();
    driver.apply(Input::Online { value: true }).unwrap();
    let (_, sends) = driver
        .line(br##"{"op":"submit","chat":"#dev","id":"a","text":"hi","seq":1,"private":true}"##);
    assert!(sends[0].post().unwrap().extensions.is_empty());
    let message = serde_json::from_value(json!({
        "chat":"#dev","id":"b","text":"yes","reply":"a","future":{"optional":[1,2,3]}
    }))
    .unwrap();
    let incoming = Input::Incoming {
        author: "mira".into(),
        message,
    };
    driver.apply(incoming.clone()).unwrap();
    drop(driver);
    let mut driver = Driver::open(&path).unwrap();
    // Replay checks the full payload, including future fields.
    assert!(driver.apply(incoming).unwrap().is_empty());
    assert_eq!(
        driver.snapshot(None, None)["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn validation_correlates_errors_and_never_sends_incoming_rows() {
    let mut driver = Driver::default();
    let (blank, _) = driver.line(
        json!({"op":"submit","chat":"#dev","id":"a","text":" \u{feff}\t"})
            .to_string()
            .as_bytes(),
    );
    assert!(blank["error"].is_null());
    assert_eq!(blank["rows"], json!([]));
    let (before, _) =
        driver.line(br##"{"op":"incoming","chat":"#dev","author":"mira","id":"a","text":"hi"}"##);
    assert_eq!(before["rev"], 2);
    for (i, mut cmd) in [
        json!({"op":"submit","chat":"#dev","id":" ","text":""}),
        json!({"op":"incoming","chat":"#dev","author":"will","id":"b","text":"hi"}),
        json!({"op":"timeout","chat":"#dev","id":"a","attempt":0}),
        json!({"op":"receipt","chat":"#dev","id":"a","kind":"peer"}),
        json!({"op":"retry","chat":"#dev","id":"a"}),
        json!({"op":"reject","chat":"#dev","id":"a","attempt":0,"reason":"no"}),
        json!({"op":"timeout","chat":"#dev","id":"a","attempt":-1}),
        json!({"op":"restarted"}),
    ]
    .into_iter()
    .enumerate()
    {
        cmd["seq"] = json!(i);
        let (view, sends) = driver.line(cmd.to_string().as_bytes());
        assert_eq!(view["seq"], i);
        assert_eq!(view["rev"], i + 3);
        assert!(view["error"].is_string());
        assert_eq!(view["rows"], before["rows"]);
        assert!(sends.is_empty());
    }
    let (view, _) = driver.line(br#"{"op":"online","value":true,"seq":-1}"#);
    assert!(view["seq"].is_null());
    assert!(view["error"].is_string());
    assert!(!driver.online());
}
