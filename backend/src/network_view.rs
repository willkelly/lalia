//! Project the public channel for Flutter. Routes describe live connections;
//! only the signing device identifies the author of a relayed post.

use crate::transport::CHAT_GENERATION;
use iroh::EndpointId;
use lalia_core::{
    GENERAL_CHAT, LOCAL, SAFE_CHAT,
    history::{
        Id, SlotState,
        channel::{NativeChannels, Row, channel_name_key, native_chat, reserved_channel_name},
    },
};
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Offline,
    Full,
    /// The remote endpoint's full-protocol generation.
    Text(u32),
}

impl Status {
    fn route(self) -> Value {
        match self {
            Self::Offline => json!({"status": "offline"}),
            Self::Full => json!({"status": "online"}),
            Self::Text(remote) => {
                let mut route = json!({"status": "online", "safe_mode": "text_only"});
                match CHAT_GENERATION.cmp(&remote) {
                    Ordering::Less => route["update_needed"] = "local".into(),
                    Ordering::Greater => route["update_needed"] = "remote".into(),
                    Ordering::Equal => {}
                }
                route
            }
        }
    }
}

pub struct Snapshot<'a> {
    pub genesis: [u8; 32],
    pub local: EndpointId,
    pub routes: &'a BTreeMap<EndpointId, Status>,
    pub rows: Vec<Row>,
    pub general: Option<(Vec<Row>, &'a BTreeSet<Id>)>,
    pub native: Option<(NativeChannels, bool)>,
    pub authors: &'a BTreeMap<Id, EndpointId>,
    pub sent: &'a BTreeSet<Id>,
    pub seq: Option<u64>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct View {
    rev: u64,
}

impl View {
    pub fn snapshot(&mut self, data: Snapshot<'_>) -> Value {
        self.rev += 1;
        let routes = data
            .routes
            .iter()
            .map(|(endpoint, status)| (endpoint.to_string(), status.route()))
            .collect();
        let mut snapshot = json!({
            "rev": self.rev, "seq": data.seq, "error": data.error,
            "online": data.routes.values().any(|s| *s != Status::Offline),
            "simulated": false, "reactions": false,
            "local_endpoint": data.local.to_string(), "network_id": hex::encode(data.genesis),
            "chats": [{"id": SAFE_CHAT, "name": "Safe mode", "kind": "channel"}],
        });
        snapshot["routes"] = Value::Object(routes);
        let mut rows = data.rows(SAFE_CHAT, &data.rows, data.sent);
        if let Some((posts, sent)) = &data.general {
            snapshot["default_chat"] = GENERAL_CHAT.into();
            snapshot["chats"].as_array_mut().unwrap().insert(
                0,
                json!({"id": GENERAL_CHAT, "name": "General", "kind": "channel", "encrypted": true}),
            );
            rows.extend(data.rows(GENERAL_CHAT, posts, sent));
            if let Some((native, writable)) = &data.native {
                snapshot["native_channels"] = (*writable).into();
                let chats = snapshot["chats"].as_array_mut().unwrap();
                let mut names = BTreeMap::new();
                for channel in native.channels.values() {
                    *names
                        .entry(channel_name_key(&channel.name))
                        .or_insert(0usize) += 1;
                }
                for (scope, channel) in &native.channels {
                    let id = native_chat(scope);
                    let mut name = channel.name.clone();
                    // A literal name can itself include a generated suffix.
                    // Reserve all requested names before qualifying namesakes.
                    let key = channel_name_key(&name);
                    if reserved_channel_name(key.trim()) || names[&key] > 1 {
                        let suffix = hex::encode(scope);
                        name = (8..=suffix.len())
                            .step_by(2)
                            .map(|end| format!("{} ({})", channel.name, &suffix[..end]))
                            .find(|candidate| !names.contains_key(&channel_name_key(candidate)))
                            .unwrap_or_else(|| id[1..].into());
                        names.insert(channel_name_key(&name), 1);
                    }
                    let mut chat = json!({"id": id, "name": format!("#{name}"), "kind": "channel", "encrypted": true});
                    if name != channel.name {
                        // A suffix can also be literal text. Clients must
                        // not guess the requested name by stripping it.
                        chat["creation_key"] = key.into();
                    }
                    chats.push(chat);
                    rows.extend(data.rows(&id, &channel.rows, sent));
                }
            }
        }
        snapshot["rows"] = Value::Array(rows);
        snapshot
    }
}

/// Render a stream of borrowed messages without cloning a second history
/// of envelopes. Client IDs are unique only per writer and conversation.
pub struct TextRows<'a> {
    local: EndpointId,
    authors: BTreeMap<EndpointId, Arc<str>>,
    seen: BTreeSet<(EndpointId, &'a str)>,
}

/// A presentation decision for one ordered row. Never owns the body or
/// a second copy of the client ID. Remote author spellings are shared.
pub struct TextIdentity {
    author: Option<Arc<str>>,
    fallback: bool,
}

impl<'a> TextRows<'a> {
    pub fn new(local: EndpointId) -> Self {
        Self {
            local,
            authors: BTreeMap::new(),
            seen: BTreeSet::new(),
        }
    }

    pub fn identify(&mut self, endpoint: EndpointId, client: &'a str) -> TextIdentity {
        TextIdentity {
            author: (endpoint != self.local).then(|| {
                self.authors
                    .entry(endpoint)
                    .or_insert_with(|| endpoint.to_string().into())
                    .clone()
            }),
            fallback: client.contains(':') || !self.seen.insert((endpoint, client)),
        }
    }
}

impl TextIdentity {
    fn base(chat: &str, event_id: &str) -> Value {
        json!({
            "chat": chat, "event_id": event_id, "reply": null, "ts": null, "reason": null,
            "attempt": 0, "status": "received", "reactions": {},
            "peer": false, "history": false, "device": false,
        })
    }

    pub fn message(
        &self,
        chat: &str,
        event_id: &str,
        client: &str,
        text: &str,
        ts: Option<i64>,
        sent: bool,
    ) -> Value {
        let mut view = Self::base(chat, event_id);
        let fallback;
        let client = if self.fallback {
            fallback = format!("event:{event_id}");
            &fallback
        } else {
            client
        };
        if let Some(author) = &self.author {
            view["author"] = author.as_ref().into();
            view["id"] = format!("{author}:{client}").into();
        } else {
            view["author"] = LOCAL.into();
            view["id"] = client.into();
            view["peer"] = sent.into();
            view["status"] = if sent { "sent" } else { "queued" }.into();
        }
        view["text"] = text.into();
        view["ts"] = ts.into();
        view
    }
}

impl Snapshot<'_> {
    fn rows(&self, chat: &str, posts: &[Row], sent: &BTreeSet<Id>) -> Vec<Value> {
        let mut messages = TextRows::new(self.local);
        // Resolve only the parents actually cited. Never substitute a
        // mutable client ID or show unverified text as someone else's.
        let mut parents: BTreeMap<_, Option<u64>> = posts
            .iter()
            .filter_map(|row| Some((row.message.as_ref()?.1.reply.as_deref()?, None)))
            .collect();
        let mut rows = Vec::with_capacity(posts.len());
        for row in posts {
            let event = row.slot.key.event();
            let event_id = hex::encode(event);
            let mut view;
            if row.slot.state == SlotState::Event
                && let Some((device, post)) = &row.message
                && let Some(&endpoint) = self.authors.get(device)
            {
                view = messages.identify(endpoint, &post.id).message(
                    chat,
                    &event_id,
                    &post.id,
                    &post.text,
                    post.ts,
                    sent.contains(&event),
                );
                if row.disputed {
                    view["disputed"] = true.into();
                }
                if row.already_displayed {
                    view["already_displayed"] = true.into();
                }
                if row.clock_skew {
                    view["clock_skew"] = true.into();
                }
                if chat == GENERAL_CHAT
                    && let Some(depth) = row.slot.key.depth()
                {
                    if let Some(parent) = &post.reply {
                        view["reply_event"] = json!(parent);
                        if !matches!(parents.get(parent.as_str()), Some(Some(d)) if *d < depth) {
                            view["reply_unavailable"] = true.into();
                        }
                    }
                    if let Some(entry) = parents.get_mut(event_id.as_str()) {
                        *entry = Some(depth);
                    }
                }
            } else {
                view = TextIdentity::base(chat, &event_id);
                view["id"] = format!("gap:{event_id}").into();
                view["author"] = "".into();
                view["text"] = "".into();
                view["gap"] = match row.slot.state {
                    SlotState::Missing | SlotState::MissingBody => "missing",
                    SlotState::Pending => "pending",
                    SlotState::Unsupported => "unsupported",
                    SlotState::Event => "author",
                }
                .into();
            }
            if row.late {
                view["late"] = true.into();
            }
            rows.push(view);
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_core::{
        Envelope,
        history::{Slot, SortKey},
    };

    fn endpoint(seed: u8) -> EndpointId {
        iroh::SecretKey::from_bytes(&[seed; 32]).public()
    }

    fn post(event: u8, device: u8, id: &str) -> Row {
        Row {
            disputed: false,
            slot: Slot {
                key: SortKey::At {
                    depth: 1,
                    event: [event; 32],
                },
                state: SlotState::Event,
            },
            late: false,
            already_displayed: false,
            clock_skew: false,
            message: Some((
                [device; 32],
                Envelope {
                    id: id.into(),
                    chat: SAFE_CHAT.into(),
                    text: "hello".into(),
                    ts: Some(42),
                    reply: None,
                    extensions: BTreeMap::new(),
                },
            )),
        }
    }

    #[test]
    fn quotes_resolve_only_to_an_earlier_visible_event_in_the_same_view() {
        let mut answer = post(3, 9, "answer");
        answer.message.as_mut().unwrap().1.reply = Some("02".repeat(32));
        let mut parent = post(2, 8, "same");
        let authors = BTreeMap::from([([8; 32], endpoint(2)), ([9; 32], endpoint(1))]);
        let sent = BTreeSet::new();
        let view = Snapshot {
            native: None,
            general: None,
            genesis: [1; 32],
            local: endpoint(1),
            routes: &BTreeMap::new(),
            rows: vec![],
            authors: &authors,
            sent: &sent,
            seq: None,
            error: None,
        };
        let mut posts = vec![post(1, 8, "same"), answer];
        let check = |posts: &[Row], available| {
            let rows = view.rows(GENERAL_CHAT, posts, &sent);
            let reply = rows.last().unwrap();
            assert_eq!(reply["reply_event"], "02".repeat(32));
            assert!(reply["reply"].is_null());
            assert_eq!(reply["reply_unavailable"].is_null(), available);
            assert_eq!(reply["text"], "hello");
        };
        check(&posts, false);
        parent.slot.state = SlotState::Unsupported;
        posts.insert(1, parent);
        posts[2].slot.key = SortKey::At {
            depth: 2,
            event: [3; 32],
        };
        check(&posts, false);
        posts[1].slot.state = SlotState::Event;
        check(&posts, true);
        // Both signed siblings remain visible. A dispute cannot redirect
        // a quote, nor can the other sibling fill in after a witnessed cut.
        posts[0].disputed = true;
        posts[1].disputed = true;
        check(&posts, true);
        let cut = posts.remove(1);
        check(&posts, false);
        posts.insert(1, cut);
        posts[1].slot.key = SortKey::At {
            depth: 2,
            event: [2; 32],
        };
        check(&posts, false);
    }

    #[test]
    fn link_compatibility_is_local_to_each_route() {
        let mut view = View::default();
        let mut routes = BTreeMap::from([(endpoint(2), Status::Offline)]);
        let authors = BTreeMap::new();
        let sent = BTreeSet::new();
        let mut snapshot = |routes: &BTreeMap<_, _>, seq, error| {
            view.snapshot(Snapshot {
                native: None,
                general: None,
                genesis: [0xab; 32],
                local: endpoint(1),
                routes,
                rows: vec![],
                authors: &authors,
                sent: &sent,
                seq,
                error,
            })
        };
        let first = snapshot(&routes, None, None);
        assert_eq!(
            first,
            json!({
                "rev": 1, "seq": null, "error": null, "online": false,
                "simulated": false, "reactions": false,
                "network_id": "ab".repeat(32), "local_endpoint": hex::encode(endpoint(1).as_bytes()),
                "routes": {(hex::encode(endpoint(2).as_bytes())): {"status": "offline"}},
                "chats": [{"id": "#safe-mode", "name": "Safe mode", "kind": "channel"}],
                "rows": [],
            })
        );
        routes.insert(endpoint(3), Status::Text(CHAT_GENERATION));
        assert_eq!(snapshot(&routes, None, None)["online"], true);
        routes.insert(endpoint(4), Status::Full);
        routes.insert(endpoint(5), Status::Text(CHAT_GENERATION + 1));
        routes.insert(endpoint(6), Status::Text(CHAT_GENERATION - 1));
        let mixed = snapshot(&routes, Some(9), Some("bad command".into()));
        assert_eq!(mixed["rev"], 3);
        assert_eq!(mixed["seq"], 9);
        assert_eq!(mixed["error"], "bad command");
        assert!(mixed.get("safe_mode").is_none());
        assert!(mixed.get("update_needed").is_none());
        assert!(mixed.get("remote_endpoint").is_none());
        assert_eq!(
            mixed["routes"],
            json!({
                (endpoint(2).to_string()): {"status": "offline"},
                (endpoint(3).to_string()): {"status": "online", "safe_mode": "text_only"},
                (endpoint(4).to_string()): {"status": "online"},
                (endpoint(5).to_string()): {"status": "online", "safe_mode": "text_only", "update_needed": "local"},
                (endpoint(6).to_string()): {"status": "online", "safe_mode": "text_only", "update_needed": "remote"},
            })
        );
    }

    #[test]
    fn relays_and_reused_client_ids_cannot_change_authorship_or_receipts() {
        let remote = endpoint(2);
        let mut late = post(2, 8, "same");
        late.late = true;
        late.disputed = true;
        let mut restored = post(3, 8, "same");
        restored.already_displayed = true;
        let snapshot = View::default().snapshot(Snapshot {
            native: None,
            general: None,
            genesis: [0; 32],
            local: endpoint(1),
            routes: &BTreeMap::from([(endpoint(3), Status::Full)]),
            authors: &BTreeMap::from([([7; 32], endpoint(1)), ([8; 32], remote)]),
            sent: &BTreeSet::from([[1; 32], [2; 32]]),
            rows: vec![
                post(1, 7, "same"),
                late,
                restored,
                post(4, 7, "next"),
                post(5, 7, &format!("{remote}:same")),
            ],
            seq: None,
            error: None,
        });
        let rows = snapshot["rows"].as_array().unwrap();
        assert_eq!(
            rows[0],
            json!({
                "chat": "#safe-mode", "id": "same", "author": "will", "text": "hello",
                "ts": 42, "reply": null, "event_id": "01".repeat(32),
                "status": "sent", "attempt": 0, "reason": null, "reactions": {},
                "peer": true, "history": false, "device": false,
            })
        );
        assert_eq!(rows[1]["id"], format!("{remote}:same"));
        assert_eq!(rows[1]["author"], remote.to_string());
        assert_eq!(rows[1]["late"], true);
        assert!(rows[1].get("already_displayed").is_none());
        assert_eq!(rows[2]["already_displayed"], true);
        assert_eq!(rows[1]["disputed"], true);
        assert!(rows[2].get("disputed").is_none());
        assert_eq!(rows[1]["event_id"], "02".repeat(32));
        assert_eq!(rows[1]["status"], "received");
        assert_eq!(rows[1]["peer"], false);
        assert_eq!(rows[2]["event_id"], "03".repeat(32));
        assert_eq!(rows[3]["status"], "queued");
        assert_eq!(rows[3]["peer"], false);
        let ids: BTreeSet<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), 5);
    }

    #[test]
    fn gaps_never_disclose_body_fields_or_receipts() {
        let states = [
            (SlotState::Missing, "missing"),
            (SlotState::MissingBody, "missing"),
            (SlotState::Pending, "pending"),
            (SlotState::Unsupported, "unsupported"),
            (SlotState::Event, "author"), // Unknown device.
        ];
        for (state, gap) in states {
            let mut row = post(1, 7, "hidden");
            row.slot.state = state;
            row.late = true;
            row.already_displayed = true;
            let authors = if state == SlotState::Event {
                BTreeMap::new()
            } else {
                BTreeMap::from([([7; 32], endpoint(1))])
            };
            let snapshot = View::default().snapshot(Snapshot {
                native: None,
                general: None,
                genesis: [0; 32],
                local: endpoint(1),
                routes: &BTreeMap::new(),
                authors: &authors,
                sent: &BTreeSet::from([[1; 32]]),
                rows: vec![row],
                seq: None,
                error: None,
            });
            assert_eq!(
                snapshot["rows"],
                json!([{
                    "chat": "#safe-mode", "id": format!("gap:{}", "01".repeat(32)),
                    "event_id": "01".repeat(32),
                    "gap": gap, "late": true, "author": "", "text": "",
                    "reply": null, "ts": null, "status": "received", "attempt": 0,
                    "reason": null, "peer": false, "history": false, "device": false,
                    "reactions": {},
                }])
            );
        }
    }
}
