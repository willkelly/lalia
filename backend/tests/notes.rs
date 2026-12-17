use hegel::{TestCase, generators as gs};
use lalia::{Ack, Input, Peer, Send, driver::Driver};
use serde_json::{Value, json};

fn edit(base: u64, text: &str) -> Value {
    json!({"op":"edit","chat":"#dev","id":"notes","base":base,"text":text,"seq":17})
}

fn edited(author: &str, at: usize, delete: usize, insert: &str) -> Value {
    json!({"op":"edited","chat":"#dev","id":"notes","author":author,
           "at":at,"delete":delete,"insert":insert})
}

fn receipt(revision: u64, kind: &str) -> Value {
    json!({"op":"doc_receipt","chat":"#dev","id":"notes","revision":revision,"kind":kind})
}

fn access(editable: bool) -> Value {
    json!({"op":"doc_access","chat":"#dev","id":"notes","editable":editable})
}

fn select(base: u64, anchor: usize, head: usize) -> Value {
    json!({"op":"doc_selection","chat":"#dev","id":"notes","base":base,
           "anchor":anchor,"head":head,"seq":41})
}

fn blur(base: u64) -> Value {
    json!({"op":"doc_selection","chat":"#dev","id":"notes","base":base,
           "anchor":null,"head":null})
}

#[track_caller]
fn line(driver: &mut Driver, input: Value) -> (Value, Vec<Send>) {
    let (view, sends) = driver.line(input.to_string().as_bytes());
    assert!(view["error"].is_null(), "{input}: {view}");
    assert_eq!(view["seq"], input["seq"]);
    (view, sends)
}

fn snapshot(driver: &mut Driver) -> Value {
    line(driver, json!({"op":"snapshot"})).0
}

fn note_in<'a>(view: &'a Value, chat: &str) -> &'a Value {
    view["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|doc| doc["chat"] == chat && doc["id"] == "notes")
        .unwrap()
}

fn note(view: &Value) -> &Value {
    note_in(view, "#dev")
}

#[track_caller]
fn check(view: &Value, text: &str, revision: u64, pending: bool, shared: u64, retained: u64) {
    let doc = note(view);
    assert_eq!(doc["text"], text);
    assert_eq!(doc["revision"], revision);
    assert_eq!(doc["saved"], true);
    assert_eq!(doc["pending"], pending);
    assert_eq!(doc["shared"], shared);
    assert_eq!(doc["retained"], retained);
}

// Apply what a client sees, checking both cuts even if a later splice could
// repair a split surrogate pair.
fn replay(previous: &str, view: &Value) {
    let mut units: Vec<_> = previous.encode_utf16().collect();
    for splice in note(view)["splices"].as_array().unwrap() {
        let at: usize = serde_json::from_value(splice["at"].clone()).unwrap();
        let delete: usize = serde_json::from_value(splice["delete"].clone()).unwrap();
        let end = at + delete;
        assert!(String::from_utf16(&units[..at]).is_ok(), "{splice}");
        assert!(String::from_utf16(&units[end..]).is_ok(), "{splice}");
        units.splice(at..end, splice["insert"].as_str().unwrap().encode_utf16());
    }
    assert_eq!(note(view)["text"], String::from_utf16(&units).unwrap());
}

#[test]
fn a_stale_draft_keeps_the_remote_insertion_and_splices_the_previous_snapshot() {
    let mut driver = Driver::default();
    let initial = snapshot(&mut driver);
    let chats = initial["chats"].as_array().unwrap();
    assert_eq!(initial["docs"].as_array().unwrap().len(), chats.len());
    for chat in chats {
        let doc = note_in(&initial, chat["id"].as_str().unwrap());
        assert_eq!(doc["text"], "");
        assert_eq!(doc["revision"], 0);
        assert_eq!(doc["editable"], true);
        assert_eq!(doc["editors"], json!(["will", "mira"]));
        assert_eq!(doc["splices"], json!([]));
    }
    assert_eq!(note(&initial)["title"], "Meetup notes");
    check(&initial, "", 0, false, 0, 0);

    let first = line(&mut driver, edit(0, "a😀bc")).0;
    replay("", &first);
    check(&first, "a😀bc", 1, true, 0, 0);
    let remote = line(&mut driver, edited("mira", 3, 0, "📌")).0;
    replay("a😀bc", &remote);
    check(&remote, "a😀📌bc", 2, true, 0, 0);

    let merged = line(&mut driver, edit(1, "a😁c")).0;
    assert_eq!(note(&merged)["from"], 2);
    replay("a😀📌bc", &merged);
    check(&merged, "a😁📌c", 3, true, 0, 0);
    assert_eq!(note_in(&merged, "@mira"), note_in(&initial, "@mira"));
    let unchanged = snapshot(&mut driver);
    assert_eq!(note(&unchanged)["from"], 3);
    assert_eq!(note(&unchanged)["splices"], json!([]));
    let replaced = line(&mut driver, edited("mira", 3, 2, "!")).0;
    replay("a😁📌c", &replaced);
    check(&replaced, "a😁!c", 4, true, 0, 0);
}

#[test]
fn markdown_source_and_identity_survive_a_concurrent_title_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut driver = Driver::open(&path).unwrap();
    let body = "\n\n- [ ] Tent  \n  - Poles\n\n| Day | Who |\n| --- | --- |\n| Sat | 🌱 |\n";
    let draft = format!("# Camping{body}");
    line(&mut driver, edit(0, &draft));
    line(&mut driver, edited("mira", 2, 7, "Cabin"));
    let done = draft.replace("[ ]", "[x]");
    let merged = line(&mut driver, edit(1, &done)).0;
    assert_eq!(note(&merged)["title"], "Cabin");
    drop(driver);
    let restored = snapshot(&mut Driver::open(&path).unwrap());
    check(&restored, &done.replace("Camping", "Cabin"), 3, true, 0, 0);
    assert_eq!(note(&restored)["title"], "Cabin");
}

#[test]
fn receipts_settle_individual_local_revisions_independently_of_chat_history() {
    let mut driver = Driver::default();
    line(
        &mut driver,
        json!({"op":"submit","chat":"#dev","id":"notes","text":"post"}),
    );
    line(&mut driver, edit(0, "A"));
    line(&mut driver, edited("mira", 1, 0, "B"));
    line(&mut driver, edit(2, "ABC"));
    let post = line(
        &mut driver,
        json!({"op":"receipt","chat":"#dev","id":"notes","kind":"peer"}),
    )
    .0;
    check(&post, "ABC", 3, true, 0, 0);
    for (kind, revision, pending, shared, retained) in [
        ("history", 3, true, 0, 3),
        ("history", 3, true, 0, 3),
        ("peer", 1, false, 1, 3),
        ("peer", 3, false, 3, 3),
        ("history", 1, false, 3, 3),
        ("peer", 1, false, 3, 3),
    ] {
        let view = line(&mut driver, receipt(revision, kind)).0;
        check(&view, "ABC", 3, pending, shared, retained);
        assert_eq!(view["rows"], post["rows"]);
        assert_eq!(note(&view)["splices"], json!([]));
    }
    let page = line(
        &mut driver,
        json!({"op":"snapshot","chat":"#dev","limit":1,"before":"notes"}),
    )
    .0;
    assert_eq!(page["rows"], json!([]));
    check(&page, "ABC", 3, false, 3, 3);
}

#[track_caller]
fn refused(driver: &mut Driver, mut input: Value, before: &Value) {
    input["seq"] = json!(23);
    let (view, sends) = driver.line(input.to_string().as_bytes());
    assert!(view["error"].is_string(), "{input}: {view}");
    assert_eq!(view["seq"], 23);
    assert!(sends.is_empty());
    assert_eq!(view["docs"], before["docs"], "{input}");
}

#[test]
fn invalid_edits_and_revoked_access_leave_the_committed_copy_intact() {
    let mut driver = Driver::default();
    line(&mut driver, edit(0, "😀"));
    let before = snapshot(&mut driver);
    for input in [
        edit(2, "future"),
        json!({"op":"edit","chat":"#dev","id":"other","base":0,"text":"unknown"}),
        json!({"op":"edit","chat":"#missing","id":"notes","base":0,"text":"unknown"}),
        edited("stranger", 0, 0, "x"),
        edited("mira", 1, 0, "x"),
        edited("mira", 0, 1, "x"),
        edited("mira", 2, 1, "x"),
        receipt(1, "device"),
    ] {
        refused(&mut driver, input, &before);
    }
    let locked = line(&mut driver, access(false)).0;
    assert_eq!(note(&locked)["editable"], false);
    assert_eq!(note_in(&locked, "@mira")["editable"], true);
    refused(&mut driver, edit(1, "draft"), &locked);
    check(&snapshot(&mut driver), "😀", 1, true, 0, 0);
    assert_eq!(note(&line(&mut driver, access(true)).0)["editable"], true);
    let accepted = line(&mut driver, edit(1, "draft")).0;
    check(&accepted, "draft", 2, true, 0, 0);
}

fn one(sends: Vec<Send>) -> Send {
    let [send]: [Send; 1] = sends.try_into().expect("expected exactly one send");
    send
}

fn deliver(sender: &mut Driver, receiver: &mut Driver, send: Send) -> Vec<Send> {
    let ack = receiver.receive_frame(send.frame.clone()).unwrap();
    assert!(matches!(ack, Ack::Accepted { .. }), "{ack:?}");
    sender
        .apply(Input::Handoff {
            send,
            response: Some(ack),
        })
        .unwrap()
}

fn pair(dir: &std::path::Path) -> (Driver, Driver) {
    let open = |local: &str, remote: &str| {
        Driver::paired(&dir.join(local), Peer::new(local.into(), remote.into())).unwrap()
    };
    (open("a", "b"), open("b", "a"))
}

#[test]
fn invalid_unicode_retains_only_a_valid_top_level_correlation() {
    let mut d = Driver::default();
    for (input, seq) in [
        (
            r##"{"op":"edit","chat":"#dev","id":"notes","base":0,"text":"\ud800","seq":41}"##,
            json!(41),
        ),
        (r#"{"seq":42,"op":"submit","text":"\udfff"}"#, json!(42)),
        (
            r#"{"op":"edit","text":"\ud800","draft":{"seq":44}}"#,
            Value::Null,
        ),
        (r#"{"seq":45,"text":"\ud800","seq":46}"#, Value::Null),
        (r#"{"seq":47,"text":"\ud800""#, Value::Null),
    ] {
        let (view, sends) = d.line(input.as_bytes());
        assert!(view["error"].is_string());
        assert_eq!(view["seq"], seq);
        assert!(sends.is_empty());
        assert_eq!(d.writes(), 0);
    }
}

#[test]
fn retrying_a_stale_draft_cannot_duplicate_an_insertion_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut d = Driver::open(&path).unwrap();
    let initial = snapshot(&mut d);
    assert_eq!(note(&initial)["edit_tokens"], true);
    assert!(note(&initial).get("last_edit").is_none());
    line(&mut d, edited("mira", 0, 0, "R"));
    let mut request = edit(0, "L");
    request["edit_token"] = json!("retry");
    let first = line(&mut d, request.clone()).0;
    let merged = &note(&first)["text"];
    assert!(merged == "LR" || merged == "RL");
    drop(d);
    let mut d = Driver::open(&path).unwrap();
    for text in ["L", "changed"] {
        request["text"] = json!(text);
        let (response, sends) = d.line(request.to_string().as_bytes());
        assert_eq!(response["error_kind"], "edit_token");
        assert_eq!(note(&response)["last_edit"], "retry");
        assert_eq!(&note(&response)["text"], merged);
        assert_eq!(note(&response)["revision"], 2);
        assert!(sends.is_empty());
    }
}

#[test]
fn a_lost_edit_answer_can_be_recognized_after_a_remote_deletion_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let mut request = edit(0, "words");
    request["edit_token"] = json!("private_1");
    let send = one(line(&mut a, request).1);
    assert!(
        !serde_json::to_string(&send.frame)
            .unwrap()
            .contains("private_1")
    );
    deliver(&mut a, &mut b, send);
    let received = snapshot(&mut b);
    assert_eq!(note(&received)["edit_tokens"], true);
    assert!(note(&received).get("last_edit").is_none());
    let deleted = one(line(&mut b, edit(1, "")).1);
    deliver(&mut b, &mut a, deleted);
    drop((a, b));
    let (mut a, b) = pair(dir.path());
    let before = snapshot(&mut a);
    assert_eq!(note(&before)["text"], "");
    assert_eq!(note(&before)["edit_tokens"], true);
    assert_eq!(note(&before)["last_edit"], "private_1");
    let mut unchanged = edit(2, "");
    for token in ["", "not valid", &"a".repeat(129)] {
        unchanged["edit_token"] = json!(token);
        refused(&mut a, unchanged.clone(), &before);
    }
    unchanged["edit_token"] = json!("private-2");
    assert!(line(&mut a, unchanged).1.is_empty());
    drop((a, b));
    let (mut a, _) = pair(dir.path());
    let after = snapshot(&mut a);
    assert_eq!(note(&after)["last_edit"], "private-2");
    assert_eq!(note(&after)["revision"], 2);
    assert!(
        note(&line(&mut a, edit(2, "")).0)
            .get("last_edit")
            .is_none()
    );
}

#[test]
fn selections_validate_both_boundaries_at_the_named_revision() {
    let mut d = Driver::default();
    line(&mut d, edit(0, "a😀b"));
    line(&mut d, edit(1, "abcdef"));
    let before = snapshot(&mut d);
    assert!(line(&mut d, select(1, 4, 1)).1.is_empty());
    let (error, _) = d.line(select(1, 2, 3).to_string().as_bytes());
    assert_eq!(error["error_kind"], "offset");
    for input in [
        select(1, 2, 3),
        select(1, 3, 2),
        select(1, 0, 5),
        select(1, 5, 0),
        select(3, 0, 0),
        blur(3),
    ] {
        refused(&mut d, input, &before);
    }
    for key in ["anchor", "head"] {
        for bad in [Value::Null, json!(-1), json!(0.5)] {
            let mut request = select(1, 0, 1);
            request[key] = bad;
            refused(&mut d, request, &before);
        }
        let mut missing = blur(1);
        missing.as_object_mut().unwrap().remove(key);
        refused(&mut d, missing, &before);
    }
    let locked = line(&mut d, access(false)).0;
    refused(&mut d, select(1, 0, 1), &locked);
}

#[test]
fn only_the_live_peer_can_set_its_own_selection_in_an_authorized_note() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    let send = one(line(&mut a, select(0, 0, 0)).1);
    assert!(matches!(
        b.receive_frame(send.frame.clone()).unwrap(),
        Ack::Deferred { .. }
    ));
    b.apply(Input::Connected).unwrap();
    let wire = serde_json::to_value(&send.frame).unwrap();
    assert_eq!(
        wire,
        json!({"selection":{"chat":"#dev","id":"notes","cursors":["AQI=","AQI="]}})
    );
    assert_eq!(
        b.receive_update(send.frame.clone()).unwrap(),
        (Ack::ACCEPTED, true)
    );
    assert_eq!(
        b.receive_update(send.frame.clone()).unwrap(),
        (Ack::ACCEPTED, false)
    );
    let before = snapshot(&mut b);
    assert_eq!(
        note(&before)["selections"],
        json!([{"member":"a","anchor":0,"head":0}])
    );
    assert_eq!(note(&snapshot(&mut a))["selections"], json!([]));
    for (key, bad) in [("chat", "#other"), ("id", "other")] {
        let mut request = select(0, 0, 0);
        request[key] = json!(bad);
        refused(&mut b, request, &before);
        let mut forged = wire.clone();
        forged["selection"][key] = json!(bad);
        let frame = serde_json::from_value(forged).unwrap();
        assert!(matches!(
            b.receive_update(frame).unwrap(),
            (Ack::Rejected { .. }, false)
        ));
    }
    let mut forged = wire.clone();
    forged["selection"]["member"] = json!("b");
    let extended = serde_json::from_value::<lalia::Frame>(forged.clone()).unwrap();
    assert_eq!(serde_json::to_value(&extended).unwrap(), forged);
    assert_eq!(b.receive_update(extended).unwrap(), (Ack::ACCEPTED, false));
    assert_eq!(note(&snapshot(&mut b))["selections"][0]["member"], "a");
    for bad in ["😀", "AQI=☃"] {
        let mut malformed = wire.clone();
        malformed["selection"]["cursors"][0] = json!(bad);
        assert!(serde_json::from_value::<lalia::Frame>(malformed).is_err());
    }
    for index in [0, 1] {
        let mut malformed = wire.clone();
        malformed["selection"]["cursors"][index] = json!("AQIA"); // trailing byte
        let frame = serde_json::from_value(malformed).unwrap();
        assert!(matches!(
            b.receive_update(frame).unwrap(),
            (Ack::Rejected { .. }, false)
        ));
    }
    assert_eq!(snapshot(&mut b)["docs"], before["docs"]);
    assert_eq!((a.writes(), b.writes()), (0, 0));
    // The first durable snapshot while presence is live must omit it.
    line(
        &mut b,
        json!({"op":"submit","chat":"#dev","id":"x","text":"hi"}),
    );
    let saved = std::fs::read_to_string(dir.path().join("b")).unwrap();
    assert!(!saved.contains("selection") && !saved.contains("AQI="));
    drop((a, b));
    let (_, mut reopened) = pair(dir.path());
    assert_eq!(note(&snapshot(&mut reopened))["selections"], json!([]));
}

#[test]
fn selection_handoffs_coalesce_behind_edits_and_do_not_wake_chat_retries() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let post = one(line(
        &mut a,
        json!({"op":"submit","chat":"#dev","id":"x","text":"hi"}),
    )
    .1);
    deliver(&mut a, &mut b, post);
    let react = one(line(
        &mut a,
        json!({"op":"react","chat":"#dev","msg":"x",
        "emoji":"!","opid":"r","want":true}),
    )
    .1);
    let edit = one(line(&mut a, edit(0, "😀abc")).1);
    assert!(line(&mut a, select(1, 0, 3)).1.is_empty());
    assert!(line(&mut a, select(1, 3, 2)).1.is_empty());
    let first = one(deliver(&mut a, &mut b, edit));
    a.apply(Input::Handoff {
        send: react,
        response: None,
    })
    .unwrap();
    let before = snapshot(&mut a);
    let writes = (a.writes(), b.writes());
    for i in 2..=5 {
        assert!(line(&mut a, select(1, i, i)).1.is_empty());
    }
    let last = one(deliver(&mut a, &mut b, first));
    assert_eq!(
        note(&snapshot(&mut b))["selections"],
        json!([{"member":"a","anchor":3,"head":2}])
    );
    assert!(deliver(&mut a, &mut b, last).is_empty());
    assert_eq!(
        note(&snapshot(&mut b))["selections"],
        json!([{"member":"a","anchor":5,"head":5}])
    );
    assert!(line(&mut a, select(1, 5, 5)).1.is_empty());
    let clear = one(line(&mut a, blur(1)).1);
    assert!(deliver(&mut a, &mut b, clear).is_empty());
    assert_eq!(note(&snapshot(&mut b))["selections"], json!([]));
    assert_eq!(snapshot(&mut a)["rows"], before["rows"]);
    assert_eq!((a.writes(), b.writes()), writes);
    let post = one(line(
        &mut a,
        json!({"op":"submit","chat":"#dev","id":"y","text":"ok"}),
    )
    .1);
    let retry = one(deliver(&mut a, &mut b, post));
    assert!(matches!(retry.frame, lalia::Frame::Reaction { .. }));
}

#[test]
fn reconnect_resends_the_latest_offline_selection_and_invalidates_old_acks() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let old = one(line(&mut a, select(0, 0, 0)).1);
    b.receive_frame(old.frame.clone()).unwrap();
    assert!(line(&mut a, blur(0)).1.is_empty());
    for driver in [&mut a, &mut b] {
        driver.apply(Input::Disconnected).unwrap();
        assert_eq!(note(&snapshot(driver))["selections"], json!([]));
    }
    assert!(line(&mut a, select(0, 0, 0)).1.is_empty());
    assert!(b.apply(Input::Connected).unwrap().is_empty());
    let fresh = one(a.apply(Input::Connected).unwrap());
    assert!(line(&mut a, blur(0)).1.is_empty());
    assert!(
        a.apply(Input::Handoff {
            send: old,
            response: Some(Ack::ACCEPTED)
        })
        .unwrap()
        .is_empty()
    );
    let clear = one(a
        .apply(Input::Handoff {
            send: fresh,
            response: None,
        })
        .unwrap());
    assert!(serde_json::to_value(clear.frame).unwrap()["selection"]["cursors"].is_null());
    a.apply(Input::Disconnected).unwrap();
    a.apply(Input::Connected).unwrap();
    let pending = one(line(&mut a, edit(0, "x")).1);
    assert!(line(&mut a, select(1, 0, 1)).1.is_empty());
    a.apply(Input::Disconnected).unwrap();
    let retry = one(a.apply(Input::Connected).unwrap());
    assert_eq!(retry.frame, pending.frame);
    assert_ne!(retry, pending);
    let selection = one(deliver(&mut a, &mut b, pending));
    assert!(deliver(&mut a, &mut b, selection).is_empty());
    assert_eq!(note(&snapshot(&mut b))["selections"][0]["head"], 1);
}

#[hegel::test]
fn repeated_selections_survive_lost_answers_and_route_replacements(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let seed = one(line(&mut a, edit(0, "ab😀")).1);
    deliver(&mut a, &mut b, seed);
    let writes = (a.writes(), b.writes());
    let at = tc.draw(gs::sampled_from(&[0, 1, 2, 4]));
    let caret = select(1, at, at);
    let mut send = one(line(&mut a, caret.clone()).1);
    let steps = tc.draw(gs::integers::<u8>().min_value(1).max_value(8));
    for _ in 0..steps {
        if tc.draw(gs::booleans()) {
            a.apply(Input::Disconnected).unwrap();
            b.apply(Input::Disconnected).unwrap();
            b.apply(Input::Connected).unwrap();
            send = one(a.apply(Input::Connected).unwrap());
        } else {
            let response = match tc.draw(gs::integers::<u8>().max_value(2)) {
                0 => None,
                1 => Some(Ack::Deferred {
                    reason: "busy".into(),
                }),
                _ => Some(Ack::Rejected {
                    reason: "unsupported".into(),
                }),
            };
            assert!(
                a.apply(Input::Handoff { send, response })
                    .unwrap()
                    .is_empty()
            );
            send = one(line(&mut a, caret.clone()).1);
        }
    }
    assert!(deliver(&mut a, &mut b, send).is_empty());
    assert!(line(&mut a, caret).1.is_empty());
    assert_eq!(
        note(&snapshot(&mut b))["selections"],
        json!([{"member":"a","anchor":at,"head":at}])
    );
    assert_eq!((a.writes(), b.writes()), writes);
}

#[test]
fn selections_have_independent_slots_and_views_per_chat() {
    let dir = tempfile::tempdir().unwrap();
    let open = |me: &str, other: &str| {
        let peer = Peer::new(me.into(), other.into())
            .with_chats(lalia::directory().collect())
            .unwrap();
        let mut d = Driver::paired(&dir.path().join(me), peer).unwrap();
        d.apply(Input::Connected).unwrap();
        d
    };
    let (mut a, mut b) = (open("a", "b"), open("b", "a"));
    let dev = one(line(&mut a, select(0, 0, 0)).1);
    assert!(line(&mut a, blur(0)).1.is_empty());
    let mut dm = select(0, 0, 0);
    dm["chat"] = json!("@mira");
    let direct = one(line(&mut a, dm).1);
    assert!(deliver(&mut a, &mut b, direct).is_empty());
    let clear = one(deliver(&mut a, &mut b, dev));
    assert!(deliver(&mut a, &mut b, clear).is_empty());
    let view = line(&mut b, json!({"op":"snapshot","limit":1})).0;
    assert_eq!(note(&view)["selections"], json!([]));
    assert_eq!(
        note_in(&view, "@mira")["selections"],
        json!([{"member":"a","anchor":0,"head":0}])
    );
    assert_eq!((a.writes(), b.writes()), (0, 0));
}

#[hegel::test]
fn historical_selections_follow_concurrent_unicode_insertions(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let seed = one(line(&mut a, edit(0, "a😀bc")).1);
    deliver(&mut a, &mut b, seed);
    let boundaries = [0, 1, 3, 4, 5];
    let anchor = tc.draw(gs::sampled_from(&boundaries));
    let head = tc.draw(gs::sampled_from(&boundaries));
    let left = one(line(&mut a, edit(1, "🐋a😀bc")).1);
    let right = one(line(&mut b, edit(1, "a😀Xbc")).1);
    let cursor = one(line(&mut a, select(1, anchor, head)).1);
    let wire = serde_json::to_vec(&cursor.frame).unwrap();
    let late = tc.draw(gs::booleans());
    if late {
        deliver(&mut a, &mut b, left.clone());
    }
    let frame = serde_json::from_slice(&wire).unwrap();
    assert_eq!(b.receive_update(frame).unwrap(), (Ack::ACCEPTED, true));
    let expected = |prefix| {
        let map = |i, other| i + prefix + usize::from(i > 3 || (i == 3 && i <= other));
        json!([{"member":"a","anchor":map(anchor, head),"head":map(head, anchor)}])
    };
    if !late {
        assert_eq!(note(&snapshot(&mut b))["selections"], expected(0));
        deliver(&mut a, &mut b, left);
    }
    deliver(&mut b, &mut a, right);
    let merged = snapshot(&mut b);
    assert_eq!(note(&merged)["text"], "🐋a😀Xbc");
    assert_eq!(note(&merged)["selections"], expected(2));
}

#[test]
fn an_end_caret_and_a_reversed_selection_exclude_remote_appends() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let seed = one(line(&mut a, edit(0, "a😀")).1);
    deliver(&mut a, &mut b, seed);
    line(&mut b, edit(1, "a😀!"));
    for head in [3, 1] {
        let send = one(line(&mut a, select(1, 3, head)).1);
        deliver(&mut a, &mut b, send);
        assert_eq!(
            note(&snapshot(&mut b))["selections"],
            json!([{"member":"a","anchor":3,"head":head}])
        );
    }
    line(&mut b, edit(2, "a!"));
    assert_eq!(
        note(&snapshot(&mut b))["selections"],
        json!([{"member":"a","anchor":1,"head":1}])
    );
}

#[test]
fn paired_editors_cannot_inject_simulated_changes_receipts_or_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    for (driver, other) in [(&mut a, "b"), (&mut b, "a")] {
        let initial = snapshot(driver);
        assert_eq!(note(&initial)["editable"], true);
        assert_eq!(note(&initial)["title"], "Notes");
        let editors = note(&initial)["editors"].as_array().unwrap();
        assert_eq!(editors, &["You", other]);
    }
    line(&mut a, edit(0, "local"));
    let before = snapshot(&mut a);
    for input in [
        access(false),
        receipt(1, "peer"),
        receipt(1, "history"),
        edited("b", 0, 0, "fake"),
    ] {
        refused(&mut a, input, &before);
    }
}

#[hegel::test]
fn concurrent_replacements_converge_in_both_delivery_orders(tc: TestCase) {
    let base = ["a", "😀", "b", "\n", "c"];
    let range = || {
        let start = tc.draw(gs::integers::<usize>().max_value(base.len()));
        let end = tc.draw(
            gs::integers::<usize>()
                .min_value(start)
                .max_value(base.len()),
        );
        start..end
    };
    let left = range();
    let right = range();
    // Read the original once: neither editor can delete the other's new text.
    // A tie at one position may resolve either way, but consistently.
    let render = |changes: &[(&std::ops::Range<usize>, &str)]| {
        let mut text = String::new();
        for (i, c) in base.into_iter().chain([""]).enumerate() {
            for (range, insert) in changes {
                if range.start == i {
                    text.push_str(insert);
                }
            }
            if !changes.iter().any(|(range, _)| range.contains(&i)) {
                text.push_str(c);
            }
        }
        text
    };
    let x = (&left, "X");
    let y = (&right, "🌱");
    let mine = render(&[x]);
    let theirs = render(&[y]);
    let run = |reverse| {
        let dir = tempfile::tempdir().unwrap();
        let (mut a, mut b) = pair(dir.path());
        a.apply(Input::Connected).unwrap();
        b.apply(Input::Connected).unwrap();
        let seed = one(line(&mut a, edit(0, &base.concat())).1);
        assert!(deliver(&mut a, &mut b, seed).is_empty());
        check(&snapshot(&mut b), &base.concat(), 1, false, 0, 0);

        let (local_a, sends_a) = line(&mut a, edit(1, &mine));
        let (local_b, sends_b) = line(&mut b, edit(1, &theirs));
        check(&local_a, &mine, 2, true, 1, 0);
        check(&local_b, &theirs, 2, true, 0, 0);
        let (from_a, from_b) = (one(sends_a), one(sends_b));
        if reverse {
            assert!(deliver(&mut b, &mut a, from_b).is_empty());
            assert!(deliver(&mut a, &mut b, from_a).is_empty());
        } else {
            assert!(deliver(&mut a, &mut b, from_a).is_empty());
            assert!(deliver(&mut b, &mut a, from_b).is_empty());
        }
        let a = snapshot(&mut a);
        let b = snapshot(&mut b);
        replay(&mine, &a);
        replay(&theirs, &b);
        let merged = note(&a)["text"].as_str().unwrap();
        check(&a, merged, 3, false, 2, 0);
        check(&b, merged, 3, false, 2, 0);
        merged.to_owned()
    };
    let merged = run(false);
    assert_eq!(merged, run(true));
    assert!(
        merged == render(&[x, y]) || merged == render(&[y, x]),
        "{merged:?}"
    );
}

#[test]
fn refusals_name_the_recovery_action_and_do_not_advance_the_note() {
    let mut driver = Driver::default();
    let mut unknown = edit(0, "draft");
    unknown["id"] = json!("other");
    for (request, kind) in [
        (unknown, "unknown_document"),
        (edit(1, "draft"), "base"),
        (edit(0, &"🐋".repeat(4097)), "size"),
        (edit(0, "draft"), "permission"),
    ] {
        if kind == "permission" {
            line(&mut driver, access(false));
        }
        let (view, sends) = driver.line(request.to_string().as_bytes());
        assert!(sends.is_empty());
        assert_eq!(view["error_kind"], kind);
        assert_eq!(view["seq"], 17);
        check(&view, "", 0, false, 0, 0);
    }
}

#[test]
fn a_refused_branch_is_reported_once_and_remains_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let send = one(line(&mut a, edit(0, "one")).1);
    assert!(line(&mut a, edit(1, "two")).1.is_empty());
    let refused = Input::Handoff {
        send,
        response: Some(Ack::Rejected {
            reason: "unsupported".into(),
        }),
    };
    assert!(a.apply(refused.clone()).unwrap().is_empty());
    check(&snapshot(&mut a), "two", 2, true, 0, 0);
    assert_eq!(
        a.snapshot(None, None)["error"],
        "Note edit refused: unsupported"
    );
    assert!(a.snapshot(None, None)["error"].is_null());
    drop(a);
    let mut a = Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    let restored = snapshot(&mut a);
    assert_eq!(note(&restored)["from"], 2);
    assert_eq!(note(&restored)["refused"], "unsupported");
    one(a.apply(Input::Connected).unwrap());
    assert!(a.apply(refused.clone()).unwrap().is_empty());
    assert!(a.snapshot(None, None)["error"].is_null());
    assert_eq!(a.writes(), 0);
    a.apply(Input::Disconnected).unwrap();
    let retry = one(a.apply(Input::Connected).unwrap());
    let next = one(deliver(&mut a, &mut b, retry));
    assert!(note(&snapshot(&mut a)).get("refused").is_none());
    assert!(a.apply(refused).unwrap().is_empty());
    assert!(a.snapshot(None, None)["error"].is_null());
    assert!(deliver(&mut a, &mut b, next).is_empty());
    check(&snapshot(&mut b), "two", 2, false, 0, 0);
}

#[test]
fn first_edit_survives_a_failed_followup_and_replay_rejects_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a");
    let journal = dir.path().join("a.journal");
    let saved = dir.path().join("saved");
    let (mut a, _b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    one(line(&mut a, edit(0, "saved")).1);
    std::fs::rename(&journal, &saved).unwrap();
    let (failed, sends) = a.line(edit(1, "not saved").to_string().as_bytes());
    assert!(failed["storage_error"].is_string());
    assert!(sends.is_empty());
    check(&failed, "saved", 1, true, 0, 0);
    drop(a);
    std::fs::rename(&saved, &journal).unwrap();
    let open = || Driver::paired(&path, Peer::new("a".into(), "b".into()));
    check(&snapshot(&mut open().unwrap()), "saved", 1, true, 0, 0);
    let mut bytes = std::fs::read(&journal).unwrap();
    bytes.pop();
    std::fs::write(journal, bytes).unwrap();
    assert!(open().is_err());
}

#[test]
fn a_lost_ack_replays_once_after_restart_and_releases_offline_edits_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(dir.path());
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let first = one(line(&mut a, edit(0, "one")).1);
    assert_eq!(b.receive_frame(first.frame).unwrap(), Ack::ACCEPTED);
    a.apply(Input::Disconnected).unwrap();
    assert!(line(&mut a, edit(1, "one two")).1.is_empty());
    assert!(line(&mut a, edit(2, "one two three")).1.is_empty());
    drop((a, b));

    let (mut a, mut b) = pair(dir.path());
    check(&snapshot(&mut a), "one two three", 3, true, 0, 0);
    check(&snapshot(&mut b), "one", 1, false, 0, 0);
    assert!(b.apply(Input::Connected).unwrap().is_empty());
    let retry = one(a.apply(Input::Connected).unwrap());
    let second = one(deliver(&mut a, &mut b, retry));
    check(&snapshot(&mut b), "one", 1, false, 0, 0);
    check(&snapshot(&mut a), "one two three", 3, true, 1, 0);
    let _lost = one(deliver(&mut a, &mut b, second));
    check(&snapshot(&mut b), "one two", 2, false, 0, 0);
    check(&snapshot(&mut a), "one two three", 3, true, 2, 0);
    a.apply(Input::Disconnected).unwrap();
    let retry = one(a.apply(Input::Connected).unwrap());
    assert!(deliver(&mut a, &mut b, retry).is_empty());
    check(&snapshot(&mut b), "one two three", 3, false, 0, 0);
    check(&snapshot(&mut a), "one two three", 3, false, 3, 0);
}

#[test]
fn reconnect_starts_one_handoff_per_document_even_when_ids_match() {
    let dir = tempfile::tempdir().unwrap();
    let open = |local: &str, remote: &str| {
        let peer = Peer::new(local.into(), remote.into())
            .with_chats(lalia::directory().collect())
            .unwrap();
        Driver::paired(&dir.path().join(local), peer).unwrap()
    };
    let mut a = open("a", "b");
    for chat in ["#dev", "@mira"] {
        for (base, text) in [(0, chat.to_owned()), (1, format!("{chat}!"))] {
            let mut input = edit(base, &text);
            input["chat"] = json!(chat);
            assert!(line(&mut a, input).1.is_empty());
        }
    }
    drop(a);
    let mut a = open("a", "b");
    let mut b = open("b", "a");
    b.apply(Input::Connected).unwrap();
    let first = a.apply(Input::Connected).unwrap();
    assert_eq!(first.len(), 2);
    let mut next = Vec::new();
    for send in first {
        next.push(one(deliver(&mut a, &mut b, send)));
    }
    let midway = snapshot(&mut b);
    for chat in ["#dev", "@mira"] {
        assert_eq!(note_in(&midway, chat)["text"], chat);
    }
    for send in next {
        assert!(deliver(&mut a, &mut b, send).is_empty());
    }
    let sent = snapshot(&mut a);
    let received = snapshot(&mut b);
    for chat in ["#dev", "@mira"] {
        assert_eq!(note_in(&received, chat)["text"], format!("{chat}!"));
        assert_eq!(note_in(&sent, chat)["shared"], 2);
        assert_eq!(note_in(&sent, chat)["pending"], false);
    }
}

#[test]
fn only_a_trusted_recorder_confirms_retention_and_both_copies_survive_restart() {
    for recorder in [false, true] {
        for trust in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let open = || {
                let a = Peer::new("a".into(), "b".into()).recording(false, trust);
                let b = Peer::new("b".into(), "a".into()).recording(recorder, false);
                (
                    Driver::paired(&dir.path().join("a"), a).unwrap(),
                    Driver::paired(&dir.path().join("b"), b).unwrap(),
                )
            };
            let (mut a, mut b) = open();
            a.apply(Input::Connected).unwrap();
            b.apply(Input::Connected).unwrap();
            let send = one(line(&mut a, edit(0, "keep me")).1);
            assert!(deliver(&mut a, &mut b, send).is_empty());
            let retained = u64::from(recorder && trust);
            check(&snapshot(&mut a), "keep me", 1, false, 1, retained);
            drop((a, b));
            let (mut a, mut b) = open();
            check(&snapshot(&mut a), "keep me", 1, false, 1, retained);
            check(&snapshot(&mut b), "keep me", 1, false, 0, 0);
            assert!(a.apply(Input::Connected).unwrap().is_empty());
            assert!(b.apply(Input::Connected).unwrap().is_empty());
        }
    }
}
