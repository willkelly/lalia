use hegel::{TestCase, generators as gs};
use lalia::{Ack, Frame, Input, Membership, Peer, driver::Driver};
use serde_json::{Value, json};

fn line(driver: &mut Driver, input: Value) -> Value {
    let (view, _) = driver.line(input.to_string().as_bytes());
    assert!(view["error"].is_null(), "{view}");
    view
}

fn receive(driver: &mut Driver, post: Value) {
    let message = serde_json::from_value(post).unwrap();
    assert_eq!(driver.receive(message).unwrap(), Ack::ACCEPTED);
}

#[hegel::test]
fn paging_back_while_new_posts_arrive_never_skips_or_repeats_a_row(tc: TestCase) {
    let mut driver = Driver::default();
    let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let mut view = line(&mut driver, json!({"op":"snapshot", "limit":limit}));
    let n = tc.draw(gs::integers::<usize>().max_value(24));
    for i in 0..n {
        view = line(
            &mut driver,
            json!({"op":"submit","chat":"#dev","text":"hi","id":i.to_string()}),
        );
        assert_eq!(view["rows"].as_array().unwrap().len(), limit.min(i + 1));
    }
    let mut total = n;
    let mut end = n;
    loop {
        assert_eq!(view["windows"]["#dev"]["total"], total);
        let rows = view["rows"].as_array().unwrap();
        let start = end - rows.len();
        assert_eq!(view["windows"]["#dev"]["start"], start);
        for (i, row) in (start..end).zip(rows) {
            assert_eq!(row["id"], i.to_string());
            assert_eq!(row["index"], i);
        }
        if start == 0 {
            break;
        }
        end = start;
        let tail = line(
            &mut driver,
            json!({"op":"submit","chat":"#dev","text":"new","id":total.to_string()}),
        );
        total += 1;
        assert_eq!(tail["windows"]["#dev"]["start"], total - limit);
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
        view = line(
            &mut driver,
            json!({"op":"snapshot","chat":"#dev","limit":count,"before":end.to_string()}),
        );
        assert_eq!(view["rows"].as_array().unwrap().len(), count.min(end));
    }
    let all = line(&mut driver, json!({"op":"snapshot"}));
    assert!(all.get("windows").is_none());
    assert_eq!(all["rows"].as_array().unwrap().len(), total);
}

#[hegel::test]
fn paired_pages_reveal_then_walk_forward_without_losing_updates(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let mut driver =
        Driver::paired(&dir.path().join("chat"), Peer::new("a".into(), "b".into())).unwrap();
    driver.apply(Input::Connected).unwrap();
    let n = tc.draw(gs::integers::<usize>().min_value(2).max_value(8));
    for i in 0..n {
        let post = json!({"chat":"#dev","id":i.to_string(),"text":"hi"});
        receive(&mut driver, post);
    }
    let tail = line(&mut driver, json!({"op":"snapshot","limit":1}));
    let anchor = tc.draw(gs::integers::<usize>().max_value(n - 1));
    let reveal = line(
        &mut driver,
        json!({"op":"snapshot","chat":"#dev","limit":2,"through":format!("b:{anchor}")}),
    );
    let rows = reveal["rows"].as_array().unwrap();
    assert_eq!(rows.len(), (anchor + 1).min(2));
    let mut cursor = rows.last().unwrap()["id"].clone();
    assert_eq!(cursor, format!("b:{anchor}"));

    let react = |driver: &mut Driver, emoji: &str| {
        let reaction = Membership {
            chat: "#dev".into(),
            msg: "0".into(),
            emoji: emoji.into(),
            generation: 1,
            want: true,
        };
        assert_eq!(
            driver.receive_frame(Frame::Reaction { reaction }).unwrap(),
            Ack::ACCEPTED
        );
    };
    react(&mut driver, "👍");
    let mut start = anchor + 1;
    loop {
        let limit = tc.draw(gs::sampled_from(&[1, 2, 3, usize::MAX]));
        let page = line(
            &mut driver,
            json!({"op":"snapshot","chat":"#dev","after":cursor,"limit":limit,"seq":start}),
        );
        assert_eq!(page["seq"], start);
        assert_eq!(page["windows"], json!({"#dev":{"start":start,"total":n}}));
        if start == anchor + 1 {
            assert_eq!(page["extra"][0]["id"], "b:0");
            assert_eq!(page["extra"][0]["reactions"]["👍"]["members"], json!(["b"]));
        } else {
            assert_eq!(page["extra"], json!([]));
        }
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), limit.min(n - start));
        for (i, row) in (start..).zip(rows) {
            assert_eq!(row["index"], i);
            assert_eq!(row["id"], format!("b:{i}"));
        }
        let Some(last) = rows.last() else { break };
        cursor = last["id"].clone();
        start += rows.len();
    }
    // An unqualified wire ID cannot select the remote author's row.
    for (kind, after) in [("unknown_cursor", json!("0")), ("invalid_page", json!(0))] {
        react(&mut driver, kind);
        let request = json!({"op":"snapshot","chat":"#dev","limit":3,"after":after,"seq":20});
        let (failed, _) = driver.line(request.to_string().as_bytes());
        assert_eq!(failed["seq"], 20);
        assert_eq!(failed["error_kind"], kind);
        assert_eq!(failed["rows"], tail["rows"]);
        assert_eq!(
            failed["extra"][0]["reactions"][kind]["members"],
            json!(["b"])
        );
        let next = driver.snapshot(None, None);
        assert_eq!(next["windows"], tail["windows"]);
        assert_eq!(next["extra"], json!([]));
    }
}

#[test]
fn attachment_links_survive_paging_collisions_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let open =
        || Driver::paired(&dir.path().join("chat"), Peer::new("a".into(), "b".into())).unwrap();
    let mut driver = open();
    driver.apply(Input::Connected).unwrap();
    let local = format!("file-{}", blake3::hash(b"same"));
    let remote = format!("b:{local}");
    let cards = json!([
        {"chat":"#dev","sender":"a","id":"same","outgoing":true},
        {"chat":"#dev","sender":"b","id":"same"},
        {"chat":"#else","sender":"b","id":"same"}
    ]);
    for id in [local.as_str(), "unrelated"] {
        let post = json!({"chat":"#dev","id":id,"text":"remote","ts":42,
                          "lalia_file_id":"same","sender":"a"});
        receive(&mut driver, post);
    }
    let mut pending = json!({"files":cards});
    driver.link_attachments(&mut pending);
    assert!(pending["files"][0].get("post_id").is_none());
    assert_eq!(pending["file_error"], "file_post_failed");
    assert_eq!(pending["files"][1]["post_id"], remote);

    driver
        .post_attachments([("#dev", "same", "local")].into_iter(), 17)
        .unwrap();
    let check = |driver: &mut Driver| {
        let mut page = line(
            driver,
            json!({"op":"snapshot","chat":"#dev","limit":1,"after":remote}),
        );
        // An unrelated row claiming the same file cannot acquire the link.
        assert_eq!(page["rows"][0]["id"], "b:unrelated");
        assert!(page["rows"][0].get("file").is_none());
        assert_eq!(page["extra"][0]["file"], json!({"sender":"a","id":"same"}));
        page["files"] = cards.clone();
        driver.link_attachments(&mut page);
        assert!(page.get("file_error").is_none());
        assert_eq!(page["files"][0]["post_id"], local);
        assert_eq!(page["files"][0]["ts"], 17);
        assert_eq!(page["files"][1]["post_id"], remote);
        assert_eq!(page["files"][1]["ts"], 42);
        assert!(page["files"][2].get("post_id").is_none());
        assert!(driver.snapshot(None, None).get("windows").is_none());
    };
    check(&mut driver);
    drop(driver);
    check(&mut open());
}

#[test]
fn older_changes_are_delivered_and_bad_cursors_preserve_the_subscription() {
    let mut driver = Driver::default();
    line(&mut driver, json!({"op":"snapshot","limit":1}));
    for id in ["old", "new"] {
        line(
            &mut driver,
            json!({"op":"submit","chat":"#dev","text":"hi","id":id}),
        );
    }
    let view = line(
        &mut driver,
        json!({"op":"receipt","chat":"#dev","id":"old","kind":"peer"}),
    );
    assert_eq!(view["extra"][0]["index"], 0);
    assert_eq!(view["extra"][0]["status"], "sent");
    for (i, input) in [
        json!({"op":"snapshot","limit":0,"seq":9}),
        json!({"op":"snapshot","limit":2,"before":3,"seq":9}),
        json!({"op":"snapshot","before":1,"seq":9}),
        json!({"op":"snapshot","limit":1.5,"seq":9}),
        json!({"op":"snapshot","limit":2,"after":"old","seq":9}),
        json!({"op":"snapshot","chat":"#dev","after":"old","seq":9}),
        json!({"op":"snapshot","limit":2,"chat":"#dev","after":null,"seq":9}),
        json!({"op":"snapshot","limit":2,"chat":"#dev","before":"old","after":"old","seq":9}),
        json!({"op":"snapshot","limit":2,"chat":"#dev","seq":9}),
        json!({"op":"snapshot","chat":"#dev","seq":9}),
    ]
    .into_iter()
    .enumerate()
    {
        let (after, _) = driver.line(input.to_string().as_bytes());
        assert!(after["error"].is_string());
        assert_eq!(after["error_kind"], "invalid_page");
        assert_eq!(after["seq"], 9);
        assert_eq!(after["rev"], 5 + i);
        assert_eq!(after["windows"]["#dev"], json!({"start":1,"total":2}));
        assert_eq!(after["extra"], json!([]));
        assert_eq!(after["rows"], view["rows"]);
    }
    for field in ["before", "after", "through"] {
        let mut input = json!({"op":"snapshot","limit":2,"chat":"@mira","seq":10});
        input[field] = json!("old");
        let (after, _) = driver.line(input.to_string().as_bytes());
        assert_eq!(after["error_kind"], "unknown_cursor");
        assert_eq!(after["seq"], 10);
        assert_eq!(after["rows"], view["rows"]);
    }
    for message in ["unknown history cursor", "already_paired"] {
        let notice = driver.snapshot(None, Some(message.into()));
        assert_eq!(notice["error"], message);
        assert!(notice.get("error_kind").is_none());
    }
}

#[test]
fn quiet_chats_retry_targets_and_quoted_text_survive_windowing() {
    let mut driver = Driver::default();
    for chat in ["@mira", "#dev"] {
        line(
            &mut driver,
            json!({"op":"submit","chat":chat,"text":chat,"id":"first"}),
        );
    }
    line(
        &mut driver,
        json!({"op":"incoming","chat":"#dev","author":"mira","id":"second","text":"reply","reply":"first"}),
    );
    let view = line(&mut driver, json!({"op":"snapshot","limit":1}));
    assert_eq!(view["rows"][0]["chat"], "@mira");
    assert_eq!(view["rows"][1]["id"], "second");
    assert_eq!(
        view["rows"][1]["quoted"],
        json!({"author":"will","text":"#dev"})
    );
    assert_eq!(view["extra"][0]["id"], "first");
    assert_eq!(view["extra"][0]["status"], "queued");
    let page = line(
        &mut driver,
        json!({"op":"snapshot","chat":"#dev","before":"first","limit":1,"seq":3}),
    );
    assert_eq!(page["seq"], 3);
    assert_eq!(page["rows"], json!([]));
    assert_eq!(page["windows"], json!({"#dev":{"start":0,"total":2}}));
}
