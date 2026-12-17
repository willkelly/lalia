//! Durable, explicitly published metadata on the current chat connection.
use std::path::Path;

use lalia::{Ack, Peer, calendar, catalog};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Message {
    Calendar(calendar::Message),
    Catalog(catalog::Message),
}

pub(super) struct Publications {
    calendar: Option<calendar::Coordinator>,
    catalog: Option<catalog::Coordinator>,
}

pub(super) struct Reply {
    pub seq: Option<u64>,
    pub error: Option<String>,
}

impl Publications {
    pub fn open(dir: &Path, peer: Peer, local: &str, remote: &str) -> Self {
        // A damaged book disables only its own commands, receives and replay.
        Self {
            calendar: calendar::Coordinator::open(dir, peer.clone(), local, remote)
                .inspect_err(|e| eprintln!("Calendar storage unavailable: {e}"))
                .ok(),
            catalog: catalog::Coordinator::open(dir, peer, local, remote)
                .inspect_err(|e| eprintln!("Catalog storage unavailable: {e}"))
                .ok(),
        }
    }

    pub fn line(&mut self, line: &[u8], mut send: impl FnMut(Message)) -> Option<Reply> {
        let command: Value = serde_json::from_slice(line).ok()?;
        let seq = command["seq"].as_u64();
        let error = match (
            command["op"].as_str()?,
            &mut self.calendar,
            &mut self.catalog,
        ) {
            ("calendar", Some(calendar), _) => {
                let reply = calendar.command(command)?;
                for message in reply.send {
                    send(Message::Calendar(message));
                }
                reply.error.map(|e| e.to_string())
            }
            ("catalog", _, Some(catalog)) => {
                let reply = catalog.command(command)?;
                for message in reply.send {
                    send(Message::Catalog(message));
                }
                reply.error.map(String::from)
            }
            ("calendar" | "catalog", _, _) => Some("storage".into()),
            _ => return None,
        };
        Some(Reply { seq, error })
    }

    pub fn connected(&mut self, mut send: impl FnMut(Message)) {
        if let Some(calendar) = &mut self.calendar {
            for message in calendar.connected().send {
                send(Message::Calendar(message));
            }
        }
        if let Some(catalog) = &self.catalog {
            for message in catalog.connected().send {
                send(Message::Catalog(message));
            }
        }
    }

    pub fn receive(
        &mut self,
        authenticated: &str,
        message: Message,
        mut send: impl FnMut(Message),
    ) -> (Ack, bool) {
        let (error, changed) = match message {
            Message::Calendar(message) => {
                let Some(calendar) = &mut self.calendar else {
                    return unavailable();
                };
                let reply = calendar.receive(authenticated, message);
                for message in reply.send {
                    send(Message::Calendar(message));
                }
                (reply.error.map(|e| e.to_string()), reply.changed)
            }
            Message::Catalog(message) => {
                let Some(catalog) = &mut self.catalog else {
                    return unavailable();
                };
                let reply = catalog.receive(authenticated, message);
                (reply.error.map(String::from), reply.changed)
            }
        };
        match error {
            None => (Ack::ACCEPTED, changed),
            Some(reason) if matches!(reason.as_str(), "storage" | "reopen") => unavailable(),
            Some(reason) => (Ack::Rejected { reason }, false),
        }
    }

    pub fn decorate(&self, snapshot: &mut Value) {
        snapshot["calendar"] = self
            .calendar
            .as_ref()
            .map(calendar::Coordinator::view)
            .unwrap_or_default();
        snapshot["catalog"] = self
            .catalog
            .as_ref()
            .map(catalog::Coordinator::view)
            .unwrap_or_default();
        for feature in ["calendar", "catalog"] {
            if snapshot[feature].is_null() {
                snapshot[format!("{feature}_error")] = "storage".into();
            }
        }
    }
}

fn unavailable() -> (Ack, bool) {
    (
        Ack::Deferred {
            reason: "storage unavailable".into(),
        },
        false,
    )
}

#[cfg(test)]
mod catalog_tests {
    use crate::{Pair, Paired, Peer, run, tests::local};
    use hegel::{TestCase, generators as gs};
    use serde_json::{Value, json};
    use std::io::Write;

    #[hegel::test(test_cases = 24)]
    fn every_tagged_catalog_command_gets_one_paired_driver_answer(tc: TestCase) {
        let other = format!("#other{}", tc.draw(gs::text().max_size(24)));
        let actions = gs::sampled_from(vec![
            (json!({"op":"browse","chat":"#dev"}), None),
            (json!({"op":"browse","chat":other}), Some("invalid_page")),
            (
                json!({"op":"browse","chat":"#dev","limit":0}),
                Some("invalid_page"),
            ),
            (
                json!({"op":"publish","chat":"#dev","id":"x","title":"Book"}),
                None,
            ),
            (
                json!({"op":"publish","chat":"#dev","id":"x","title":" "}),
                Some("invalid_listing"),
            ),
            (
                json!({"op":"publish","chat":other,"id":"x","title":"Book"}),
                Some("not_allowed"),
            ),
            (
                json!({"op":"unlist","chat":other,"id":"x"}),
                Some("not_allowed"),
            ),
            (json!({"op":"unlist","chat":"#dev","id":"x"}), None),
            (
                json!({"op":"browse","chat":"#dev","limti":5}),
                Some("invalid_command"),
            ),
            (Value::Null, Some("invalid_command")),
        ]);
        let unavailable = tc.draw(gs::booleans());
        let mut input = vec![];
        let mut expected = vec![];
        let mut published = false;
        let step = gs::tuples!(gs::integers::<u64>(), actions);
        for (seq, (action, mut error)) in tc.draw(gs::vecs(step).min_size(6).max_size(24)) {
            if unavailable {
                error = Some("storage");
            } else if error.is_none() {
                if action["op"] == "publish" {
                    published = true;
                } else if action["op"] == "unlist" && !published {
                    error = Some("unknown_listing");
                }
            }
            let command = json!({"op":"catalog","seq":seq,"action":action});
            writeln!(input, "{command}").unwrap();
            expected.push((seq, json!(error)));
        }

        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let dir = tempfile::tempdir().unwrap();
                let dir = dir.path();
                let endpoint = local(dir).await;
                let id = endpoint.id().to_string();
                let remote = iroh::SecretKey::generate().public();
                let offline = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                let pair: Pair = serde_json::from_value(json!({
                    "remote":remote, "bind":"127.0.0.1:0", "address":offline.local_addr().unwrap()
                }))
                .unwrap();
                let peer = Peer::new(id.clone(), remote.to_string());
                let _lock = unavailable.then(|| {
                    lalia::catalog::Coordinator::open(dir, peer.clone(), &id, &remote.to_string())
                        .unwrap()
                });
                let driver = Paired::open(&dir.join("chat"), peer).unwrap();
                let mut answers = vec![];
                // Drain through EOF: stopping at the first matching seq would
                // miss duplicated replies, especially for the last command.
                run(
                    dir,
                    endpoint,
                    pair,
                    driver,
                    reqwest::RequestBuilder::send,
                    &input[..],
                    |snapshot| {
                        if !snapshot["seq"].is_null() {
                            assert_eq!(snapshot["error"], snapshot["error_kind"]);
                            assert_eq!(snapshot["catalog"].is_null(), unavailable);
                            answers.push((
                                snapshot["seq"].as_u64().unwrap(),
                                snapshot["error"].clone(),
                            ));
                        }
                        Ok(())
                    },
                )
                .await
                .unwrap();
                assert_eq!(answers, expected);
            });
    }
}
