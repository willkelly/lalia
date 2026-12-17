//! Paired and simulated chat transitions, including collaborative notes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};

use crate::{
    Ack, Chat, Envelope, Extensions, Kind, LOCAL, Peer, SAFE_CHAT, blank, directory, document, safe,
};

pub mod notes;
mod receive;

const TEXT_ONLY: &str = "Safe mode accepts only plain text";

/// Post bytes are unchanged. Reactions and previews name an existing row
/// in the sender's namespace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Frame {
    Post(#[serde(deserialize_with = "wire_post")] Envelope),
    Reaction { reaction: Membership },
    Preview { preview: Preview },
    Note { note: notes::Change },
    Selection { selection: notes::Selection },
}

impl Frame {
    /// Whether the entire frame can travel on a text-only connection.
    pub fn is_plain_text(&self) -> bool {
        matches!(self, Self::Post(message) if message.is_plain_text())
    }
}

// Only an extension-only *wire* post can omit text. Leave the body blank
// so it goes through ordinary peer authorization and is never stored.
fn wire_post<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Envelope, D::Error> {
    fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        String::deserialize(d).map(Some)
    }
    #[derive(Deserialize)]
    struct Post {
        chat: String,
        id: String,
        #[serde(default, deserialize_with = "present")]
        text: Option<String>,
        reply: Option<String>,
        ts: Option<i64>,
        #[serde(flatten)]
        extensions: Extensions,
    }
    let post = Post::deserialize(d)?;
    if post.text.is_none() && post.extensions.is_empty() {
        return Err(serde::de::Error::custom("missing post content"));
    }
    Ok(Envelope {
        chat: post.chat,
        id: post.id,
        text: post.text.unwrap_or_default(),
        reply: post.reply,
        ts: post.ts,
        extensions: post.extensions,
    })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    pub chat: String,
    pub id: String,
    #[serde(flatten)]
    pub metadata: LinkPreview,
    #[serde(flatten)]
    pub extensions: Extensions,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinkPreview {
    pub url: String,
    pub title: String,
    pub description: String,
}

fn http_target(url: &str) -> Option<&str> {
    ["http://", "https://"].into_iter().find_map(|prefix| {
        let (scheme, rest) = url.split_at_checked(prefix.len())?;
        scheme.eq_ignore_ascii_case(prefix).then_some(rest)
    })
}

// Match app/lib/core/links.dart: the first scheme consumes the rest of a
// token, including any URL embedded in its path or query.
fn link_token(word: &str) -> Option<&str> {
    let link = word
        .match_indices(['h', 'H'])
        .map(|(i, _)| &word[i..])
        .find(|s| http_target(s).is_some())?;
    let (mut round, mut square) = (0isize, 0isize);
    for byte in link.bytes() {
        match byte {
            b'(' => round -= 1,
            b')' => round += 1,
            b'[' => square -= 1,
            b']' => square += 1,
            _ => {}
        }
    }
    Some(link.trim_end_matches(|c| {
        match c {
            ')' if round > 0 => round -= 1,
            ']' if square > 0 => square -= 1,
            '.' | ',' | ';' | ':' | '!' | '?' => {}
            _ => return false,
        }
        true
    }))
}

fn web_address(url: &str) -> bool {
    let Some(target) = http_target(url) else {
        return false;
    };
    if url.contains(|c: char| c.is_ascii_control() || c == '\\') {
        return false;
    }
    let authority = target.split(['/', '?', '#']).next().unwrap();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if !authority.ends_with(']')
        && let Some((host, port)) = authority.rsplit_once(':')
    {
        if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err() {
            return false;
        }
        host
    } else {
        authority
    };
    if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        ip.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        // A registered name may contain Unicode and percent-encoded bytes.
        // Don't silently escape malformed authorities into different URLs.
        !host.is_empty()
            && host.bytes().all(|b| {
                !b.is_ascii() || b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=%".contains(&b)
            })
            && host.split('%').skip(1).all(|escape| {
                escape
                    .as_bytes()
                    .first_chunk::<2>()
                    .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
            })
    }
}

impl LinkPreview {
    fn check_bounds(&self) -> Result<(), &'static str> {
        if self.url.len() > 4096 || self.title.len() > 1024 || self.description.len() > 2048 {
            return Err("link preview too large");
        }
        Ok(())
    }

    fn validate(&self, text: &str) -> Result<(), &'static str> {
        self.check_bounds()?;
        if blank(&self.title) {
            return Err("empty preview title");
        }
        if http_target(&self.url).is_none() || !text.contains(&self.url) {
            return Err("expected an HTTP(S) link from the message");
        }
        Ok(())
    }

    // Older stores accepted substrings. Strengthen new attachments
    // without making an existing conversation unreadable on restart.
    fn validate_new(&self, text: &str) -> Result<(), &'static str> {
        self.validate(text)?;
        let words = text.split(|c: char| {
            // Dart RegExp uses ECMAScript whitespace.
            (c.is_whitespace() && c != '\u{85}') || matches!(c, '\u{feff}' | '<' | '>' | '"' | '\'')
        });
        if !web_address(&self.url) || !words.filter_map(link_token).any(|link| link == self.url) {
            return Err("expected a complete web link from the message");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct StoredPreview {
    #[serde(flatten)]
    metadata: LinkPreview,
    // Keep peer fields separate from private store fields such as pending.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    wire_extensions: Extensions,
    // None for received, simulated or settled previews. Zero waits for
    // the first send; later attempts have their own counter, not the post's.
    pending: Option<u64>,
    #[serde(flatten)]
    extensions: Extensions,
}

impl StoredPreview {
    fn matches(&self, preview: &Preview) -> bool {
        self.metadata == preview.metadata && self.wire_extensions == preview.extensions
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Membership {
    pub chat: String,
    pub msg: String,
    pub emoji: String,
    pub want: bool,
    pub generation: u64,
}

// Local command metadata (including seq) is never forwarded to a peer.
// Peer envelopes, on the other hand, keep extensions across persistence.
fn local_message<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Envelope, D::Error> {
    let mut message = Envelope::deserialize(d)?;
    // Never turn a protected submit into a plain text send by dropping
    // its requirements along with command metadata.
    if message.chat == SAFE_CHAT && message.extensions.keys().any(|key| key != "seq") {
        return Err(serde::de::Error::custom(TEXT_ONLY));
    }
    message.extensions.clear();
    Ok(message)
}

fn local_preview<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Preview, D::Error> {
    let mut preview = Preview::deserialize(d)?;
    preview.extensions.clear();
    Ok(preview)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Input {
    #[serde(skip)]
    Restarted,
    #[serde(skip)]
    Connected,
    #[serde(skip)]
    ConnectedText,
    #[serde(skip)]
    Disconnected,
    #[serde(skip)]
    RecoverParent {
        chat: String,
        id: String,
    },
    #[serde(skip)]
    Handoff {
        send: Send,
        response: Option<Ack>,
    },
    Snapshot,
    Edit {
        chat: String,
        id: String,
        base: u64,
        text: String,
        edit_token: Option<String>,
    },
    #[serde(rename = "doc_selection")]
    DocSelection {
        chat: String,
        id: String,
        base: u64,
        #[serde(deserialize_with = "Option::deserialize")]
        anchor: Option<usize>,
        #[serde(deserialize_with = "Option::deserialize")]
        head: Option<usize>,
    },
    Edited {
        chat: String,
        id: String,
        author: String,
        at: usize,
        delete: usize,
        insert: String,
    },
    #[serde(rename = "doc_access")]
    DocAccess {
        chat: String,
        id: String,
        editable: bool,
    },
    #[serde(rename = "doc_receipt")]
    DocReceipt {
        chat: String,
        id: String,
        revision: u64,
        kind: Receipt,
    },
    Online {
        value: bool,
    },
    Submit {
        #[serde(flatten, deserialize_with = "local_message")]
        message: Envelope,
    },
    Incoming {
        author: String,
        #[serde(flatten, deserialize_with = "local_message")]
        message: Envelope,
    },
    Receipt {
        chat: String,
        id: String,
        kind: Receipt,
    },
    Timeout {
        chat: String,
        id: String,
        attempt: u64,
    },
    Reject {
        chat: String,
        id: String,
        attempt: u64,
        reason: String,
    },
    Retry {
        chat: String,
        id: String,
    },
    Preview(#[serde(deserialize_with = "local_preview")] Preview),
    React {
        chat: String,
        msg: String,
        emoji: String,
        want: bool,
        opid: String,
    },
    Reacted {
        chat: String,
        msg: String,
        emoji: String,
        member: String,
        want: bool,
        opid: String,
    },
}

impl Input {
    pub fn is_selection(&self) -> bool {
        matches!(
            self,
            Self::DocSelection { .. }
                | Self::Handoff {
                    send: Send {
                        frame: Frame::Selection { .. },
                        ..
                    },
                    ..
                }
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Receipt {
    Peer,
    History,
    Device,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Offline,
    Text,
    Full,
}

impl Mode {
    fn full_for(self, chat: &str) -> bool {
        self == Self::Full && chat != SAFE_CHAT
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Send {
    pub frame: Frame,
    pub attempt: u64,
    // Local only. A note revision or reaction generation may be retried
    // unchanged on another connection before this one reports failure.
    connection: u64,
}

impl Send {
    pub fn post(&self) -> Option<&Envelope> {
        match &self.frame {
            Frame::Post(message) => Some(message),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Received,
    Queued,
    Sending,
    Unconfirmed,
    Rejected(String),
    Confirmed {
        peer: bool,
        history: bool,
        device: bool,
        #[serde(flatten)]
        extensions: Extensions,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Reaction {
    members: Vec<(String, bool)>,
    settled: bool,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    remote_generation: u64,
    // Even a change back to the settled value needs a handoff if a
    // previous change might already have reached the other endpoint.
    #[serde(default)]
    outstanding: bool,
    #[serde(flatten)]
    extensions: Extensions,
}

impl Reaction {
    fn revert(&mut self) {
        self.set(LOCAL.into(), self.settled);
        self.outstanding = false;
    }

    fn set(&mut self, member: String, want: bool) {
        if let Some((_, active)) = self.members.iter_mut().find(|(m, _)| *m == member) {
            *active = want;
        } else if want {
            self.members.push((member, want));
        }
    }

    fn pending(&self) -> bool {
        self.outstanding || self.mine() != self.settled
    }

    fn mine(&self) -> bool {
        self.members
            .iter()
            .any(|(member, active)| member == LOCAL && *active)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    message: Envelope,
    author: String,
    phase: Phase,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    blocked_by_parent: bool,
    attempt: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview: Option<Box<StoredPreview>>,
    reactions: BTreeMap<String, Reaction>,
    applied: BTreeSet<(String, String)>,
    #[serde(flatten)]
    extensions: Extensions,
}

impl Row {
    pub fn chat(&self) -> &str {
        &self.message.chat
    }

    pub fn message(&self) -> &Envelope {
        &self.message
    }

    pub fn author(&self) -> &str {
        &self.author
    }

    fn validate_delivery(&self, kind: Kind) -> Result<(), &'static str> {
        if (self.phase == Phase::Received) != (self.author != LOCAL) {
            return Err("message direction disagrees with author");
        }
        let valid = match self.phase {
            Phase::Received => self.attempt == 0,
            Phase::Queued => true,
            Phase::Sending | Phase::Unconfirmed | Phase::Rejected(_) => self.attempt > 0,
            Phase::Confirmed {
                peer,
                history,
                device,
                ..
            } => (peer || history || device) && (!device || kind == Kind::Dm),
        };
        valid.then_some(()).ok_or("invalid delivery state")
    }

    /// Check the cached projection before admitting it to history or the
    /// outbox. A signed post cannot vouch for rich content or stronger receipts.
    pub fn verified_safe(&self, peer: &Peer) -> bool {
        let own = self.author == LOCAL;
        peer.allows(SAFE_CHAT)
            && (own || self.author == peer.remote)
            && self.validate_delivery(Kind::Channel).is_ok()
            && !matches!(self.phase, Phase::Confirmed { history: true, .. })
            && self.attempt < u64::MAX
            && self.preview.is_none()
            && self.reactions.is_empty()
            && !self.blocked_by_parent
            && peer
                .safe_scope(own)
                .and_then(|scope| scope.check(&self.message, (!own).then_some(&peer.remote)))
                .is_ok()
    }

    pub fn check_update(&self, row: &Row) -> Result<(), &'static str> {
        if self.message != row.message || self.author != row.author {
            return Err("stored update changes message identity");
        }
        if let Some(old) = &self.preview
            && !row.preview.as_ref().is_some_and(|p| {
                p.metadata == old.metadata && p.wire_extensions == old.wire_extensions
            })
        {
            return Err("stored update changes link preview");
        }
        Ok(())
    }

    pub fn rejection(&self) -> Option<&str> {
        match &self.phase {
            Phase::Rejected(reason) => Some(reason),
            _ if self.blocked_by_parent => Some("the post you replied to was rejected"),
            _ => None,
        }
    }

    pub fn unfinished(&self) -> bool {
        !matches!(self.phase, Phase::Received | Phase::Confirmed { .. })
            || self.preview.as_ref().is_some_and(|p| p.pending.is_some())
            || self.reactions.values().any(Reaction::pending)
    }

    fn shared(&self) -> bool {
        matches!(
            self.phase,
            Phase::Received | Phase::Confirmed { peer: true, .. }
        )
    }

    fn send(&mut self, effects: &mut Vec<Send>) -> Result<(), &'static str> {
        self.attempt = self.attempt.checked_add(1).ok_or("attempt exhausted")?;
        self.phase = Phase::Sending;
        effects.push(Send {
            frame: Frame::Post(self.message.clone()),
            attempt: self.attempt,
            connection: 0,
        });
        Ok(())
    }

    fn attach_preview(&mut self, preview: Preview, outgoing: bool) -> Result<bool, &'static str> {
        if let Some(existing) = &self.preview {
            return if existing.matches(&preview) {
                Ok(false)
            } else {
                Err("conflicting link preview")
            };
        }
        preview.metadata.validate_new(&self.message.text)?;
        self.preview = Some(Box::new(StoredPreview {
            metadata: preview.metadata,
            wire_extensions: preview.extensions,
            pending: (outgoing && !matches!(self.phase, Phase::Rejected(_))).then_some(0),
            extensions: Extensions::new(),
        }));
        Ok(true)
    }

    fn send_preview(&mut self, effects: &mut Vec<Send>) -> Result<(), &'static str> {
        if matches!(self.phase, Phase::Confirmed { peer: true, .. })
            && let Some(preview) = &mut self.preview
            && let Some(attempt) = &mut preview.pending
        {
            *attempt = attempt.checked_add(1).ok_or("preview attempt exhausted")?;
            effects.push(Send {
                frame: Frame::Preview {
                    preview: Preview {
                        chat: self.message.chat.clone(),
                        id: self.message.id.clone(),
                        metadata: preview.metadata.clone(),
                        extensions: preview.wire_extensions.clone(),
                    },
                },
                attempt: *attempt,
                connection: 0,
            });
        }
        Ok(())
    }

    fn send_reactions(&mut self, effects: &mut Vec<Send>, only: Option<&str>) {
        // Don't race a post which the receiving side may not have yet.
        if !self.shared() {
            return;
        }
        for (emoji, reaction) in &mut self.reactions {
            if reaction.pending() && only.is_none_or(|which| which == emoji) {
                let frame = Frame::Reaction {
                    reaction: Membership {
                        chat: self.message.chat.clone(),
                        msg: self.message.id.clone(),
                        emoji: emoji.clone(),
                        want: reaction.mine(),
                        generation: reaction.generation,
                    },
                };
                reaction.outstanding = true;
                effects.push(Send {
                    frame,
                    attempt: reaction.generation,
                    connection: 0,
                });
            }
        }
    }

    fn confirm(&mut self, kind: Receipt) {
        if !matches!(self.phase, Phase::Confirmed { .. }) {
            self.phase = Phase::Confirmed {
                peer: false,
                history: false,
                device: false,
                extensions: Extensions::new(),
            };
        }
        if let Phase::Confirmed {
            peer,
            history,
            device,
            ..
        } = &mut self.phase
        {
            match kind {
                Receipt::Peer => *peer = true,
                Receipt::History => *history = true,
                Receipt::Device => *device = true,
            }
        }
    }

    pub fn view(&self) -> serde_json::Value {
        let status = match self.phase {
            _ if self.blocked_by_parent => "rejected",
            Phase::Received => "received",
            Phase::Queued => "queued",
            Phase::Sending => "sending",
            Phase::Unconfirmed => "unconfirmed",
            Phase::Rejected(_) => "rejected",
            Phase::Confirmed { device: true, .. } => "delivered",
            Phase::Confirmed { history: true, .. } => "retained",
            Phase::Confirmed { .. } => "sent",
        };
        let reactions: BTreeMap<_, _> = self.reactions.iter()
            .filter(|(_, r)| r.members.iter().any(|(_, active)| *active) || r.pending())
            .map(|(emoji, r)| (emoji, serde_json::json!({
                "members": r.members.iter().filter_map(|(m, active)| active.then_some(m)).collect::<Vec<_>>(),
                "pending": r.pending(),
            })))
            .collect();
        let mut view = serde_json::json!({
            "chat": self.message.chat, "id": self.message.id, "text": self.message.text,
            "reply": self.message.reply, "ts": self.message.ts, "author": self.author, "attempt": self.attempt,
            "status": status, "reason": self.rejection(), "reactions": reactions,
            "peer": matches!(self.phase, Phase::Confirmed { peer: true, .. }),
            "history": matches!(self.phase, Phase::Confirmed { history: true, .. }),
            "device": matches!(self.phase, Phase::Confirmed { device: true, .. }),
        });
        if let Some(preview) = &self.preview {
            view["preview"] = serde_json::json!(preview.metadata);
        }
        view
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State<Rows = Vec<Row>> {
    #[serde(skip)]
    mode: Mode,
    #[serde(skip)]
    connection: u64,
    #[serde(skip)]
    paired: Option<Arc<Peer>>,
    #[serde(skip)]
    simulated_chats: Option<Arc<[Chat]>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    notes: BTreeMap<String, notes::Note>,
    #[serde(skip)]
    selections: notes::Selections,
    #[serde(skip)]
    deferred_notes: BTreeSet<String>,
    // Only live connections need to remember which frames were deferred.
    // Opening a new connection sends all pending values anyway.
    #[serde(skip)]
    deferred: BTreeSet<(String, String, String)>,
    #[serde(skip)]
    deferred_previews: BTreeSet<(String, String)>,
    rows: Rows,
    #[serde(flatten)]
    extensions: Extensions,
}

impl<Rows> State<Rows> {
    /// Decode journal slots separately; only admitted rows enter the live state.
    pub fn split_saved(self) -> (State, Rows) {
        let state = State {
            notes: self.notes,
            extensions: self.extensions,
            ..State::default()
        };
        (state, self.rows)
    }
}

pub enum PendingParent<'a> {
    Sending(&'a Envelope),
    Unconfirmed(&'a Envelope),
}

enum PostSource {
    Local,
    Simulated(String),
    Peer(String),
}

enum PostError {
    Invalid(&'static str),
    Deferred(&'static str),
}

impl PostError {
    fn reason(self) -> &'static str {
        match self {
            Self::Invalid(reason) | Self::Deferred(reason) => reason,
        }
    }
}

impl State {
    pub fn reaction_error<'a>(&self, input: &'a Input) -> Option<&'a str> {
        let Input::Handoff {
            send:
                Send {
                    frame: Frame::Reaction { reaction },
                    ..
                },
            response: Some(Ack::Rejected { reason }),
        } = input
        else {
            return None;
        };
        let row = self
            .rows
            .iter()
            .find(|r| r.chat() == reaction.chat && r.message.id == reaction.msg)?;
        let local = row.reactions.get(&reaction.emoji)?;
        (local.outstanding && local.generation == reaction.generation).then_some(reason)
    }

    /// A fresh scenario with a reviewed directory, but no transport,
    /// membership credentials or authenticated delivery evidence.
    pub fn simulated(directory: &Peer) -> Self {
        Self {
            simulated_chats: Some(directory.chats.clone()),
            ..Self::default()
        }
    }

    pub fn chats(&self) -> &[Chat] {
        static SIMULATED: LazyLock<Vec<Chat>> = LazyLock::new(|| directory().collect());
        self.paired
            .as_ref()
            .map(|p| p.chats.as_ref())
            .or(self.simulated_chats.as_deref())
            .unwrap_or(&SIMULATED)
    }

    fn kind(&self, id: &str) -> Option<Kind> {
        self.chats().iter().find(|c| c.id == id).map(|c| c.kind)
    }

    fn validate(&self) -> Result<(), &'static str> {
        self.validate_notes()?;
        let mut seen = BTreeSet::new();
        for row in &self.rows {
            let m = &row.message;
            let kind = self.kind(&m.chat).ok_or("unknown chat in store")?;
            if blank(&m.id)
                || blank(&m.text)
                || blank(&row.author)
                || m.reply
                    .as_ref()
                    .is_some_and(|id| !seen.contains(&(&m.chat, id)))
                || !seen.insert((&m.chat, &m.id))
            {
                return Err("invalid message or reply in store");
            }
            row.validate_delivery(kind)?;
            if let Some(preview) = &row.preview {
                preview.metadata.validate(&m.text)?;
                if preview.pending.is_some()
                    && matches!(row.phase, Phase::Received | Phase::Rejected(_))
                {
                    return Err("invalid pending preview in store");
                }
            }
            for (emoji, reaction) in &row.reactions {
                let mut members = BTreeSet::new();
                if blank(emoji)
                    || reaction
                        .members
                        .iter()
                        .any(|(name, _)| blank(name) || !members.insert(name))
                {
                    return Err("invalid reaction in store");
                }
            }
        }
        Ok(())
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Restore a journal entry in first-appearance order. Run `Restarted`
    /// after replay to validate the complete state and requeue sends.
    pub fn restore_row(&mut self, index: usize, row: Row) -> Result<(), &'static str> {
        if index == self.rows.len() {
            self.rows.push(row);
        } else {
            let old = self.rows.get_mut(index).ok_or("gap in stored rows")?;
            old.check_update(&row)?;
            *old = row;
        }
        Ok(())
    }

    pub fn online(&self) -> bool {
        self.mode != Mode::Offline
    }

    pub fn text_only(&self) -> bool {
        self.mode == Mode::Text
    }

    fn full(&self) -> bool {
        self.mode == Mode::Full
    }

    /// Only a live, otherwise usable reference can need a parent replay.
    pub fn pending_parent(&self, frame: &Frame) -> Option<PendingParent<'_>> {
        let (chat, target) = match frame {
            Frame::Post(post) if !blank(&post.text) => (&post.chat, post.reply.as_ref()?),
            Frame::Reaction { reaction } => (&reaction.chat, &reaction.msg),
            _ => return None,
        };
        if !self.mode.full_for(chat) {
            return None;
        }
        let (author, id) = target.split_once(':')?;
        if author != self.paired.as_ref()?.local_id() {
            return None;
        }
        let parent = self
            .rows
            .iter()
            .find(|r| r.chat() == chat && r.message.id == id)?;
        if parent.rejection().is_some() || !self.can_send(parent) {
            return None;
        }
        match parent.phase {
            Phase::Sending => Some(PendingParent::Sending(&parent.message)),
            Phase::Unconfirmed => Some(PendingParent::Unconfirmed(&parent.message)),
            _ => None,
        }
    }

    fn find(&mut self, chat: &str, id: &str) -> Result<&mut Row, &'static str> {
        self.rows
            .iter_mut()
            .find(|r| r.message.chat == chat && r.message.id == id)
            .ok_or("unknown message")
    }

    fn outgoing(&mut self, chat: &str, id: &str) -> Result<&mut Row, &'static str> {
        let row = self.find(chat, id)?;
        if row.phase == Phase::Received {
            return Err("not an outgoing message");
        }
        Ok(row)
    }

    /// The ID has already been translated into our namespace. Only a post
    /// by the other endpoint can arrive out of order on this stream.
    fn peer_target(&mut self, chat: &str, id: &str) -> Result<&mut Row, PostError> {
        let row = self.find(chat, id).map_err(|_| {
            if id.contains(':') {
                PostError::Deferred("waiting for the referenced post")
            } else {
                PostError::Invalid("unknown local post in this chat")
            }
        })?;
        if row.rejection().is_some() {
            return Err(PostError::Invalid("cannot reference a rejected post"));
        }
        if !row.shared() {
            return Err(PostError::Deferred("waiting for the post receipt"));
        }
        Ok(row)
    }

    /// Only a new row can start a send. Replays leave even its attempt intact.
    fn insert(
        &mut self,
        message: Envelope,
        source: PostSource,
    ) -> Result<Option<&mut Row>, PostError> {
        let local = matches!(source, PostSource::Local);
        let from_peer = matches!(source, PostSource::Peer(_));
        let author = match source {
            PostSource::Local => LOCAL.into(),
            PostSource::Simulated(author) | PostSource::Peer(author) => author,
        };
        if !local && author == LOCAL {
            return Err(PostError::Invalid("invalid incoming post"));
        }
        if message.chat != SAFE_CHAT && message.is_safe_post() {
            return Err(PostError::Invalid("Safe mode record outside its channel"));
        }
        if self.kind(&message.chat).is_none() {
            return Err(PostError::Invalid("unknown chat"));
        }
        if blank(&message.id) || blank(&author) {
            return Err(PostError::Invalid("empty message ID or author"));
        }
        if local && blank(&message.text) {
            return Ok(None);
        }
        if let Some(existing) = self
            .rows
            .iter()
            .find(|row| row.chat() == message.chat && row.message.id == message.id)
        {
            // A distinct valid signature over an identical statement is a
            // replay. Preserve the first verified bytes in the journal.
            let same_signed_post = || {
                let scope = self.paired.as_ref()?.safe_scope(local).ok()?;
                let remote = (!local).then_some(author.as_str());
                let id = scope.check(&existing.message, remote).ok()?;
                Some(scope.check(&message, remote).ok()? == id)
            };
            return if existing.author == author
                && (existing.message == message
                    || (message.chat == SAFE_CHAT && same_signed_post() == Some(true)))
            {
                Ok(None)
            } else {
                Err(PostError::Invalid("conflicting message ID"))
            };
        }
        if let Some(id) = &message.reply {
            if id == &message.id {
                return Err(PostError::Invalid("a post cannot reply to itself"));
            }
            if from_peer {
                self.peer_target(&message.chat, id)?;
            } else {
                let paired = self.paired.is_some();
                let parent = self
                    .find(&message.chat, id)
                    .map_err(|_| PostError::Invalid("unknown reply in this chat"))?;
                if paired && parent.rejection().is_some() {
                    return Err(PostError::Invalid("cannot reply to a rejected post"));
                }
            }
        }
        if !local && blank(&message.text) {
            // A newer author may have sent an extension-only post.
            return Err(PostError::Deferred("unsupported post content"));
        }
        self.rows.push(Row {
            message,
            author,
            phase: if local {
                Phase::Queued
            } else {
                Phase::Received
            },
            attempt: 0,
            blocked_by_parent: false,
            preview: None,
            reactions: BTreeMap::new(),
            applied: BTreeSet::new(),
            extensions: Extensions::new(),
        });
        Ok(self.rows.last_mut())
    }

    fn can_send(&self, row: &Row) -> bool {
        if !self.mode.full_for(row.chat()) {
            return row.message.is_plain_text();
        }
        self.paired.is_none()
            || row.message.reply.as_ref().is_none_or(|id| {
                self.rows.iter().any(|parent| {
                    parent.chat() == row.chat() && parent.message.id == *id && parent.shared()
                })
            })
    }

    fn disconnect(&mut self) {
        self.mode = Mode::Offline;
        self.selections.clear();
        self.deferred.clear();
        self.deferred_previews.clear();
        self.deferred_notes.clear();
        for row in &mut self.rows {
            if row.phase == Phase::Sending {
                row.phase = Phase::Queued;
            }
        }
    }

    // Parents precede their children, so a single pass also covers nested
    // replies. Preserve the actual phase and attempt for a late receipt.
    fn refresh_blocked_replies(&mut self) {
        let mut rejected = BTreeSet::new();
        for row in &mut self.rows {
            let message = &row.message;
            // Older senders could already have a reply in flight. Keep the
            // block through a lost response or disconnect, until a receipt.
            row.blocked_by_parent = matches!(
                row.phase,
                Phase::Queued | Phase::Sending | Phase::Unconfirmed
            ) && message
                .reply
                .as_ref()
                .is_some_and(|id| rejected.contains(&(&message.chat, id)));
            if row.rejection().is_some() {
                rejected.insert((&message.chat, &message.id));
            }
        }
    }

    /// An error discards the candidate and all of its effects.
    pub fn step(&self, input: Input) -> Result<(Self, Vec<Send>), &'static str> {
        let mut next = self.clone();
        let mut effects = Vec::new();
        // Presence never establishes durable progress or wakes deferred sends.
        let accepted = !input.is_selection()
            && matches!(
                input,
                Input::Handoff {
                    response: Some(Ack::Accepted { .. }),
                    ..
                }
            );
        match input {
            Input::Connected | Input::ConnectedText => {
                let mode = if matches!(input, Input::ConnectedText) {
                    Mode::Text
                } else {
                    Mode::Full
                };
                if self.mode != mode {
                    if self.online() {
                        next.disconnect();
                    }
                    next.connection = self
                        .connection
                        .checked_add(1)
                        .ok_or("connection exhausted")?;
                    next.mode = mode;
                    if next.full() {
                        next.send_notes(&mut effects);
                        next.resume_selections(&mut effects);
                    }
                    // Check the whole reconnect batch without rescanning history
                    // for every queued reply. A send is not a receipt.
                    let waiting: BTreeSet<_> = self
                        .rows
                        .iter()
                        .filter(|row| mode == Mode::Full && self.paired.is_some() && !row.shared())
                        .map(|row| (row.chat(), &row.message.id))
                        .collect();
                    for row in &mut next.rows {
                        let full = mode.full_for(row.chat());
                        if matches!(row.phase, Phase::Queued | Phase::Unconfirmed)
                            && (full || row.message.is_plain_text())
                            && row
                                .message
                                .reply
                                .as_ref()
                                .is_none_or(|id| !waiting.contains(&(row.chat(), id)))
                        {
                            row.send(&mut effects)?;
                        }
                        if full && self.paired.is_some() {
                            row.send_preview(&mut effects)?;
                            row.send_reactions(&mut effects, None);
                        }
                    }
                }
            }
            Input::Disconnected | Input::Restarted => {
                if matches!(input, Input::Restarted) {
                    next.validate()?;
                    // A new process cannot receive replies from the old one.
                    next.connection = 0;
                    next.selections = Default::default();
                }
                next.disconnect();
                if self.paired.is_some() && matches!(input, Input::Restarted) {
                    next.refresh_blocked_replies();
                }
            }
            // A missing or deferred response says only that *this route*
            // did not settle the send. Never queue a second copy of a
            // retry already in flight on the replacement connection.
            Input::Handoff {
                send,
                response: None | Some(Ack::Deferred { .. }),
            } if send.connection != self.connection => {}
            Input::Handoff {
                send:
                    Send {
                        frame: Frame::Preview { preview },
                        attempt,
                        ..
                    },
                response,
            } => {
                let row = next.outgoing(&preview.chat, &preview.id)?;
                if let Some(local) = &mut row.preview
                    && local.matches(&preview)
                    && let Some(current) = local.pending
                    // The metadata is immutable. An earlier success is
                    // conclusive, but a stale refusal cannot end a retry.
                    && (attempt == current
                        || (attempt > 0 && attempt < current && accepted))
                {
                    let key = (preview.chat, preview.id);
                    match response {
                        Some(Ack::Accepted { .. } | Ack::Rejected { .. }) => {
                            local.pending = None;
                            next.deferred_previews.remove(&key);
                        }
                        _ if self.full() => {
                            next.deferred_previews.insert(key);
                        }
                        _ => {}
                    }
                }
            }
            Input::Handoff {
                send:
                    Send {
                        frame: Frame::Reaction { reaction },
                        ..
                    },
                response,
            } => {
                let row = next.find(&reaction.chat, &reaction.msg)?;
                if let Some(local) = row.reactions.get_mut(&reaction.emoji)
                    && reaction.generation == local.generation
                    && local.outstanding
                {
                    let key = (reaction.chat, reaction.msg, reaction.emoji);
                    match response {
                        Some(Ack::Accepted { .. }) => {
                            local.settled = reaction.want;
                            local.outstanding = false;
                            next.deferred.remove(&key);
                        }
                        Some(Ack::Rejected { .. }) => {
                            local.revert();
                            next.deferred.remove(&key);
                        }
                        _ if self.full() => {
                            next.deferred.insert(key);
                        }
                        _ => {}
                    }
                }
            }
            Input::Handoff {
                send:
                    Send {
                        frame: Frame::Post(message),
                        attempt,
                        ..
                    },
                response,
            } => {
                let row = next.outgoing(&message.chat, &message.id)?;
                let was_rejected = row.rejection().is_some();
                match response {
                    Some(Ack::Accepted { history, device }) => {
                        let first = !matches!(row.phase, Phase::Confirmed { peer: true, .. });
                        row.confirm(Receipt::Peer);
                        // The safe channel never provides stronger receipts,
                        // even if its ack arrives after a full reconnect.
                        if message.chat != SAFE_CHAT && history {
                            row.confirm(Receipt::History);
                        }
                        if message.chat != SAFE_CHAT
                            && device
                            && self.kind(&message.chat) == Some(Kind::Dm)
                        {
                            row.confirm(Receipt::Device);
                        }
                        if first && self.mode.full_for(&message.chat) {
                            row.send_preview(&mut effects)?;
                            row.send_reactions(&mut effects, None);
                            // Release queued replies and retry replies sent by
                            // an earlier implementation before its parent.
                            for child in &mut next.rows {
                                if child.message.chat == message.chat
                                    && child.message.reply.as_ref() == Some(&message.id)
                                    && matches!(child.phase, Phase::Queued | Phase::Unconfirmed)
                                {
                                    child.send(&mut effects)?;
                                }
                            }
                        }
                        if was_rejected {
                            next.refresh_blocked_replies();
                        }
                    }
                    _ if row.attempt != attempt || row.phase != Phase::Sending => {}
                    Some(Ack::Rejected { reason }) => {
                        row.phase = Phase::Rejected(reason);
                        if let Some(preview) = &mut row.preview {
                            preview.pending = None;
                        }
                        for reaction in row.reactions.values_mut() {
                            reaction.revert();
                        }
                        if self.paired.is_some() {
                            next.refresh_blocked_replies();
                        }
                    }
                    Some(Ack::Deferred { .. }) | None => row.phase = Phase::Unconfirmed,
                }
            }
            Input::Snapshot => {}
            Input::Handoff {
                send:
                    Send {
                        frame: Frame::Note { note },
                        attempt,
                        ..
                    },
                response,
            } => next.handoff_note(note, attempt, response, &mut effects)?,
            Input::Handoff {
                send:
                    Send {
                        frame: Frame::Selection { selection },
                        attempt,
                        ..
                    },
                response,
            } => {
                next.finish_selection(
                    selection,
                    attempt,
                    matches!(response, Some(Ack::Accepted { .. })),
                    &mut effects,
                );
            }
            Input::DocSelection {
                chat,
                id,
                base,
                anchor,
                head,
            } => {
                next.select_note(&chat, &id, base, anchor, head, &mut effects)?;
            }
            Input::Edit {
                chat,
                id,
                base,
                text,
                edit_token,
            } => next.edit_note(&chat, &id, base, &text, edit_token, &mut effects)?,
            Input::Edited {
                chat,
                id,
                author,
                at,
                delete,
                insert,
            } => {
                next.simulate_edit(&chat, &id, &author, document::Splice { at, delete, insert })?
            }
            Input::DocAccess { chat, id, editable } => next.note_access(&chat, &id, editable)?,
            Input::DocReceipt {
                chat,
                id,
                revision,
                kind,
            } => next.note_receipt(&chat, &id, revision, kind)?,
            Input::Online { value } => {
                if self.paired.is_some() {
                    return Err("paired connectivity is negotiated");
                }
                next.mode = if value { Mode::Full } else { Mode::Offline };
                if !value {
                    next.selections.clear();
                }
                if value && !self.online() {
                    for row in &mut next.rows {
                        if row.phase == Phase::Queued {
                            row.send(&mut effects)?;
                        }
                        for reaction in row.reactions.values_mut() {
                            reaction.settled = reaction.mine();
                        }
                    }
                }
            }
            Input::Submit { message } => {
                if self.text_only() && message.chat != SAFE_CHAT {
                    return Err("only the Safe mode channel is available");
                }
                if message.chat == SAFE_CHAT && !message.is_plain_text() {
                    return Err(TEXT_ONLY);
                }
                if message.chat == SAFE_CHAT
                    && let Some(peer) = &self.paired
                {
                    peer.safe_scope(true)
                        .and_then(|scope| scope.check(&message, None))
                        .map_err(|_| safe::INVALID)?;
                }
                if let Some(row) = next
                    .insert(message, PostSource::Local)
                    .map_err(PostError::reason)?
                    && self.online()
                    && self.can_send(row)
                {
                    row.send(&mut effects)?;
                }
            }
            Input::Incoming { message, author } => {
                next.insert(message, PostSource::Simulated(author))
                    .map_err(PostError::reason)?;
            }
            Input::Receipt { chat, id, kind } => {
                if matches!(kind, Receipt::Device) && self.kind(&chat) != Some(Kind::Dm) {
                    return Err("device receipts require a DM");
                }
                next.outgoing(&chat, &id)?.confirm(kind);
            }
            Input::Timeout { chat, id, attempt } => {
                let row = next.outgoing(&chat, &id)?;
                if row.attempt == attempt && row.phase == Phase::Sending {
                    row.phase = Phase::Unconfirmed;
                }
            }
            Input::Reject {
                chat,
                id,
                attempt,
                reason,
            } => {
                let row = next.outgoing(&chat, &id)?;
                if row.attempt == attempt
                    && matches!(row.phase, Phase::Sending | Phase::Unconfirmed)
                {
                    row.phase = Phase::Rejected(reason);
                }
            }
            Input::RecoverParent { chat, id } => {
                // Sending can mean queued behind the very reply the other
                // endpoint is holding. Fence the independent replay with
                // a fresh attempt so a stale failure cannot release it.
                let row = next.outgoing(&chat, &id)?;
                if self.mode.full_for(&chat)
                    && self.paired.is_some()
                    && matches!(row.phase, Phase::Sending | Phase::Unconfirmed)
                    && row.rejection().is_none()
                    && self.can_send(row)
                {
                    row.send(&mut effects)?;
                }
            }
            Input::Retry { chat, id } => {
                let row = next.outgoing(&chat, &id)?;
                if row.phase == Phase::Unconfirmed && !row.blocked_by_parent {
                    if self.online() && self.can_send(row) {
                        row.send(&mut effects)?;
                    } else {
                        row.phase = Phase::Queued;
                    }
                }
            }
            Input::Preview(preview) => {
                if preview.chat == SAFE_CHAT {
                    return Err(TEXT_ONLY);
                }
                let paired = self.paired.is_some();
                let row = if paired {
                    next.outgoing(&preview.chat, &preview.id)?
                } else {
                    next.find(&preview.chat, &preview.id)?
                };
                if row.attach_preview(preview, paired)? && paired && self.full() {
                    row.send_preview(&mut effects)?;
                }
            }
            Input::React {
                chat,
                msg,
                emoji,
                want,
                opid,
            } => {
                if chat == SAFE_CHAT {
                    return Err(TEXT_ONLY);
                }
                let row = next.find(&chat, &msg)?;
                let direct = self.paired.is_some();
                if direct && row.rejection().is_some() {
                    return Err("cannot react to a rejected post");
                }
                let before = row.reactions.get(&emoji).is_some_and(Reaction::mine);
                row.react(
                    LOCAL.into(),
                    emoji.clone(),
                    want,
                    opid,
                    !direct && self.full(),
                )?;
                if direct
                    && let Some(local) = row.reactions.get_mut(&emoji)
                    && before != local.mine()
                {
                    local.generation = local
                        .generation
                        .checked_add(1)
                        .ok_or("reaction generation exhausted")?;
                    if self.full() {
                        row.send_reactions(&mut effects, Some(&emoji));
                    }
                    next.deferred.remove(&(chat, msg, emoji));
                }
            }
            Input::Reacted {
                chat,
                msg,
                emoji,
                member,
                want,
                opid,
            } => {
                if member == LOCAL || blank(&member) {
                    return Err("invalid remote member");
                }
                next.find(&chat, &msg)?
                    .react(member, emoji, want, opid, self.full())?;
            }
        }
        if accepted && next.full() {
            next.retry_notes(&mut effects);
            for (chat, id) in std::mem::take(&mut next.deferred_previews) {
                next.outgoing(&chat, &id)?.send_preview(&mut effects)?;
            }
            for (chat, msg, emoji) in std::mem::take(&mut next.deferred) {
                next.find(&chat, &msg)?
                    .send_reactions(&mut effects, Some(&emoji));
            }
        }
        for effect in &mut effects {
            effect.connection = next.connection;
        }
        Ok((next, effects))
    }
}

impl Row {
    // A bounded frame can still add a new map entry on every handoff,
    // even for a removal. Charge the key and a fixed allowance for its
    // membership and generation state. Only check growth: older stores
    // must still open, replay and update every key they already know.
    fn reaction(&mut self, emoji: String) -> Result<&mut Reaction, &'static str> {
        if !self.reactions.contains_key(&emoji) {
            let mut budget = crate::ReactionBudget::default();
            for key in self.reactions.keys().chain([&emoji]) {
                budget.charge(key)?;
            }
        }
        Ok(self.reactions.entry(emoji).or_default())
    }

    fn react(
        &mut self,
        member: String,
        emoji: String,
        want: bool,
        opid: String,
        online: bool,
    ) -> Result<(), &'static str> {
        if blank(&emoji) || blank(&opid) {
            return Err("empty emoji or operation ID");
        }
        if self.applied.insert((member.clone(), opid)) {
            if !want && !self.reactions.contains_key(&emoji) {
                return Ok(());
            }
            let reaction = self.reaction(emoji)?;
            if member == LOCAL && online {
                reaction.settled = want;
            }
            reaction.set(member, want);
        }
        Ok(())
    }
}
