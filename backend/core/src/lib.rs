//! Chat transitions are deterministic. Only the driver interacts with storage
//! or releases send effects, and only after committing the new state.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod calendar;
pub mod catalog;
#[cfg(feature = "chat")]
mod chat;
#[cfg(feature = "chat")]
pub mod discord;
#[cfg(feature = "chat")]
pub mod document;
pub mod files;
#[cfg(all(feature = "chat", not(target_arch = "wasm32")))]
pub mod folders;
pub mod history;
pub mod labels;
#[cfg(all(feature = "chat", not(target_arch = "wasm32")))]
pub mod live;
mod peer;
pub mod roster;
pub mod route;
pub mod safe;
pub mod signed;
#[cfg(feature = "chat")]
pub mod voice;
pub mod watch;
#[cfg(feature = "chat")]
pub use chat::*;
pub use peer::{Ack, MAX_ENVELOPE, Peer};

pub const LOCAL: &str = "will";
pub const SAFE_CHAT: &str = "#safe-mode";
pub const GENERAL_CHAT: &str = "#general";
type Extensions = BTreeMap<String, serde_json::Value>;

// Per message, including keys whose last member has since left.
#[derive(Default)]
struct ReactionBudget(usize);

impl ReactionBudget {
    fn charge(&mut self, key: &str) -> Result<(), &'static str> {
        const LIMIT: usize = 1024 * 1024;
        const ENTRY: usize = 128;
        if key.len() + ENTRY > LIMIT - self.0 {
            return Err("This message has too much reaction data to add a new reaction");
        }
        self.0 += key.len() + ENTRY;
        Ok(())
    }
}

fn blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == '\u{feff}')
}

// Match single-line watch labels; calendar descriptions additionally
// permit explicit line breaks and tabs.
fn publication_control(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00ad}' | '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' |
            '\u{2028}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
        )
}

fn publication_label(text: &str, max: usize) -> bool {
    text.len() <= max && !blank(text) && !text.contains(publication_control)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Channel,
    Dm,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    pub name: String,
    pub kind: Kind,
}

pub fn directory() -> impl Iterator<Item = Chat> {
    fn channels(names: &'static [&'static str]) -> impl Iterator<Item = Chat> {
        names.iter().map(|&id| Chat {
            id: id.into(),
            name: id.into(),
            kind: Kind::Channel,
        })
    }
    channels(&[
        GENERAL_CHAT,
        "#design",
        "#dev",
        "#music",
        "#photos",
        "#off-topic",
    ])
    .chain(["@mira", "@noah"].map(|id| Chat {
        id: id.into(),
        name: id.into(),
        kind: Kind::Dm,
    }))
    .chain(channels(&[
        "#woodworking",
        "#announcements",
        "#introductions",
        "#books",
        "#film",
        "#games",
        "#bikes",
        "#cooking",
        "#gardening",
        "#travel",
        "#pets",
        "#linux",
        "#retro",
        "#3d-printing",
        "#electronics",
        "#mechanical-keys",
        "#weekend",
        "#trading",
    ]))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub chat: String,
    pub id: String,
    pub text: String,
    pub reply: Option<String>,
    pub ts: Option<i64>,
    #[serde(flatten)]
    pub extensions: Extensions,
}

impl Envelope {
    pub const FILE_ID: &str = "lalia_file_id";

    /// Local storage only. The transport verifies this record before
    /// projecting it; optional extensions live inside the signed bytes.
    pub const SAFE_RECORD: &str = "lalia_safe_record";

    pub fn is_safe_post(&self) -> bool {
        self.chat == SAFE_CHAT || self.extensions.contains_key(Self::SAFE_RECORD)
    }

    pub fn is_plain_text(&self) -> bool {
        self.chat == SAFE_CHAT
            && !blank(&self.id)
            && self.reply.is_none()
            && !blank(&self.text)
            && self
                .extensions
                .iter()
                .all(|(k, v)| k == Self::SAFE_RECORD && v.is_string())
    }
}
