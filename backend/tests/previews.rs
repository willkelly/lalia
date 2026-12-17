use lalia::{Ack, Frame, Input, MAX_ENVELOPE, Peer, Send, driver::Driver};
use serde_json::{Value, json};

fn post(id: &str) -> Value {
    json!({"op":"submit","chat":"#dev","id":id,"text":"See https://example.org/"})
}

fn preview(id: &str) -> Value {
    json!({"op":"preview","chat":"#dev","id":id,"url":"https://example.org/",
        "title":"Example","description":"A site","seq":42})
}

fn command(driver: &mut Driver, command: Value) -> Vec<Send> {
    let (snapshot, sends) = driver.line(command.to_string().as_bytes());
    assert_eq!(snapshot["error"], Value::Null, "{snapshot}");
    sends
}

fn rows(driver: &mut Driver) -> Value {
    driver.snapshot(None, None)["rows"].take()
}

fn answer(driver: &mut Driver, send: Send, response: Ack) -> Vec<Send> {
    driver
        .apply(Input::Handoff {
            send,
            response: Some(response),
        })
        .unwrap()
}

#[test]
fn simulator_checks_exact_text_scheme_and_utf8_bounds_without_sending_metadata() {
    let mut driver = Driver::default();
    let mut link = preview("1");
    let url = format!("HtTpS://{}", "é".repeat(2044));
    link["url"] = json!(url);
    link["title"] = json!("é".repeat(512));
    link["description"] = json!("é".repeat(1024));
    let mut incoming = post("1");
    incoming["op"] = json!("incoming");
    incoming["author"] = json!("mira");
    incoming["text"] = json!(format!("ftp://example.org/ http://site {url}x ({url})."));
    assert!(command(&mut driver, incoming).is_empty());
    let before = rows(&mut driver);
    assert!(before[0].get("preview").is_none());
    for (field, value) in [
        ("url", "ftp://example.org/".into()),
        ("url", "HTTP://site".into()),
        ("url", format!("{url}x")),
        ("title", "  ".into()),
        ("title", format!("{}x", "é".repeat(512))),
        ("description", format!("{}x", "é".repeat(1024))),
        ("id", "missing".into()),
    ] {
        let mut bad = link.clone();
        bad[field] = json!(value);
        let (snapshot, sends) = driver.line(bad.to_string().as_bytes());
        assert!(snapshot["error"].is_string(), "{field}");
        assert_eq!(snapshot["rows"], before);
        assert!(sends.is_empty());
    }
    assert!(command(&mut driver, link.clone()).is_empty());
    assert!(command(&mut driver, json!({"op":"online","value":true})).is_empty());
    assert_eq!(rows(&mut driver)[0]["preview"]["title"], link["title"]);
    assert_eq!(command(&mut driver, post("2")).len(), 1);
    assert!(command(&mut driver, preview("2")).is_empty());
    assert_eq!(rows(&mut driver)[1]["status"], "sending");
}

#[test]
fn previews_accept_exactly_the_shared_link_tokens() {
    use std::collections::BTreeSet;

    #[derive(serde::Deserialize)]
    struct Example {
        text: String,
        tokens: BTreeSet<String>,
    }

    let examples: Vec<Example> =
        serde_json::from_str(include_str!("../../doc/vectors/links.json")).unwrap();
    assert!(!examples.is_empty());
    for Example { text, tokens } in examples {
        let mut message = post("1");
        message["text"] = json!(text);
        let (state, _) = lalia::State::default()
            .step(serde_json::from_value(message).unwrap())
            .unwrap();
        // Try every possible HTTP(S) substring against the same bare post,
        // including prefixes, nested links and trailing punctuation.
        let mut accepted = BTreeSet::new();
        let mut link = preview("1");
        for (start, _) in text.match_indices(['h', 'H']) {
            let rest = &text[start..];
            for (i, c) in rest.char_indices() {
                let url = &rest[..i + c.len_utf8()];
                link["url"] = json!(url);
                let input = serde_json::from_value(link.clone()).unwrap();
                if state.step(input).is_ok() {
                    accepted.insert(url.to_owned());
                }
            }
        }
        assert_eq!(accepted, tokens, "{text:?}");
    }
}

#[test]
fn only_complete_visible_link_tokens_can_claim_a_preview() {
    let mut driver = Driver::default();
    let mut message = post("1");
    message["text"] = json!(
        "https://example.org.evil/ https://other.org/?url=https://example.org/ \
         https:///path https://me@host https://host:65536 https://host\\path \
         [HtTpS://[::1]:80/wiki/Test_(foo)]."
    );
    command(&mut driver, message);
    let mut link = preview("1");
    for url in [
        "https://example.org",
        "https://example.org/",
        "https:///path",
        "https://me@host",
        "https://host:65536",
        "https://host\\path",
        "HtTpS://[::1]:80/wiki/Test_(foo",
        "HtTpS://[::1]:80/wiki/Test_(foo)].",
    ] {
        link["url"] = json!(url);
        let (snapshot, sends) = driver.line(link.to_string().as_bytes());
        assert!(snapshot["error"].is_string(), "{url}");
        assert!(snapshot["rows"][0].get("preview").is_none());
        assert!(sends.is_empty());
    }
    link["url"] = json!("HtTpS://[::1]:80/wiki/Test_(foo)");
    assert!(command(&mut driver, link).is_empty());
}

#[test]
fn a_large_post_id_cannot_queue_an_unsendable_preview() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    let id = "x".repeat(MAX_ENVELOPE - 256);
    assert!(command(&mut a, post(&id)).is_empty());
    let mut link = preview(&id);
    link["description"] = json!("x".repeat(256));
    let (snapshot, sends) = a.line(link.to_string().as_bytes());
    assert!(snapshot["error"].is_string());
    assert!(snapshot["rows"][0].get("preview").is_none());
    assert!(sends.is_empty());
}

#[test]
fn offline_preview_waits_for_post_and_replays_only_until_durable_ack() {
    let dir = tempfile::tempdir().unwrap();
    let alice =
        || Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    let bob = || Driver::paired(&dir.path().join("b"), Peer::new("b".into(), "a".into())).unwrap();
    let mut a = alice();
    assert!(command(&mut a, post("1")).is_empty());
    assert!(command(&mut a, preview("1")).is_empty());
    drop(a);
    let mut a = alice();
    let [send] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    assert_eq!(
        json!(send.frame),
        json!({"chat":"#dev","id":"1","text":"See https://example.org/",
        "reply":null,"ts":null})
    );
    let mut b = bob();
    b.apply(Input::Connected).unwrap();
    let ack = b.receive_frame(send.frame.clone()).unwrap();
    let [first] = answer(&mut a, send.clone(), ack.clone())
        .try_into()
        .unwrap();
    assert!(answer(&mut a, send, ack).is_empty());
    assert!(command(&mut a, post("1")).is_empty());
    assert!(command(&mut a, preview("1")).is_empty());
    let wire = json!(first.frame);
    assert_eq!(
        wire,
        json!({"preview":{"chat":"#dev","id":"1","url":"https://example.org/",
        "title":"Example","description":"A site"}})
    );
    assert_eq!(
        b.receive_frame(serde_json::from_value(wire).unwrap())
            .unwrap(),
        Ack::ACCEPTED
    );
    drop((a, b)); // Lose the acknowledgment, after the receiver saved the preview.

    let mut a = alice();
    let mut b = bob();
    assert!(b.apply(Input::Connected).unwrap().is_empty());
    let [retry] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    assert_eq!(retry.frame, first.frame);
    let ack = b.receive_frame(retry.frame.clone()).unwrap();
    assert_eq!(ack, Ack::ACCEPTED);
    assert_eq!(b.writes(), 0);
    assert!(answer(&mut a, retry, ack).is_empty());
    let metadata = json!({"url":"https://example.org/","title":"Example","description":"A site"});
    assert_eq!(rows(&mut b)[0]["preview"], metadata);
    assert_eq!(rows(&mut a)[0]["preview"], metadata);
    drop(a);
    let mut a = alice();
    assert!(a.apply(Input::Connected).unwrap().is_empty());
    assert!(command(&mut a, preview("1")).is_empty());
    assert_eq!(a.writes(), 0);
}

#[test]
fn a_late_preview_stays_in_extra_only_on_the_sender_until_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    let mut b = Driver::paired(&dir.path().join("b"), Peer::new("b".into(), "a".into())).unwrap();
    for driver in [&mut a, &mut b] {
        driver.apply(Input::Connected).unwrap();
        command(driver, json!({"op":"snapshot","limit":1}));
    }
    for id in ["old", "new"] {
        let [send] = command(&mut a, post(id)).try_into().unwrap();
        let ack = b.receive_frame(send.frame.clone()).unwrap();
        assert!(answer(&mut a, send, ack).is_empty());
        for driver in [&mut a, &mut b] {
            let view = driver.snapshot(None, None);
            assert_eq!(view["extra"], json!([]));
            assert!(view["rows"][0].get("preview").is_none());
        }
    }

    let (view, sends) = a.line(preview("old").to_string().as_bytes());
    assert!(view["error"].is_null(), "{view}");
    let [send] = sends.try_into().unwrap();
    assert!(matches!(send.frame, Frame::Preview { .. }));
    assert_eq!(view["rows"][0]["id"], "new");
    let old = &view["extra"][0];
    assert_eq!(old["id"], "old");
    assert_eq!(old["index"], 0);
    assert_eq!(old["status"], "sent");
    assert_eq!(old["preview"]["title"], "Example");
    // The command response consumed the change. Only the outstanding
    // preview can keep this already confirmed post in the next snapshot.
    assert_eq!(a.snapshot(None, None)["extra"], json!([old]));

    a.apply(Input::Disconnected).unwrap();
    assert_eq!(a.snapshot(None, None)["extra"], json!([old]));
    let [retry] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    assert_eq!(retry.frame, send.frame);
    let (ack, changed) = b.receive_update(retry.frame).unwrap();
    assert_eq!(ack, Ack::ACCEPTED);
    assert!(changed);
    // An error response consumes a one-shot update just like a notice.
    let (received, _) =
        b.line(br##"{"op":"snapshot","chat":"#dev","limit":1,"before":"missing","seq":7}"##);
    assert_eq!(received["seq"], 7);
    assert!(received["error"].is_string());
    assert_eq!(received["rows"][0]["id"], "a:new");
    assert_eq!(received["extra"][0]["id"], "a:old");
    assert_eq!(received["extra"][0]["index"], 0);
    assert_eq!(received["extra"][0]["preview"], old["preview"]);
    assert_eq!(b.snapshot(None, None)["extra"], json!([]));

    // The reply was lost; replay is acknowledged without another change.
    a.apply(Input::Disconnected).unwrap();
    let [last] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    assert_eq!(
        b.receive_update(last.frame.clone()).unwrap(),
        (ack.clone(), false)
    );
    assert_eq!(b.snapshot(None, None)["extra"], json!([]));
    assert!(answer(&mut a, last, ack).is_empty());
    a.snapshot(None, None); // Consume the handoff notification.
    assert_eq!(a.snapshot(None, None)["extra"], json!([]));
}

#[test]
fn simulator_reports_an_out_of_window_preview_once() {
    let mut driver = Driver::default();
    command(&mut driver, json!({"op":"snapshot","limit":1}));
    for id in ["old", "new"] {
        let mut incoming = post(id);
        incoming["op"] = json!("incoming");
        incoming["author"] = json!("mira");
        command(&mut driver, incoming);
    }
    let (view, sends) = driver.line(preview("old").to_string().as_bytes());
    assert!(view["error"].is_null(), "{view}");
    assert!(sends.is_empty());
    assert_eq!(view["rows"][0]["id"], "new");
    assert_eq!(view["extra"][0]["id"], "old");
    assert_eq!(view["extra"][0]["preview"]["title"], "Example");
    assert_eq!(driver.snapshot(None, None)["extra"], json!([]));
}

#[test]
fn only_the_authenticated_author_can_set_the_first_preview() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Driver::paired(&dir.path().join("b"), Peer::new("b".into(), "a".into())).unwrap();
    b.apply(Input::Connected).unwrap();
    let [send] = command(&mut b, post("1")).try_into().unwrap();
    // Both authors chose "1" and posted the same link.
    let mut link = preview("1");
    let receive = |b: &mut Driver, data: &Value| {
        let frame: Frame = serde_json::from_value(json!({"preview":data})).unwrap();
        b.receive_frame(frame).unwrap()
    };
    assert!(matches!(receive(&mut b, &link), Ack::Rejected { .. }));
    assert_eq!(b.receive_frame(send.frame).unwrap(), Ack::ACCEPTED);
    link["id"] = json!("a:1");
    assert!(b.line(link.to_string().as_bytes()).0["error"].is_string());
    link["id"] = json!("b:1");
    assert!(matches!(receive(&mut b, &link), Ack::Rejected { .. }));
    link["id"] = json!("1");
    link["url"] = json!("https://example.org");
    assert!(matches!(receive(&mut b, &link), Ack::Rejected { .. }));
    link["url"] = json!("https://other.org/");
    assert!(matches!(receive(&mut b, &link), Ack::Rejected { .. }));
    link = preview("1");
    link["title"] = json!("é".repeat(513));
    assert!(matches!(receive(&mut b, &link), Ack::Rejected { .. }));
    assert_eq!(receive(&mut b, &preview("1")), Ack::ACCEPTED);
    let before = rows(&mut b);
    assert!(before[0].get("preview").is_none());
    assert_eq!(before[1]["id"], "a:1");
    assert_eq!(before[1]["preview"]["title"], "Example");
    link["title"] = json!("Changed");
    assert!(matches!(receive(&mut b, &link), Ack::Rejected { .. }));
    assert!(command(&mut b, preview("1")).is_empty());
    assert!(b.line(link.to_string().as_bytes()).0["error"].is_string());
    let after = rows(&mut b);
    assert_eq!(after[1], before[1]);
    assert_eq!(after[0]["preview"], before[1]["preview"]);
}

#[test]
fn a_qualified_id_alone_does_not_prove_authorship() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b");
    let mut simulated = Driver::open(&path).unwrap();
    let mut incoming = post("a:1");
    incoming["op"] = json!("incoming");
    incoming["author"] = json!("other");
    command(&mut simulated, incoming);
    drop(simulated);
    let mut b = Driver::paired(&path, Peer::new("b".into(), "a".into())).unwrap();
    b.apply(Input::Connected).unwrap();
    let frame = serde_json::from_value(json!({"preview":preview("1")})).unwrap();
    assert!(matches!(
        b.receive_frame(frame).unwrap(),
        Ack::Rejected { .. }
    ));
    assert!(rows(&mut b)[0].get("preview").is_none());
}

#[test]
fn peer_preview_extensions_survive_restart_and_participate_in_replay() {
    let dir = tempfile::tempdir().unwrap();
    let bob = || Driver::paired(&dir.path().join("b"), Peer::new("b".into(), "a".into())).unwrap();
    let mut b = bob();
    b.apply(Input::Connected).unwrap();
    let message = serde_json::from_value(post("1")).unwrap();
    assert_eq!(b.receive(message).unwrap(), Ack::ACCEPTED);
    let mut wire = json!({"preview":{"chat":"#dev","id":"1","url":"https://example.org/",
        "title":"Example","description":"A site","pending":{"future":[1,2]}}});
    let frame: Frame = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(json!(frame), wire);
    let mut unknown_wrapper = wire.clone();
    unknown_wrapper["future"] = json!(true);
    assert_eq!(
        serde_json::from_value::<Frame>(unknown_wrapper).unwrap(),
        frame
    );
    assert_eq!(b.receive_frame(frame.clone()).unwrap(), Ack::ACCEPTED);
    drop(b);
    let mut b = bob();
    assert!(b.apply(Input::Connected).unwrap().is_empty());
    assert_eq!(b.receive_frame(frame).unwrap(), Ack::ACCEPTED);
    wire["preview"]["pending"]["future"] = json!(false);
    assert!(matches!(
        b.receive_frame(serde_json::from_value(wire).unwrap())
            .unwrap(),
        Ack::Rejected { .. }
    ));
    assert_eq!(b.writes(), 0);
    assert!(rows(&mut b)[0]["preview"].get("pending").is_none());
}

#[test]
fn deferred_and_unanswered_previews_retry_once_per_progress() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    a.apply(Input::Connected).unwrap();
    let [post1] = command(&mut a, post("1")).try_into().unwrap();
    assert!(command(&mut a, preview("1")).is_empty());
    let [first] = answer(&mut a, post1, Ack::ACCEPTED).try_into().unwrap();
    let deferred = Ack::Deferred {
        reason: "busy".into(),
    };
    assert!(answer(&mut a, first.clone(), deferred.clone()).is_empty());
    let [post2] = command(&mut a, post("2")).try_into().unwrap();
    let [second] = answer(&mut a, post2.clone(), Ack::ACCEPTED)
        .try_into()
        .unwrap();
    assert_eq!(second.frame, first.frame);
    assert!(second.attempt > first.attempt);
    assert!(answer(&mut a, first.clone(), deferred).is_empty());
    // Only a late refusal is inconclusive. A late acceptance would end
    // this scenario before we could test the unanswered second attempt.
    let stale = Ack::Rejected {
        reason: "late".into(),
    };
    assert!(answer(&mut a, first.clone(), stale).is_empty());
    assert!(answer(&mut a, post2, Ack::ACCEPTED).is_empty());
    assert!(
        a.apply(Input::Handoff {
            send: second,
            response: None
        })
        .unwrap()
        .is_empty()
    );
    let [reaction] = command(
        &mut a,
        json!({"op":"react","chat":"#dev","msg":"2",
        "emoji":"👍","want":true,"opid":"r"}),
    )
    .try_into()
    .unwrap();
    let [third] = answer(&mut a, reaction, Ack::ACCEPTED).try_into().unwrap();
    assert_eq!(third.frame, first.frame);
    assert!(answer(&mut a, third, Ack::ACCEPTED).is_empty());
    a.apply(Input::Disconnected).unwrap();
    assert!(a.apply(Input::Connected).unwrap().is_empty());
}

#[test]
fn an_earlier_success_settles_the_same_preview_during_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    a.apply(Input::Connected).unwrap();
    let [post] = command(&mut a, post("1")).try_into().unwrap();
    command(&mut a, preview("1"));
    let [first] = answer(&mut a, post, Ack::ACCEPTED).try_into().unwrap();
    a.apply(Input::Disconnected).unwrap();
    let [retry] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    assert!(answer(&mut a, first, Ack::ACCEPTED).is_empty());
    assert!(
        answer(
            &mut a,
            retry,
            Ack::Deferred {
                reason: "offline".into()
            }
        )
        .is_empty()
    );
    a.apply(Input::Disconnected).unwrap();
    assert!(a.apply(Input::Connected).unwrap().is_empty());
}

#[test]
fn late_preview_has_independent_attempts_and_refusal_never_changes_the_post() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    a.apply(Input::Connected).unwrap();
    let [send] = command(&mut a, post("1")).try_into().unwrap();
    assert!(answer(&mut a, send, Ack::ACCEPTED).is_empty());
    let mut expected = rows(&mut a);
    let [first] = command(&mut a, preview("1")).try_into().unwrap();
    assert!(matches!(first.frame, Frame::Preview { .. }));
    expected[0]["preview"] =
        json!({"url":"https://example.org/","title":"Example","description":"A site"});
    let refused = Ack::Rejected {
        reason: "unsupported".into(),
    };
    a.apply(Input::Disconnected).unwrap();
    let [second] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    assert!(answer(&mut a, first, refused.clone()).is_empty());
    let deferred = Ack::Deferred {
        reason: "offline".into(),
    };
    assert!(answer(&mut a, second, deferred).is_empty());
    a.apply(Input::Disconnected).unwrap();
    let [current] = a.apply(Input::Connected).unwrap().try_into().unwrap();
    assert!(answer(&mut a, current, refused.clone()).is_empty());
    assert!(command(&mut a, preview("1")).is_empty());
    a.apply(Input::Disconnected).unwrap();
    assert!(a.apply(Input::Connected).unwrap().is_empty());
    assert_eq!(rows(&mut a), expected);

    let [send] = command(&mut a, post("2")).try_into().unwrap();
    assert!(command(&mut a, preview("2")).is_empty());
    assert!(answer(&mut a, send, refused).is_empty());
    a.apply(Input::Disconnected).unwrap();
    assert!(a.apply(Input::Connected).unwrap().is_empty());
    assert_eq!(rows(&mut a)[1]["status"], "rejected");
}
