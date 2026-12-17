use lalia::{Ack, Chat, Envelope, Frame, Input, Kind, Peer, Send, driver::Driver};
use lalia_core::{SAFE_CHAT, safe::Wire};
use serde_json::{Value, json};
use std::fs;

#[path = "support/text.rs"]
mod text;

fn open(dir: &tempfile::TempDir, local: &str, remote: &str) -> Driver {
    let peer = Peer::new(text::endpoint(local), text::endpoint(remote))
        .with_chats(vec![
            Chat {
                id: "dm".into(),
                name: "Direct".into(),
                kind: Kind::Dm,
            },
            Chat {
                id: "#dev".into(),
                name: "Development".into(),
                kind: Kind::Channel,
            },
        ])
        .unwrap()
        .with_safe_chat()
        .unwrap()
        .recording(true, true);
    Driver::paired(&dir.path().join(local), peer).unwrap()
}

fn post(chat: &str, id: &str) -> Envelope {
    let message = serde_json::from_value(json!({
        "chat":chat, "id":id, "text":"See https://example.org", "ts":123
    }))
    .unwrap();
    if chat == SAFE_CHAT {
        text::signed(message)
    } else {
        message
    }
}

fn submit(chat: &str, id: &str) -> Input {
    Input::Submit {
        message: post(chat, id),
    }
}

fn command(value: Value) -> Input {
    serde_json::from_value(value).unwrap()
}

fn preview(chat: &str) -> Input {
    command(json!({"op":"preview","chat":chat,"id":"root",
        "url":"https://example.org","title":"Example","description":""}))
}

fn react(chat: &str) -> Input {
    command(json!({"op":"react","chat":chat,"msg":"root","emoji":"👍","want":true,"opid":"r"}))
}

fn edit(chat: &str, base: u64, text: &str) -> Input {
    command(json!({"op":"edit","chat":chat,"id":"notes","base":base,"text":text}))
}

fn select(chat: &str, base: u64) -> Input {
    command(json!({"op":"doc_selection","chat":chat,"id":"notes","base":base,"anchor":0,"head":0}))
}

fn accepted(send: Send) -> Input {
    handoff(
        send,
        Ack::Accepted {
            history: true,
            device: true,
        },
    )
}

fn handoff(send: Send, ack: Ack) -> Input {
    Input::Handoff {
        send,
        response: Some(ack),
    }
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../doc/vectors/text.json")).unwrap()
}

#[track_caller]
fn quiet(driver: &mut Driver, input: Input) {
    let effects = driver.apply(input).unwrap();
    assert!(effects.is_empty(), "{effects:?}");
}

#[track_caller]
fn only(driver: &mut Driver, input: Input) -> Send {
    let [send] = driver.apply(input).unwrap().try_into().unwrap();
    send
}

#[track_caller]
fn deferred(driver: &mut Driver, frame: Frame) {
    assert!(!frame.is_plain_text());
    assert!(driver.pending_parent(&frame).is_none());
    assert!(matches!(
        driver.receive_update(frame).unwrap(),
        (Ack::Deferred { .. }, false)
    ));
}

#[test]
fn channel_visibility_follows_use_drafts_and_durable_history() {
    let peer = Peer::new("a".into(), "b".into()).with_safe_chat().unwrap();
    assert!(peer.with_safe_chat().is_err());
    let dir = tempfile::tempdir().unwrap();
    let check = |driver: &mut Driver, visible| {
        let (snapshot, _) = driver.line(br#"{"op":"snapshot","limit":1}"#);
        let safe = snapshot["chats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == SAFE_CHAT);
        assert_eq!(safe.is_some(), visible);
        if let Some(chat) = safe {
            assert_eq!(
                chat,
                &json!({"id":"#safe-mode","name":"Safe mode","kind":"channel"})
            );
        }
        assert_eq!(snapshot["windows"].get(SAFE_CHAT).is_some(), visible);
        assert!(snapshot["windows"].get("dm").is_some());
        assert!(
            snapshot["docs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|d| d["chat"] != SAFE_CHAT)
        );
    };
    let mut a = open(&dir, "a", "b");
    quiet(&mut a, Input::Connected);
    check(&mut a, false);
    quiet(&mut a, Input::ConnectedText);
    assert!(a.online());
    for value in [true, false] {
        assert!(a.apply(Input::Online { value }).is_err());
        let line = json!({"op":"online","value":value,"seq":1});
        let (view, sends) = a.line(line.to_string().as_bytes());
        assert!(view["error"].is_string());
        assert!(sends.is_empty());
        assert!(a.online());
        assert!(a.apply(submit("dm", "held")).is_err());
    }
    check(&mut a, true);
    quiet(&mut a, Input::Disconnected);
    check(&mut a, true);
    quiet(&mut a, Input::Connected);
    check(&mut a, true);
    drop(a);
    let mut a = open(&dir, "a", "b");
    check(&mut a, false);
    quiet(&mut a, submit(SAFE_CHAT, "root"));
    drop(a);
    check(&mut open(&dir, "a", "b"), true);
}

#[test]
fn safe_channel_is_always_plain_and_unknown_fields_never_become_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, "a", "b");
    let mut b = open(&dir, "b", "a");
    for (connection, id) in [(Input::ConnectedText, "root"), (Input::Connected, "second")] {
        quiet(&mut a, connection.clone());
        quiet(&mut b, connection);
        let send = only(&mut a, submit(SAFE_CHAT, id));
        assert!(send.frame.is_plain_text());
        assert_eq!(send.post(), Some(&post(SAFE_CHAT, id)));
        assert_eq!(b.receive_frame(send.frame.clone()).unwrap(), Ack::ACCEPTED);
        quiet(&mut a, accepted(send));
        for row in a.snapshot(None, None)["rows"].as_array().unwrap() {
            assert_eq!(row["status"], "sent");
            assert_eq!(row["peer"], true);
            assert_eq!(row["device"], false);
            assert_eq!(row["history"], false);
        }
        let writes = b.writes();
        for key in [
            "lalia_file_id",
            "file",
            "attachment",
            "reaction",
            "preview",
            "note",
            "selection",
            "calendar",
            "catalog",
            "probe",
            "watch",
            "kind",
            "requires",
            "required",
            "lalia_required",
            "lalia_protection",
            "protection",
            "encrypted",
            "encryption",
            "ciphertext",
            "sealed_v2",
            "future",
            "lalia_safe_record",
        ] {
            let mut message = post(SAFE_CHAT, key);
            message.extensions.insert(key.into(), Value::Null);
            deferred(&mut b, Frame::Post(message.clone()));
            assert!(a.apply(Input::Submit { message }).is_err());
            let rich =
                json!({"op":"submit","chat":SAFE_CHAT,"id":key,"text":"private",key:"v","seq":3});
            let (view, sends) = a.line(rich.to_string().as_bytes());
            assert!(sends.is_empty());
            assert_eq!(view["seq"], 3);
            assert!(view["error"].is_string());
        }
        let mut blank = post(SAFE_CHAT, "blank");
        blank.text = " \t\u{feff}".into();
        deferred(&mut b, Frame::Post(blank));
        let mut reply = post(SAFE_CHAT, "reply");
        reply.reply = Some("root".into());
        deferred(&mut b, Frame::Post(reply.clone()));
        for input in [
            Input::Submit { message: reply },
            preview(SAFE_CHAT),
            react(SAFE_CHAT),
            edit(SAFE_CHAT, 0, "draft"),
            select(SAFE_CHAT, 0),
        ] {
            assert!(a.apply(input).is_err());
        }
        assert_eq!(b.writes(), writes);
    }
    drop(b);
    let mut b = open(&dir, "b", "a");
    quiet(&mut b, Input::ConnectedText);
    assert_eq!(b.receive(post(SAFE_CHAT, "root")).unwrap(), Ack::ACCEPTED);
    let mut changed = post(SAFE_CHAT, "root");
    changed.text.push('!');
    assert!(matches!(b.receive(changed).unwrap(), Ack::Rejected { .. }));
    assert_eq!(b.writes(), 0);
}

#[test]
fn the_first_verified_statement_survives_signature_variants_and_conflicts() {
    let vectors = vectors();
    let dir = tempfile::tempdir().unwrap();
    let mut receiver = open(&dir, "b", "a");
    quiet(&mut receiver, Input::ConnectedText);
    let wire = |name: &str| serde_json::from_value(vectors[name].clone()).unwrap();
    assert_eq!(
        receiver.receive_safe(wire("signed")).unwrap(),
        (Ack::ACCEPTED, true)
    );
    drop(receiver);
    let mut receiver = open(&dir, "b", "a");
    quiet(&mut receiver, Input::Connected);
    assert_eq!(
        receiver.receive_safe(wire("alternate_signature")).unwrap(),
        (Ack::ACCEPTED, false)
    );
    for name in ["extended", "altered_signature", "altered_text"] {
        assert!(matches!(
            receiver.receive_safe(wire(name)).unwrap(),
            (Ack::Rejected { .. }, false)
        ));
    }
    assert_eq!(receiver.writes(), 0);
    let [stored]: [_; 1] = receiver
        .safe_posts()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(
        stored.message().extensions[Envelope::SAFE_RECORD],
        vectors["signed"]["safe"]
    );
}

#[test]
fn unreadable_authenticated_posts_are_held_without_delivery_or_disclosure() {
    let vectors = vectors();
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("b.safe-pending");
    let wire = |name: &str| serde_json::from_value(vectors[name].clone()).unwrap();
    let mut receiver = open(&dir, "b", "a");
    quiet(&mut receiver, Input::ConnectedText);
    for name in ["wrong_network", "wrong_signer", "altered_signature"] {
        let (ack, changed) = receiver.receive_safe(wire(name)).unwrap();
        assert!(!matches!(ack, Ack::Accepted { .. }) && !changed);
        assert!(!inbox.exists());
    }
    for fresh in [true, false] {
        let (ack, changed) = receiver.receive_safe(wire("unknown_requirement")).unwrap();
        assert!(matches!(ack, Ack::Deferred { .. }));
        assert_eq!(changed, fresh);
        let view = receiver.snapshot(None, None);
        assert_eq!(view["safe_pending"], 1);
        assert_eq!(view["rows"], json!([]));
        assert!(!view.to_string().contains("Hello"));
        assert!(
            !view
                .to_string()
                .contains(vectors["unknown_requirement"]["safe"].as_str().unwrap())
        );
        drop(receiver);
        receiver = open(&dir, "b", "a");
        assert_eq!(receiver.snapshot(None, None)["safe_pending"], 1);
        quiet(&mut receiver, Input::Connected);
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&inbox).unwrap()).unwrap(),
        json!([vectors["unknown_requirement"]])
    );
    // The unreadable payload did not reserve a projected message ID.
    assert_eq!(
        receiver.receive_safe(wire("signed")).unwrap(),
        (Ack::ACCEPTED, true)
    );
    drop(receiver);
    fs::write(&inbox, b"broken").unwrap();
    let mut receiver = open(&dir, "b", "a");
    let view = receiver.snapshot(None, None);
    assert_eq!(view["safe_pending_error"], true);
    assert_eq!(view["rows"][0]["text"], "Hello");
    quiet(&mut receiver, Input::Connected);
    assert!(matches!(
        receiver.receive_safe(wire("unknown_requirement")).unwrap(),
        (Ack::Deferred { .. }, false)
    ));
    assert_eq!(fs::read(inbox).unwrap(), b"broken");
}

#[test]
fn quarantine_precedes_inbox_recovery_for_the_same_remote_id() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("b.safe-pending");
    let author = text::endpoint("a");
    let message = post(SAFE_CHAT, "recover");
    let wire = Wire::stored(&message).unwrap();
    let opaque = vectors()["unknown_requirement"].clone();
    let mut edited = message.clone();
    edited.id = format!("{author}:recover");
    edited.text = "forged".into();
    let original = serde_json::to_vec(&json!({"rows":[{
        "message":edited, "author":author, "phase":"Received", "attempt":0,
        "applied":[], "reactions":{}
    }]}))
    .unwrap();
    fs::write(dir.path().join("b"), &original).unwrap();

    for writes in [1, 0] {
        // Replay the pre-trim inbox against the committed journal on reopen.
        fs::write(&inbox, json!([wire, opaque]).to_string()).unwrap();
        let mut b = open(&dir, "b", "a");
        let view = b.snapshot(None, None);
        assert_eq!(b.writes(), writes);
        assert_eq!(view["safe_quarantined"], 1);
        assert_eq!(view["safe_pending"], 1);
        assert!(view["safe_pending_error"].is_null());
        assert_eq!(view["rows"].as_array().unwrap().len(), 1);
        assert_eq!(view["rows"][0]["text"], message.text);
        assert_eq!(view["rows"][0]["author"], author);
        assert_eq!(view["rows"][0]["id"], edited.id);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&inbox).unwrap()).unwrap(),
            json!([opaque])
        );
        assert!(
            fs::read(dir.path().join("b.journal"))
                .unwrap()
                .starts_with(&original)
        );
    }
}

#[test]
fn reopening_commits_before_retiring_and_only_a_live_retry_confirms() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("b.safe-pending");
    let mut a = open(&dir, "a", "b");
    let mut b = open(&dir, "b", "a");
    quiet(&mut b, submit("dm", "queued"));
    quiet(&mut a, Input::ConnectedText);
    let send = only(&mut a, submit(SAFE_CHAT, "root"));
    let wire = Wire::stored(send.post().unwrap()).unwrap();
    let (ack, changed) = b.receive_safe(wire.clone()).unwrap();
    assert!(matches!(ack, Ack::Deferred { .. }) && !changed);
    assert!(!inbox.exists());
    quiet(&mut a, handoff(send, ack));
    drop(b);

    // Model an upgrade by seeding a wire the current reader understands.
    let before = serde_json::to_vec(&[&wire]).unwrap();
    for writes in [1, 0] {
        // The second open models a crash after chat commit but before trim.
        fs::write(&inbox, &before).unwrap();
        let mut b = open(&dir, "b", "a");
        let view = b.snapshot(None, None);
        assert_eq!(b.writes(), writes);
        assert!(!b.online());
        assert_eq!(view["rows"][0]["status"], "queued");
        assert_eq!(view["rows"][0]["attempt"], 0);
        assert_eq!(view["rows"][1]["status"], "received");
        assert_eq!(
            view["rows"][1]["id"],
            format!("{}:root", text::endpoint("a"))
        );
        assert_eq!(view["rows"][1]["author"], text::endpoint("a"));
        assert_eq!(b.safe_posts().count(), 1);
        assert!(view["safe_pending"].is_null() && view["safe_pending_error"].is_null());
        assert_eq!(fs::read(&inbox).unwrap(), b"[]");
    }
    let mut b = open(&dir, "b", "a");
    assert_eq!(b.safe_posts().count(), 1);
    assert_eq!(a.snapshot(None, None)["rows"][0]["status"], "unconfirmed");
    let retry = only(
        &mut a,
        command(json!({"op":"retry","chat":SAFE_CHAT,"id":"root"})),
    );
    assert_eq!(retry.attempt, 2);
    let (ack, changed) = b
        .receive_safe(Wire::stored(retry.post().unwrap()).unwrap())
        .unwrap();
    assert!(matches!(ack, Ack::Deferred { .. }) && !changed);
    quiet(&mut a, handoff(retry, ack));
    drop(a);
    let mut a = open(&dir, "a", "b");
    assert_eq!(a.snapshot(None, None)["rows"][0]["status"], "unconfirmed");
    quiet(&mut b, Input::ConnectedText);
    let resend = only(&mut a, Input::ConnectedText);
    assert_eq!(resend.attempt, 3);
    let response = b
        .receive_safe(Wire::stored(resend.post().unwrap()).unwrap())
        .unwrap();
    assert_eq!(response, (Ack::ACCEPTED, false));
    quiet(&mut a, handoff(resend, response.0));
    assert_eq!(a.snapshot(None, None)["rows"][0]["status"], "sent");
    assert_eq!(b.writes(), 0);
}

#[cfg(unix)]
#[test]
fn a_failed_chat_commit_neither_displays_nor_retires_the_post() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("b.safe-pending");
    let chat = dir.path().join("b");
    let bytes = json!([vectors()["signed"]]).to_string();
    fs::write(&inbox, &bytes).unwrap();
    // A dangling link reads as absent but prevents no-clobber publication.
    std::os::unix::fs::symlink("missing", &chat).unwrap();
    let mut b = open(&dir, "b", "a");
    assert_eq!(b.snapshot(None, None)["safe_pending_error"], true);
    assert_eq!(b.safe_posts().count(), 0);
    assert_eq!(fs::read_to_string(&inbox).unwrap(), bytes);
    drop(b);
    fs::remove_file(chat).unwrap();
    let b = open(&dir, "b", "a");
    assert_eq!(b.safe_posts().count(), 1);
    assert_eq!(fs::read(&inbox).unwrap(), b"[]");
}

#[test]
fn reopening_retains_opaque_statements_and_conflicts_but_retires_replays() {
    let vectors = vectors();
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("b.safe-pending");
    let entries = json!([
        vectors["unknown_requirement"],
        vectors["signed"],
        vectors["alternate_signature"],
        vectors["extended"]
    ]);
    fs::write(&inbox, entries.to_string()).unwrap();
    for writes in [1, 0] {
        let mut b = open(&dir, "b", "a");
        assert_eq!(b.writes(), writes);
        assert_eq!(b.snapshot(None, None)["safe_pending"], 2);
        let [row]: [_; 1] = b.safe_posts().collect::<Vec<_>>().try_into().unwrap();
        assert_eq!(
            row.message().extensions[Envelope::SAFE_RECORD],
            vectors["signed"]["safe"]
        );
        let remaining: Vec<Value> = serde_json::from_slice(&fs::read(&inbox).unwrap()).unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.contains(&vectors["extended"]));
        assert!(remaining.contains(&vectors["unknown_requirement"]));
    }
}

#[test]
fn mixed_damage_preserves_the_file_and_projects_only_verified_neighbors() {
    let vectors = vectors();
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("b.safe-pending");
    let valid = Wire::stored(&post(SAFE_CHAT, "other")).unwrap();
    let entries = json!([
        vectors["wrong_signer"],
        vectors["wrong_network"],
        vectors["altered_signature"],
        vectors["blank_text"],
        vectors["extra_field"],
        [vectors["signed"]["safe"]],
        valid,
        vectors["unknown_requirement"]
    ])
    .to_string();
    // Decoding via a generic JSON object would silently discard the first key.
    let entries = format!(
        r#"[{{"safe":"bad","safe":{}}},{}"#,
        vectors["signed"]["safe"],
        &entries[1..]
    );
    fs::write(&inbox, &entries).unwrap();
    for writes in [1, 0] {
        let mut b = open(&dir, "b", "a");
        let view = b.snapshot(None, None);
        assert_eq!(view["safe_pending_error"], true);
        assert!(!view.to_string().contains("Hello"));
        assert_eq!(b.safe_posts().count(), 1);
        assert_eq!(view["rows"][0]["text"], "See https://example.org");
        assert_eq!(b.writes(), writes);
        quiet(&mut b, Input::Connected);
        assert!(matches!(
            b.receive_safe(serde_json::from_value(vectors["unknown_requirement"].clone()).unwrap())
                .unwrap(),
            (Ack::Deferred { .. }, false)
        ));
        assert_eq!(fs::read_to_string(&inbox).unwrap(), entries);
    }
}

#[test]
fn the_inbox_stops_at_64_statements_even_before_the_first_chat_write() {
    use lalia_core::signed::{self, SigningKey, Value as Field};
    let vectors = vectors();
    let key = SigningKey::from_bytes(&[1; 32]);
    let bytes = hex::decode(vectors["unknown_requirement"]["safe"].as_str().unwrap()).unwrap();
    let record = signed::verify(&bytes, &[key.verifying_key().to_bytes()], &[]).unwrap();
    let Field::Array(mut fields) = signed::decode(record.field_bytes()).unwrap() else {
        panic!()
    };
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("b.safe-pending");
    let mut b = open(&dir, "b", "a");
    quiet(&mut b, Input::ConnectedText);
    let mut wires = vec![];
    for i in 0..65 {
        fields[1] = Field::Text(i.to_string());
        let signed = signed::sign(record.kind(), &fields, &[&key]).unwrap();
        let wire: Wire = serde_json::from_value(json!({"safe":hex::encode(signed)})).unwrap();
        let (ack, changed) = b.receive_safe(wire.clone()).unwrap();
        assert!(matches!(ack, Ack::Deferred { .. }));
        assert_eq!(changed, i < 64);
        wires.push(wire);
    }
    assert!(!dir.path().join("b").exists());
    assert_eq!(b.writes(), 0);
    drop(b);
    let mut b = open(&dir, "b", "a");
    assert_eq!(b.snapshot(None, None)["safe_pending"], 64);
    assert_eq!(b.safe_posts().count(), 0);
    drop(b);

    let mut oversized = serde_json::to_vec(&[Wire::stored(&post(SAFE_CHAT, "large"))]).unwrap();
    oversized.resize(5 * 1024 * 1024 + 1, b' ');
    for bytes in [serde_json::to_vec(&wires).unwrap(), oversized] {
        fs::write(&inbox, &bytes).unwrap();
        let mut b = open(&dir, "b", "a");
        assert_eq!(b.snapshot(None, None)["safe_pending_error"], true);
        assert_eq!(b.safe_posts().count(), 0);
        quiet(&mut b, Input::Connected);
        assert!(matches!(
            b.receive_safe(wires[64].clone()).unwrap(),
            (Ack::Deferred { .. }, false)
        ));
        assert!(matches!(
            b.receive(post("dm", "ordinary")).unwrap(),
            Ack::Accepted { .. }
        ));
        assert_eq!(fs::read(&inbox).unwrap(), bytes);
    }
}

#[test]
fn failed_inbox_publish_defers_without_breaking_chat() {
    let vectors = vectors();
    let dir = tempfile::tempdir().unwrap();
    let mut b = open(&dir, "b", "a");
    quiet(&mut b, Input::Connected);
    fs::create_dir(dir.path().join("b.safe-pending")).unwrap();
    let wire = serde_json::from_value(vectors["unknown_requirement"].clone()).unwrap();
    assert!(matches!(
        b.receive_safe(wire).unwrap(),
        (Ack::Deferred { .. }, true)
    ));
    assert_eq!(b.snapshot(None, None)["safe_pending_error"], true);
    assert!(matches!(
        b.receive(post("dm", "ordinary")).unwrap(),
        Ack::Accepted { .. }
    ));
    drop(b);
    let mut b = open(&dir, "b", "a");
    assert_eq!(b.snapshot(None, None)["rows"][0]["chat"], "dm");
}

#[test]
fn only_the_signed_wire_counts_towards_the_size_limit() {
    use lalia_core::{safe::Scope, signed::SigningKey};
    let dir = tempfile::tempdir().unwrap();
    let mut sender = open(&dir, "a", "b");
    quiet(&mut sender, Input::ConnectedText);
    let key = SigningKey::from_bytes(&[1; 32]);
    let scope = Scope::pair(
        key.verifying_key().to_bytes(),
        SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes(),
    );
    let line = |size: usize| {
        json!({"op":"submit","chat":SAFE_CHAT,"id":"m1","ts":123,
        "text":"x".repeat(size),"seq":7})
        .to_string()
    };
    // A 2-byte id, 8-byte timestamp and no extensions cost 175 record bytes.
    let limit = (lalia::MAX_ENVELOPE - 11) / 2 - 175;
    for (request, signed) in [(line(limit + 1), true), (line(5), false)] {
        let (view, sends) = if signed {
            sender.line_with_signer(request.as_bytes(), |post| scope.sign(&key, post))
        } else {
            sender.line(request.as_bytes())
        };
        assert_eq!(view["seq"], 7);
        assert!(view["error"].is_string());
        assert!(sends.is_empty());
        assert_eq!(sender.writes(), 0);
    }
    let (_, sends) = sender.line_with_signer(line(limit).as_bytes(), |post| scope.sign(&key, post));
    let [send]: [_; 1] = sends.try_into().unwrap();
    let wire = Wire::stored(send.post().unwrap()).unwrap();
    assert_eq!(
        serde_json::to_vec(&wire).unwrap().len(),
        lalia::MAX_ENVELOPE - 1
    );
    let mut receiver = open(&dir, "b", "a");
    quiet(&mut receiver, Input::ConnectedText);
    assert_eq!(receiver.receive_safe(wire).unwrap(), (Ack::ACCEPTED, true));
    assert_eq!(
        receiver.safe_posts().next().unwrap().message().text.len(),
        limit
    );
}

#[test]
fn ordinary_channels_dms_and_rich_work_wait_through_restart_and_resume_intact() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, "a", "b");
    quiet(&mut a, submit("dm", "root"));
    quiet(&mut a, submit("#dev", "root"));
    quiet(&mut a, submit(SAFE_CHAT, "root"));
    let mut reply = post("dm", "reply");
    reply.reply = Some("root".into());
    quiet(
        &mut a,
        Input::Submit {
            message: reply.clone(),
        },
    );
    let offers = [("dm", "file", "report")];
    assert!(
        a.post_attachments(offers.into_iter(), 42)
            .unwrap()
            .is_empty()
    );
    let root = only(&mut a, Input::ConnectedText);
    assert_eq!(root.post(), Some(&post(SAFE_CHAT, "root")));
    quiet(&mut a, Input::ConnectedText);
    for chat in ["dm", "#dev"] {
        assert!(a.apply(submit(chat, "new")).is_err());
        let request = json!({"op":"submit","chat":chat,"id":"m","text":"private","seq":4});
        let (view, sends) = a.line(request.to_string().as_bytes());
        assert!(sends.is_empty());
        assert_eq!(view["seq"], 4);
        assert!(view["error"].is_string());
        deferred(&mut a, Frame::Post(post(chat, "remote")));
    }
    quiet(
        &mut a,
        Input::Handoff {
            send: root,
            response: None,
        },
    );
    let retry = only(
        &mut a,
        command(json!({"op":"retry","chat":SAFE_CHAT,"id":"root"})),
    );
    assert_eq!(retry.attempt, 2);
    quiet(&mut a, accepted(retry));
    quiet(&mut a, preview("dm"));
    quiet(&mut a, react("dm"));
    quiet(&mut a, edit("dm", 0, "local draft"));
    quiet(&mut a, select("dm", 1));
    let snapshot = a.snapshot(None, None);
    for i in [0, 1, 3, 4] {
        assert_eq!(snapshot["rows"][i]["status"], "queued");
        assert_eq!(snapshot["rows"][i]["attempt"], 0);
    }
    assert_eq!(snapshot["docs"][0]["text"], "local draft");
    assert_eq!(snapshot["docs"][0]["pending"], true);
    let mut missing = json!({"files":[{"chat":"dm","sender":text::endpoint("a"),"id":"missing","outgoing":true}]});
    a.link_attachments(&mut missing);
    assert!(missing["file_error"].is_null());
    drop(a);
    let mut a = open(&dir, "a", "b");
    assert!(!a.online());
    quiet(&mut a, Input::ConnectedText);
    quiet(&mut a, select("dm", 1));
    quiet(&mut a, Input::Disconnected);
    let sends = a.apply(Input::Connected).unwrap();
    a.link_attachments(&mut missing);
    assert_eq!(missing["file_error"], "file_post_failed");
    let mut b = open(&dir, "b", "a");
    quiet(&mut b, Input::ConnectedText);
    let mut frames = vec![];
    for send in sends {
        assert_eq!(send.attempt, 1);
        frames.push(send.frame.clone());
        frames.extend(
            a.apply(accepted(send))
                .unwrap()
                .into_iter()
                .map(|s| s.frame),
        );
    }
    assert_eq!(frames.len(), 8);
    assert!(frames.contains(&Frame::Post(post("dm", "root"))));
    assert!(frames.contains(&Frame::Post(post("#dev", "root"))));
    assert!(frames.contains(&Frame::Post(reply)));
    assert!(frames.iter().any(
        |f| matches!(f, Frame::Post(m) if m.extensions.get("lalia_file_id") == Some(&json!("file")))
    ));
    assert!(frames.iter().any(|f| matches!(f, Frame::Selection { .. })));
    assert!(frames.iter().any(|f| matches!(f, Frame::Note { .. })));
    assert!(frames.iter().any(|f| matches!(f, Frame::Preview { .. })));
    assert!(frames.iter().any(|f| matches!(f, Frame::Reaction { .. })));
    let rich: Vec<_> = frames
        .iter()
        .filter(|f| !matches!(f, Frame::Post(_)))
        .cloned()
        .collect();
    for frame in frames {
        deferred(&mut b, frame);
    }
    quiet(&mut b, Input::Connected);
    for frame in rich {
        let mut wire = json!(frame);
        wire.as_object_mut().unwrap().values_mut().next().unwrap()["chat"] = json!(SAFE_CHAT);
        deferred(&mut b, serde_json::from_value(wire).unwrap());
    }
    assert_eq!(b.writes(), 0);
}

#[test]
fn text_progress_cannot_wake_or_consume_deferred_rich_work() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, "a", "b");
    quiet(&mut a, Input::Connected);
    let root = only(&mut a, submit("dm", "root"));
    quiet(&mut a, accepted(root));
    let pending = [preview("dm"), react("dm"), edit("dm", 0, "mine")].map(|input| {
        let send = only(&mut a, input);
        quiet(
            &mut a,
            Input::Handoff {
                send: send.clone(),
                response: Some(Ack::Deferred {
                    reason: "waiting".into(),
                }),
            },
        );
        send.frame
    });
    quiet(&mut a, Input::ConnectedText);
    let text = only(&mut a, submit(SAFE_CHAT, "root"));
    quiet(&mut a, accepted(text));
    let resumed = a.apply(Input::Connected).unwrap();
    assert_eq!(resumed.len(), pending.len());
    for frame in pending {
        let send = resumed.iter().find(|s| s.frame == frame).unwrap();
        if matches!(frame, Frame::Preview { .. }) {
            assert_eq!(send.attempt, 2);
        }
    }
}

#[test]
fn late_handoffs_use_the_original_receipt_policy_and_the_current_send_policy() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(&dir, "a", "b");
    quiet(&mut a, Input::Connected);
    let old = only(&mut a, submit("dm", "root"));
    quiet(&mut a, preview("dm"));
    quiet(&mut a, react("dm"));
    let first = only(&mut a, edit("dm", 0, "first"));
    quiet(&mut a, edit("dm", 1, "second"));
    let mut reply = post("dm", "reply");
    reply.reply = Some("root".into());
    quiet(&mut a, Input::Submit { message: reply });
    quiet(&mut a, Input::ConnectedText);
    quiet(&mut a, accepted(old));
    quiet(&mut a, accepted(first));
    let safe = only(&mut a, submit(SAFE_CHAT, "safe"));
    let resumed = a.apply(Input::Connected).unwrap();
    assert_eq!(resumed.len(), 5);
    assert!(
        resumed
            .iter()
            .any(|s| matches!(s.frame, Frame::Note { .. }) && s.attempt == 2)
    );
    let child = resumed
        .into_iter()
        .find(|s| s.post().is_some_and(|m| m.id == "reply"))
        .unwrap();
    quiet(
        &mut a,
        Input::Handoff {
            send: child,
            response: None,
        },
    );
    quiet(&mut a, accepted(safe));
    let snapshot = a.snapshot(None, None);
    assert_eq!(snapshot["rows"][0]["status"], "delivered");
    assert_eq!(snapshot["rows"][2]["status"], "sent");
    assert_eq!(snapshot["rows"][2]["history"], false);
    quiet(&mut a, Input::ConnectedText);
    let mut crossing = post("dm", "other");
    crossing.reply = Some(format!("{}:reply", text::endpoint("a")));
    deferred(&mut a, Frame::Post(crossing));
    quiet(
        &mut a,
        command(json!({"op":"retry","chat":"dm","id":"reply"})),
    );
    assert_eq!(a.snapshot(None, None)["rows"][1]["attempt"], 1);
    assert!(
        a.apply(Input::Connected)
            .unwrap()
            .iter()
            .any(|s| s.attempt == 2 && s.post().is_some_and(|m| m.id == "reply"))
    );
}
