use std::{fs, path::Path};

use hegel::{TestCase, generators as gs};
use lalia::{
    Chat, Kind, MAX_ENVELOPE, Peer,
    catalog::{Coordinator, Effects, Message},
};
use lalia_core::catalog::{MAX_EXTRA_BYTES_PER_WRITER, MAX_LISTINGS_PER_WRITER, State};
use serde_json::{Value, json};

fn open(dir: &Path, me: &str, other: &str) -> Coordinator {
    Coordinator::open(dir, Peer::new(me.into(), other.into()), me, other).unwrap()
}

fn act(c: &mut Coordinator, action: Value) -> Effects {
    let line = json!({"op":"catalog","seq":7,"action":action});
    let effects = c.line(line.to_string().as_bytes()).unwrap();
    assert_eq!(effects.seq, Some(7));
    effects
}

fn publish(title: &str) -> Value {
    json!({"op":"publish","chat":"#dev","id":"book","title":title})
}

fn unlist() -> Value {
    json!({"op":"unlist","chat":"#dev","id":"book"})
}

fn wire(e: Effects) -> Message {
    assert_eq!(e.error, None);
    assert_eq!(e.send.len(), 1);
    let bytes = serde_json::to_vec(&e.send[0]).unwrap();
    assert!(bytes.len() < MAX_ENVELOPE);
    serde_json::from_slice(&bytes).unwrap()
}

fn quiet(e: Effects) {
    assert_eq!(e.error, None);
    assert!(e.send.is_empty());
}

#[test]
fn browse_a_cached_inventory_offline_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    for n in 0..=300 {
        let id = format!("film-{n:03}");
        let item = json!({"op":"publish","chat":"#dev","id":id,"title":format!("Film {n}"),
                          "edition":"Director’s cut","episode":"Pilot"});
        let msg = wire(act(&mut a, item));
        if n < 300 {
            quiet(b.receive("a", msg));
        }
    }
    assert_eq!(b.view()["total"], 300);
    let replay = a.connected();
    assert_eq!(replay.send.len(), 301);
    for msg in replay.send {
        quiet(b.receive("a", msg));
    }
    drop((a, b));
    let mut b = open(dir.path(), "b", "a");
    assert_eq!(b.view()["rows"].as_array().unwrap().len(), 25);
    for offset in (0..=300).step_by(100) {
        quiet(act(
            &mut b,
            json!({"op":"browse","chat":"#dev","offset":offset,"limit":100}),
        ));
        let page = b.view();
        assert_eq!(page["total"], 301);
        assert_eq!(page["revision"], "301");
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), (301 - offset).min(100));
        for (i, row) in rows.iter().enumerate() {
            let n = i + offset;
            assert_eq!(
                *row,
                json!({"chat":"#dev","id":format!("film-{n:03}"),
                "title":format!("Film {n}"),"edition":"Director’s cut","episode":"Pilot",
                "owner":"a","mine":false,"listed_only":true,"category":null,"offer_id":null,"controls":[]})
            );
        }
    }
    quiet(b.connected());
    assert!(fs::read_dir(dir.path()).unwrap().all(|entry| {
        let name = entry.unwrap().file_name();
        let name = name.to_str().unwrap();
        name.starts_with("catalog-") && (name.ends_with(".lock") || name.ends_with(".json"))
    }));
}

#[test]
fn only_reviewed_labels_for_an_authorized_chat_and_authenticated_owner() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    assert!(a.line(br#"{"op":"file"}"#).is_none());
    for (field, value) in [
        ("chat", "#private"),
        ("id", "../book"),
        ("owner", "b"),
        ("path", "secret"),
        ("title", "  "),
        ("title", "/media/book"),
        ("edition", r"C:\book"),
        ("episode", "x\ny"),
        ("edition", "x\u{061c}y"),
        ("category", "x\u{2066}y"),
        ("category", ""),
        ("title", "x\u{202e}y"),
        ("offer_id", " "),
        ("offer_id", "f\tx"),
        ("offer_id", &"z".repeat(1025)),
        ("access", "play"),
        ("title", &"x".repeat(513)),
    ] {
        let mut action = publish("Title");
        action[field] = json!(value);
        let e = act(&mut a, action);
        assert!(e.error.is_some() && e.send.is_empty());
    }
    for limit in [0, 101] {
        assert!(
            act(&mut a, json!({"op":"browse","chat":"#dev","limit":limit}))
                .error
                .is_some()
        );
    }
    quiet(a.connected());
    let msg = wire(act(&mut a, publish("Title")));
    assert_eq!(b.receive("c", msg.clone()).error, Some("wrong_peer"));
    for field in ["owner", "path", "grant", "blob", "access", "op", "required"] {
        let mut raw = json!(msg);
        raw[field] = json!("b");
        assert!(serde_json::from_value::<Message>(raw).is_err());
    }
    let mut missing = json!(msg);
    missing.as_object_mut().unwrap().remove("title");
    assert!(serde_json::from_value::<Message>(missing).is_err());
    for (field, value) in [
        ("chat", json!("#private")),
        ("title", json!("x\u{200f}y")),
        ("episode", json!("x\u{2069}y")),
        ("category", json!("x\0y")),
        ("offer_id", json!("x\u{202e}")),
        ("generation", json!(0)),
    ] {
        let mut raw = json!(msg);
        raw[field] = value;
        assert!(
            b.receive("a", serde_json::from_value(raw).unwrap())
                .error
                .is_some()
        );
    }
    assert_eq!(b.view()["total"], 0);
    quiet(b.receive("a", msg.clone()));
    assert_eq!(act(&mut b, unlist()).error, Some("unknown_listing"));
    let mut conflict = json!(msg);
    conflict["title"] = Value::Null;
    assert_eq!(
        b.receive("a", serde_json::from_value(conflict).unwrap())
            .error,
        Some("conflicting_listing")
    );
    wire(act(&mut b, publish("Other")));
    assert_eq!(b.view()["total"], 2);
    let tombstone = wire(act(&mut b, unlist()));
    assert_eq!(b.view()["rows"][0]["title"], "Title");
    assert_eq!(wire(b.connected()), tombstone);
}

#[test]
fn optional_wire_fields_survive_relay_and_remain_part_of_the_generation() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = open(dir.path(), "b", "a");
    let mut raw = json!({"chat":"#dev","id":"book","generation":1,"title":"One",
        "edition":null,"episode":null,"future":{"markers":[true,3,"中"]},"extra":null});
    let message: Message = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(json!(message), raw);
    quiet(b.receive("a", message.clone()));
    assert!(b.view()["rows"][0].get("future").is_none());
    quiet(b.connected());
    // Rewrite the cache for an unrelated local edit, then read it back.
    wire(act(&mut b, publish("Mine")));
    drop(b);
    let mut b = open(dir.path(), "b", "a");
    let duplicate = b.receive("a", message);
    assert!(!duplicate.changed);
    quiet(duplicate);
    raw["future"] = json!(false);
    let conflict = b.receive("a", serde_json::from_value(raw.clone()).unwrap());
    assert_eq!(conflict.error, Some("conflicting_listing"));
    assert!(!conflict.changed && conflict.send.is_empty());
    // A newer publication replaces the entire public value.
    raw["generation"] = json!(2);
    raw.as_object_mut().unwrap().remove("future");
    quiet(b.receive("a", serde_json::from_value(raw.clone()).unwrap()));
    drop(b);
    let mut b = open(dir.path(), "b", "a");
    quiet(b.receive("a", serde_json::from_value(raw).unwrap()));
    assert_eq!(json!(wire(b.connected()))["title"], "Mine");
}

#[test]
fn catalog_extensions_require_exact_integers_even_inside_containers() {
    // Parse the original digits: constructing a Value first can already round them.
    let wire = r##"{"chat":"#dev","id":"book","generation":1,"title":"One","future":NUMBER}"##;
    let saved = r##"{"local":"a","remote":"b","rows":[{
        "owner":"a","chat":"#dev","id":"book","generation":1,"title":"One",
        "catalog_wire_fields":{"future":NUMBER}
    }]}"##;
    let reopen = |s: &str| {
        State::open(
            Peer::new("a".into(), "b".into()),
            "a",
            "b",
            Some(s.as_bytes()),
        )
    };
    let exact = r#"[{"min":-9223372036854775808,"max":18446744073709551615}]"#;
    let message: Message = serde_json::from_str(&wire.replace("NUMBER", exact)).unwrap();
    let state = reopen(&saved.replace("NUMBER", exact)).unwrap();
    assert_eq!(json!(message)["future"][0]["min"], i64::MIN);
    assert_eq!(json!(message)["future"][0]["max"], u64::MAX);
    assert_eq!(state.replay(), [message]);
    for number in [
        "18446744073709551616",
        "-9223372036854775809",
        "-0",
        "1.5",
        "1.00000000000000001",
        "1e-400",
    ] {
        for value in [number.to_owned(), format!(r#"[{{"n":{number}}}]"#)] {
            assert!(serde_json::from_str::<Message>(&wire.replace("NUMBER", &value)).is_err());
            assert_eq!(
                reopen(&saved.replace("NUMBER", &value)).err(),
                Some("invalid_snapshot")
            );
        }
    }
    for saved in [
        r#"{"local":"a","remote":"b","rows":[],"private":[18446744073709551616]}"#,
        r##"{"local":"a","remote":"b","rows":[{
            "owner":"a","chat":"#dev","id":"book","generation":1,"title":"One",
            "private":{"n":18446744073709551616}
        }]}"##,
    ] {
        assert_eq!(reopen(saved).err(), Some("invalid_snapshot"));
    }
}

#[test]
fn wire_additions_fit_the_per_listing_byte_and_depth_limits() {
    let listing = |future: Value| {
        serde_json::from_value::<Message>(json!({
            "chat":"#dev","id":"book","generation":1,"title":"One","future":future
        }))
    };
    let room = 48 * 1024 - r#"{"future":""}"#.len();
    let exact = format!("{}\"", "x".repeat(room - 2));
    assert!(listing(json!(exact)).is_ok());
    assert!(listing(json!(format!("{exact}x"))).is_err());
    let nested = (0..64).fold(Value::Null, |v, _| Value::Array(vec![v]));
    assert!(listing(nested.clone()).is_ok());
    assert!(listing(Value::Array(vec![nested])).is_err());
}

#[test]
fn wire_budget_is_per_writer_and_replacements_only_pay_for_growth() {
    let reopen = |book: &Value| {
        State::open(
            Peer::new("a".into(), "b".into()),
            "a",
            "b",
            Some(book.to_string().as_bytes()),
        )
    };
    let bytes = MAX_EXTRA_BYTES_PER_WRITER / 8;
    let payload = |size: usize| "x".repeat(size - r#"{"x":""}"#.len());
    let rows: Vec<_> = (0..8)
        .map(|i| {
            json!({
                "owner":"a","chat":"#dev","id":i.to_string(),"generation":1,"title":null,
                "catalog_wire_fields":{"x":payload(bytes)}
            })
        })
        .collect();
    let mut saved = json!({"local":"a","remote":"b","rows":rows});
    let mut state = reopen(&saved).unwrap();
    saved["rows"][0]["catalog_wire_fields"]["x"] = json!(payload(bytes + 1));
    assert_eq!(reopen(&saved).err(), Some("catalog_full"));

    // Local edits retain all the bytes. The other writer can independently
    // fill its entire allowance with the same tombstones.
    let replay = state.replay();
    let mut edit = publish("Again");
    edit["id"] = json!("0");
    let edited = state
        .command(serde_json::from_value(edit).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(json!(edited)["x"], payload(bytes));
    for message in replay {
        assert!(state.receive("b", message).unwrap());
    }
    let full = state.save().unwrap();
    let mut saved: Value = serde_json::from_slice(&full).unwrap();
    let mut state = reopen(&saved).unwrap();
    let remote = saved["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["owner"] == "b")
        .unwrap();
    remote["catalog_wire_fields"]["x"] = json!(payload(bytes + 1));
    assert_eq!(reopen(&saved).err(), Some("catalog_full"));

    let change = |id: &str, size| {
        serde_json::from_value(json!({
            "chat":"#dev","id":id,"generation":2,"title":"New","x":payload(size)
        }))
        .unwrap()
    };
    assert_eq!(state.receive("b", change("new", 8)), Err("catalog_full"));
    assert_eq!(
        state.receive("b", change("0", bytes + 1)),
        Err("catalog_full")
    );
    assert_eq!(state.save().unwrap(), full);
    assert!(state.receive("b", change("1", bytes - 1)).unwrap());
    assert!(state.receive("b", change("0", bytes + 1)).unwrap());
    assert!(!state.receive("b", change("0", bytes + 1)).unwrap());
    let plain = serde_json::from_value(json!({
        "chat":"#dev","id":"new","generation":1,"title":"No additions"
    }))
    .unwrap();
    assert!(state.receive("b", plain).unwrap());
}

#[test]
fn local_edits_preserve_public_additions_without_publishing_private_ones() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    wire(act(&mut a, publish("First")));
    drop(a);
    let path = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|p| p.extension().unwrap() == "json")
        .unwrap();
    let read = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    let mut saved = read();
    let public = json!({"future":{"opaque":[null,7]}});
    saved["rows"][0]["catalog_wire_fields"] = public.clone();
    saved["rows"][0]["future"] = json!("private");
    fs::write(&path, saved.to_string()).unwrap();
    let mut a = open(dir.path(), "a", "b");
    quiet(act(&mut a, publish("First")));
    for action in [publish("Edited"), unlist(), publish("Again")] {
        let message = wire(act(&mut a, action));
        assert_eq!(json!(message)["future"], public["future"]);
        assert!(a.view()["rows"][0].get("future").is_none());
        drop(a);
        a = open(dir.path(), "a", "b");
        assert_eq!(wire(a.connected()), message);
        assert_eq!(read()["rows"][0]["future"], "private");
    }
    drop(a);
    // A malformed saved extension cannot turn a listing into a deletion.
    saved["rows"][0]["catalog_wire_fields"]["title"] = Value::Null;
    fs::write(&path, saved.to_string()).unwrap();
    let peer = Peer::new("a".into(), "b".into());
    assert!(Coordinator::open(dir.path(), peer, "a", "b").is_err());
}

#[test]
fn scoped_offer_hints_and_off_page_changes_have_a_stable_chat_revision() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    let mut item = publish("AC/DC");
    item["category"] = json!("Music");
    item["offer_id"] = json!("f:42");
    let first = wire(act(&mut a, item.clone()));
    quiet(b.receive("a", first.clone()));
    assert_eq!(b.view()["revision"], a.view()["revision"]);
    let own = wire(act(&mut b, item.clone()));
    quiet(a.receive("b", own));
    let all = a.view();
    for (i, owner) in ["a", "b"].into_iter().enumerate() {
        let row = &all["rows"][i];
        assert_eq!(row["owner"], owner);
        assert_eq!(row["chat"], "#dev");
        assert_eq!(row["offer_id"], "f:42");
        assert_eq!(row["category"], "Music");
        assert_eq!(row["listed_only"], true);
        assert_eq!(
            row["controls"],
            if i == 0 {
                json!(["publish", "unlist"])
            } else {
                json!([])
            }
        );
    }
    quiet(act(
        &mut b,
        json!({"op":"browse","chat":"#dev","offset":1,"limit":1}),
    ));
    quiet(act(&mut b, item.clone()));
    quiet(b.receive("a", first.clone()));
    let page = b.view();
    assert_eq!(page["revision"], all["revision"]);
    item["category"] = json!("Concert");
    quiet(b.receive("a", wire(act(&mut a, item))));
    assert_eq!(page["rows"], b.view()["rows"]);
    assert_ne!(page["revision"], b.view()["revision"]);
    let revision = b.view()["revision"].clone();
    drop(b);
    let mut b = open(dir.path(), "b", "a");
    assert_eq!(b.view()["revision"], revision);
    assert_eq!(b.view()["rows"][0]["category"], "Concert");
    let removed = wire(act(&mut a, unlist()));
    assert!(json!(removed).get("offer_id").is_none());
    assert!(json!(removed).get("category").is_none());
    let mut bad = json!(removed);
    bad["offer_id"] = json!("f:42");
    assert_eq!(
        b.receive("a", serde_json::from_value(bad).unwrap()).error,
        Some("invalid_listing")
    );
    quiet(b.receive("a", removed));
    assert_ne!(b.view()["revision"], revision);
    assert_eq!(b.view()["rows"][0]["owner"], "b");
    assert_eq!(b.view()["rows"][0]["offer_id"], "f:42");
}

#[test]
fn writer_limits_include_tombstones_but_permit_relisting_and_other_writers() {
    let peer = |a: &str, b: &str| Peer::new(a.into(), b.into());
    let mut a = State::open(peer("a", "b"), "a", "b", None).unwrap();
    let mut b = State::open(peer("b", "a"), "b", "a", None).unwrap();
    for i in 0..MAX_LISTINGS_PER_WRITER {
        let mut item = publish("Film");
        item["id"] = json!(i.to_string());
        a.command(serde_json::from_value(item).unwrap()).unwrap();
        let mut remove = unlist();
        remove["id"] = json!(i.to_string());
        let tombstone = a
            .command(serde_json::from_value(remove).unwrap())
            .unwrap()
            .unwrap();
        assert!(b.receive("a", tombstone).unwrap());
    }
    let mut b = State::open(peer("b", "a"), "b", "a", Some(&b.save().unwrap())).unwrap();
    let new = || serde_json::from_value(publish("New")).unwrap();
    assert_eq!(a.command(new()), Err("catalog_full"));
    let other = b.command(new()).unwrap().unwrap();
    assert_eq!(b.receive("a", other.clone()), Err("catalog_full"));
    assert!(a.receive("b", other).unwrap());
    let mut restore = publish("Again");
    restore["id"] = json!("0");
    let relisted = a
        .command(serde_json::from_value(restore).unwrap())
        .unwrap()
        .unwrap();
    assert!(b.receive("a", relisted).unwrap());
    assert_eq!(a.view()["total"], 2);
    assert_eq!(a.view()["revision"], b.view()["revision"]);
}

#[test]
fn failed_commit_does_not_announce_or_advance_a_generation() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let offline = dir.path().join("offline");
    fs::create_dir(&profile).unwrap();
    let mut a = open(&profile, "a", "b");
    let first = wire(act(&mut a, publish("First")));
    fs::rename(&profile, &offline).unwrap();
    let failed = act(&mut a, unlist());
    assert_eq!(failed.error, Some("storage"));
    assert!(failed.send.is_empty());
    assert_eq!(wire(a.connected()), first);
    assert_eq!(a.receive("b", first).error, Some("storage"));
    assert_eq!(a.view()["total"], 1);
    fs::rename(offline, &profile).unwrap();
    let retry = wire(act(&mut a, unlist()));
    assert_eq!(json!(retry)["generation"], 2);
    drop(a);
    assert_eq!(wire(open(&profile, "a", "b").connected()), retry);
}

#[test]
fn removed_audiences_are_hidden_and_private_extensions_survive_unlisting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut a = open(path, "a", "b");
    let original = wire(act(&mut a, publish("Title")));
    assert!(Coordinator::open(path, Peer::new("a".into(), "b".into()), "a", "b").is_err());
    drop(a);
    let saved = fs::read_dir(path)
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| p.extension().unwrap() == "json")
        .unwrap();
    let read = || serde_json::from_slice::<Value>(&fs::read(&saved).unwrap()).unwrap();
    let mut raw = read();
    raw["future"] = json!(true);
    raw["rows"][0]["private"] = json!({"extra":[1,2]});
    fs::write(&saved, raw.to_string()).unwrap();
    let peer = Peer::new("a".into(), "b".into())
        .with_chats(vec![Chat {
            id: "#books/fiction".into(),
            name: "Books".into(),
            kind: Kind::Channel,
        }])
        .unwrap();
    let mut restricted = Coordinator::open(path, peer, "a", "b").unwrap();
    assert_eq!(restricted.view()["total"], 0);
    quiet(restricted.connected());
    assert_eq!(
        restricted.receive("b", original.clone()).error,
        Some("not_allowed")
    );
    assert!(
        act(&mut restricted, json!({"op":"browse","chat":"#dev"}))
            .error
            .is_some()
    );
    let mut other = publish("Books");
    other["chat"] = json!("#books/fiction");
    wire(act(&mut restricted, other));
    drop(restricted);
    let mut a = open(path, "a", "b");
    assert_eq!(wire(a.connected()), original);
    let removed = wire(act(&mut a, unlist()));
    assert_eq!(
        json!(removed),
        json!({"chat":"#dev","id":"book","generation":2,"title":null,
                                      "edition":null,"episode":null})
    );
    drop(a);
    let raw = read();
    assert_eq!(raw["future"], true);
    assert_eq!(raw["rows"][1]["private"], json!({"extra":[1,2]}));
    let mut b = open(path, "b", "a");
    quiet(b.receive("a", removed));
    drop(b);
    let mut b = open(path, "b", "a");
    quiet(b.receive("a", original));
    assert_eq!(b.view()["total"], 0);
    fs::write(&saved, b"").unwrap();
    assert!(Coordinator::open(path, Peer::new("a".into(), "b".into()), "a", "b").is_err());
}

// Positions in each writer's history are independent of the generations
// on the wire. Zero means the peer hasn't even seen a tombstone.
struct Listing {
    owner: &'static str,
    id: &'static str,
    history: Vec<(Option<&'static str>, Message)>,
    received: usize,
}

fn check_inventory(c: &Coordinator, local: &str, listings: &[Listing]) -> (Vec<usize>, Value) {
    let mut generations = vec![];
    let mut rows = vec![];
    let mut replay = vec![];
    for item in listings {
        let generation = if item.owner == local {
            replay.push(item.history.last().unwrap().1.clone());
            item.history.len()
        } else {
            item.received
        };
        generations.push(generation);
        if generation > 0
            && let Some(title) = item.history[generation - 1].0
        {
            rows.push(json!([item.owner, item.id, title, item.owner == local]));
        }
    }
    let view = c.view();
    assert_eq!(view["total"], rows.len());
    let actual: Vec<_> = view["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!([r["owner"], r["id"], r["title"], r["mine"]]))
        .collect();
    assert_eq!(actual, rows);
    let sent = c.connected().send;
    assert_eq!(sent.len(), replay.len());
    assert!(replay.iter().all(|m| sent.contains(m)));
    (generations, view["revision"].clone())
}

fn reconnect(
    writer: &Coordinator,
    reader: &mut Coordinator,
    owner: &str,
    listings: &mut [Listing],
) {
    for message in writer.connected().send {
        quiet(reader.receive(owner, message));
    }
    for listing in listings {
        if listing.owner == owner {
            listing.received = listing.history.len();
        }
    }
}

#[hegel::test]
fn delayed_publications_unlists_and_reconnects(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = open(dir.path(), "a", "b");
    let mut b = open(dir.path(), "b", "a");
    let mut listings = [("a", "book"), ("a", "film"), ("b", "book")].map(|(owner, id)| {
        let writer = if owner == "a" { &mut a } else { &mut b };
        let mut item = publish("first");
        item["id"] = json!(id);
        Listing {
            owner,
            id,
            history: vec![(Some("first"), wire(act(writer, item)))],
            received: 0,
        }
    });
    let mut previous = [
        check_inventory(&a, "a", &listings),
        check_inventory(&b, "b", &listings),
    ];
    let choices = gs::sampled_from(&[
        "first",
        "second",
        "remove",
        "deliver",
        "deliver",
        "restart",
        "replay",
        "wrong_peer",
    ]);
    let steps = gs::tuples!(
        gs::integers::<usize>().max_value(listings.len() - 1),
        choices
    );
    for (index, op) in tc.draw(gs::vecs(steps).min_size(12).max_size(40)) {
        let item = &mut listings[index];
        let (writer, reader) = if item.owner == "a" {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        let history = &mut item.history;
        match op {
            "restart" => {
                drop((a, b));
                a = open(dir.path(), "a", "b");
                b = open(dir.path(), "b", "a");
            }
            "replay" => reconnect(writer, reader, item.owner, &mut listings),
            "deliver" | "wrong_peer" => {
                let i = tc.draw(gs::integers::<usize>().max_value(history.len() - 1));
                let message = history[i].1.clone();
                if op == "wrong_peer" {
                    let e = reader.receive("c", message);
                    assert_eq!(e.error, Some("wrong_peer"));
                    assert!(!e.changed && e.send.is_empty());
                } else {
                    let e = reader.receive(item.owner, message);
                    assert_eq!(e.changed, i + 1 > item.received);
                    quiet(e);
                    item.received = item.received.max(i + 1);
                }
            }
            title => {
                let title = (title != "remove").then_some(title);
                let mut action = title.map_or_else(unlist, publish);
                action["id"] = json!(item.id);
                let e = act(writer, action);
                if title == history.last().unwrap().0 {
                    quiet(e);
                } else {
                    history.push((title, wire(e)));
                }
            }
        }
        // The page revision is opaque but must track hidden tombstones too.
        for (last, (c, local)) in previous.iter_mut().zip([(&a, "a"), (&b, "b")]) {
            let now = check_inventory(c, local, &listings);
            assert_eq!(last.0 == now.0, last.1 == now.1);
            *last = now;
        }
    }
    reconnect(&a, &mut b, "a", &mut listings);
    reconnect(&b, &mut a, "b", &mut listings);
    let mut remove = unlist();
    remove["id"] = json!("film");
    let denied = act(&mut b, remove);
    assert_eq!(denied.error, Some("unknown_listing"));
    assert!(denied.send.is_empty());
    let synced = check_inventory(&a, "a", &listings);
    assert_eq!(check_inventory(&b, "b", &listings), synced);
    drop((a, b));
    for (local, remote) in [("a", "b"), ("b", "a")] {
        let c = open(dir.path(), local, remote);
        assert_eq!(check_inventory(&c, local, &listings), synced);
    }
}
