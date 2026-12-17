//! A zero-latency watch stream. Both coordinators sample the same manual clock.

use crate::{
    Kind, MAX_ENVELOPE, Peer, directory,
    watch::{Coordinator, Error, Reset, StreamState},
};
use lalia_core::{LOCAL, watch::WatchError};
use serde_json::{Value, json};

const MIRA: &str = "mira";

pub(super) struct Watch {
    viewer: Coordinator,
    mira: Coordinator,
    stream: StreamState,
    now: u64,
}

impl Default for Watch {
    fn default() -> Self {
        fn endpoint(local: &str, remote: &str, label: &str) -> Peer {
            let chats = directory()
                .filter(|chat| chat.kind == Kind::Channel || chat.id == "@mira")
                .map(|mut chat| {
                    if chat.kind == Kind::Dm {
                        chat.name = label.into();
                    }
                    chat
                })
                .collect();
            Peer::new(local.into(), remote.into())
                .with_chats(chats)
                .expect("valid simulator directory")
        }

        Self::new(endpoint(LOCAL, MIRA, "Mira"), endpoint(MIRA, LOCAL, "Will"))
    }
}

impl Watch {
    pub(super) fn new(viewer: Peer, mira: Peer) -> Self {
        // A replay of a scenario should reproduce even its opaque IDs.
        Self {
            viewer: Coordinator::new(viewer, [1; 16]),
            mira: Coordinator::new(mira, [2; 16]),
            stream: StreamState::Ready,
            now: 0,
        }
    }

    pub(super) fn decorate(&self, snapshot: &mut Value) {
        self.viewer.decorate(snapshot, self.now, self.stream);
    }

    pub(super) fn line(&mut self, command: &Value) -> Option<Result<(), String>> {
        let result = match command["op"].as_str()? {
            "watch" => self.exchange(LOCAL, command),
            "watch_offer" => self.offer(command),
            "watch_join" => self.act(MIRA, json!({"op":"join"})),
            "watch_leave" => self.act(MIRA, json!({"op":"leave"})),
            "watch_escape" => self.act(MIRA, json!({"op":"escape"})),
            "watch_request" => self.act(MIRA, json!({"op":"request"})),
            "watch_grant" => self.act(MIRA, json!({"op":"grant","member":LOCAL})),
            "watch_end" => self.end(),
            "watch_finish" => self.finish(),
            "watch_disconnect" => self.disconnect(),
            "watch_negotiate" => self
                .disconnect()
                .map(|()| self.stream = StreamState::Negotiating),
            "watch_ready" if self.stream == StreamState::Negotiating => {
                self.stream = StreamState::Ready;
                Ok(())
            }
            "watch_ready" => Err(Error::StaleRequest),
            "watch_advance" => self.advance(&command["ms"]),
            _ => return None,
        };
        Some(result.map_err(|error| error.to_string()))
    }

    fn advance(&mut self, ms: &Value) -> Result<(), Error> {
        let delta = ms.as_u64().ok_or(Error::InvalidCommand)?;
        self.now = self
            .now
            .checked_add(delta)
            .filter(|&now| now < 1 << 53)
            .ok_or(WatchError::Clock)?;
        Ok(())
    }

    fn offer(&mut self, command: &Value) -> Result<(), Error> {
        let chat = match command.get("chat") {
            None => "#dev",
            Some(chat) => chat.as_str().ok_or(Error::InvalidCommand)?,
        };
        self.act(
            MIRA,
            json!({"op":"host","chat":chat,"media_id":"collection:42",
                   "title":"Alpine Light","duration_ms":1_690_000}),
        )?;
        self.act(MIRA, json!({"op":"seek","position_ms":768_000}))?;
        self.act(MIRA, json!({"op":"play"}))
    }

    fn end(&mut self) -> Result<(), Error> {
        let room = self.mira.view(self.now)?;
        let host = room["host"].as_str().ok_or(Error::NoSession)?;
        self.act(host, json!({"op":"leave"}))
    }

    fn finish(&mut self) -> Result<(), Error> {
        let room = self.mira.view(self.now)?;
        let controller = room["controller"].as_str().ok_or(Error::NoSession)?;
        self.act(
            controller,
            json!({"op":"seek","position_ms":room["duration_ms"]}),
        )
    }

    // Only synthetic actions take a fresh session and revision. Forward the
    // viewer's envelope unchanged so stale controls and callbacks can fail.
    fn act(&mut self, actor: &str, action: Value) -> Result<(), Error> {
        let room = self.mira.view(self.now)?;
        self.exchange(
            actor,
            &json!({"op":"watch","action":action,
                    "session":room["session"],"revision":room["revision"]}),
        )
    }

    fn disconnect(&mut self) -> Result<(), Error> {
        self.stream = StreamState::Offline;
        let viewer = self.viewer.disconnect(self.now);
        let mira = self.mira.disconnect(self.now);
        viewer.error.or(mira.error).map_or(Ok(()), Err)
    }

    fn exchange(&mut self, actor: &str, command: &Value) -> Result<(), Error> {
        let (from, to) = match actor {
            LOCAL => (&mut self.viewer, &mut self.mira),
            MIRA => (&mut self.mira, &mut self.viewer),
            _ => return Err(WatchError::InvalidActor.into()),
        };
        let bytes = serde_json::to_vec(command).map_err(|_| Error::InvalidCommand)?;
        if bytes.len() > MAX_ENVELOPE / 2 {
            return Err(Error::InvalidCommand);
        }
        let mut effect = from
            .line(&bytes, self.stream, self.now)
            .ok_or(Error::InvalidCommand)?;
        if let Some(request) = effect.send {
            let reply = to.receive(request, self.now).send.expect("watch reply");
            effect = from.receive(reply, self.now);
        }
        match effect.reset {
            Some(Reset::Escape { .. }) => {
                self.stream = StreamState::Offline;
                return to.peer_escaped(self.now).error.map_or(Ok(()), Err);
            }
            Some(Reset::Abandon) => self.stream = StreamState::Offline,
            Some(Reset::InvalidReply) => {
                self.stream = StreamState::Offline;
                to.disconnect(self.now);
            }
            Some(Reset::Retry) => self.stream = StreamState::Ready,
            None => {}
        }
        effect.error.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    impl Watch {
        fn snapshot(&self) -> Value {
            let mut snapshot = json!({"online":false});
            self.decorate(&mut snapshot);
            assert_eq!(snapshot["online"], false);
            snapshot
        }

        fn send(&mut self, command: Value) -> Value {
            assert_eq!(self.line(&command), Some(Ok(())), "{command}");
            let room = self.snapshot()["watch"].take();
            assert_ne!(room["pending"], true);
            room
        }

        fn viewer_action(&mut self, action: Value) -> Value {
            let room = &self.snapshot()["watch"];
            self.send(json!({"op":"watch","session":room["session"],
                            "revision":room["revision"],"action":action}))
        }
    }

    #[hegel::test]
    fn private_pause_follows_the_viewer_across_chats(tc: TestCase) {
        let mut w = Watch::default();
        assert_eq!(
            w.snapshot(),
            json!({"online":false,"watch_stream":"ready","watch_available":true,"watch_can_retry":false,"watch":null,
                "watch_chats":directory().filter(|chat|chat.id!="@noah").map(|chat|chat.id).collect::<Vec<_>>()})
        );
        let preview = w.send(json!({"op":"watch_offer"}));
        assert_eq!(preview["status"], "preview");
        assert_eq!(preview["members"][0]["label"], "Mira");
        assert_eq!(preview["position_ms"], 768_000);
        assert_eq!(preview["chat"], "#dev");
        let mut room = w.viewer_action(json!({"op":"join"}));
        let mut elapsed = 0;
        let mut paused = None;
        let mut status = "syncing";
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(5).max_value(35)) {
            match tc.draw(gs::integers::<u8>().max_value(4)) {
                0 if paused.is_none() => {
                    room = w.viewer_action(json!({"op":"ready","target":room["target"]}));
                    status = "in_sync";
                }
                1 if paused.is_none() => {
                    paused = Some(room["position_ms"].as_u64().unwrap());
                    room = w.viewer_action(json!({"op":"pause_for_me","position_ms":paused}));
                    status = "paused_here";
                }
                1 => {
                    room = w.viewer_action(json!({"op":"rejoin"}));
                    paused = None;
                    status = "syncing";
                }
                2 => {
                    assert_eq!(w.line(&json!({"op":"snapshot","chat":"@mira"})), None);
                    assert_eq!(w.snapshot()["watch"], room);
                }
                _ => {
                    let ms = tc.draw(gs::integers::<u64>().max_value(200_000));
                    elapsed += ms;
                    room = w.send(json!({"op":"watch_advance","ms":ms}));
                }
            }
            let group = (768_000 + elapsed).min(1_690_000);
            assert_eq!(room["as_of_ms"], elapsed);
            assert_eq!(room["group_position_ms"], group);
            assert_eq!(room["position_ms"], paused.unwrap_or(group));
            assert_eq!(room["playing"], group < 1_690_000);
            assert_eq!(room["status"], status);
        }
        assert_eq!(w.viewer_action(json!({"op":"leave"}))["status"], "preview");
    }

    #[hegel::test]
    fn handing_off_control_does_not_transfer_the_room(tc: TestCase) {
        let mut w = Watch::default();
        let hosting = tc.draw(gs::booleans());
        if hosting {
            w.viewer_action(json!({"op":"host","chat":"#dev","media_id":"clip",
                                   "title":"Clip","duration_ms":3000}));
            w.send(json!({"op":"watch_join"}));
        } else {
            w.send(json!({"op":"watch_offer","chat":"@mira"}));
            w.viewer_action(json!({"op":"join"}));
        }
        let mut controlling = hosting;
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(8)) {
            let room = if controlling {
                let request = w.send(json!({"op":"watch_request"}));
                assert_eq!(request["peer_requesting"], true);
                w.viewer_action(json!({"op":"grant","member":request["peer"]}))
            } else {
                let stale = &w.snapshot()["watch"];
                w.viewer_action(json!({"op":"request"}));
                let room = w.send(json!({"op":"watch_grant"}));
                assert_eq!(
                    w.line(&json!({"op":"watch","action":{"op":"pause"},
                                   "session":stale["session"],"revision":stale["revision"]})),
                    Some(Err("stale_revision".into()))
                );
                room
            };
            controlling = !controlling;
            assert_eq!(room["can_control"], controlling);
            assert_eq!(room["host"] == room["me"], hosting);
            assert_eq!(room["request_count"], 0);
        }
        let finished = w.send(json!({"op":"watch_finish"}));
        assert_eq!(finished["as_of_ms"], 0);
        assert_eq!(finished["ended_at_end"], true);
        assert_eq!(finished["member_count"], 2);
        if hosting {
            assert_eq!(w.send(json!({"op":"watch_leave"}))["member_count"], 1);
        }
        let ended = w.send(json!({"op":"watch_end"}));
        assert_eq!(ended["reason"], "host_left");
        assert_eq!(ended["member_count"], 0);
    }

    #[test]
    fn negotiation_waits_for_a_preface_or_explicit_abandon() {
        let mut w = Watch::default();
        let preview = w.send(json!({"op":"watch_offer"}));
        let waiting = w.send(json!({"op":"watch_negotiate"}));
        assert_eq!(waiting["controls"], json!(["dismiss", "abandon"]));
        assert_eq!(w.snapshot()["watch_stream"], "negotiating");
        assert_eq!(w.snapshot()["watch_available"], false);
        assert_eq!(w.snapshot()["watch_can_retry"], false);
        w.send(json!({"op":"watch_advance","ms":1_000_000}));
        assert_eq!(
            w.line(&json!({"op":"watch","action":{"op":"retry"}})),
            Some(Err("busy".into()))
        );
        let offline = w.viewer_action(json!({"op":"abandon"}));
        assert_eq!(offline["session"], preview["session"]);
        assert_eq!(offline["controls"], json!(["dismiss", "retry"]));
        assert_eq!(w.snapshot()["watch_stream"], "offline");
        assert_eq!(
            w.line(&json!({"op":"watch_ready"})),
            Some(Err("stale_request".into()))
        );
        let ready = w.viewer_action(json!({"op":"retry"}));
        assert_eq!(ready["controls"], json!(["host", "dismiss"]));
        assert_eq!(w.snapshot()["watch_stream"], "ready");
        w.send(json!({"op":"watch_negotiate"}));
        w.send(json!({"op":"watch_ready"}));
        assert_eq!(
            w.line(&json!({"op":"watch","action":{"op":"abandon"}})),
            Some(Err("busy".into()))
        );
        assert_eq!(w.snapshot()["watch_stream"], "ready");
    }

    #[test]
    fn mira_can_signal_exit_and_ask_to_host_without_erasing_our_room() {
        let mut w = Watch::default();
        w.viewer_action(json!({"op":"host","chat":"#dev","media_id":"clip",
                               "title":"Clip","duration_ms":3000}));
        let left = w.send(json!({"op":"watch_escape"}));
        assert_eq!(left["reason"], "peer_escaped");
        assert_eq!(left["controls"], json!(["dismiss", "retry"]));
        w.viewer_action(json!({"op":"retry"}));
        assert_eq!(
            w.line(&json!({"op":"watch_offer"})),
            Some(Err("room_active".into()))
        );
        let notice = &w.snapshot()["watch"];
        assert_eq!(notice["peer_wants_to_host"], true);
        assert_eq!(notice["title"], "Clip");
        assert_eq!(notice["controls"], json!(["resume", "host", "dismiss"]));
        w.viewer_action(json!({"op":"dismiss"}));
        assert_eq!(w.send(json!({"op":"watch_offer"}))["status"], "preview");
    }

    #[test]
    fn interruption_requires_retry_and_a_fresh_visit() {
        let mut w = Watch::default();
        w.viewer_action(json!({"op":"host","chat":"#dev","media_id":"clip",
                               "title":"Clip","duration_ms":3000}));
        w.send(json!({"op":"watch_join"}));
        w.viewer_action(json!({"op":"play"}));
        w.send(json!({"op":"watch_advance","ms":350}));
        let lost = w.send(json!({"op":"watch_disconnect"}));
        assert_eq!(lost["status"], "interrupted");
        assert_eq!(w.snapshot()["watch_available"], false);
        assert_eq!(w.snapshot()["watch_can_retry"], true);
        assert_eq!(
            w.line(&json!({"op":"watch_offer"})),
            Some(Err("disconnected".into()))
        );
        w.send(json!({"op":"watch_advance","ms":100}));
        w.viewer_action(json!({"op":"retry"}));
        let resumed = w.viewer_action(json!({"op":"resume"}));
        assert_ne!(resumed["session"], lost["session"]);
        assert_eq!(resumed["member_count"], 1);
        assert_eq!(resumed["position_ms"], 350);
        assert_eq!(resumed["as_of_ms"], 450);
        assert!(w.viewer_action(json!({"op":"escape"})).is_null());
        assert_eq!(w.snapshot()["watch_available"], false);
        w.viewer_action(json!({"op":"retry"}));
        assert_eq!(w.send(json!({"op":"watch_offer"}))["status"], "preview");
    }

    #[test]
    fn invalid_audience_and_time_do_not_change_the_room() {
        let mut w = Watch::default();
        assert_eq!(
            w.line(&json!({"op":"watch_offer","chat":"@noah"})),
            Some(Err("not_allowed".into()))
        );
        let preview = w.send(json!({"op":"watch_offer"}));
        for (ms, error) in [
            (json!(-1), "invalid_command"),
            (json!(1_u64 << 53), "clock"),
        ] {
            assert_eq!(
                w.line(&json!({"op":"watch_advance","ms":ms})),
                Some(Err(error.into()))
            );
            assert_eq!(w.snapshot()["watch"], preview);
        }
    }
}
