use std::collections::BTreeMap;

use hegel::{TestCase, generators as gs};
use lalia::driver::Driver;
use serde_json::{Value, json};

fn eligible(op: &str, row: &Value) -> bool {
    match op {
        "timeout" => row["status"] == "sending",
        "reject" => row["status"] == "sending" || row["status"] == "unconfirmed",
        "retry" => row["status"] == "unconfirmed",
        "peer" | "history" => row["author"] == "will",
        "device" => row["author"] == "will" && row["chat"] != "#dev",
        _ => true,
    }
}

fn command(tc: &TestCase, full: &Value, op: &str, seq: usize) -> Value {
    let limit = || tc.draw(gs::sampled_from(&[1usize, 1, 2, 3, 4, 50, usize::MAX]));
    match op {
        "online" => return json!({"op":op,"value":full["online"] == false}),
        "snapshot" => return json!({"op":op}),
        "subscribe" => return json!({"op":"snapshot","limit":limit()}),
        _ => {}
    }

    let rows = full["rows"].as_array().unwrap();
    if matches!(op, "submit" | "incoming") {
        let chat = tc.draw(gs::sampled_from(&["#dev", "@mira", "@noah"]));
        let ids: Vec<_> = rows
            .iter()
            .filter(|r| r["chat"] == chat)
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        // Reuse IDs across chats, but make a wrong-chat quote observable.
        let id = ids.len().to_string();
        let reply =
            (!ids.is_empty() && tc.draw(gs::booleans())).then(|| tc.draw(gs::sampled_from(ids)));
        let mut post =
            json!({"op":"submit","chat":chat,"id":id,"text":format!("{chat}:{id}"),"reply":reply});
        if op == "incoming" {
            post["op"] = json!(op);
            post["author"] = json!("mira");
        }
        return post;
    }

    let targets: Vec<_> = rows.iter().filter(|row| eligible(op, row)).collect();
    let row = tc.draw(gs::sampled_from(targets));
    let chat = &row["chat"];
    let id = row["id"].as_str().unwrap();
    match op {
        "page" | "bad cursor" | "bad page" => {
            let cursor = tc.draw(gs::sampled_from(&["before", "through", "after"]));
            let mut page = json!({"op":"snapshot","chat":chat,(cursor):id,"limit":limit()});
            if op == "bad cursor" {
                // Prefer an existing ID from a different conversation.
                let other = ["#dev", "@mira", "@noah"]
                    .into_iter()
                    .find(|c| !rows.iter().any(|r| r["chat"] == *c && r["id"] == id));
                if let Some(other) = other {
                    page["chat"] = json!(other);
                } else {
                    page[cursor] = json!(format!("absent-{seq}"));
                }
            } else if op == "bad page" {
                let field = tc.draw(gs::sampled_from(&["chat", "limit", cursor, "second"]));
                if field == "second" {
                    page[if cursor == "after" { "before" } else { "after" }] = json!(id);
                } else if tc.draw(gs::booleans()) {
                    page.as_object_mut().unwrap().remove(field);
                } else {
                    page[field] = tc.draw(gs::sampled_from(&[Value::Null, json!(0), json!(false)]));
                }
            }
            page
        }
        "react" | "reacted" => {
            let member = if op == "react" { "will" } else { "mira" };
            let want = !row["reactions"]["👍"]["members"]
                .as_array()
                .is_some_and(|members| members.iter().any(|m| m == member));
            json!({"op":op,"chat":chat,"msg":id,"opid":seq.to_string(),
                   "emoji":"👍","member":member,"want":want})
        }
        "peer" | "history" | "device" => json!({"op":"receipt","chat":chat,"id":id,"kind":op}),
        "retry" => json!({"op":op,"chat":chat,"id":id}),
        "timeout" | "reject" => {
            json!({"op":op,"chat":chat,"id":id,"attempt":row["attempt"],"reason":"denied"})
        }
        _ => unreachable!(),
    }
}

fn by_chat(snapshot: &Value) -> BTreeMap<&str, Vec<&Value>> {
    let mut history: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for row in snapshot["rows"].as_array().unwrap() {
        let chat = row["chat"].as_str().unwrap();
        history.entry(chat).or_default().push(row);
    }
    history
}

fn unfinished(row: &Value) -> bool {
    matches!(
        row["status"].as_str().unwrap(),
        "queued" | "sending" | "unconfirmed" | "rejected"
    ) || row["reactions"]
        .as_object()
        .unwrap()
        .values()
        .any(|r| r["pending"] == true)
}

fn updates(
    view: &Value,
    history: &BTreeMap<&str, Vec<&Value>>,
) -> BTreeMap<(String, usize), Value> {
    let mut updates = BTreeMap::new();
    let rows = view["rows"].as_array().unwrap();
    let extra = view["extra"].as_array().unwrap();
    for row in rows.iter().chain(extra) {
        let chat = row["chat"].as_str().unwrap();
        let index = usize::try_from(row["index"].as_u64().unwrap()).unwrap();
        let mut value = row.clone();
        let fields = value.as_object_mut().unwrap();
        fields.remove("index");
        if !row["reply"].is_null() {
            let parent = history[chat]
                .iter()
                .find(|p| p["id"] == row["reply"])
                .unwrap();
            let quote = json!({"author":parent["author"],"text":parent["text"]});
            assert_eq!(fields.remove("quoted"), Some(quote), "{row}");
        }
        let key = (chat.to_owned(), index);
        assert!(updates.insert(key, value).is_none(), "duplicate: {row}");
    }
    updates
}

#[hegel::test]
fn merging_windows_and_extras_agrees_with_full_snapshots(tc: TestCase) {
    let mut client = Driver::default();
    let mut plain = Driver::default();
    let mut full = plain.snapshot(None, None);
    assert_eq!(client.snapshot(None, None), full);
    let mut cache = BTreeMap::new();
    let mut subscription = None;
    let actions = [
        "submit",
        "submit",
        "submit",
        "incoming",
        "incoming",
        "peer",
        "history",
        "device",
        "timeout",
        "reject",
        "retry",
        "react",
        "react",
        "reacted",
        "online",
        "online",
        "subscribe",
        "subscribe",
        "page",
        "bad cursor",
        "bad page",
        "snapshot",
    ];
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(50));
    // Move an unfinished post off screen, then settle it there. The first
    // response needs the unchanged queued row; the next needs its final update.
    let start = [
        json!({"op":"snapshot","limit":1}),
        json!({"op":"submit","chat":"#dev","id":"0","text":"first"}),
        json!({"op":"incoming","chat":"#dev","id":"1","author":"mira","text":"second"}),
        json!({"op":"receipt","chat":"#dev","id":"0","kind":"peer"}),
    ];
    let prefix = if tc.draw(gs::booleans()) {
        &start[..]
    } else {
        &[]
    };
    for seq in 0..prefix.len() + steps {
        let (mut cmd, error) = if let Some(cmd) = prefix.get(seq) {
            (cmd.clone(), None)
        } else {
            // Draw only commands we can issue. Shrinking away a target
            // must not silently turn a receipt or bad page into a post.
            let rows = full["rows"].as_array().unwrap();
            let choices: Vec<_> = actions
                .into_iter()
                .filter(|op| {
                    matches!(
                        *op,
                        "submit" | "incoming" | "online" | "snapshot" | "subscribe"
                    ) || rows.iter().any(|row| eligible(op, row))
                })
                .collect();
            let op = tc.draw(gs::sampled_from(choices));
            let error = match op {
                "bad cursor" => Some("unknown_cursor"),
                "bad page" => Some("invalid_page"),
                _ => None,
            };
            (command(&tc, &full, op, seq), error)
        };
        cmd["seq"] = json!(seq);
        let line = cmd.to_string();
        let (view, _) = client.line(line.as_bytes());
        let limit = cmd["limit"].as_u64().map(|n| usize::try_from(n).unwrap());
        let cursor = ["before", "through", "after"]
            .into_iter()
            .find(|field| cmd.get(field).is_some());
        let previous = full;
        full = if cmd["op"] == "snapshot" {
            if cursor.is_none() && error.is_none() {
                subscription = limit;
            }
            plain.snapshot(None, None)
        } else {
            plain.line(line.as_bytes()).0
        };
        let page = cursor.filter(|_| error.is_none());
        assert_eq!(view["seq"], seq, "{line}");
        assert!(full["error"].is_null(), "{line}: {full}");
        assert_eq!(view["error"].is_string(), error.is_some(), "{line}: {view}");
        assert_eq!(view["error_kind"].as_str(), error, "{line}: {view}");
        assert_eq!(view["chats"], full["chats"], "{line}");

        let active = if page.is_some() { limit } else { subscription };
        let Some(limit) = active else {
            assert!(view.get("windows").is_none(), "{line}");
            assert!(view.get("extra").is_none(), "{line}");
            assert_eq!(view["rows"], full["rows"], "{line}");
            cache.clear();
            for (chat, rows) in by_chat(&view) {
                for (index, row) in rows.into_iter().enumerate() {
                    cache.insert((chat.to_owned(), index), row.clone());
                }
            }
            continue;
        };

        let mut history = by_chat(&full);
        let old = by_chat(&previous);
        let mut visible = by_chat(&view);
        let updates = updates(&view, &history);
        let mut windows = json!({});
        for entry in full["chats"].as_array().unwrap() {
            let chat = entry["id"].as_str().unwrap();
            let rows = history.entry(chat).or_default();
            let range = match page {
                None => rows.len().saturating_sub(limit)..rows.len(),
                Some(_) if cmd["chat"] != chat => 0..0,
                Some(field) => {
                    let anchor = rows.iter().position(|r| r["id"] == cmd[field]).unwrap();
                    if field == "after" {
                        anchor + 1..(anchor + 1).saturating_add(limit).min(rows.len())
                    } else {
                        let end = anchor + usize::from(field == "through");
                        end.saturating_sub(limit)..end
                    }
                }
            };
            if page.is_none() || cmd["chat"] == chat {
                windows[chat] = json!({"start":range.start,"total":rows.len()});
            }
            let shown = visible.remove(chat).unwrap_or_default();
            assert_eq!(shown.len(), range.len(), "{line}: {chat}");
            for (row, index) in shown.iter().zip(range.clone()) {
                assert_eq!(row["index"], index, "{line}: {chat}");
            }
            // The response itself must be complete, but must not resend
            // unchanged, finished history outside the requested window.
            for (index, row) in rows.iter().enumerate() {
                let changed = old.get(chat).and_then(|rows| rows.get(index)) != Some(row);
                assert_eq!(
                    updates.contains_key(&(chat.to_owned(), index)),
                    range.contains(&index) || unfinished(row) || changed,
                    "{line}: {row}"
                );
            }
        }
        assert!(visible.is_empty(), "{line}: unknown chats {visible:?}");
        assert_eq!(view["windows"], windows, "{line}");
        cache.extend(updates);
        for ((chat, index), row) in &cache {
            assert_eq!(row, history[chat.as_str()][*index], "{line}");
        }
    }
}
