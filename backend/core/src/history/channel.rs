//! Live channel delivery and recovery share a signed event, its detached body
//! and one causal projection. A connection identifies a courier, never the
//! author. The directory supplies both the historical and current grants.
//!
//! Each post signs its own position and the positions it cites, including
//! its predecessor's depth. A gap is a claim by the referrer, not evidence
//! from the missing author. Check it against that author's header if it
//! arrives, but don't make reading a week of text require the whole chain.
//! A dishonest writer can lie about a missing leaf and inflate their depth;
//! reserve the upper half of the counter for local continuation.

use super::{Error, Fixture, Head, Header, Id, PostGrant, Slot, SlotState, SortKey, id};
use crate::{
    Envelope, SAFE_CHAT,
    files::{self, Blob},
    roster::Roster,
    safe::Wire,
    signed::{
        self, SigningKey,
        Value::{self, Array, Bytes, Map, Null, Text, Unsigned},
    },
};
use data_encoding::HEXLOWER;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const TAG: &str = "lalia/safe";
const KIND: &str = "safeEvent";
const FILE: &str = "file";
const NOTE: &str = "note";
const NOTE_RUN: &str = "noteRun";
// Leave space in Wire for the header, observations, CBOR and signature.
const MAX_NOTE_TIPS: usize = 896;
const NOTES: &str = "notes";
const CALENDAR: &str = "calendar";
const DISCORD_MIRROR: &str = "discordMirror";
const CHANNEL_CREATE: &str = "channelCreate";
const CHANNEL_TEXT: &str = "channelText";
const CHANNEL_FILE: &str = "channelFile";
pub const MAX_DISCORD_CARRIER: usize = 20 * 1024;
const REACTION: &str = "reaction";
const REPLY: &str = "reply";
const PROJECTED_FILE: &str = "lalia_general_file";
const MAX_OBSERVATIONS: usize = 8;
const MAX_SEQUENCE: u64 = u64::MAX / 2;
pub const MAX_TEXT: usize = 16 * 1024;
pub const MAX_CLIENT_ID: usize = 256;
const WEEK: i64 = 7 * 24 * 60 * 60 * 1000;
const SKEW: i64 = 5 * 60 * 1000;

mod general;
mod retention;
mod runs;
pub use general::channels::{
    NativeChannel, NativeChannels, channel_name_key, native_chat, native_scope,
    reserved_channel_name,
};
pub use general::reactions::{Reaction, ReactionState, Reactions};
pub use general::{
    DiscordCarriers, General, GeneralEvidence, GeneralPosition, GeneralWitness, PositionError,
    WitnessStep,
};
#[cfg(feature = "chat")]
pub use general::{NoteBoundary, NoteEdit, NotePrefix, NoteRuns};
use retention::{Packet, PrivateBody, Witness};

#[derive(Clone, Copy, PartialEq)]
enum Profile {
    Safe,
    General,
}

impl Profile {
    fn chat(self) -> &'static str {
        match self {
            Self::Safe => SAFE_CHAT,
            Self::General => crate::GENERAL_CHAT,
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Self::Safe => KIND,
            Self::General => "channelPost",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Safe => TAG,
            Self::General => "lalia/channel",
        }
    }
}

pub struct Channel {
    profile: Profile,
    files_enabled: bool,
    calendar_enabled: bool,
    reactions_enabled: bool,
    replies_enabled: bool,
    channels_enabled: bool,
    // Certified device -> endpoint, only under a signed edit grant.
    // Device certificate → (editor endpoint, stable account).
    note_authors: BTreeMap<Id, (Id, Id)>,
    history: Fixture,
    packets: BTreeMap<Id, Packet>,
    witnesses: BTreeMap<Id, Witness>,
    // The driver's private queue holds the actual bytes.
    withdrawn: BTreeMap<Id, PrivateBody>,
    // Compute the inventory once per set of packets, not per sync read.
    relayable: OnceLock<BTreeSet<Id>>,
    runs: OnceLock<(Id, runs::Runs)>,
    // The controls already carry the tips. Keep intermediate Safe
    // headers while a retained body needs them to prove its ancestry.
    witnessed_parents: BTreeMap<Id, BTreeSet<Id>>,
    replay_complete: bool,
}

/// The highest verified position of a device, without any detached body.
#[derive(Debug)]
pub struct SigningAnchor {
    pub sequence: u64,
    pub id: Id,
    pub received_ms: i64,
    pub wire: Wire,
}

/// A previously accepted packet to keep in the private journal. An
/// unacknowledged local body has no expiry while awaiting reinstatement.
pub struct Withdrawal {
    pub received_ms: i64,
    pub wire: Wire,
    pub unsent: bool,
}

impl Channel {
    fn supports(&self, packet: &Packet, roster: Option<&Roster>) -> bool {
        self.supports_kind(packet.kind, &packet.grant.device, roster)
    }

    fn supports_kind(&self, kind: BodyKind, device: &Id, roster: Option<&Roster>) -> bool {
        match kind {
            BodyKind::Text => true,
            BodyKind::DiscordMirror => self.profile == Profile::General,
            BodyKind::ChannelCreate | BodyKind::ChannelText => {
                self.channels_enabled && roster.is_none_or(Roster::general_channels)
            }
            BodyKind::Reply => self.replies_enabled && roster.is_none_or(Roster::general_replies),
            BodyKind::File => self.files_enabled && roster.is_none_or(Roster::general_files),
            BodyKind::ChannelFile => {
                self.supports_kind(BodyKind::File, device, roster)
                    && self.supports_kind(BodyKind::ChannelText, device, roster)
            }
            BodyKind::Calendar => {
                self.calendar_enabled && roster.is_none_or(Roster::general_calendar)
            }
            BodyKind::Reaction => {
                self.reactions_enabled && roster.is_none_or(Roster::general_reactions)
            }
            BodyKind::Note | BodyKind::NoteRun => {
                self.note_authors.contains_key(device) && roster.is_none_or(Roster::general_notes)
            }
            BodyKind::Opaque => false,
        }
    }

    // Use retained bodies rather than the visible projection. Changing a
    // grant while stopped can change visibility without changing the log.
    fn timeline_positions(&self) -> impl Iterator<Item = (u64, Id)> {
        self.packets
            .iter()
            .filter(|(id, packet)| packet.kind.in_timeline() && self.history.body(id).is_some())
            .map(|(id, _)| (self.history.headers[id].head.depth, *id))
    }

    pub(super) fn native_positions(&self) -> impl Iterator<Item = (Id, (u64, Id))> {
        self.packets.iter().filter_map(|(id, packet)| {
            if !packet.kind.native_post() {
                return None;
            }
            let body = self.history.body(id)?;
            let scope = message(self.profile, body, packet.created_ms)
                .ok()??
                .content
                .scope()?;
            Some((scope, (self.history.headers[id].head.depth, *id)))
        })
    }

    pub fn bookmark(&self) -> Option<super::Bookmark> {
        self.history.display.bookmark()
    }

    pub fn restore_bookmark(&mut self, mark: super::Bookmark) -> Result<(), super::DisplayError> {
        if self.history.display.has_point() {
            return Err(super::DisplayError::AlreadyDisplayed);
        }
        self.history.display =
            super::display::Display::from_bookmark(mark, self.timeline_positions())?;
        self.trim_display();
        Ok(())
    }

    /// Only a foreground paint moves the in-memory boundary. Never sign
    /// or serialize a checkpoint on the read path.
    pub fn record_display(&mut self, event: Id) -> Result<(), super::DisplayError> {
        let slot = self
            .history
            .headers
            .get(&event)
            .map(|header| self.history.verified_slot(header.head.key()))
            .filter(|slot| {
                slot.state == SlotState::Event
                    && self
                        .packets
                        .get(&event)
                        .is_some_and(|p| p.kind.in_timeline())
            })
            .ok_or(super::DisplayError::StaleSlot(event))?;
        self.history.record_displayed(&[slot])?;
        self.trim_display();
        Ok(())
    }

    /// Legacy signed snapshot, retained for replay and compatibility tests.
    pub fn displayed(
        &mut self,
        event: Id,
        key: &SigningKey,
    ) -> Result<Vec<u8>, super::DisplayError> {
        self.record_display(event)?;
        self.save_display(key)
    }

    pub fn save_display(&self, key: &SigningKey) -> Result<Vec<u8>, super::DisplayError> {
        self.history.save_display(key)
    }

    pub fn restore_display(
        &mut self,
        key: &SigningKey,
        bytes: &[u8],
    ) -> Result<(), super::DisplayError> {
        self.history.restore_display(key, bytes)?;
        // Startup can replay an empty journal. Conversely, a recheck
        // restores display evidence before replaying any packets.
        if self.replay_complete {
            self.trim_display();
        }
        Ok(())
    }

    fn trim_display(&mut self) {
        let history = &mut self.history;
        history.display.retain_messages(|id| {
            self.withdrawn.contains_key(id)
                || (history.bodies.contains_key(id)
                    && !history.opaque.contains(id)
                    && self.packets.get(id).is_some_and(|p| p.kind.in_timeline()))
        });
    }

    /// Removal evidence must include every certified device of the
    /// account, not just the one that was online at the time.
    pub fn authored_by(&self, account: Id) -> Vec<Id> {
        self.packets
            .iter()
            .filter_map(|(&id, packet)| (packet.grant.account == account).then_some(id))
            .collect()
    }

    /// Positions already checked at admission, excluding private witnesses.
    pub fn held_positions(&self) -> impl Iterator<Item = (&PostGrant, u64, Id)> {
        self.packets
            .iter()
            .filter(|(id, _)| !self.history.headers[*id].witness_only)
            .map(|(&id, packet)| (&packet.grant, self.history.headers[&id].head.sequence, id))
    }

    /// The signed link on this device, even if its predecessor is missing.
    pub fn held_predecessor(&self, event: &Id) -> Option<(Id, u64)> {
        let header = self
            .history
            .headers
            .get(event)
            .filter(|h| !h.witness_only)?;
        Some((header.previous?, header.head.sequence - 1))
    }

    /// Rank a held tip without copying every signed record into a frame.
    pub(crate) fn witness_info(&self, event: &Id) -> (Id, usize) {
        (self.history.conversation, self.history.records[event].len())
    }

    /// Share the signed statement for review, without its detached text.
    pub fn header(&self, event: &Id) -> Result<Wire, Error> {
        let record = self.history.records.get(event).ok_or(Error::Malformed)?;
        retention::encode_frame(self.profile, record.clone(), None)
    }
}

pub struct Row {
    pub disputed: bool,
    pub slot: Slot,
    pub late: bool,
    pub already_displayed: bool,
    pub clock_skew: bool,
    /// Never expose an unverified or unsupported body's fields.
    pub message: Option<(Id, Envelope)>,
}

/// The driver persists a fresh packet before installing it or sending an
/// acknowledgment. Dropping the admission on a failed write has no effect.
pub struct Admission<'a> {
    channel: &'a mut Channel,
    roster: Option<&'a Roster>,
    header: Header,
    record: Vec<u8>,
    offered_body: bool,
    body: Option<Vec<u8>>,
    packet: Packet,
    fresh: bool,
}

// Inspect the offered bytes before retention can substitute an already
// held packet for a duplicate. A historical signature is not admission.
struct CheckedPacket<'a> {
    header: Header,
    grant: &'a PostGrant,
    record: &'a [u8],
    created_ms: i64,
    body: Option<&'a [u8]>,
    message: Option<Message>,
}

impl CheckedPacket<'_> {
    fn kind(&self) -> BodyKind {
        self.message
            .as_ref()
            .map_or(BodyKind::Opaque, |m| m.content.kind())
    }
}

#[cfg(test)]
mod recovery;
#[cfg(test)]
mod tests;

impl Admission<'_> {
    pub fn id(&self) -> Id {
        self.header.head.event
    }

    pub fn device(&self) -> Id {
        self.header.head.device
    }

    pub fn sequence(&self) -> u64 {
        self.header.head.sequence
    }

    /// A local signing checkpoint can outlive the message, never its body.
    pub fn anchor(&self) -> Result<Wire, Error> {
        retention::encode_frame(self.channel.profile, self.record.clone(), None)
    }

    pub fn fresh(&self) -> bool {
        self.fresh
    }

    pub fn wire(&self) -> &Wire {
        &self.packet.wire
    }

    pub fn received_ms(&self) -> i64 {
        self.packet.received_ms
    }

    pub fn fills_gap(&self) -> bool {
        self.fresh && self.held()
    }

    pub fn held(&self) -> bool {
        self.channel.packets.contains_key(&self.id())
    }

    /// A duplicate may already have a local body, or only a header. A
    /// delivery receipt must describe what the courier actually supplied.
    pub fn offered_body(&self) -> bool {
        self.offered_body
    }

    pub fn install(self) {
        if self.fresh() {
            let event = self.id();
            self.channel.relayable.take();
            self.channel.witnesses.remove(&event);
            let supported = self.channel.supports(&self.packet, self.roster);
            let history = &mut self.channel.history;
            history.headers.insert(event, self.header);
            history.records.insert(event, self.record);
            if let Some(body) = self.body {
                self.channel.withdrawn.remove(&event);
                history.bodies.insert(event, body.into());
                if !supported {
                    history.opaque.insert(event);
                }
            }
            self.channel.packets.insert(event, self.packet);
            self.channel.extend_runs(event, self.roster);
        }
    }
}

fn bytes(id: Id) -> Value {
    Bytes(id.to_vec())
}

// Equal sequences can have different depths. Never use display order to
// choose which of two verified siblings a writer will continue.
fn position(head: &Head) -> (u64, Id) {
    (head.sequence, head.event)
}

fn event_fields(record: &[u8]) -> Result<Vec<Value>, Error> {
    let Array(outer) = signed::decode(record)? else {
        return Err(Error::Malformed);
    };
    let [_, _, _, Bytes(payload), _] = outer.as_slice() else {
        return Err(Error::Malformed);
    };
    let Array(fields) = signed::decode(payload)? else {
        return Err(Error::Malformed);
    };
    Ok(fields)
}

fn committed_body(objects: &[Value], digest: Id) -> Result<Option<&[u8]>, Error> {
    for object in objects {
        if let Bytes(data) = object
            && signed::hash("body", object)? == digest
        {
            return Ok(Some(data));
        }
    }
    if objects.is_empty() {
        Ok(None)
    } else {
        Err(Error::WrongCommitment)
    }
}

/// A file's signed identity and decryption key. Only the protected message
/// carries the key; the projected attachment is a `Blob`.
#[derive(Clone, Eq, PartialEq)]
pub struct FileObject {
    /// Digest of the complete ciphertext, including authentication tags.
    pub ciphertext: [u8; 32],
    /// Plaintext byte count.
    pub size: u64,
    pub key: [u8; 32],
}

impl FileObject {
    pub(crate) fn fields(&self) -> [Value; 3] {
        [bytes(self.ciphertext), Unsigned(self.size), bytes(self.key)]
    }

    pub(crate) fn parse(fields: &[Value]) -> Option<Self> {
        let [digest, Unsigned(size), secret] = fields else {
            return None;
        };
        Some(Self {
            ciphertext: id(digest).ok()?,
            size: *size,
            key: id(secret).ok()?,
        })
    }

    pub(crate) fn valid(&self, name: &str) -> bool {
        files::valid_filename(name) && self.size <= files::MAX_BYTES
    }

    /// Largest plaintext whose tagged chunks fit signed filesystem offsets.
    pub const MAX_SIZE: u64 = {
        let end = i64::MAX as u64;
        (end / 65_552) * 65_536 + (end % 65_552).saturating_sub(16)
    };

    /// Each 64 KiB chunk has a 16-byte tag, including one for an empty file.
    pub fn sealed_len(size: u64) -> Option<u64> {
        let chunks = size.div_ceil(65_536).max(1);
        size.checked_add(chunks.checked_mul(16)?)
    }
}

impl std::fmt::Debug for FileObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileObject")
            .field("ciphertext", &self.ciphertext)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Drop for FileObject {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.key);
    }
}

// Cache only the type authenticated at admission, never the file key
// or a second copy of the change. A control can enable a known type,
// but cannot authorize an unknown header or malformed body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Text,
    Reply,
    File,
    Note,
    NoteRun,
    Calendar,
    DiscordMirror,
    ChannelCreate,
    ChannelText,
    ChannelFile,
    Reaction,
    Opaque,
}

impl BodyKind {
    // The physical chat's own timeline. Native channels have separate
    // reply targets, display evidence and rows, even with a common writer.
    fn in_timeline(self) -> bool {
        matches!(self, Self::Text | Self::Reply | Self::File | Self::Opaque)
    }

    fn native_post(self) -> bool {
        matches!(self, Self::ChannelText | Self::ChannelFile)
    }

    fn client_namespace(self) -> Self {
        if self.in_timeline() || self.native_post() {
            Self::Text
        } else if self == Self::NoteRun {
            Self::Note
        } else {
            self
        }
    }
}

enum Content {
    Text,
    Reply(Id),
    File(Option<Id>, FileObject),
    Note(Option<Id>, Vec<u8>),
    ContinueNotes(Option<Id>, Id, Vec<u8>),
    Calendar(Vec<u8>),
    DiscordMirror(Vec<u8>),
    ChannelCreate,
    ChannelText(Id),
    Reaction(Reaction),
}

impl Content {
    fn scope(&self) -> Option<Id> {
        match self {
            Self::ChannelText(scope) | Self::File(Some(scope), _) => Some(*scope),
            _ => None,
        }
    }

    fn kind(&self) -> BodyKind {
        match self {
            Self::Text => BodyKind::Text,
            Self::Reply(_) => BodyKind::Reply,
            Self::File(None, _) => BodyKind::File,
            Self::File(Some(_), _) => BodyKind::ChannelFile,
            Self::Note(None, _) => BodyKind::Note,
            Self::Note(Some(_), _) | Self::ContinueNotes(..) => BodyKind::NoteRun,
            Self::Calendar(_) => BodyKind::Calendar,
            Self::DiscordMirror(_) => BodyKind::DiscordMirror,
            Self::ChannelCreate => BodyKind::ChannelCreate,
            Self::ChannelText(_) => BodyKind::ChannelText,
            Self::Reaction(_) => BodyKind::Reaction,
        }
    }
}

struct Message {
    post: Envelope,
    content: Content,
}

impl Message {
    fn into_envelope(mut self) -> Option<Envelope> {
        match self.content {
            Content::Note(..)
            | Content::ContinueNotes(..)
            | Content::Calendar(_)
            | Content::DiscordMirror(_)
            | Content::ChannelCreate
            | Content::Reaction(_) => return None,
            Content::Text | Content::ChannelText(_) => {}
            Content::Reply(target) => self.post.reply = Some(HEXLOWER.encode(&target)),
            Content::File(_, file) => {
                let blob = Blob {
                    id: file.ciphertext,
                    size: file.size,
                };
                self.post
                    .extensions
                    .insert(PROJECTED_FILE.into(), serde_json::json!(blob));
            }
        }
        Some(self.post)
    }
}

fn message(profile: Profile, body: &[u8], created_ms: i64) -> Result<Option<Message>, Error> {
    let Ok(Array(fields)) = signed::decode(body) else {
        return Ok(None);
    };
    let Ok(
        [
            Text(client_id),
            Text(text),
            Array(required),
            Map(extensions),
        ],
    ) = <[Value; 4]>::try_from(fields)
    else {
        return Ok(None);
    };
    // Exactly one known typed extension must match its requirement.
    // Unknown optional extensions stay in the original signed bytes.
    let mut typed = extensions.into_iter().filter(|(name, _)| {
        matches!(
            name.as_str(),
            FILE | NOTE
                | CALENDAR
                | DISCORD_MIRROR
                | CHANNEL_CREATE
                | CHANNEL_TEXT
                | REACTION
                | REPLY
        ) || profile == Profile::General && matches!(name.as_str(), CHANNEL_FILE | NOTE_RUN)
    });
    let content = match (required.as_slice(), typed.next(), typed.next()) {
        ([], None, None) => Content::Text,
        ([Text(feature)], Some((name, value)), None)
            if profile == Profile::General && name == *feature =>
        {
            match (name.as_str(), value) {
                (NOTE, Bytes(change)) => Content::Note(None, change),
                (NOTE_RUN, Array(fields)) => match fields.as_slice() {
                    [run, Bytes(change)] if let Ok(run) = id(run) => {
                        Content::Note(Some(run), change.clone())
                    }
                    [previous, digest, Bytes(tips)]
                        if let Ok(digest) = id(digest)
                            && let Ok(previous) = super::optional(previous) =>
                    {
                        Content::ContinueNotes(previous, digest, tips.clone())
                    }
                    _ => return Ok(None),
                },
                (CALENDAR, Bytes(operation)) => Content::Calendar(operation),
                (DISCORD_MIRROR, Bytes(payload)) => Content::DiscordMirror(payload),
                (CHANNEL_CREATE, Value::Bool(true)) => Content::ChannelCreate,
                (CHANNEL_TEXT, target) if let Ok(scope) = id(&target) => {
                    Content::ChannelText(scope)
                }
                (REPLY, target) if let Ok(target) = id(&target) => Content::Reply(target),
                (REACTION, Array(ref parts))
                    if let [target, Text(emoji), Value::Bool(want)] = parts.as_slice()
                        && let Ok(target) = id(target) =>
                {
                    Content::Reaction(Reaction {
                        target,
                        emoji: emoji.clone(),
                        want: *want,
                    })
                }
                (FILE | CHANNEL_FILE, Array(parts)) => {
                    let (scope, fields) = match (name.as_str(), parts.as_slice()) {
                        (FILE, fields) => (None, fields),
                        (CHANNEL_FILE, [target, fields @ ..]) if let Ok(scope) = id(target) => {
                            (Some(scope), fields)
                        }
                        _ => return Ok(None),
                    };
                    let Some(file) = FileObject::parse(fields) else {
                        return Ok(None);
                    };
                    Content::File(scope, file)
                }
                _ => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    let post = Envelope {
        chat: content
            .scope()
            .as_ref()
            .map(native_chat)
            .unwrap_or_else(|| profile.chat().into()),
        id: client_id,
        text,
        ts: Some(created_ms),
        reply: None,
        extensions: BTreeMap::new(),
    };
    match check_message(profile, &post, &content) {
        Ok(()) => Ok(Some(Message { post, content })),
        Err(Error::Malformed) => Ok(None),
        // Earlier readers could store this as an unknown required body.
        // Learning its type must not turn that journal into damaged history.
        Err(Error::Record(signed::Error::Limit))
            if matches!(
                content,
                Content::ChannelCreate | Content::ContinueNotes(..) | Content::Note(Some(_), _)
            ) || content.scope().is_some() =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn check_message(profile: Profile, post: &Envelope, content: &Content) -> Result<(), Error> {
    if post.text.len() > MAX_TEXT
        || post.id.len() > MAX_CLIENT_ID
        || matches!(content, Content::DiscordMirror(payload) if payload.len() > MAX_DISCORD_CARRIER)
    {
        return Err(Error::Record(signed::Error::Limit));
    }
    let addressed = match content.scope() {
        Some(scope) => profile == Profile::General && post.chat == native_chat(&scope),
        _ => post.chat == profile.chat(),
    };
    if !addressed
        || crate::blank(&post.id)
        || crate::blank(&post.text)
        || (post.reply.is_some() && !matches!(content, Content::Reply(_)))
        || !post.extensions.is_empty()
        || post.id.contains(':')
        || match content {
            Content::Text | Content::ChannelText(_) => false,
            Content::ChannelCreate => {
                profile != Profile::General || !general::channels::valid_name(&post.text)
            }
            Content::Reply(_) => profile != Profile::General,
            Content::File(_, file) => profile != Profile::General || !file.valid(&post.text),
            Content::ContinueNotes(_, _, tips) => {
                let (ids, extra) = tips.as_chunks::<32>();
                profile != Profile::General
                    || post.text != NOTES
                    || ids.is_empty()
                    || ids.len() > MAX_NOTE_TIPS
                    || !extra.is_empty()
                    || !ids.is_sorted_by(|a, b| a < b)
            }
            Content::Note(_, change) => {
                let named = post.text.strip_prefix("note-").is_some_and(|id| {
                    id.len() == 32
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                });
                profile != Profile::General || (post.text != NOTES && !named) || change.is_empty()
            }
            Content::Calendar(operation) => {
                profile != Profile::General || post.text != CALENDAR || operation.is_empty()
            }
            Content::DiscordMirror(payload) => {
                profile != Profile::General || post.text != DISCORD_MIRROR || payload.is_empty()
            }
            Content::Reaction(change) => {
                profile != Profile::General
                    || post.text != REACTION
                    || !crate::publication_label(&change.emoji, MAX_TEXT)
            }
        }
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

fn observation(leaf: &Value) -> Result<Head, Error> {
    if let Array(parts) = leaf
        && let [device, Unsigned(sequence), event, Unsigned(depth)] = parts.as_slice()
        && *sequence > 0
        && depth >= sequence
    {
        return Ok(Head {
            device: id(device)?,
            sequence: *sequence,
            event: id(event)?,
            depth: *depth,
        });
    }
    Err(Error::Malformed)
}

impl Channel {
    pub fn new(network: Id, conversation: Id, grants: Vec<PostGrant>) -> Result<Self, Error> {
        let mut history = Fixture::new(network, conversation, grants)?;
        history.display = super::display::Display::rolling();
        Ok(Self {
            profile: Profile::Safe,
            files_enabled: false,
            calendar_enabled: false,
            reactions_enabled: false,
            replies_enabled: false,
            channels_enabled: false,
            note_authors: BTreeMap::new(),
            history,
            packets: BTreeMap::new(),
            witnesses: BTreeMap::new(),
            withdrawn: BTreeMap::new(),
            relayable: OnceLock::new(),
            runs: OnceLock::new(),
            witnessed_parents: BTreeMap::new(),
            replay_complete: false,
        })
    }

    /// Verified certificates bind the device to the stable account, even
    /// when it occurs in competing revisions. Match the exact admission
    /// and revision on every packet. Use `stage_roster` for incoming traffic.
    pub fn from_roster(roster: &Roster) -> Result<Self, Error> {
        let mut channel = Self::new(roster.network(), roster.safe_conversation(), vec![])?;
        channel.history.grants = roster.historical_grants();
        channel.set_witnessed_parents(roster);
        Ok(channel)
    }

    /// Evidence against reusing a Safe sequence, not a usable signing
    /// anchor. Even a withdrawn statement with a lost admission or a
    /// damaged detached body can prove that this device signed a position.
    /// Supply the independently certified device and signing key.
    pub fn safe_signature(
        roster: &Roster,
        device: Id,
        signing: Id,
        packet: &[u8],
    ) -> Option<(u64, Id)> {
        if packet.len() > Wire::MAX_BYTES {
            return None;
        }
        let Array(parts) = signed::decode(packet).ok()? else {
            return None;
        };
        // Only the signed kind identifies this stream. A queued courier
        // copy may have a damaged outer tag or no usable object list.
        let [_, Bytes(record), ..] = parts.as_slice() else {
            return None;
        };
        let verified = signed::verify(record, &[signing], &[]).ok()?;
        if verified.kind() != KIND {
            return None;
        }
        // An unsupported requirement still occupies its signed sequence.
        let Array(fields) = signed::decode(verified.field_bytes()).ok()? else {
            return None;
        };
        let [network, conversation, _, _, writer, Unsigned(sequence), ..] = fields.as_slice()
        else {
            return None;
        };
        (id(network).ok()? == roster.network()
            && id(conversation).ok()? == roster.safe_conversation()
            && id(writer).ok()? == device)
            .then_some((*sequence, verified.id()))
    }

    pub fn update_roster(&mut self, roster: &Roster) -> Result<Vec<Withdrawal>, Error> {
        if roster.network() != self.history.network
            || roster.safe_conversation() != self.history.conversation
        {
            return Err(Error::Unauthorized);
        }
        self.set_witnessed_parents(roster);
        let runs = runs::Runs::trace(self, roster);
        Ok(
            self.replace_grants(roster.historical_grants(), |grant, id, sequence| {
                runs.permits(roster, grant, id, sequence, true)
            }),
        )
    }

    /// Replace the grants in this scope and apply the new removal cuts to
    /// already verified statements. Returns whether any packet was pruned.
    /// Invalid grant sets leave the entire channel unchanged.
    pub fn reauthorize(
        &mut self,
        grants: Vec<PostGrant>,
        permits: impl Fn(&PostGrant, &Id, u64) -> bool,
    ) -> Result<bool, Error> {
        self.update_grants(grants, permits)
            .map(|withdrawn| !withdrawn.is_empty())
    }

    /// Withdraw affected packets from sync and return their original
    /// receipts and bytes for private retention until the cut is settled.
    pub fn update_grants(
        &mut self,
        grants: Vec<PostGrant>,
        permits: impl Fn(&PostGrant, &Id, u64) -> bool,
    ) -> Result<Vec<(i64, Wire)>, Error> {
        let history = &mut self.history;
        let grants = Fixture::new(history.network, history.conversation, grants)?.grants;
        Ok(self
            .replace_grants(grants, permits)
            .into_iter()
            .map(|post| (post.received_ms, post.wire))
            .collect())
    }

    fn replace_grants(
        &mut self,
        grants: Vec<PostGrant>,
        permits: impl Fn(&PostGrant, &Id, u64) -> bool,
    ) -> Vec<Withdrawal> {
        let history = &mut self.history;
        // As in stage, the device and admission identify a unique grant.
        // Reuse the signature check only for the same account and key.
        let index: BTreeMap<_, _> = grants
            .iter()
            .map(|g| ((g.device, g.membership), g))
            .collect();
        let mut revoked = BTreeSet::new();
        for (id, packet) in &self.packets {
            let grant = &packet.grant;
            if index.get(&(grant.device, grant.membership)).copied() != Some(grant)
                || !permits(grant, id, history.headers[id].head.sequence)
            {
                revoked.insert(*id);
            }
        }
        if revoked.is_empty() {
            history.grants = grants;
            return Vec::new();
        }

        // Only the withdrawn packets leave the active store. A signed
        // contradiction remains a contradiction without posting rights.
        self.relayable.take();
        self.runs.take();
        let mut withdrawn = Vec::with_capacity(revoked.len());
        for id in revoked {
            let packet = self.packets.remove(&id).unwrap();
            let deadline = packet.body_deadline();
            let record = history.records.remove(&id).unwrap();
            let proof = Witness::new(record, (!packet.unsent).then_some(deadline));
            if history.bodies.remove(&id).is_some() {
                let body = if packet.unsent {
                    PrivateBody::Unsent {
                        received_ms: packet.received_ms,
                    }
                } else {
                    PrivateBody::Until {
                        end: deadline,
                        device: packet.grant.device,
                        sequence: history.headers[&id].head.sequence,
                    }
                };
                self.withdrawn.insert(id, body);
            }
            history.opaque.remove(&id);
            withdrawn.push(Withdrawal {
                received_ms: packet.received_ms,
                wire: packet.wire,
                unsent: packet.unsent,
            });
            history.headers.get_mut(&id).unwrap().witness_only = true;
            self.witnesses.insert(id, proof);
        }
        history.grants = grants;
        self.prune_witnesses();
        self.trim_display();
        withdrawn
    }

    /// Local journal bytes, including quarantined content. Use `relay_at`
    /// for a network read, including a lookup by exact ID.
    pub fn packet(&self, event: &Id) -> Option<&Wire> {
        self.packets.get(event).map(|packet| &packet.wire)
    }

    /// Check age on every inventory and read, even if a helper retains
    /// text for longer and no cleanup has invalidated the projection.
    pub fn relay_at(&self, event: &Id, now: i64) -> Option<&Wire> {
        let packet = self.packets.get(event)?;
        if !packet.unsent
            && self.has_body(event)
            && now >= packet.received_ms.saturating_add(retention::OFFER_WINDOW)
        {
            return None;
        }
        self.relay(event)
    }

    fn relay(&self, event: &Id) -> Option<&Wire> {
        let wire = self.packet(event)?;
        self.relayable
            .get_or_init(|| self.relay_set())
            .contains(event)
            .then_some(wire)
    }

    pub fn needs_packet(&self, event: &Id, now: i64) -> bool {
        // The private queue already holds this body. Recheck the original
        // receipt on reinstatement instead of fetching another copy.
        !self.withdrawn.contains_key(event)
            && self
                .packets
                .get(event)
                .is_none_or(|packet| !self.has_body(event) && packet.body_live(now))
    }

    pub fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.packets.keys().copied()
    }

    pub fn rows(&self) -> Result<Vec<Row>, Error> {
        let view = self.history.project().map_err(Error::Cut)?;
        let mut rows = Vec::new();
        let mut gaps = BTreeMap::new();
        for slot in view.slots {
            let event = slot.key.event();
            let Some(body) = self.history.body(&event) else {
                continue;
            };
            let packet = self.packets.get(&event).ok_or(Error::Malformed)?;
            let header = self.history.headers.get(&event).ok_or(Error::Malformed)?;
            for leaf in &header.delta {
                if !self.packets.contains_key(&leaf.event) {
                    let key = gaps.entry(leaf.event).or_insert(leaf.key());
                    if *key != leaf.key() {
                        *key = SortKey::Unplaced(leaf.event);
                    }
                }
            }
            // Keep recovery gaps cited by other operations, but never
            // issue a message row for a non-timeline operation.
            if !packet.kind.in_timeline() {
                continue;
            }
            let message = if slot.state == SlotState::Event {
                message(self.profile, body, packet.created_ms)?
                    .and_then(Message::into_envelope)
                    .map(|post| (header.head.device, post))
            } else {
                None
            };
            rows.push(Row {
                disputed: view.text_conflicts.contains(&event),
                already_displayed: message.is_some()
                    && self.history.display.already_displayed(&event),
                slot,
                message,
                late: view.behind_prefix.contains(&event),
                clock_skew: packet.created_ms > packet.received_ms.saturating_add(SKEW),
            });
        }
        rows.extend(gaps.into_values().map(|key| Row {
            disputed: false,
            slot: Slot {
                key,
                state: SlotState::Missing,
            },
            message: None,
            clock_skew: false,
            late: false,
            already_displayed: false,
        }));
        rows.sort_unstable_by_key(|row| row.slot.key);
        Ok(rows)
    }

    /// Verify even a duplicate, including the committed detached object.
    /// The unverified prefix is only an index into locally certified grants.
    /// Check requested ID and removal cutoff against the verified position.
    pub fn stage(
        &mut self,
        wire: Wire,
        received_ms: i64,
        permits: impl FnOnce(&PostGrant, &Id, u64) -> bool,
    ) -> Result<Admission<'_>, Error> {
        self.stage_known(&wire, received_ms, permits)?
            .ok_or(Error::Unauthorized)
    }

    /// `None` means the scope matches but the named admission is not
    /// available. Such bytes have no verified author or event ID yet.
    pub fn stage_known(
        &mut self,
        wire: &Wire,
        received_ms: i64,
        permits: impl FnOnce(&PostGrant, &Id, u64) -> bool,
    ) -> Result<Option<Admission<'_>>, Error> {
        self.verify_packet(wire, received_ms, permits, false)
    }

    /// Verify one detached removal proof. Unlike ordinary admission this
    /// consumes only the signed header and cannot install a partial post.
    pub(crate) fn verify_witness(
        network: Id,
        conversation: Id,
        general: bool,
        grant: PostGrant,
        wire: &Wire,
    ) -> Result<(Id, u64, Id), Error> {
        let mut channel = Self::new(network, conversation, vec![grant])?;
        if general {
            channel.profile = Profile::General;
        }
        let post = channel
            .verify_packet(wire, 0, |_, _, _| true, true)?
            .ok_or(Error::Unauthorized)?;
        Ok((post.device(), post.sequence(), post.id()))
    }

    fn verify_packet(
        &mut self,
        wire: &Wire,
        received_ms: i64,
        permits: impl FnOnce(&PostGrant, &Id, u64) -> bool,
        witness: bool,
    ) -> Result<Option<Admission<'_>>, Error> {
        let packet = wire.bytes().map_err(|_| Error::Malformed)?;
        let Array(parts) = signed::decode(&packet)? else {
            return Err(Error::Malformed);
        };
        let Some(checked) = self.inspect_packet(&parts, permits, witness)? else {
            return Ok(None);
        };
        let kind = checked.kind();
        let offered_body = checked.body.is_some();
        let (packet, body, fresh) = self.prepare(
            checked.header.head,
            checked.grant,
            checked.record,
            (checked.body, kind),
            checked.created_ms,
            received_ms,
        )?;
        let header = checked.header;
        let record = checked.record.to_vec();
        Ok(Some(Admission {
            channel: self,
            roster: None,
            header,
            record,
            offered_body,
            body,
            packet,
            fresh,
        }))
    }

    fn inspect_packet<'a>(
        &'a self,
        parts: &'a [Value],
        permits: impl FnOnce(&PostGrant, &Id, u64) -> bool,
        witness: bool,
    ) -> Result<Option<CheckedPacket<'a>>, Error> {
        let [Text(tag), Bytes(record), Array(objects), ..] = parts else {
            return Err(Error::Malformed);
        };
        if tag != self.profile.tag() {
            return Err(Error::Unsupported);
        }
        if witness {
            if parts.len() != 3 || !objects.is_empty() {
                return Err(Error::Malformed);
            }
        } else if self.profile == Profile::General
            && (parts.len() != 3 || !matches!(objects.as_slice(), [Bytes(_)]))
        {
            return Err(Error::Malformed);
        }
        let fields = event_fields(record)?;
        let [
            network,
            conversation,
            admission,
            account,
            device,
            Unsigned(_),
            _,
            Array(_),
            Unsigned(_),
            Bytes(created),
            digest,
            _,
            _,
        ] = fields.as_slice()
        else {
            return Err(Error::Malformed);
        };
        let (device, membership) = (id(device)?, id(admission)?);
        if id(network)? != self.history.network || id(conversation)? != self.history.conversation {
            return Err(Error::Unauthorized);
        }
        let Some(grant) = self
            .history
            .grants
            .iter()
            .find(|g| g.device == device && g.membership == membership)
        else {
            return Ok(None);
        };
        let verified = signed::verify(record, &[grant.signing_key], &[])?;
        let event = verified.id();
        if verified.kind() != self.profile.kind() || grant.account != id(account)? {
            return Err(Error::Unauthorized);
        }
        let header = Self::position_header(event, &fields, false)?;
        if !permits(grant, &event, header.head.sequence) {
            return Err(Error::Unauthorized);
        }
        let created_ms = i64::from_be_bytes(
            created
                .as_slice()
                .try_into()
                .map_err(|_| Error::Malformed)?,
        );
        // Reframe only the signed record and committed body. Never relay
        // a courier's extra objects or trailing fields.
        let body = committed_body(objects, id(digest)?)?;
        let message = match body {
            Some(data) if verified.fields().is_some() => message(self.profile, data, created_ms)?,
            _ => None,
        };
        Ok(Some(CheckedPacket {
            header,
            grant,
            record,
            created_ms,
            body,
            message,
        }))
    }

    fn position_header(event: Id, fields: &[Value], witness_only: bool) -> Result<Header, Error> {
        let [
            _,
            _,
            _,
            _,
            device,
            Unsigned(sequence),
            previous,
            Array(observations),
            Unsigned(depth),
            ..,
        ] = fields
        else {
            return Err(Error::Malformed);
        };
        let device = id(device)?;
        let previous = match previous {
            Null if *sequence == 1 => None,
            Array(pair)
                if let [event, Unsigned(rank)] = pair.as_slice()
                    && *sequence > 1
                    && *rank >= sequence - 1 =>
            {
                Some(Head {
                    device,
                    event: id(event)?,
                    sequence: sequence - 1,
                    depth: *rank,
                })
            }
            _ => return Err(Error::Malformed),
        };
        // Each step adds one to the previous depth or to an observation
        // in the lower half. Bound both components even across a gap, so
        // every admitted stream has room to reach its last sequence.
        if observations.len() > MAX_OBSERVATIONS
            || *sequence > MAX_SEQUENCE
            || *depth < *sequence
            || depth - sequence > MAX_SEQUENCE
        {
            return Err(Error::Malformed);
        }
        let mut delta = observations
            .iter()
            .map(observation)
            .collect::<Result<Vec<_>, _>>()?;
        if !delta.is_sorted_by(|a, b| a.device < b.device)
            || delta.iter().any(|h| h.device == device)
            || delta
                .iter()
                .chain(previous.iter())
                .map(|h| h.depth)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                != Some(*depth)
        {
            return Err(Error::Malformed);
        }
        // Include the predecessor as a depth claim too. The projection
        // checks all four fields against the actual header when available.
        if let Some(prev) = previous {
            delta.push(prev);
            delta.sort_unstable_by_key(|h| h.device);
        }
        Ok(Header {
            head: Head {
                device,
                event,
                sequence: *sequence,
                depth: *depth,
            },
            previous: previous.map(|h| h.event),
            delta,
            observations_only: true,
            witness_only,
            targets: vec![],
            checkpoint: None,
            fault: None,
        })
    }

    fn signing_slots(&self) -> Result<impl Iterator<Item = (Head, SlotState)> + '_, Error> {
        let view = self.history.project().map_err(Error::Cut)?;
        let headers = &self.history.headers;
        Ok(view
            .slots
            .into_iter()
            .filter(|slot| slot.position_verified())
            .map(|slot| (headers[&slot.key.event()].head, slot.state)))
    }

    // A late contradiction can withdraw a previously accepted position.
    // Never sign its sequence again. A verified sibling or a higher tip
    // suffices, and an exact retry needs no new signature at all.
    fn check_tip(&self, device: Id, tip: Option<Head>) -> Result<(), Error> {
        let sequence = tip.map_or(0, |h| h.sequence);
        if self
            .history
            .headers
            .values()
            .any(|h| !h.witness_only && h.head.device == device && h.head.sequence > sequence)
        {
            return Err(Error::ConflictingGrant);
        }
        Ok(())
    }

    /// Recover the writer checkpoint even when the latest body has expired.
    /// A peer's observation alone cannot establish a local position.
    pub fn signing_anchor(&self, device: Id) -> Result<Option<SigningAnchor>, Error> {
        let tip = self
            .signing_slots()?
            .map(|(head, _)| head)
            .filter(|head| head.device == device)
            .max_by_key(position);
        self.check_tip(device, tip)?;
        let Some(head) = tip else {
            return Ok(None);
        };
        Ok(Some(SigningAnchor {
            sequence: head.sequence,
            id: head.event,
            received_ms: self
                .packets
                .get(&head.event)
                .ok_or(Error::Malformed)?
                .received_ms,
            wire: self.header(&head.event)?,
        }))
    }

    /// Continue this device's highest signed sequence, even across expiry.
    /// A retry can supply the committed body for a recovered header.
    pub fn compose(
        &self,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
    ) -> Result<Wire, Error> {
        self.compose_at(grant, key, post, post.ts.ok_or(Error::Malformed)?)
    }

    /// Sign the wall time in `post`; evaluate retries at the local receipt time.
    pub fn compose_at(
        &self,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        retention_ms: i64,
    ) -> Result<Wire, Error> {
        if self.profile != Profile::Safe {
            // General requires a current roster check before signing.
            return Err(Error::Unauthorized);
        }
        self.compose_checked(grant, key, post, Content::Text, Some(retention_ms))
    }

    fn compose_checked(
        &self,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        content: Content,
        retention_ms: Option<i64>,
    ) -> Result<Wire, Error> {
        if key.verifying_key().to_bytes() != grant.signing_key
            || !self.history.grants.contains(grant)
        {
            return Err(Error::Unauthorized);
        }
        check_message(self.profile, post, &content)?;
        let created_ms = post.ts.ok_or(Error::Malformed)?;
        let namespace = content.kind().client_namespace();
        let scoped = content.scope().is_some();
        let target = match &content {
            Content::Reaction(change) => Some(change.target),
            Content::Reply(parent) => Some(*parent),
            _ => content.scope(),
        };
        let (required, extensions) = match content {
            Content::Text => (vec![], vec![]),
            Content::ChannelCreate => (
                vec![Text(CHANNEL_CREATE.into())],
                vec![(CHANNEL_CREATE.into(), Value::Bool(true))],
            ),
            Content::ChannelText(scope) => (
                vec![Text(CHANNEL_TEXT.into())],
                vec![(CHANNEL_TEXT.into(), bytes(scope))],
            ),
            Content::Reply(parent) => (
                vec![Text(REPLY.into())],
                vec![(REPLY.into(), bytes(parent))],
            ),
            Content::Note(None, change) => {
                (vec![Text(NOTE.into())], vec![(NOTE.into(), Bytes(change))])
            }
            Content::Note(Some(run), change) => (
                vec![Text(NOTE_RUN.into())],
                vec![(NOTE_RUN.into(), Array(vec![bytes(run), Bytes(change)]))],
            ),
            Content::ContinueNotes(previous, digest, tips) => (
                vec![Text(NOTE_RUN.into())],
                vec![(
                    NOTE_RUN.into(),
                    Array(vec![
                        previous.map_or(Null, bytes),
                        bytes(digest),
                        Bytes(tips),
                    ]),
                )],
            ),
            Content::Calendar(operation) => (
                vec![Text(CALENDAR.into())],
                vec![(CALENDAR.into(), Bytes(operation))],
            ),
            Content::DiscordMirror(payload) => (
                vec![Text(DISCORD_MIRROR.into())],
                vec![(DISCORD_MIRROR.into(), Bytes(payload))],
            ),
            Content::Reaction(change) => (
                vec![Text(REACTION.into())],
                vec![(
                    REACTION.into(),
                    Array(vec![
                        bytes(change.target),
                        Text(change.emoji),
                        Value::Bool(change.want),
                    ]),
                )],
            ),
            Content::File(scope, file) => {
                let name = if scoped { CHANNEL_FILE } else { FILE };
                let mut fields = Vec::new();
                fields.extend(scope.map(bytes));
                fields.extend(file.fields());
                (vec![Text(name.into())], vec![(name.into(), Array(fields))])
            }
        };
        let body = Bytes(signed::encode(&Array(vec![
            Text(post.id.clone()),
            Text(post.text.clone()),
            Array(required),
            Map(extensions),
        ]))?);
        let digest = signed::hash("body", &body)?;
        let mut conflict = false;
        let mut target_depth = None;
        let mut heads = BTreeMap::new();
        for (head, state) in self.signing_slots()? {
            let event = head.event;
            let packet = self.packets.get(&event).ok_or(Error::Malformed)?;
            if Some(event) == target
                && state == SlotState::Event
                && match scoped {
                    true => packet.kind == BodyKind::ChannelCreate,
                    false => packet.kind.in_timeline(),
                }
            {
                target_depth = Some(head.depth);
            }
            // Losing a grant can make a committed post unsupported. Its
            // client ID stays reserved, but only a visible post can retry.
            if head.device == grant.device
                && (state == SlotState::Event
                    || state == SlotState::Unsupported && packet.kind != BodyKind::Opaque)
                && packet.kind.client_namespace() == namespace
                && let Some(old) = message(
                    self.profile,
                    self.history.body(&event).ok_or(Error::Malformed)?,
                    packet.created_ms,
                )?
                && old.post.id == post.id
            {
                if state == SlotState::Event
                    && let Bytes(data) = &body
                    && self.history.body(&event) == Some(data.as_slice())
                    && (!scoped || target_depth.is_some_and(|d| d < head.depth))
                    && retention_ms.is_none_or(|now| packet.body_live(now))
                {
                    return Ok(packet.wire.clone());
                }
                // Another verified sibling may be an exact retry.
                conflict = true;
            }
            if head.device == grant.device && state == SlotState::MissingBody {
                // The retry timestamp isn't part of the body commitment.
                // Reuse the signed record, including its original creation time.
                let record = self.history.records.get(&event).ok_or(Error::Malformed)?;
                let fields = event_fields(record)?;
                let [.., commitment, required, _] = fields.as_slice() else {
                    return Err(Error::Malformed);
                };
                if id(commitment)? == digest {
                    if retention_ms.is_some_and(|now| !packet.body_live(now))
                        || scoped && target_depth.is_none_or(|d| d >= head.depth)
                        || !matches!(required, Array(features) if features.is_empty())
                    {
                        conflict = true;
                        continue;
                    }
                    return retention::encode_frame(self.profile, record.clone(), Some(body));
                }
            }
            if head.device == grant.device
                || (state != SlotState::MissingBody && head.depth <= MAX_SEQUENCE)
            {
                let best = heads.entry(head.device).or_insert(head);
                if position(&head) > position(best) {
                    *best = head;
                }
            }
        }
        // Check compatibility spellings only for new signatures. An exact
        // retry of an older creation must still return its original bytes.
        if conflict
            || namespace == BodyKind::ChannelCreate
                && reserved_channel_name(channel_name_key(&post.text).trim())
        {
            return Err(Error::Malformed);
        }
        let previous = heads.remove(&grant.device);
        self.check_tip(grant.device, previous)?;
        let sequence = previous
            .map_or(0, |h| h.sequence)
            .checked_add(1)
            .filter(|&sequence| sequence <= MAX_SEQUENCE)
            .ok_or(Error::Malformed)?;
        // Keep the deepest observed position even when more than eight
        // devices have spoken. The predecessor carries earlier observations
        // transitively. No post grows with the lifetime roster.
        let mut observations: Vec<_> = heads.into_values().collect();
        observations.sort_unstable_by_key(|h| std::cmp::Reverse((h.depth, h.event)));
        observations.truncate(MAX_OBSERVATIONS);
        observations.sort_unstable_by_key(|h| h.device);
        let depth = observations
            .iter()
            .chain(previous.iter())
            .map(|h| h.depth)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(Error::Malformed)?;
        // A fork on another branch or an inflated remote depth may not
        // be among the heads we can safely extend. Never report success
        // for a new reference that our own projection would ignore.
        if target.is_some() {
            let earlier = target_depth.ok_or(Error::Unauthorized)?;
            if earlier >= depth {
                return Err(Error::Malformed);
            }
        }
        let leaves = observations
            .into_iter()
            .map(|h| {
                Array(vec![
                    bytes(h.device),
                    Unsigned(h.sequence),
                    bytes(h.event),
                    Unsigned(h.depth),
                ])
            })
            .collect();
        let fields = [
            bytes(self.history.network),
            bytes(self.history.conversation),
            bytes(grant.membership),
            bytes(grant.account),
            bytes(grant.device),
            Unsigned(sequence),
            previous.map_or(Null, |h| Array(vec![bytes(h.event), Unsigned(h.depth)])),
            Array(leaves),
            Unsigned(depth),
            Bytes(created_ms.to_be_bytes().to_vec()),
            bytes(digest),
            Array(vec![]),
            Map(vec![]),
        ];
        let record = signed::sign(self.profile.kind(), &fields, &[key])?;
        retention::encode_frame(self.profile, record, Some(body))
    }
}
