use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hegel::{TestCase, generators as gs};
use lalia::driver::Driver;
use serde_json::{Value, json};

#[derive(Default)]
struct Reaction {
    first_adds: Vec<&'static str>,
    present: BTreeSet<&'static str>,
    settled: bool,
}

#[derive(Default)]
struct Row {
    chat: &'static str,
    id: &'static str,
    author: &'static str,
    text: String,
    ts: Option<i64>,
    reply: Option<&'static str>,
    status: &'static str,
    attempt: u64,
    reason: Option<&'static str>,
    facts: BTreeSet<&'static str>,
    seen: BTreeSet<(&'static str, &'static str)>,
    reactions: BTreeMap<&'static str, Reaction>,
}

impl Row {
    fn snapshot(&self) -> Value {
        let mut reactions = json!({});
        for (emoji, r) in &self.reactions {
            let pending = r.present.contains("will") != r.settled;
            if pending || !r.present.is_empty() {
                let members: Vec<_> = r
                    .first_adds
                    .iter()
                    .copied()
                    .filter(|member| r.present.contains(member))
                    .collect();
                reactions[emoji] = json!({"members":members, "pending":pending});
            }
        }
        json!({
            "chat":self.chat, "id":self.id, "author":self.author, "text":self.text,
            "ts":self.ts, "reply":self.reply, "status":self.status, "attempt":self.attempt,
            "reason":self.reason, "peer":self.facts.contains("peer"),
            "history":self.facts.contains("history"), "device":self.facts.contains("device"),
            "reactions":reactions,
        })
    }
}

struct Chat<'a> {
    path: &'a Path,
    driver: Option<Driver>,
    rev: u64,
    online: bool,
    rows: Vec<Row>,
}

impl Chat<'_> {
    // Every step ends with all online work dispatched and local changes settled.
    fn check(&mut self, mut command: Value, error: bool) {
        let mut expected = Vec::new();
        if self.online {
            for row in &mut self.rows {
                for reaction in row.reactions.values_mut() {
                    reaction.settled = reaction.present.contains("will");
                }
                if row.status == "queued" {
                    row.status = "sending";
                    row.attempt += 1;
                    expected.push(json!([
                        row.chat,
                        row.id,
                        row.attempt,
                        row.text,
                        row.ts,
                        row.reply
                    ]));
                }
            }
        }
        self.rev += 1;
        command["seq"] = json!(100 + self.rev);
        let line = command.to_string();
        let (snapshot, sends) = self.driver.as_mut().unwrap().line(line.as_bytes());
        assert_eq!(snapshot["rev"], self.rev, "{line}");
        assert_eq!(snapshot["seq"], command["seq"], "{line}");
        if error {
            assert!(snapshot["error"].is_string(), "{line}: {snapshot}");
        } else {
            assert_eq!(snapshot.get("error"), Some(&Value::Null), "{line}");
        }
        assert_eq!(snapshot["online"], self.online, "{line}");
        let rows = self.rows.iter().map(Row::snapshot).collect();
        assert_eq!(snapshot["rows"], Value::Array(rows), "{line}");
        let actual: Vec<_> = sends
            .iter()
            .map(|send| {
                let m = send.post().unwrap();
                json!([m.chat, m.id, send.attempt, m.text, m.ts, m.reply])
            })
            .collect();
        assert_eq!(actual, expected, "{line}");
    }

    fn post(&mut self, tc: TestCase, author: &'static str) {
        let chat = tc.draw(gs::sampled_from(&["#dev", "@mira"]));
        let local = author == "will";
        let has_root = self.rows.iter().any(|r| r.chat == chat && r.id == "m");
        let id = if !local {
            "in"
        } else if has_root && tc.draw(gs::booleans()) {
            "reply"
        } else {
            "m"
        };
        let text = format!("{chat}: {id}");
        let reply = (id == "reply").then_some("m");
        let ts = match id {
            "m" => Some(17),
            "reply" => Some(3),
            _ => None,
        };
        let mut command = json!({"chat":chat, "id":id, "text":text, "reply":reply, "ts":ts,
                                 "op":if local { "submit" } else { "incoming" }});
        if !local {
            command["author"] = json!(author);
        }
        let replay = self.rows.iter().any(|r| r.chat == chat && r.id == id);
        let conflict = replay && tc.draw(gs::weighted_booleans(0.25));
        if conflict {
            command["text"] = json!("conflict");
        } else if !replay {
            self.rows.push(Row {
                chat,
                id,
                author,
                text,
                reply,
                ts,
                status: if local { "queued" } else { "received" },
                ..Row::default()
            });
        }
        self.check(command, conflict);
    }

    // Favor applicable events, but also exercise late events and incoming-row errors.
    fn target(&mut self, tc: &TestCase, prefer: impl Fn(&Row) -> bool) -> &mut Row {
        let mut indices: Vec<_> = (0..self.rows.len())
            .filter(|&i| prefer(&self.rows[i]))
            .collect();
        if indices.is_empty() || tc.draw(gs::weighted_booleans(0.25)) {
            indices = (0..self.rows.len()).collect();
        }
        &mut self.rows[tc.draw(gs::sampled_from(indices))]
    }

    fn failure(&mut self, tc: TestCase, reason: Option<&'static str>) {
        let applies =
            |r: &Row| r.status == "sending" || (reason.is_some() && r.status == "unconfirmed");
        let row = self.target(&tc, applies);
        let n = row.attempt;
        let attempt = tc.draw(gs::sampled_from(&[n, n, n.saturating_sub(1), n + 1]));
        let mut command = json!({"chat":row.chat, "id":row.id, "attempt":attempt,
                                 "op":if reason.is_some() { "reject" } else { "timeout" }});
        if let Some(reason) = reason {
            command["reason"] = json!(reason);
        }
        if attempt == n && applies(row) {
            row.status = if reason.is_some() {
                "rejected"
            } else {
                "unconfirmed"
            };
            row.reason = reason;
        }
        let error = row.author != "will";
        self.check(command, error);
    }

    fn reaction(&mut self, tc: TestCase, member: &'static str) {
        let emoji = tc.draw(gs::sampled_from(&["❤️", "❤️", "👍"]));
        let opid = tc.draw(gs::sampled_from(&["a", "b", "c", "d", "e"]));
        let want = tc.draw(gs::booleans());
        let row = self.target(&tc, |r| !r.reactions.is_empty());
        let mut command = json!({"op":"react", "chat":row.chat, "msg":row.id,
                                 "emoji":emoji, "opid":opid, "want":want});
        if member != "will" {
            command["op"] = json!("reacted");
            command["member"] = json!(member);
        }
        if row.seen.insert((member, opid)) {
            let r = row.reactions.entry(emoji).or_default();
            if want {
                if !r.first_adds.contains(&member) {
                    r.first_adds.push(member);
                }
                r.present.insert(member);
            } else {
                r.present.remove(member);
            }
        }
        self.check(command, false);
    }
}

#[hegel::state_machine]
impl<'a> Chat<'a> {
    #[rule]
    fn submit(&mut self, tc: TestCase) {
        self.post(tc, "will");
    }

    #[rule]
    fn incoming(&mut self, tc: TestCase) {
        self.post(tc, "mira");
    }

    #[rule(weight = 2)]
    fn online(&mut self, tc: TestCase) {
        self.online = tc.draw(gs::booleans());
        self.check(json!({"op":"online", "value":self.online}), false);
    }

    #[rule(weight = 2)]
    fn timeout(&mut self, tc: TestCase) {
        self.failure(tc, None);
    }

    #[rule]
    fn reject(&mut self, tc: TestCase) {
        let reason = tc.draw(gs::sampled_from(&["denied", "too long"]));
        self.failure(tc, Some(reason));
    }

    #[rule]
    fn retry(&mut self, tc: TestCase) {
        let row = self.target(&tc, |r| r.status == "unconfirmed");
        let command = json!({"op":"retry", "chat":row.chat, "id":row.id});
        if row.status == "unconfirmed" {
            row.status = "queued";
        }
        let error = row.author != "will";
        self.check(command, error);
    }

    #[rule]
    fn receipt(&mut self, tc: TestCase) {
        let row = self.target(&tc, |r| r.author == "will");
        let kind = tc.draw(gs::sampled_from(&["peer", "history", "device"]));
        let command = json!({"op":"receipt", "chat":row.chat, "id":row.id, "kind":kind});
        let error = row.author != "will" || (kind == "device" && row.chat == "#dev");
        if !error {
            row.facts.insert(kind);
            row.reason = None;
            row.status = if row.facts.contains("device") {
                "delivered"
            } else if row.facts.contains("history") {
                "retained"
            } else {
                "sent"
            };
        }
        self.check(command, error);
    }

    #[rule(weight = 2)]
    fn react(&mut self, tc: TestCase) {
        self.reaction(tc, "will");
    }

    #[rule(weight = 2)]
    fn reacted(&mut self, tc: TestCase) {
        let member = tc.draw(gs::sampled_from(&["mira", "alex"]));
        self.reaction(tc, member);
    }

    #[rule]
    fn snapshot(&mut self, _tc: TestCase) {
        self.check(json!({"op":"snapshot"}), false);
    }

    #[rule]
    fn restart(&mut self, tc: TestCase) {
        drop(self.driver.take());
        self.driver = Some(Driver::open(self.path).unwrap());
        self.rev = 0;
        self.online = false;
        for row in &mut self.rows {
            if row.status == "sending" {
                row.status = "queued";
            }
        }
        self.snapshot(tc);
    }
}

#[hegel::test]
fn chat_protocol(tc: TestCase) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat");
    let mut chat = Chat {
        path: &path,
        driver: Some(Driver::open(&path).unwrap()),
        rev: 0,
        online: false,
        rows: Vec::new(),
    };
    // Give even traces with submit disabled a queued or in-flight target.
    chat.snapshot(tc.clone());
    chat.online(tc.clone());
    chat.submit(tc.clone());
    hegel::stateful::machine(chat).run(tc);
}
