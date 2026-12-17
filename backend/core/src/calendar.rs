//! Single occurrences for a pair or a [network] channel. The organizer
//! replaces the schedule; guests answer that revision.

pub mod network;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Extensions, Peer, blank, publication_control, publication_label};

// Dart DateTime's UTC range, inside the exact integer range of JSON clients.
const MAX_MS: i64 = 8_640_000_000_000_000;
const DAY_MS: i64 = 86_400_000;
const MAX_COUNTER: u64 = (1 << 53) - 1;
pub const MAX_EVENTS_PER_WRITER: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    WrongPeer,
    NotAllowed,
    InvalidEvent,
    InvalidReply,
    UnknownEvent,
    Conflict,
    StaleRevision,
    Unsupported,
    Cancelled,
    Exhausted,
    CalendarFull,
    InvalidSnapshot,
}

// A contribution has at most two extension maps. Leave room for the
// largest legal edit and for the deeper nesting in the saved snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Extensions")]
pub struct Fields(Extensions);

impl TryFrom<Extensions> for Fields {
    type Error = &'static str;

    fn try_from(fields: Extensions) -> Result<Self, Self::Error> {
        fn shallow(value: &Value, depth: usize) -> bool {
            depth > 0
                && match value {
                    Value::Array(a) => a.iter().all(|v| shallow(v, depth - 1)),
                    Value::Object(o) => o.values().all(|v| shallow(v, depth - 1)),
                    _ => true,
                }
        }
        let reserved = |name: &str| {
            matches!(
                name,
                "actor" | "organizer" | "author" | "sender" | "mine" | "controls"
            ) || matches!(
                name,
                "op" | "chat" | "id" | "revision" | "reply" | "rsvp_fields"
            ) || matches!(
                name,
                "all_day" | "start_ms" | "end_ms" | "start_date_ms" | "end_date_ms"
            )
        };
        if fields.iter().any(|(k, v)| reserved(k) || !shallow(v, 16))
            || (!fields.is_empty() && serde_json::to_vec(&fields).map_or(true, |v| v.len() > 4096))
        {
            return Err("invalid calendar extension");
        }
        Ok(Self(fields))
    }
}

impl Fields {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn unsupported(&self) -> bool {
        self.0.contains_key("kind") || self.0.contains_key("requires")
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Details {
    pub title: String,
    pub description: Option<String>,
    /// Civil dates encoded at UTC midnight, not instants to localize.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_day: bool,
    pub start_ms: i64,
    pub end_ms: i64,
}

impl Details {
    fn validate(&self) -> Result<(), Error> {
        if !publication_label(&self.title, 512)
            || self.description.as_ref().is_some_and(|s| {
                s.len() > 8192
                    || s.contains(|c| !matches!(c, '\n' | '\t') && publication_control(c))
            })
            || self.start_ms < -MAX_MS
            || self.start_ms >= self.end_ms
            || self.end_ms > MAX_MS
            || (self.all_day && (self.start_ms % DAY_MS != 0 || self.end_ms % DAY_MS != 0))
        {
            return Err(Error::InvalidEvent);
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    publication_label(id, 512)
}

// A local typo or private field must never become a publication.
// Only published schedules, not local commands, carry extra fields.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    #[serde(flatten)]
    pub details: Details,
    #[serde(flatten)]
    fields: Fields,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub chat: String,
    pub id: String,
    pub revision: u64,
    pub cancelled: bool,
    #[serde(rename = "details")]
    pub schedule: Schedule,
    #[serde(flatten)]
    fields: Fields,
}

impl Event {
    fn unsupported(&self) -> bool {
        self.fields.unsupported() || self.schedule.fields.unsupported()
    }

    fn validate(&self) -> Result<(), Error> {
        if blank(&self.chat)
            || self.chat.len() > 1024
            || self.chat.trim() != self.chat
            || self.chat.chars().any(char::is_control)
            || !valid_id(&self.id)
            || !(1..=MAX_COUNTER).contains(&self.revision)
            || (self.cancelled && self.revision == 1)
        {
            return Err(Error::InvalidEvent);
        }
        self.schedule.details.validate()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Going,
    Maybe,
    Declined,
}

// Keep the command vocabulary closed, but preserve a newer guest's answer
// both on the wire and in the journal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PublishedResponse {
    Known(Response),
    Unknown(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub serial: u64,
    pub response: PublishedResponse,
    #[serde(flatten)]
    fields: Fields,
}

impl Reply {
    fn valid(&self) -> bool {
        (1..=MAX_COUNTER).contains(&self.serial)
            && match &self.response {
                PublishedResponse::Known(_) => true,
                PublishedResponse::Unknown(s) => publication_label(s, 512),
            }
    }
}

// Keep both wire levels inside the previously strict reply record, never
// interpreting private row/snapshot extensions as publishable metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    #[serde(flatten)]
    pub reply: Reply,
    #[serde(default, skip_serializing_if = "Fields::is_empty")]
    rsvp_fields: Fields,
}

impl Answer {
    fn unsupported(&self) -> bool {
        self.rsvp_fields.unsupported()
            || self.reply.fields.unsupported()
            || matches!(self.reply.response, PublishedResponse::Unknown(_))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub organizer: String,
    pub event: Event,
    pub reply: Option<Answer>,
    /// Private guest reminder: an edit retired our previous answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rsvp_reset: bool,
    #[serde(flatten)]
    extensions: Extensions,
}

impl Row {
    fn key(&self) -> (&str, &str, &str) {
        (&self.event.chat, &self.organizer, &self.event.id)
    }

    /// Only the organizer's contribution determines schedule support.
    pub fn unsupported(&self) -> bool {
        self.event.unsupported()
    }

    pub fn rsvp_unsupported(&self) -> bool {
        self.reply.as_ref().is_some_and(Answer::unsupported)
    }

    fn answer(&self) -> Option<Message> {
        let answer = self.reply.as_ref()?;
        Some(Message::Rsvp {
            chat: self.event.chat.clone(),
            id: self.event.id.clone(),
            revision: self.event.revision,
            reply: answer.reply.clone(),
            fields: answer.rsvp_fields.clone(),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Create {
        chat: String,
        id: String,
        #[serde(flatten)]
        details: Details,
    },
    Edit {
        chat: String,
        id: String,
        revision: u64,
        #[serde(flatten)]
        details: Details,
    },
    Cancel {
        chat: String,
        id: String,
        revision: u64,
    },
    Rsvp {
        chat: String,
        id: String,
        revision: u64,
        response: Response,
    },
}

/// The sender organizes an Event and answers the other endpoint's Event.
/// Neither frame accepts an actor from the wire.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Message {
    Event(Event),
    Rsvp {
        chat: String,
        id: String,
        revision: u64,
        reply: Reply,
        #[serde(flatten)]
        fields: Fields,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct Snapshot {
    local: String,
    remote: String,
    rows: Vec<Row>,
    #[serde(flatten)]
    extensions: Extensions,
}

impl Snapshot {
    fn count(&self, organizer: &str) -> usize {
        self.rows
            .iter()
            .filter(|r| r.organizer == organizer)
            .count()
    }
}

#[derive(Clone)]
pub struct State {
    peer: Peer,
    snapshot: Arc<Snapshot>,
}

fn next(counter: u64) -> Result<u64, Error> {
    if counter >= MAX_COUNTER {
        return Err(Error::Exhausted);
    }
    Ok(counter + 1)
}

impl State {
    pub fn new(peer: Peer, local: &str, remote: &str) -> Result<Self, Error> {
        if peer.local != local
            || peer.remote != remote
            || local == remote
            || blank(local)
            || blank(remote)
        {
            return Err(Error::WrongPeer);
        }
        Ok(Self {
            peer,
            snapshot: Arc::new(Snapshot {
                local: local.into(),
                remote: remote.into(),
                rows: vec![],
                extensions: Extensions::new(),
            }),
        })
    }

    pub fn save(&self) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(self.snapshot.as_ref()).map_err(|_| Error::InvalidSnapshot)
    }

    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let mut snapshot: Snapshot =
            serde_json::from_slice(bytes).map_err(|_| Error::InvalidSnapshot)?;
        if snapshot.local != self.peer.local || snapshot.remote != self.peer.remote {
            return Err(Error::WrongPeer);
        }
        snapshot.rows.sort_unstable_by(|a, b| a.key().cmp(&b.key()));
        if snapshot.count(&self.peer.local) > MAX_EVENTS_PER_WRITER
            || snapshot.count(&self.peer.remote) > MAX_EVENTS_PER_WRITER
            || snapshot.rows.windows(2).any(|r| r[0].key() == r[1].key())
        {
            return Err(Error::InvalidSnapshot);
        }
        for row in &mut snapshot.rows {
            if (row.organizer != snapshot.local && row.organizer != snapshot.remote)
                || row.event.validate().is_err()
                || row
                    .reply
                    .as_ref()
                    .is_some_and(|r| row.event.cancelled || !r.reply.valid())
            {
                return Err(Error::InvalidSnapshot);
            }
            // Older drivers preserve unknown row fields even when answering
            // or cancelling. The current contribution takes precedence.
            if row.organizer == snapshot.local || row.event.cancelled || row.reply.is_some() {
                row.rsvp_reset = false;
            }
        }
        self.snapshot = Arc::new(snapshot);
        Ok(())
    }

    /// Retain rows for removed chats privately so a later write doesn't
    /// discard their tombstones or allow old replies to reappear.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.snapshot
            .rows
            .iter()
            .filter(|r| self.peer.allows(&r.event.chat))
    }

    pub fn mine(&self, row: &Row) -> bool {
        row.organizer == self.peer.local
    }

    pub fn controls(&self, row: &Row) -> &'static [&'static str] {
        if row.event.cancelled || row.unsupported() {
            &[]
        } else if self.mine(row) {
            if row.event.revision < MAX_COUNTER {
                &["edit", "cancel"]
            } else {
                &[]
            }
        } else if !row.rsvp_unsupported()
            && row
                .reply
                .as_ref()
                .is_none_or(|r| r.reply.serial < MAX_COUNTER)
        {
            &["rsvp"]
        } else {
            &[]
        }
    }

    pub fn replay(&self) -> impl Iterator<Item = Message> + '_ {
        // Replaying an existing contribution does not interpret it. Omitting
        // an unfamiliar replacement could leave an older one live at the peer.
        self.rows().filter_map(|r| {
            if r.organizer == self.peer.local {
                Some(Message::Event(r.event.clone()))
            } else {
                r.answer()
            }
        })
    }

    fn find(&self, chat: &str, organizer: &str, id: &str) -> Result<Result<usize, usize>, Error> {
        if !self.peer.allows(chat) {
            return Err(Error::NotAllowed);
        }
        Ok(self
            .snapshot
            .rows
            .binary_search_by(|r| r.key().cmp(&(chat, organizer, id))))
    }

    fn current(
        &mut self,
        chat: &str,
        id: &str,
        revision: u64,
        mine: bool,
    ) -> Result<&mut Row, Error> {
        let organizer = if mine {
            &self.peer.local
        } else {
            &self.peer.remote
        };
        let index = self
            .find(chat, organizer, id)?
            .map_err(|_| Error::UnknownEvent)?;
        let row = &mut Arc::make_mut(&mut self.snapshot).rows[index];
        if row.event.revision != revision {
            return Err(Error::StaleRevision);
        }
        if row.event.cancelled {
            return Err(Error::Cancelled);
        }
        Ok(row)
    }

    pub fn command(&mut self, action: Action) -> Result<Option<Message>, Error> {
        let event = match action {
            Action::Create { chat, id, details } => {
                let position = self.find(&chat, &self.peer.local, &id)?;
                let event = Event {
                    chat,
                    id,
                    revision: 1,
                    cancelled: false,
                    schedule: Schedule {
                        details,
                        fields: Fields::default(),
                    },
                    fields: Fields::default(),
                };
                event.validate()?;
                let index = match position {
                    Ok(i) if self.snapshot.rows[i].event == event => return Ok(None),
                    Ok(_) => return Err(Error::Conflict),
                    Err(_) if self.snapshot.count(&self.peer.local) >= MAX_EVENTS_PER_WRITER => {
                        return Err(Error::CalendarFull);
                    }
                    Err(i) => i,
                };
                Arc::make_mut(&mut self.snapshot).rows.insert(
                    index,
                    Row {
                        organizer: self.peer.local.clone(),
                        event: event.clone(),
                        reply: None,
                        rsvp_reset: false,
                        extensions: Extensions::new(),
                    },
                );
                event
            }
            Action::Edit {
                chat,
                id,
                revision,
                details,
            } => {
                let row = self.current(&chat, &id, revision, true)?;
                if row.unsupported() {
                    return Err(Error::Unsupported);
                }
                let mut event = row.event.clone();
                event.revision = next(revision)?;
                event.schedule.details = details;
                event.validate()?;
                row.event = event.clone();
                row.reply = None;
                event
            }
            Action::Cancel { chat, id, revision } => {
                // A tombstone retains the entire schedule. Even an unknown
                // guest response must not veto the organizer's cancellation.
                let row = self.current(&chat, &id, revision, true)?;
                row.event.revision = next(revision)?;
                row.event.cancelled = true;
                row.reply = None;
                row.event.clone()
            }
            Action::Rsvp {
                chat,
                id,
                revision,
                response,
            } => {
                let row = self.current(&chat, &id, revision, false)?;
                if row.unsupported() || row.rsvp_unsupported() {
                    return Err(Error::Unsupported);
                }
                let answer = row.reply.get_or_insert_with(|| Answer {
                    reply: Reply {
                        serial: 0,
                        response: PublishedResponse::Known(response),
                        fields: Fields::default(),
                    },
                    rsvp_fields: Fields::default(),
                });
                answer.reply.serial = next(answer.reply.serial)?;
                answer.reply.response = PublishedResponse::Known(response);
                row.rsvp_reset = false;
                return Ok(row.answer());
            }
        };
        Ok(Some(Message::Event(event)))
    }

    /// Full replacements may skip revisions. Old or duplicate deliveries
    /// require no disk write; divergent values at one counter are conflicts.
    pub fn receive(&mut self, authenticated: &str, message: Message) -> Result<bool, Error> {
        if authenticated != self.peer.remote {
            return Err(Error::WrongPeer);
        }
        match message {
            Message::Event(event) => {
                event.validate()?;
                let index = self.find(&event.chat, authenticated, &event.id)?;
                match index {
                    Ok(index) => {
                        let row = &self.snapshot.rows[index];
                        if event.revision < row.event.revision || event == row.event {
                            return Ok(false);
                        }
                        if event.revision == row.event.revision || row.event.cancelled {
                            return Err(Error::Conflict);
                        }
                        let row = &mut Arc::make_mut(&mut self.snapshot).rows[index];
                        row.rsvp_reset =
                            !event.cancelled && (row.rsvp_reset || row.reply.is_some());
                        row.event = event;
                        row.reply = None;
                    }
                    Err(_) if self.snapshot.count(authenticated) >= MAX_EVENTS_PER_WRITER => {
                        return Err(Error::CalendarFull);
                    }
                    Err(index) => Arc::make_mut(&mut self.snapshot).rows.insert(
                        index,
                        Row {
                            organizer: authenticated.into(),
                            event,
                            reply: None,
                            rsvp_reset: false,
                            extensions: Extensions::new(),
                        },
                    ),
                }
            }
            Message::Rsvp {
                chat,
                id,
                revision,
                reply,
                fields,
            } => {
                if !reply.valid() || revision == 0 {
                    return Err(Error::InvalidReply);
                }
                let index = self
                    .find(&chat, &self.peer.local, &id)?
                    .map_err(|_| Error::UnknownEvent)?;
                let row = &self.snapshot.rows[index];
                if revision < row.event.revision {
                    return Err(Error::StaleRevision);
                }
                let answer = Answer {
                    reply,
                    rsvp_fields: fields,
                };
                if revision != row.event.revision || row.event.cancelled {
                    return Err(Error::InvalidReply);
                }
                if let Some(old) = &row.reply {
                    if answer.reply.serial < old.reply.serial || &answer == old {
                        return Ok(false);
                    }
                    if answer.reply.serial == old.reply.serial {
                        return Err(Error::Conflict);
                    }
                }
                Arc::make_mut(&mut self.snapshot).rows[index].reply = Some(answer);
            }
        }
        Ok(true)
    }
}
