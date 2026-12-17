use hegel::{TestCase, generators as gs};
use lalia::{Ack, Input, Peer, directory, driver::Driver};
use serde_json::{Value, json};

fn candidate(slot: u8) -> String {
    let mut bytes = Vec::new();
    if slot != 0 {
        bytes.extend([0, slot]);
    }
    bytes.extend(b"same");
    format!("file-{}", blake3::hash(&bytes))
}

fn legacy(driver: &mut Driver, slot: u8) {
    // Before the namespace was reserved, a plain submit could occupy it.
    let post = json!({"op":"submit","chat":"#dev","id":candidate(slot),"text":"legacy"});
    driver.apply(serde_json::from_value(post).unwrap()).unwrap();
}

fn view(driver: &mut Driver, cards: &Value) -> Value {
    let mut snapshot = driver.snapshot(None, None);
    snapshot["files"] = cards.clone();
    driver.link_attachments(&mut snapshot);
    snapshot
}

#[hegel::test]
fn same_offer_id_in_both_directions_and_chats_survives_rebuild(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        let peer = Peer::new("a".into(), "b".into())
            .with_chats(directory().take(3).collect())
            .unwrap();
        Driver::paired(&dir.path().join("chat"), peer).unwrap()
    };
    let mut driver = open();
    let collisions = tc.draw(gs::integers::<u8>().min_value(1).max_value(8));
    for slot in 0..collisions {
        legacy(&mut driver, slot);
    }
    driver.apply(Input::Connected).unwrap();
    let offers = [("#dev", "same", "one"), ("#general", "same", "two")];
    let sends = driver.post_attachments(offers.into_iter(), 10).unwrap();
    assert_eq!(sends.len(), 2);
    let mut cards = vec![];
    for i in tc.draw(gs::permutations(&[0usize, 1])) {
        let mut post = sends[i].post().unwrap().clone();
        let (chat, _, _) = offers[i];
        let id = candidate(if i == 0 { collisions } else { 0 });
        assert_eq!(post.id, id);
        assert_eq!(post.chat, chat);
        // The other author picked exactly the same wire ID, without
        // sending us any of their unrelated legacy posts.
        post.ts = Some(20);
        post.extensions.insert("sender".into(), json!("a"));
        assert_eq!(driver.receive(post.clone()).unwrap(), Ack::ACCEPTED);
        assert_eq!(driver.receive(post).unwrap(), Ack::ACCEPTED);
        cards.push(json!({"chat":chat,"sender":"a","id":"same","outgoing":true}));
        cards.push(json!({"chat":chat,"sender":"b","id":"same","outgoing":false}));
        let partial = view(&mut driver, &json!(cards));
        assert!(partial["file_error"].is_null());
        let pair = &partial["files"].as_array().unwrap()[cards.len() - 2..];
        assert_eq!(pair[0]["post_id"], id);
        assert_eq!(pair[0]["ts"], 10);
        assert_eq!(pair[1]["post_id"], format!("b:{id}"));
        assert_eq!(pair[1]["ts"], 20);
    }
    // A later claim via another valid slot must not move the previous link.
    let duplicate = json!({"chat":"#dev","id":candidate(0),"text":"duplicate",
                           "lalia_file_id":"same","ts":30});
    let duplicate = serde_json::from_value(duplicate).unwrap();
    assert_eq!(driver.receive(duplicate).unwrap(), Ack::ACCEPTED);
    driver.apply(Input::Disconnected).unwrap();
    let cards = json!(cards);
    let incremental = view(&mut driver, &cards);
    let rows = incremental["rows"].as_array().unwrap();
    assert_eq!(rows.len(), usize::from(collisions) + 5);
    for row in rows {
        if row["text"] == "legacy" || row["text"] == "duplicate" {
            assert!(row.get("file").is_none());
        } else {
            let sender = if row["author"] == "will" { "a" } else { "b" };
            assert_eq!(row["file"], json!({"sender":sender,"id":"same"}));
        }
    }
    drop(driver);
    let mut driver = open();
    let rebuilt = view(&mut driver, &cards);
    assert_eq!(rebuilt["files"], incremental["files"]);
    assert_eq!(rebuilt["rows"], incremental["rows"]);
    let replay = driver.post_attachments(offers.into_iter(), 99).unwrap();
    assert!(replay.is_empty());
    assert_eq!(driver.writes(), 0);
}

#[test]
fn a_remote_legacy_collision_refuses_the_post_without_allocating_a_new_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Driver::paired(&dir.path().join("a"), Peer::new("a".into(), "b".into())).unwrap();
    let mut b = Driver::paired(&dir.path().join("b"), Peer::new("b".into(), "a".into())).unwrap();
    a.apply(Input::Connected).unwrap();
    b.apply(Input::Connected).unwrap();
    let offer = [("#dev", "same", "one")];
    let [send] = a
        .post_attachments(offer.into_iter(), 10)
        .unwrap()
        .try_into()
        .unwrap();
    let mut legacy = send.post().unwrap().clone();
    legacy.extensions.clear();
    assert_eq!(b.receive(legacy).unwrap(), Ack::ACCEPTED);
    let response = b.receive_frame(send.frame.clone()).unwrap();
    a.apply(Input::Handoff {
        send,
        response: Some(response),
    })
    .unwrap();
    assert!(
        a.post_attachments(offer.into_iter(), 20)
            .unwrap()
            .is_empty()
    );
    let card = json!([{"chat":"#dev","sender":"a","id":"same","outgoing":true}]);
    let snapshot = view(&mut a, &card);
    assert_eq!(snapshot["files"][0]["post_rejected"], true);
    assert_eq!(snapshot["files"][0]["post_id"], candidate(0));
    assert_eq!(snapshot["files"][0]["ts"], 10);
    assert!(snapshot["file_error"].is_null());
}

#[test]
fn failed_repair_publishes_no_links_and_retries_the_whole_batch() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let moved = dir.path().join("unavailable");
    std::fs::create_dir(&profile).unwrap();
    let mut driver =
        Driver::paired(&profile.join("chat"), Peer::new("a".into(), "b".into())).unwrap();
    legacy(&mut driver, 0);
    driver.apply(Input::Connected).unwrap();
    let offers = [("#dev", "same", "one"), ("#dev", "other", "two")];
    let cards = json!([
        {"chat":"#dev","sender":"a","id":"same","outgoing":true},
        {"chat":"#dev","sender":"a","id":"other","outgoing":true},
    ]);
    let writes = driver.writes();
    std::fs::rename(&profile, &moved).unwrap();
    assert!(driver.post_attachments(offers.into_iter(), 10).is_err());
    let failed = view(&mut driver, &cards);
    assert_eq!(driver.writes(), writes);
    assert_eq!(failed["files"], cards);
    assert_eq!(failed["file_error"], "file_post_failed");
    assert_eq!(failed["rows"].as_array().unwrap().len(), 1);
    std::fs::rename(&moved, &profile).unwrap();
    let sends = driver.post_attachments(offers.into_iter(), 20).unwrap();
    assert_eq!(sends.len(), 2);
    assert_eq!(driver.writes(), writes + 1);
    let repaired = view(&mut driver, &cards);
    assert!(repaired["file_error"].is_null());
    assert_eq!(repaired["files"][0]["post_id"], candidate(1));
    for card in repaired["files"].as_array().unwrap() {
        assert_eq!(card["ts"], 20);
    }
}

#[test]
fn simulator_reports_rejection_only_for_the_primary_link() {
    let mut driver = Driver::default();
    driver.apply(Input::Online { value: true }).unwrap();
    for slot in [1, 0] {
        let message = serde_json::from_value(json!({
            "chat":"#dev","id":candidate(slot),"text":"local",
            "lalia_file_id":"same","sender":"other"
        }))
        .unwrap();
        driver.apply(Input::Submit { message }).unwrap();
    }
    driver
        .apply(Input::Reject {
            chat: "#dev".into(),
            id: candidate(0),
            attempt: 1,
            reason: "simulated".into(),
        })
        .unwrap();
    let cards = json!([{"chat":"#dev","sender":"will","id":"same","outgoing":true}]);
    let snapshot = view(&mut driver, &cards);
    assert_eq!(snapshot["files"][0]["post_id"], candidate(0));
    assert_eq!(snapshot["files"][0]["post_rejected"], true);
    assert!(snapshot["rows"][0].get("file").is_none());
    assert_eq!(snapshot["rows"][1]["file"]["sender"], "will");
    assert_eq!(snapshot["rows"][1]["status"], "rejected");
    assert!(snapshot["file_error"].is_null());
}

#[hegel::test]
fn a_late_receipt_clears_only_its_own_card_even_after_withdrawal(tc: TestCase) {
    let mut sim = lalia::simulator::Simulator::default();
    let mut run = |cmd: Value| {
        let reply = sim.line(cmd.to_string().as_bytes());
        assert!(reply["error"].is_null(), "{cmd}: {reply}");
        assert!(reply["file_error"].is_null());
        reply
    };
    run(json!({"op":"online","value":true}));
    let mut posts = vec![];
    for id in ["a", "b"] {
        let view = run(json!({"op":"file_offer","sender":"will","id":id}));
        let card = view["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap();
        posts.push(card["post_id"].clone());
    }
    for i in tc.draw(gs::permutations(&[0usize, 1])) {
        run(json!({"op":"reject","chat":"#dev","id":posts[i],"attempt":1,"reason":"refused"}));
        run(json!({"op":"retry","chat":"#dev","id":posts[i]}));
    }
    let withdrawn = tc.draw(gs::sampled_from(&["a", "b"]));
    let view = run(
        json!({"op":"file","action":{"op":"revoke","chat":"#dev","sender":"will","id":withdrawn}}),
    );
    assert_eq!(view["rows"].as_array().unwrap().len(), 2);
    for card in view["files"].as_array().unwrap() {
        assert_eq!(card["post_rejected"], true);
    }
    let accepted = &posts[usize::from(tc.draw(gs::booleans()))];
    let view = run(json!({"op":"receipt","chat":"#dev","id":accepted,"kind":"peer"}));
    let cards = view["files"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    for card in cards {
        assert_eq!(
            card.get("post_rejected"),
            (&card["post_id"] != accepted).then_some(&Value::Bool(true))
        );
    }
}

#[test]
fn exhausted_candidates_leave_only_the_affected_outgoing_card_unlinked() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver =
        Driver::paired(&dir.path().join("chat"), Peer::new("a".into(), "b".into())).unwrap();
    for slot in 0..=8 {
        legacy(&mut driver, slot);
    }
    driver.apply(Input::Connected).unwrap();
    let offers = [("#dev", "same", "one"), ("#dev", "other", "two")];
    let sends = driver.post_attachments(offers.into_iter(), 10).unwrap();
    assert_eq!(sends.len(), 1);
    let invalid = json!({"chat":"#dev","id":candidate(9),"text":"bad","lalia_file_id":"same"});
    let invalid = serde_json::from_value(invalid).unwrap();
    assert_eq!(driver.receive(invalid).unwrap(), Ack::ACCEPTED);
    let mut cards = json!([
        {"chat":"#dev","sender":"a","id":"other","outgoing":true},
        {"chat":"#dev","sender":"b","id":"same"}
    ]);
    let ok = view(&mut driver, &cards);
    assert!(ok["files"][0]["post_id"].is_string());
    assert!(ok["files"][1].get("post_id").is_none());
    assert!(ok["file_error"].is_null());
    cards.as_array_mut().unwrap().push(json!(
        {"chat":"#dev","sender":"a","id":"same","outgoing":true}
    ));
    for _ in 0..2 {
        let failed = view(&mut driver, &cards);
        assert!(failed["files"][2].get("post_id").is_none());
        assert_eq!(failed["file_error"], "file_post_failed");
    }
}

#[hegel::test]
fn rejection_keeps_the_link_until_and_after_late_acceptance(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let open =
        || Driver::paired(&dir.path().join("chat"), Peer::new("a".into(), "b".into())).unwrap();
    let mut driver = open();
    let slot = tc.draw(gs::integers::<u8>().max_value(8));
    for i in 0..slot {
        legacy(&mut driver, i);
    }
    driver.apply(Input::Connected).unwrap();
    let offer = [("#dev", "same", "one")];
    let sends = driver.post_attachments(offer.into_iter(), 10).unwrap();
    let [send] = sends.try_into().unwrap();
    let cards = json!([{"chat":"#dev","sender":"a","id":"same","outgoing":true}]);
    assert!(view(&mut driver, &cards)["file_error"].is_null());
    driver
        .apply(Input::Handoff {
            send: send.clone(),
            response: Some(Ack::Rejected {
                reason: "refused".into(),
            }),
        })
        .unwrap();
    let check = |driver: &mut Driver| {
        let replay = driver.post_attachments(offer.into_iter(), 12).unwrap();
        assert!(replay.is_empty());
        let request = json!({"op":"snapshot","chat":"#dev","limit":1,"after":candidate(slot)});
        let mut page = driver.line(request.to_string().as_bytes()).0;
        assert_eq!(page["rows"], json!([]));
        assert_eq!(page["extra"][usize::from(slot)]["reason"], "refused");
        page["files"] = cards.clone();
        page["file_error"] = json!("file_busy");
        driver.link_attachments(&mut page);
        assert_eq!(page["file_error"], "file_busy");
        assert_eq!(page["files"][0]["post_rejected"], true);
        let failed = view(driver, &cards);
        assert!(failed["file_error"].is_null());
        assert_eq!(failed["files"][0]["post_rejected"], true);
        assert_eq!(failed["files"][0]["post_id"], candidate(slot));
        assert_eq!(failed["files"][0]["ts"], 10);
        assert_eq!(
            failed["rows"].as_array().unwrap().len(),
            usize::from(slot) + 1
        );
    };
    check(&mut driver);
    drop(driver);
    let mut driver = open();
    check(&mut driver);
    assert_eq!(driver.writes(), 0);
    driver
        .apply(Input::Handoff {
            send,
            response: Some(Ack::ACCEPTED),
        })
        .unwrap();
    drop(driver);
    let saved = view(&mut open(), &cards);
    assert!(saved["file_error"].is_null());
    assert!(saved["files"][0].get("post_rejected").is_none());
    assert_eq!(saved["files"][0]["post_id"], candidate(slot));
}
