//! One writer per (chat, endpoint, listing ID). Only the authenticated
//! endpoint supplies ownership; a peer never republishes its cache.

use crate::{Extensions, Peer, blank, publication_label};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const PAGE: usize = 25;
pub const MAX_LISTINGS_PER_WRITER: usize = 2048;
pub const MAX_EXTRA_BYTES_PER_WRITER: usize = 256 * 1024;

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Publish {
        chat: String,
        id: String,
        title: String,
        edition: Option<String>,
        episode: Option<String>,
        category: Option<String>,
        offer_id: Option<String>,
    },
    Unlist {
        chat: String,
        id: String,
    },
    Browse {
        chat: String,
        #[serde(default)]
        offset: usize,
        limit: Option<usize>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(flatten)]
    listing: Listing,
    #[serde(flatten, deserialize_with = "wire_fields")]
    extra: WireFields,
}

// Measure each immutable map once at decode, not on every inventory change.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(transparent)]
struct WireFields {
    fields: Extensions,
    #[serde(skip)]
    bytes: usize,
}

impl WireFields {
    fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

fn preservable(value: &Value, levels: u8) -> bool {
    match value {
        Value::Array(a) => levels > 0 && a.iter().all(|v| preservable(v, levels - 1)),
        Value::Object(o) => levels > 0 && o.values().all(|v| preservable(v, levels - 1)),
        // serde_json also uses f64 for overflowing integer literals. By
        // this point we can't tell whether the original value was rounded.
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => true,
    }
}

fn private_fields<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Extensions, D::Error> {
    let fields = Extensions::deserialize(input)?;
    if !fields.values().all(|v| preservable(v, u8::MAX)) {
        return Err(serde::de::Error::custom("inexact catalog extension"));
    }
    Ok(fields)
}

// A wire extension is optional metadata, never an alternate instruction,
// identity or grant. A saved extension must not shadow a known field on replay.
fn wire_fields<'de, D: serde::Deserializer<'de>>(input: D) -> Result<WireFields, D::Error> {
    let fields = Extensions::deserialize(input)?;
    if fields.is_empty() {
        return Ok(WireFields::default());
    }
    for key in fields.keys() {
        if matches!(
            key.as_str(),
            "chat"
                | "id"
                | "generation"
                | "title"
                | "edition"
                | "episode"
                | "category"
                | "offer_id"
                | "owner"
                | "path"
                | "grant"
                | "blob"
                | "access"
                | "op"
                | "required"
        ) {
            return Err(serde::de::Error::custom("reserved catalog field"));
        }
    }
    // Leave room for the saved book's extra nesting and for a subsequent
    // edit with maximum-length, JSON-escaped labels in the 64 KiB envelope.
    if !fields.values().all(|v| preservable(v, 64)) {
        return Err(serde::de::Error::custom("unsupported catalog additions"));
    }
    let bytes = serde_json::to_vec(&fields)
        .map_err(serde::de::Error::custom)?
        .len();
    if bytes > crate::MAX_ENVELOPE - 16 * 1024 {
        return Err(serde::de::Error::custom("oversized catalog additions"));
    }
    Ok(WireFields { fields, bytes })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Listing {
    chat: String,
    id: String,
    generation: u64,
    // An explicit null is a tombstone. Missing metadata isn't a deletion.
    #[serde(deserialize_with = "Option::deserialize")]
    title: Option<String>,
    edition: Option<String>,
    episode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    // Only a hint within (authenticated owner, chat). File policy is
    // determined by the corresponding file row, never by this message.
    #[serde(skip_serializing_if = "Option::is_none")]
    offer_id: Option<String>,
}

fn label(s: &str) -> bool {
    publication_label(s, 512) && !s.starts_with('/') && !s.contains('\\')
}

impl Message {
    /// Identify an outgoing publication without exposing its labels.
    pub fn publication(&self) -> (&str, &str, u64) {
        (
            &self.listing.chat,
            &self.listing.id,
            self.listing.generation,
        )
    }
}

impl Listing {
    fn valid(&self) -> bool {
        self.generation > 0
            && !blank(&self.chat)
            && self.chat.len() <= 1024
            && self.chat.trim() == self.chat
            && !self.chat.chars().any(char::is_control)
            && !self.id.is_empty()
            && self.id.len() <= 128
            && self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            && match &self.title {
                Some(title) => {
                    label(title)
                        && self.edition.as_deref().is_none_or(label)
                        && self.episode.as_deref().is_none_or(label)
                        && self.category.as_deref().is_none_or(label)
                        && self
                            .offer_id
                            .as_deref()
                            .is_none_or(|id| publication_label(id, 1024))
                }
                None => {
                    self.edition.is_none()
                        && self.episode.is_none()
                        && self.category.is_none()
                        && self.offer_id.is_none()
                }
            }
    }
}

// Existing unrecognized row fields are private. Keep public additions in
// their own namespace, even when a private field has the same name.
#[derive(Clone, Serialize, Deserialize)]
struct Row {
    owner: String,
    #[serde(flatten)]
    listing: Listing,
    #[serde(
        default,
        skip_serializing_if = "WireFields::is_empty",
        deserialize_with = "wire_fields"
    )]
    catalog_wire_fields: WireFields,
    #[serde(flatten, deserialize_with = "private_fields")]
    extensions: Extensions,
}

impl Row {
    fn key(&self) -> (&str, &str, &str) {
        (&self.listing.chat, &self.owner, &self.listing.id)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Book {
    local: String,
    remote: String,
    rows: Vec<Row>,
    #[serde(flatten, deserialize_with = "private_fields")]
    extensions: Extensions,
}

impl Book {
    fn check_capacity(
        &self,
        owner: &str,
        mut keys: usize,
        mut bytes: usize,
    ) -> Result<(), &'static str> {
        for row in self.rows.iter().filter(|r| r.owner == owner) {
            keys += 1;
            bytes += row.catalog_wire_fields.bytes;
            if keys > MAX_LISTINGS_PER_WRITER || bytes > MAX_EXTRA_BYTES_PER_WRITER {
                return Err("catalog_full");
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct State {
    peer: Peer,
    // Browsing and duplicate reconnect frames need no inventory copy.
    book: Arc<Book>,
    chat: String,
    offset: usize,
    limit: usize,
}

impl State {
    pub fn open(
        peer: Peer,
        local: &str,
        remote: &str,
        saved: Option<&[u8]>,
    ) -> Result<Self, &'static str> {
        if local == remote
            || peer.local != local
            || peer.remote != remote
            || !label(local)
            || !label(remote)
        {
            return Err("wrong_peer");
        }
        let book = match saved {
            Some(bytes) => {
                let mut book: Book =
                    serde_json::from_slice(bytes).map_err(|_| "invalid_snapshot")?;
                book.rows.sort_unstable_by(|a, b| a.key().cmp(&b.key()));
                if book.local != local
                    || book.remote != remote
                    || book
                        .rows
                        .iter()
                        .any(|r| (r.owner != local && r.owner != remote) || !r.listing.valid())
                    || book
                        .rows
                        .windows(2)
                        .any(|pair| pair[0].key() == pair[1].key())
                {
                    return Err("invalid_snapshot");
                }
                book.check_capacity(local, 0, 0)?;
                book.check_capacity(remote, 0, 0)?;
                book
            }
            None => Book {
                local: local.into(),
                remote: remote.into(),
                rows: Vec::new(),
                extensions: Extensions::new(),
            },
        };
        Ok(Self {
            chat: peer.chats[0].id.clone(),
            peer,
            book: Arc::new(book),
            offset: 0,
            limit: PAGE,
        })
    }

    pub fn save(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self.book.as_ref())
    }

    pub fn replay(&self) -> Vec<Message> {
        self.book
            .rows
            .iter()
            .filter(|r| r.owner == self.peer.local && self.peer.allows(&r.listing.chat))
            .map(|r| Message {
                listing: r.listing.clone(),
                extra: r.catalog_wire_fields.clone(),
            })
            .collect()
    }

    /// Only a change to a listing produces a message and needs a commit.
    pub fn command(&mut self, action: Action) -> Result<Option<Message>, &'static str> {
        let listing = match action {
            Action::Browse {
                chat,
                offset,
                limit,
            } => {
                let limit = limit.unwrap_or(PAGE);
                if !self.peer.allows(&chat) || !(1..=100).contains(&limit) {
                    return Err("invalid_page");
                }
                self.chat = chat;
                self.offset = offset;
                self.limit = limit;
                return Ok(None);
            }
            Action::Publish {
                chat,
                id,
                title,
                edition,
                episode,
                category,
                offer_id,
            } => Listing {
                chat,
                id,
                title: Some(title),
                edition,
                episode,
                category,
                offer_id,
                generation: 1,
            },
            Action::Unlist { chat, id } => Listing {
                chat,
                id,
                title: None,
                edition: None,
                episode: None,
                category: None,
                offer_id: None,
                generation: 1,
            },
        };
        let mut message = Message {
            listing,
            extra: WireFields::default(),
        };
        self.apply(true, &mut message)
            .map(|changed| changed.then_some(message))
    }

    pub fn receive(
        &mut self,
        authenticated: &str,
        mut message: Message,
    ) -> Result<bool, &'static str> {
        if authenticated != self.peer.remote {
            return Err("wrong_peer");
        }
        self.apply(false, &mut message)
    }

    fn apply(&mut self, local: bool, message: &mut Message) -> Result<bool, &'static str> {
        let listing = &mut message.listing;
        if !self.peer.allows(&listing.chat) {
            return Err("not_allowed");
        }
        if !listing.valid() {
            return Err("invalid_listing");
        }
        let owner = if local {
            &self.peer.local
        } else {
            &self.peer.remote
        };
        let key = (listing.chat.as_str(), owner.as_str(), listing.id.as_str());
        let rows = &self.book.rows;
        match rows.binary_search_by(|r| r.key().cmp(&key)) {
            Ok(i) => {
                let old = &rows[i].listing;
                if local {
                    listing.generation = old.generation;
                    if listing == old {
                        return Ok(false);
                    }
                    listing.generation = old.generation.checked_add(1).ok_or("exhausted")?;
                    message.extra.clone_from(&rows[i].catalog_wire_fields);
                } else if listing.generation < old.generation
                    || (listing == old && message.extra == rows[i].catalog_wire_fields)
                {
                    return Ok(false);
                } else if listing.generation == old.generation {
                    return Err("conflicting_listing");
                }
                let previous = rows[i].catalog_wire_fields.bytes;
                if message.extra.bytes > previous {
                    self.book
                        .check_capacity(owner, 0, message.extra.bytes - previous)?;
                }
                let row = &mut Arc::make_mut(&mut self.book).rows[i];
                row.listing = listing.clone();
                row.catalog_wire_fields.clone_from(&message.extra);
            }
            Err(_) if local && listing.title.is_none() => return Err("unknown_listing"),
            // A peer may see an unlist before the original publication.
            Err(i) => {
                self.book.check_capacity(owner, 1, message.extra.bytes)?;
                Arc::make_mut(&mut self.book).rows.insert(
                    i,
                    Row {
                        owner: owner.clone(),
                        listing: listing.clone(),
                        catalog_wire_fields: message.extra.clone(),
                        extensions: Extensions::new(),
                    },
                );
            }
        }
        Ok(true)
    }

    pub fn view(&self) -> Value {
        let chat = self
            .book
            .rows
            .iter()
            .filter(|r| r.listing.chat == self.chat);
        // No key is removed and generations only increase. Include even
        // off-page tombstones. The bounded sum fits u128, not JSON numbers.
        let revision: u128 = chat.clone().map(|r| u128::from(r.listing.generation)).sum();
        let visible = chat.filter(|r| r.listing.title.is_some());
        let total = visible.clone().count();
        let rows: Vec<_> = visible
            .skip(self.offset)
            .take(self.limit)
            .map(|r| {
                let m = &r.listing;
                let mine = r.owner == self.peer.local;
                let controls: &[&str] = if mine && m.generation < u64::MAX {
                    &["publish", "unlist"]
                } else {
                    &[]
                };
                json!({"chat":m.chat, "id":m.id, "owner":r.owner, "mine":mine, "controls":controls,
                   "title":m.title, "edition":m.edition, "episode":m.episode, "category":m.category,
                   "offer_id":m.offer_id, "listed_only":true})
            })
            .collect();
        json!({"chat":self.chat, "revision":revision.to_string(), "offset":self.offset, "limit":self.limit, "total":total, "rows":rows})
    }
}
