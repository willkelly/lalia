use serde::{Deserialize, Serialize};

use crate::{Chat, Kind, SAFE_CHAT, blank};
use std::{collections::BTreeSet, sync::Arc};

pub const MAX_ENVELOPE: usize = 64 * 1024;
const CHANNEL: &str = "#dev";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "lowercase")]
pub enum Ack {
    Accepted {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        history: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        device: bool,
    },
    Deferred {
        reason: String,
    },
    Rejected {
        reason: String,
    },
}

impl Ack {
    pub const ACCEPTED: Self = Self::Accepted {
        history: false,
        device: false,
    };
}

/// An explicitly authorized pair. IDs on the wire are local to
/// their author. A receiver qualifies the remote author's IDs, keeping
/// its own IDs intact so the UI can match submissions to their rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub(crate) local: String,
    pub(crate) remote: String,
    pub(crate) chats: Arc<[Chat]>,
    recorder: bool,
    pub(crate) trust_recorder: bool,
}

impl Peer {
    pub fn new(local: String, remote: String) -> Self {
        Self {
            local,
            remote,
            chats: Arc::from([Chat {
                id: CHANNEL.into(),
                name: CHANNEL.into(),
                kind: Kind::Channel,
            }]),
            recorder: false,
            trust_recorder: false,
        }
    }

    pub fn with_chats(mut self, chats: Vec<Chat>) -> Result<Self, &'static str> {
        let mut ids = BTreeSet::new();
        if chats.is_empty()
            || chats.iter().any(|c| {
                blank(&c.id)
                    || c.id.trim() != c.id
                    || c.id.chars().any(char::is_control)
                    || c.id.len() > 1024
                    || blank(&c.name)
                    || !ids.insert(&c.id)
            })
        {
            return Err("expected nonempty chats with unique valid IDs and nonblank names");
        }
        self.chats = chats.into();
        Ok(self)
    }

    pub fn with_safe_chat(self) -> Result<Self, &'static str> {
        let mut chats = self.chats.to_vec();
        chats.push(Chat {
            id: SAFE_CHAT.into(),
            name: "Safe mode".into(),
            kind: Kind::Channel,
        });
        self.with_chats(chats)
    }

    pub fn recording(mut self, recorder: bool, trust_recorder: bool) -> Self {
        self.recorder = recorder;
        self.trust_recorder = trust_recorder;
        self
    }

    pub fn acknowledgment(&self, chat: &str) -> Ack {
        if chat == SAFE_CHAT {
            return Ack::ACCEPTED;
        }
        let device = self
            .chats
            .iter()
            .any(|c| c.id == chat && c.kind == Kind::Dm);
        Ack::Accepted {
            history: self.recorder,
            device,
        }
    }

    pub fn allows(&self, chat: &str) -> bool {
        self.chats.iter().any(|c| c.id == chat)
    }

    pub fn chat_ids(&self) -> impl Iterator<Item = &str> {
        self.chats.iter().map(|chat| chat.id.as_str())
    }

    pub fn local_id(&self) -> &str {
        &self.local
    }
}
