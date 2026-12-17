//! Process-local scenario controls, never installed by the paired binary.
mod account;
mod setup;
mod watch;

use crate::{driver::Driver, files::simulation::Files};
use serde_json::Value;

#[derive(Default)]
pub struct Simulator {
    pairing: setup::Pairing,
    chat: Driver,
    files: Files,
    account: account::Account,
    watch: watch::Watch,
}

/// One in-process `lalia-core` session, including any setup-to-chat handoff.
pub struct JsonLines {
    simulator: Simulator,
}

impl JsonLines {
    pub fn new(simulator: Simulator) -> Self {
        Self { simulator }
    }

    /// Send one record without its LF and return the complete LF-terminated
    /// reply. Even empty or non-UTF-8 input gets a snapshot from the simulator.
    pub fn send(&mut self, line: &[u8]) -> std::io::Result<String> {
        if line.contains(&b'\n') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected a single record without LF",
            ));
        }
        Ok(format!("{}\n", self.simulator.line(line)))
    }
}

impl Simulator {
    pub fn setup() -> Self {
        Self {
            pairing: setup::Pairing::unpaired(setup::Endpoint::First),
            ..Self::default()
        }
    }

    pub fn setup_other() -> Self {
        Self {
            pairing: setup::Pairing::unpaired(setup::Endpoint::Other),
            ..Self::default()
        }
    }

    pub fn open(path: &std::path::Path) -> std::io::Result<Self> {
        Ok(Self {
            chat: Driver::open(path)?,
            ..Self::default()
        })
    }

    pub fn line(&mut self, line: &[u8]) -> Value {
        if let Some(mut view) = self.pairing.line(line, &mut self.chat) {
            if view.get("setup").is_none() {
                self.decorate(&mut view, None);
            } else if let setup::Pairing::Paired(endpoint, policy) = &self.pairing {
                let local = setup::directory(policy, lalia_core::LOCAL, "mira");
                let remote = setup::directory(policy, "mira", lalia_core::LOCAL);
                let ids = (endpoint.id(), endpoint.opposite().id());
                self.chat = self.chat.start_simulated_chat(&local, ids.0);
                self.files = Files::new(setup::directory(policy, ids.0, ids.1), ids);
                self.watch = watch::Watch::new(local, remote);
            }
            return view;
        }
        let mut account_reply = None;
        let scenario = serde_json::from_slice::<Value>(line)
            .ok()
            .and_then(|command| {
                let seq = command["seq"].as_u64();
                if !self.pairing.has_account()
                    && command["op"]
                        .as_str()
                        .is_some_and(|op| op.starts_with("register_") || op.starts_with("account_"))
                {
                    let mut view = self
                        .chat
                        .snapshot(seq, Some("registration_unconfigured".into()));
                    view["error_kind"] = "registration_unconfigured".into();
                    return Some(view);
                }
                if let Some(reply) = self.account.line(&command) {
                    account_reply = Some(reply);
                    return Some(self.chat.snapshot(seq, None));
                }
                if seq.is_none() && !command["seq"].is_null() {
                    if command["op"] == "watch" {
                        let mut view = self.chat.snapshot(None, Some("invalid_command".into()));
                        view["error_kind"] = "invalid_command".into();
                        return Some(view);
                    }
                    return None;
                }
                let (result, file) = match self.watch.line(&command) {
                    Some(result) => (result, false),
                    None => (self.files.line(&mut self.chat, &command)?, true),
                };
                let error = result.err();
                let mut view = self.chat.snapshot(seq, error.clone());
                if let Some(error) = error {
                    if file {
                        view["file_error"] = error.clone().into();
                    }
                    view["error_kind"] = error.into();
                }
                Some(view)
            });
        let mut view = scenario.unwrap_or_else(|| self.chat.line(line).0);
        self.decorate(&mut view, account_reply);
        view
    }

    fn decorate(&self, view: &mut Value, reply: Option<account::Response>) {
        self.files.decorate(view);
        self.chat.link_attachments(view);
        self.pairing.decorate(view);
        if self.pairing.has_account() {
            self.account.decorate(view, reply);
        }
        self.watch.decorate(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use serde_json::json;

    #[hegel::test]
    fn independent_scenarios_replay_without_leaking_private_replies(tc: TestCase) {
        let actions = [
            json!({"op":"watch_offer"}),
            json!({"op":"watch_disconnect"}),
            json!({"op":"watch_advance","ms":125}),
            json!({"op":"watch","action":{"op":"join"}}),
            json!({"op":"watch","action":{"op":"pause_for_me","position_ms":100}}),
            json!({"op":"watch","action":{"op":"rejoin"}}),
            json!({"op":"watch","action":{"op":"leave"}}),
            json!({"op":"watch","action":{"op":"retry"}}),
            json!({"op":"watch","action":{"op":"escape"}}),
            json!({"op":"file_offer"}),
            json!({"op":"file_progress","bytes":1}),
            json!({"op":"register_begin"}),
            json!({"op":"account_confirm"}),
            json!({"op":"register_finish","code":"01234567"}),
            json!({"op":"snapshot","limit":1}),
            json!({"op":"retry","chat":"#dev","id":"missing"}),
        ];
        let mut sim = Simulator::default();
        let mut replay = Simulator::default();
        let mut previous = sim.line(br#"{"op":"snapshot"}"#);
        assert_eq!(previous, replay.line(br#"{"op":"snapshot"}"#));
        assert_eq!(previous["account"]["state"], "unknown");
        assert_eq!(previous["files"], json!([]));
        assert_eq!(previous["watch"], Value::Null);
        assert_eq!(previous["watch_available"], true);
        for (seq, mut action) in tc
            .draw(
                gs::vecs(gs::sampled_from(&actions))
                    .min_size(3)
                    .max_size(25),
            )
            .into_iter()
            .enumerate()
        {
            action["seq"] = json!(seq);
            if action["op"] == "watch" && previous["watch"].is_object() {
                action["session"] = previous["watch"]["session"].clone();
                action["revision"] = previous["watch"]["revision"].clone();
            }
            let bytes = serde_json::to_vec(&action).unwrap();
            let next = sim.line(&bytes);
            assert_eq!(next, replay.line(&bytes));
            assert_eq!(next["seq"], seq);
            assert_eq!(next["rev"], seq + 2);
            assert_eq!(next["watch_chats"], previous["watch_chats"]);
            if let Some(chat) = next["watch"].get("chat") {
                assert!(next["watch_chats"].as_array().unwrap().contains(chat));
            }
            assert_eq!(next["watch_can_retry"], next["watch_available"] == false);
            let op = action["op"].as_str().unwrap();
            if !op.starts_with("watch") {
                assert_eq!(next["watch"], previous["watch"]);
            }
            if !op.starts_with("file") {
                assert_eq!(next["files"], previous["files"]);
                assert!(next.get("file_error").is_none());
            }
            if op != "register_begin" {
                assert!(next["account"].get("browser_url").is_none());
            }
            previous = next;
        }
    }

    #[test]
    fn watch_audience_matches_host_permission_and_bad_actions_cannot_join() {
        let snapshot = Simulator::default().line(br#"{"op":"snapshot"}"#);
        let ids = snapshot["watch_chats"].as_array().unwrap();
        assert!(ids.contains(&json!("@mira")));
        assert!(!ids.contains(&json!("@noah")));
        for chat in snapshot["chats"].as_array().unwrap() {
            let mut sim = Simulator::default();
            let offer = json!({"op":"watch_offer","chat":chat["id"]});
            let preview = sim.line(offer.to_string().as_bytes());
            if !ids.contains(&chat["id"]) {
                assert_eq!(preview["error_kind"], "not_allowed");
                continue;
            }
            assert_eq!(preview["watch"]["status"], "preview");
            for (seq, action) in [
                (json!(1), json!(["join"])),
                (json!(-1), json!({"op":"join"})),
            ] {
                let cmd = json!({"op":"watch","seq":seq,"action":action,
                    "session":preview["watch"]["session"],"revision":preview["watch"]["revision"]});
                let view = sim.line(cmd.to_string().as_bytes());
                assert_eq!(view["error_kind"], "invalid_command");
                assert_eq!(view["seq"], json!(seq.as_u64()));
                assert_eq!(view["watch_chats"], snapshot["watch_chats"]);
                assert_eq!(view["watch"], preview["watch"]);
            }
        }
    }
}
