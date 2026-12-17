//! A link offers controls before posts. For each page the reader names the
//! missing IDs; only those packets cross the link. A slow peer holds one
//! page and one packet per lane, not a queue of all the traffic it has missed.
use crate::{Ack, network_routes::Retired, transport};
use iroh::{
    EndpointId,
    endpoint::{Connection, RecvStream, SendStream},
};
use lalia_core::{history::Id, roster::Roster, safe::Wire};
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, Error as _, IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{mpsc, oneshot, watch};

pub mod blocks;
pub mod copies;
pub mod courier;
mod direct;
mod names;
pub mod voice;
pub use direct::{BlockResult, Direct, DirectAck, Push};

const PAGE: usize = 64;
const MAX_CHAT: usize = 30 * 1024;
const MAX_CHAT_ARCHIVE: usize = 768;
const MAX_FILE_PATH: usize = 8;
const EPOCH_PART: usize = 30 * 1024;
const MAX_EPOCH: usize = 128 * 1024 * 1024;
const SENT_EPOCHS: usize = 256;
const CONTROL_PART: usize = 60 * 1024;
const MAX_CONTROL_HEX: usize = 8 * 1024 * 1024;

mod ids {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(items: &[Id], output: S) -> Result<S::Ok, S::Error> {
        output.collect_seq(items.iter().map(hex::encode))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<Id>, D::Error> {
        let ids = Vec::<String>::deserialize(input)?;
        if ids.len() > PAGE {
            return Err(D::Error::custom("inventory page too large"));
        }
        ids.into_iter()
            .map(|id| decode_id(&id).ok_or_else(|| D::Error::custom("invalid inventory id")))
            .collect()
    }
}

mod id {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(id: &Id, output: S) -> Result<S::Ok, S::Error> {
        output.serialize_str(&hex::encode(id))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Id, D::Error> {
        decode_id(&String::deserialize(input)?).ok_or_else(|| D::Error::custom("invalid id"))
    }
}

fn decode_id(text: &str) -> Option<Id> {
    if text.len() != 64 {
        return None;
    }
    decode_hex(text)?.try_into().ok()
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || text.bytes().any(|c| c.is_ascii_uppercase()) {
        return None;
    }
    hex::decode(text).ok()
}

// One operation per stream, in either direction. Inspect keys before
// collecting values: a JSON object alone would lose duplicate tags, and
// a permissive untagged enum would silently pick the first matching arm.
// Only hop metadata is optional. The signed payloads are opaque strings.
struct Packet<T>(T);

struct Fields;

impl<'de> Visitor<'de> for Fields {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a network sync object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
        let mut fields = Map::new();
        let mut operation = false;
        let mut requirements = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "controls" | "control" | "control_part" | "fetch" | "offer" | "safe" | "want"
                | "chat_offer" | "chat_want" | "chat" | "chat_fetch" | "chat_epoch"
                | "chat_file" | "chat_block" | "chat_live" | "folder_page" | "result"
                | "direct_sync" | "direct_text" | "direct_ready" | "name_sync" | "name_offer"
                | "name_want" | "name" | "voice_sync" | "courier_sync" | "courier_ready"
                | "courier_deposit" | "courier_offer" | "courier" | "block_sync"
                | "block_reply" | "copy_sync" | "copy_reply" => {
                    if operation {
                        return Err(M::Error::custom("multiple network operations"));
                    }
                    operation = true;
                }
                "reason" | "history" | "device" | "code" | "chat_archive" | "chat_archived"
                | "chat_epoch_id" | "chat_hpke" | "chat_slots" | "offset" | "via" | "index"
                | "folder_features" | "folder_pages" | "folder_hash" | "folder_path"
                | "folder_row" | "via_courier" => {}
                "requires" if !requirements => {
                    // No required hop extensions are understood yet.
                    map.next_value::<[IgnoredAny; 0]>()?;
                    requirements = true;
                    continue;
                }
                "requires" | "required" | "critical" | "lalia_required" | "must_understand"
                | "mustUnderstand" | "op" | "kind" => {
                    return Err(M::Error::custom("unsupported network requirement"));
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            }
            let value = match key.as_str() {
                "chat_live" => map.next_value_seed(LiveFields)?,
                "block_sync" | "block_reply" | "copy_sync" | "copy_reply" => {
                    map.next_value_seed(blocks::Operation)?
                }
                "folder_features" | "folder_pages" => Value::Bool(map.next_value()?),
                "chat_block" | "folder_page" | "folder_hash" | "folder_path" => {
                    Value::String(map.next_value()?)
                }
                "index" | "folder_row" => Value::from(map.next_value::<u64>()?),
                _ => map.next_value()?,
            };
            if fields.insert(key, value).is_some() {
                return Err(M::Error::custom("duplicate network field"));
            }
        }
        // A block read is direct. Like other requests it may carry
        // optional hop metadata, never fields from another operation.
        if fields.contains_key("chat_block") {
            if fields.len() != 2 || !fields.contains_key("index") {
                return Err(M::Error::custom("invalid block request"));
            }
        } else if fields.contains_key("index") {
            return Err(M::Error::custom("misplaced block index"));
        }
        // Explicit null must not deserialize as absence.
        for (field, operation) in [
            ("chat_archive", "chat"),
            ("chat_archived", "chat_offer"),
            ("chat_epoch_id", "chat"),
        ] {
            if let Some(value) = fields.get(field)
                && (!fields.contains_key(operation) || !value.is_string())
            {
                return Err(M::Error::custom("invalid chat field"));
            }
        }
        if fields.get("code").is_some_and(|code| !code.is_string()) {
            return Err(M::Error::custom("invalid network receipt code"));
        }
        if let Some(via) = fields.get("via_courier")
            && (!via.is_boolean()
                || fields.get("result").and_then(Value::as_str) != Some("accepted")
                || fields.contains_key("code"))
        {
            return Err(M::Error::custom("invalid courier delivery path"));
        }
        if (fields.contains_key("chat_hpke") || fields.contains_key("chat_slots"))
            && !fields.contains_key("chat_want")
            && !fields.contains_key("chat_fetch")
        {
            return Err(M::Error::custom("misplaced chat capability"));
        }
        if (fields.contains_key("offset") || fields.contains_key("via"))
            && !fields.contains_key("chat_file")
        {
            return Err(M::Error::custom("misplaced file field"));
        }
        if (fields.contains_key("folder_features") || fields.contains_key("folder_pages"))
            && fields
                .get("chat_live")
                .is_none_or(|live| live["topic"] != FOLDERS)
        {
            return Err(M::Error::custom("misplaced folder capability"));
        }
        if fields.get("folder_pages") == Some(&Value::Bool(true))
            && fields.get("folder_features") != Some(&Value::Bool(true))
        {
            return Err(M::Error::custom("folder pages require large-file support"));
        }
        if !fields.contains_key("folder_page")
            && ["folder_hash", "folder_path", "folder_row"]
                .iter()
                .any(|k| fields.contains_key(*k))
        {
            return Err(M::Error::custom("misplaced folder page field"));
        }
        Ok(Value::Object(fields))
    }
}

// Check the nested object before Value can collapse duplicate keys.
struct LiveFields;

impl<'de> serde::de::DeserializeSeed<'de> for LiveFields {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, input: D) -> Result<Value, D::Error> {
        input.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for LiveFields {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a live subscription object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
        let mut fields = Map::new();
        while let Some((key, value)) = map.next_entry::<String, String>()? {
            if fields.insert(key, Value::String(value)).is_some() {
                return Err(M::Error::custom("duplicate live subscription field"));
            }
        }
        Ok(Value::Object(fields))
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Packet<T> {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let fields = input.deserialize_map(Fields)?;
        serde_json::from_value(fields)
            .map(Self)
            .map_err(D::Error::custom)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Request {
    Controls {
        #[serde(with = "ids")]
        controls: Vec<Id>,
    },
    Control {
        control: String,
    },
    Part {
        control_part: String,
    },
    Fetch {
        fetch: String,
    },
    Inventory {
        #[serde(with = "ids")]
        offer: Vec<Id>,
    },
    Post(Wire),
    Direct(direct::Request),
    Copies {
        copy_sync: copies::Request,
    },
    Blocks {
        block_sync: blocks::Request,
    },
    Courier(courier::Request),
    Names(names::Request),
    Voice {
        voice_sync: bool,
    },
    Chat(ChatRequest),
    Unsupported {},
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum ChatRequest {
    Inventory(ChatInventory),
    Post(ChatPost),
    Epoch(EpochPart),
    File(ChatFile),
    Block(BlockRequest),
    FolderPage(FolderPage),
    Live {
        chat_live: ChatLive,
        // Older readers skip optional top-level keys but require the
        // challenge object itself to have exactly its original fields.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        folder_features: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        folder_pages: bool,
    },
    Fetch {
        chat_fetch: String,
        #[serde(flatten)]
        keys: ChatKeys,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatLive {
    topic: String,
    #[serde(with = "id")]
    challenge: Id,
}

const FOLDERS: &str = "folders";

pub use lalia_core::folders::Support as FolderSupport;

/// A single directory page from the origin's live, signed revision.
/// An absent row selects the route to a named child. No forwarding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderPage {
    #[serde(rename = "folder_page", with = "id")]
    pub revision: Id,
    #[serde(rename = "folder_hash", with = "id")]
    pub hash: Id,
    #[serde(rename = "folder_path")]
    pub path: String,
    #[serde(rename = "folder_row", skip_serializing_if = "Option::is_none")]
    pub row: Option<u64>,
}

impl FolderPage {
    fn valid(&self) -> bool {
        use lalia_core::folders::{MAX_DEPTH, component, pages::MAX_FILES};
        let limit = usize::from(MAX_DEPTH) + usize::from(self.row.is_none());
        self.row.is_none_or(|i| i < MAX_FILES)
            && if self.path.is_empty() {
                self.row.is_some()
            } else {
                self.path
                    .split('/')
                    .enumerate()
                    .all(|(i, name)| i < limit && component(name))
            }
    }

    pub async fn open(self, connection: &Connection) -> io::Result<RecvStream> {
        if !self.valid() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        ChatRequest::FolderPage(self).open_stream(connection).await
    }
}

impl ChatRequest {
    fn folders(challenge: Id) -> Self {
        Self::Live {
            chat_live: ChatLive {
                topic: FOLDERS.into(),
                challenge,
            },
            folder_features: true,
            // Opt in only once the subscriber can browse and follow pages.
            folder_pages: false,
        }
    }

    async fn open_stream(&self, connection: &Connection) -> io::Result<RecvStream> {
        if connection.alpn() != transport::ALPN {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let bytes = serde_json::to_vec(self)?;
        let (mut send, recv) = connection.open_bi().await?;
        send.write_all(&bytes).await?;
        send.finish()?;
        Ok(recv)
    }
}

/// Subscribe on a full link. The caller reads the live response or an
/// older peer's unsupported receipt on this stream alone.
pub async fn subscribe_folders(connection: &Connection, challenge: Id) -> io::Result<RecvStream> {
    ChatRequest::folders(challenge)
        .open_stream(connection)
        .await
}

/// What the requester can open on this link. Support for per-revision
/// slots is independent of whether it understands a particular control.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatKeys {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_hpke: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_slots: bool,
}

impl From<bool> for ChatKeys {
    fn from(hpke: bool) -> Self {
        Self {
            chat_hpke: hpke,
            chat_slots: hpke,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatFile {
    chat_file: String,
    offset: u64,
    via: Vec<String>,
}

/// Request a suffix of the file named by a General event. Only the last
/// hop is authenticated; earlier endpoints are hints for avoiding loops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRequest {
    pub event: Id,
    pub offset: u64,
    pub via: Vec<EndpointId>,
}

impl FileRequest {
    fn valid(&self) -> bool {
        self.offset.is_multiple_of(crate::blob_transport::BLOCK)
            && (1..=MAX_FILE_PATH).contains(&self.via.len())
            && self
                .via
                .iter()
                .enumerate()
                .all(|(i, id)| !self.via[..i].contains(id))
    }

    fn decode(file: ChatFile, sender: EndpointId) -> Option<Self> {
        if file.via.len() > MAX_FILE_PATH {
            return None;
        }
        let request = Self {
            event: decode_id(&file.chat_file)?,
            offset: file.offset,
            via: file
                .via
                .iter()
                .map(|id| EndpointId::from_bytes(&decode_id(id)?).ok())
                .collect::<Option<_>>()?,
        };
        (request.valid() && request.via.last() == Some(&sender)).then_some(request)
    }

    /// Send one bounded request and leave the raw Bao response to the caller.
    pub async fn open(&self, connection: &Connection) -> io::Result<RecvStream> {
        if !self.valid() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let request = ChatRequest::File(ChatFile {
            chat_file: hex::encode(self.event),
            offset: self.offset,
            via: self
                .via
                .iter()
                .map(|id| hex::encode(id.as_bytes()))
                .collect(),
        });
        request.open_stream(connection).await
    }
}

/// Request one block of a General event directly from this peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockRequest {
    #[serde(rename = "chat_block", with = "id")]
    pub event: Id,
    pub index: u64,
}

impl BlockRequest {
    /// Read the raw Bao response or an older peer's unsupported receipt
    /// on this stream alone. Never fall back to a file suffix request.
    pub async fn open(&self, connection: &Connection) -> io::Result<RecvStream> {
        ChatRequest::Block(*self).open_stream(connection).await
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatInventory {
    #[serde(with = "ids")]
    chat_offer: Vec<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_archived: Option<String>,
}

impl ChatInventory {
    fn encode(entries: &[(u64, Id, bool)]) -> io::Result<Self> {
        if entries.len() > PAGE {
            return Err(io::Error::other("inventory page too large"));
        }
        // Index the filtered offer, never the original feed positions.
        let mut mask = 0u64;
        let mut chat_offer = Vec::with_capacity(entries.len());
        for &(_, id, archived) in entries {
            if archived {
                mask |= 1 << chat_offer.len();
            }
            chat_offer.push(id);
        }
        Ok(Self {
            chat_offer,
            chat_archived: (mask != 0).then(|| format!("{mask:016x}")),
        })
    }

    fn decode(self) -> Option<Vec<(Id, bool)>> {
        let mut mask = match self.chat_archived {
            Some(text) if text.len() == 16 => {
                u64::from_be_bytes(decode_hex(&text)?.try_into().ok()?)
            }
            Some(_) => return None,
            None => 0,
        };
        let mut seen = BTreeSet::new();
        let mut offer = Vec::with_capacity(self.chat_offer.len());
        for id in self.chat_offer {
            if !seen.insert(id) {
                return None;
            }
            offer.push((id, mask & 1 != 0));
            mask >>= 1;
        }
        (mask == 0).then_some(offer)
    }
}

/// The driver authenticates the opaque payloads, whether pushed or fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatPacket {
    pub packet: Vec<u8>,
    pub archive: Option<Vec<u8>>,
    /// Serialized signed manifest. A push may omit an already accepted epoch.
    pub epoch: Option<Arc<[u8]>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatPost {
    chat: (String, String),
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_archive: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_epoch_id: Option<String>,
}

impl ChatPost {
    fn encode(id: Id, packet: &ChatPacket, epoch: Option<Id>) -> Self {
        Self {
            chat: (hex::encode(id), hex::encode(&packet.packet)),
            chat_archive: packet.archive.as_ref().map(hex::encode),
            chat_epoch_id: epoch.map(hex::encode),
        }
    }

    fn decode(self) -> Option<(Id, ChatPacket, Option<Id>)> {
        let (id, packet) = self.chat;
        if packet.len() > 2 * MAX_CHAT {
            return None;
        }
        let id = decode_id(&id)?;
        let archive = match self.chat_archive {
            Some(text) if text.len() <= 2 * MAX_CHAT_ARCHIVE => Some(decode_hex(&text)?),
            Some(_) => return None,
            None => None,
        };
        let packet = decode_hex(&packet)?;
        let digest = match self.chat_epoch_id {
            Some(text) => Some(decode_id(&text)?),
            None => None,
        };
        Some((
            id,
            ChatPacket {
                packet,
                archive,
                epoch: None,
            },
            digest,
        ))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EpochPart {
    // BLAKE3 of the entire manifest, byte offset, total bytes, hex bytes.
    chat_epoch: (String, usize, usize, String),
}

impl EpochPart {
    fn encode(digest: Id, bytes: &[u8], offset: usize) -> Self {
        let end = (offset + EPOCH_PART).min(bytes.len());
        Self {
            chat_epoch: (
                hex::encode(digest),
                offset,
                bytes.len(),
                hex::encode(&bytes[offset..end]),
            ),
        }
    }
}

// One assembly per direction of transfer (push or independent lookup).
// Grow only with received bytes, never from a peer's declared total alone.
#[derive(Default)]
struct PendingEpoch {
    digest: Id,
    total: usize,
    bytes: Vec<u8>,
}

impl PendingEpoch {
    fn push(&mut self, part: EpochPart) -> Reply {
        // A writer restarting after a lost stream begins again at zero.
        let (_, offset, _, _) = part.chat_epoch;
        if offset == 0 {
            *self = Self::default();
        }
        if self.append(part).is_some() {
            Reply::receipt(Ack::ACCEPTED)
        } else {
            *self = Self::default();
            rejected()
        }
    }

    fn append(&mut self, part: EpochPart) -> Option<()> {
        let (digest, offset, total, text) = part.chat_epoch;
        let digest = decode_id(&digest)?;
        if offset != self.bytes.len()
            || total > MAX_EPOCH
            || offset >= total
            || text.len() != 2 * EPOCH_PART.min(total - offset)
            || (offset != 0 && (digest != self.digest || total != self.total))
        {
            return None;
        }
        let bytes = decode_hex(&text)?;
        self.digest = digest;
        self.total = total;
        if offset + bytes.len() > self.bytes.capacity() {
            let capacity = total.min((2 * offset).max(bytes.len()));
            self.bytes.reserve_exact(capacity - offset);
        }
        self.bytes.extend_from_slice(&bytes);
        if self.bytes.len() == total && blake3::hash(&self.bytes).as_bytes() != &digest {
            return None;
        }
        Some(())
    }

    fn post(&mut self, post: ChatPost) -> Option<(Id, ChatPacket)> {
        let (id, mut packet, digest) = post.decode()?;
        if let Some(digest) = digest {
            packet.epoch = Some(self.take(digest)?);
        }
        Some((id, packet))
    }

    fn take(&mut self, digest: Id) -> Option<Arc<[u8]>> {
        if self.total == 0 || self.bytes.len() != self.total || self.digest != digest {
            return None;
        }
        Some(std::mem::take(self).bytes.into())
    }
}

#[derive(Default)]
struct EpochCache {
    // Recheck access via ChatRead for every selector, but avoid rehashing
    // a shared, immutable manifest once per chunk.
    last: Option<(Weak<[u8]>, Id)>,
    sent: VecDeque<Id>,
    unsupported: bool,
}

impl EpochCache {
    fn digest(&mut self, bytes: &Arc<[u8]>) -> Id {
        let key = Arc::downgrade(bytes);
        if let Some((last, digest)) = &self.last
            && last.ptr_eq(&key)
        {
            return *digest;
        }
        let digest = *blake3::hash(bytes).as_bytes();
        self.last = Some((key, digest));
        digest
    }

    fn accepted(&mut self, digest: Id) {
        if self.sent.len() == SENT_EPOCHS {
            self.sent.pop_front();
        }
        self.sent.push_back(digest);
    }
}

const UNSUPPORTED: &str = "unsupported network packet";
const NOT_HELD: &str = "not held";
const INVALID: &str = "invalid network packet";
// Outside the ID alphabet. Even readers predating this selector keep a
// multipart control intact across an independent fetch.
const DEFERRED: &str = "deferred";
// Older ordinary readers refuse unknown string selectors without
// discarding a multipart proof. Bare IDs remain invalid on this lane.
const CHAT_ID: &str = "id:";
const CHAT_EPOCH: &str = "epoch:";

fn epoch_selector(selector: &str) -> Option<(Id, Id, usize)> {
    let (event, rest) = selector.strip_prefix(CHAT_EPOCH)?.split_once(':')?;
    let (digest, start) = rest.split_once(':')?;
    let offset = start.parse::<usize>().ok()?;
    if offset >= MAX_EPOCH || !offset.is_multiple_of(EPOCH_PART) || offset.to_string() != start {
        return None;
    }
    Some((decode_id(event)?, decode_id(digest)?, offset))
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Code {
    Unsupported,
    NotHeld,
    #[serde(other)]
    Refused,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    #[serde(flatten)]
    ack: Ack,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<Code>,
}

impl Receipt {
    fn outcome(&self) -> Code {
        // Only the original deferred receipts used prose as a discriminator.
        // Never downgrade on a rejection or override an explicit code.
        match &self.ack {
            Ack::Deferred { reason } => self.code.unwrap_or(match reason.as_str() {
                UNSUPPORTED => Code::Unsupported,
                NOT_HELD => Code::NotHeld,
                _ => Code::Refused,
            }),
            _ => Code::Refused,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Reply {
    Copies {
        copy_reply: copies::Response,
    },
    Blocks {
        block_reply: blocks::Response,
    },
    CourierReady {
        courier_ready: bool,
    },
    Courier {
        courier: courier::Response,
    },
    Direct {
        direct_ready: bool,
    },
    Names {
        #[serde(with = "ids")]
        name_want: Vec<Id>,
    },
    Fetch {
        #[serde(with = "ids")]
        want: Vec<Id>,
    },
    ChatFetch {
        #[serde(with = "ids")]
        chat_want: Vec<Id>,
        #[serde(flatten)]
        keys: ChatKeys,
    },
    Post(Wire),
    Chat(ChatPost),
    Epoch(EpochPart),
    Receipt(Receipt),
}

impl Reply {
    fn receipt(ack: Ack) -> Self {
        let code = (!matches!(ack, Ack::Accepted { .. })).then_some(Code::Refused);
        Self::Receipt(Receipt { ack, code })
    }

    fn deferred(code: Code, reason: &str) -> Self {
        Self::Receipt(Receipt {
            ack: Ack::Deferred {
                reason: reason.into(),
            },
            code: Some(code),
        })
    }
}

async fn query(connection: &Connection, request: &impl Serialize) -> io::Result<Reply> {
    let Packet(reply) = transport::query(connection, request).await?;
    Ok(reply)
}

async fn exchange(connection: &Connection, request: &impl Serialize) -> io::Result<Ack> {
    let Packet(Receipt { ack, code }) = transport::query(connection, request).await?;
    if matches!(ack, Ack::Accepted { .. }) && code.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "failure code on accepted receipt",
        ));
    }
    Ok(ack)
}

#[derive(Debug)]
pub enum Fetch {
    Found(Wire),
    NotHeld,
    Unsupported,
    Refused(Ack),
}

async fn lookup(connection: &Connection, kind: Kind, id: &Id, keys: ChatKeys) -> io::Result<Reply> {
    let request = match kind {
        Kind::Safe => Request::Fetch {
            fetch: hex::encode(id),
        },
        Kind::Chat => Request::Chat(ChatRequest::Fetch {
            chat_fetch: format!("{CHAT_ID}{}", hex::encode(id)),
            keys,
        }),
    };
    query(connection, &request).await
}

/// Fetch one reference without requesting its neighbours. Verify the
/// returned statement and compare its ID before installing the packet.
pub async fn fetch(connection: &Connection, id: &Id) -> io::Result<Fetch> {
    match lookup(connection, Kind::Safe, id, ChatKeys::default()).await? {
        Reply::Post(wire) => Ok(Fetch::Found(wire)),
        Reply::Receipt(receipt) if !matches!(receipt.ack, Ack::Accepted { .. }) => {
            Ok(match receipt.outcome() {
                Code::Unsupported => Fetch::Unsupported,
                Code::NotHeld => Fetch::NotHeld,
                Code::Refused => Fetch::Refused(receipt.ack),
            })
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid lookup reply",
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub endpoint: EndpointId,
    pub connection: usize,
}

/// The response stream travels with the proof until the driver decides
/// whether the session that received it may continue.
pub struct ControlReply {
    pending: Option<Pending>,
}

struct Pending {
    stream: SendStream,
    resume: oneshot::Sender<(SendStream, Ack)>,
}

impl ControlReply {
    pub fn is_closed(&self) -> bool {
        self.pending.as_ref().unwrap().resume.is_closed()
    }

    /// Return the stream to normal sync for an ordinary control decision.
    pub fn send(mut self, ack: Ack) -> Result<(), Ack> {
        let Pending { stream, resume } = self.pending.take().unwrap();
        resume.send((stream, ack)).map_err(|(_, ack)| ack)
    }

    /// After persisting local removal, cancel sync and retain its retired
    /// route until the peer's transport acknowledges the receipt or ends.
    pub async fn accept_removal(mut self, _route: Retired) -> io::Result<()> {
        let mut pending = self.pending.take().unwrap();
        transport::respond(&mut pending.stream, &Reply::receipt(Ack::ACCEPTED)).await?;
        if pending
            .stream
            .stopped()
            .await
            .map_err(io::Error::other)?
            .is_some()
        {
            return Err(io::Error::other("peer stopped removal receipt"));
        }
        Ok(())
    }
}

impl Drop for ControlReply {
    fn drop(&mut self) {
        if let Some(Pending { stream, resume }) = self.pending.take() {
            let _ = resume.send((stream, replaced()));
        }
    }
}

/// The grant format is negotiated for this response only, including
/// each separately authorized lookup of an epoch chunk.
pub struct ChatReply {
    pub slots: bool,
    answer: oneshot::Sender<Option<ChatPacket>>,
}

impl ChatReply {
    pub fn send(self, packet: Option<ChatPacket>) -> Result<(), Option<ChatPacket>> {
        self.answer.send(packet)
    }
}

pub enum Action {
    Copies(copies::Step),
    Courier(courier::Courier),
    Direct(Direct),
    /// Revision and original signed accountName. Recheck route and roster
    /// before merging; acknowledge only after persisting the winner.
    Name(Id, Vec<u8>, oneshot::Sender<Ack>),
    /// Original signed control proof, in dependency order.
    Control(String, ControlReply),
    Offer(Vec<Id>, oneshot::Sender<Vec<Id>>),
    Receive(Wire, oneshot::Sender<Ack>),
    /// Only the requested statement can fill the gap, even if the
    /// response contains some other correctly signed post.
    Recovered(Id, Wire),
    // Carry the exact packet. A bare header and its later body have
    // the same statement ID but only the latter proves text delivery.
    Result(Id, Wire, Ack),
    Read(Id, oneshot::Sender<Option<Wire>>),
    Page {
        after: u64,
        through: u64,
        answer: oneshot::Sender<Vec<(u64, Id)>>,
    },
    /// Each position reports whether we hold the signed archive envelope.
    ChatPage {
        after: u64,
        through: u64,
        answer: oneshot::Sender<Vec<(u64, Id, bool)>>,
    },
    /// The peer's archive flags are hints, not proof of an envelope.
    ChatOffer(Vec<(Id, bool)>, oneshot::Sender<Vec<Id>>),
    /// True only when this requester advertised HPKE. Otherwise the
    /// driver must seal for the exporter alone, without archive or epoch.
    ChatRead(Id, bool, ChatReply),
    /// Recheck the route and the event's grant before serving or relaying.
    ChatFile(FileRequest, SendStream),
    /// Authorize one locally held block. Never proxy this request.
    ChatBlock(BlockRequest, SendStream),
    FolderPage(FolderPage, SendStream),
    /// Folder challenge, supported manifest forms and the subscription's
    /// independent response stream.
    ChatLive(Id, FolderSupport, SendStream),
    ChatReceive(Id, ChatPacket, oneshot::Sender<Ack>),
    ChatResult(Id, Ack),
    Controls {
        offset: usize,
        limit: usize,
        answer: oneshot::Sender<Vec<Id>>,
    },
    OfferControls(Vec<Id>, oneshot::Sender<Vec<Id>>),
    Proof(Id, oneshot::Sender<Option<String>>),
}

pub struct Event {
    pub source: Source,
    pub action: Action,
}

#[derive(Clone, Copy, Default)]
struct Tail {
    end: u64,
    revision: u64,
}

/// A sparse bit per retained position. Even arbitrarily fragmented holes
/// never widen to include unrelated neighbours.
#[derive(Default)]
struct Positions {
    blocks: BTreeMap<u64, u64>,
}

impl Positions {
    fn set(&mut self, position: u64, pending: bool) {
        let block = position / 64;
        let bit = 1 << (position % 64);
        if pending {
            *self.blocks.entry(block).or_default() |= bit;
        } else if let Some(bits) = self.blocks.get_mut(&block) {
            *bits &= !bit;
            if *bits == 0 {
                self.blocks.remove(&block);
            }
        }
    }

    fn contains(&self, position: u64) -> bool {
        self.blocks
            .get(&(position / 64))
            .is_some_and(|bits| bits & (1 << (position % 64)) != 0)
    }

    /// Skip arbitrarily large gaps in one seek. Read at most one page
    /// ending at the next actual deferral.
    fn newest(&self, through: u64) -> Option<u64> {
        let block = through / 64;
        let mask = u64::MAX >> (63 - through % 64);
        self.blocks.range(..=block).rev().find_map(|(&key, &bits)| {
            let bits = if key == block { bits & mask } else { bits };
            bits.checked_ilog2()
                .map(|index| key * 64 + u64::from(index))
        })
    }
}

/// Ephemeral annotations on the retained feed, pruned by Feed::retain.
/// No packets or IDs are queued here. Rejections outlive even an ordinary
/// full refresh on this link; a new link starts with a clean slate.
#[derive(Default)]
struct Decisions {
    pending: Positions,
    rejected: Positions,
}

enum Gaps {
    Window(Vec<Id>),
    // One shared entry per distinct, currently missing General reference.
    // Positions survive reordering but never withdrawal, even if the watch
    // coalesces a withdrawal and a later request for the same ID.
    General { end: u64, order: BTreeMap<u64, Id> },
}

impl Default for Gaps {
    fn default() -> Self {
        Self::Window(Vec::new())
    }
}

#[derive(Default)]
struct LookupCursor {
    attempted: BTreeSet<Id>,
    position: u64,
}

impl LookupCursor {
    fn next(&mut self, gaps: &Gaps) -> Option<Id> {
        match gaps {
            Gaps::Window(ids) => {
                self.attempted.retain(|id| ids.contains(id));
                ids.iter().copied().find(|id| self.attempted.insert(*id))
            }
            Gaps::General { order, .. } => {
                let (&position, &id) = order.range((self.position + 1)..).next()?;
                self.position = position;
                Some(id)
            }
        }
    }

    fn current(&self, gaps: &Gaps, id: &Id) -> bool {
        match gaps {
            Gaps::Window(ids) => ids.contains(id),
            Gaps::General { order, .. } => order.get(&self.position) == Some(id),
        }
    }
}

/// Positions are local, ephemeral and never sent to another device. A
/// restart rebuilds this index from the journal and reopens all cursors.
#[derive(Default)]
pub struct Feed {
    copies: Option<watch::Sender<copies::Signal>>,
    blocks: Option<watch::Sender<()>>,
    couriers: Option<watch::Sender<courier::Signal>>,
    direct: Option<watch::Sender<u64>>,
    names: watch::Sender<Option<names::Snapshot>>,
    order: BTreeMap<u64, Id>,
    tail: watch::Sender<Tail>,
    gaps: watch::Sender<Gaps>,
    links: Mutex<Vec<Weak<Mutex<Decisions>>>>,
}

impl Feed {
    pub fn ids(&self) -> impl DoubleEndedIterator<Item = &Id> {
        self.order.values()
    }

    /// Call once per newly committed event. Replays never wake the feed.
    pub fn publish(&mut self, id: Id) {
        self.tail.send_modify(|tail| {
            tail.end += 1;
            self.order.insert(tail.end, id);
        });
    }

    pub fn retain(&mut self, keep: impl Fn(&Id) -> bool) {
        let links: Vec<_> = self
            .links
            .get_mut()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        self.order.retain(|&position, id| {
            if keep(id) {
                return true;
            }
            for link in &links {
                let mut decisions = link.lock().unwrap();
                decisions.pending.set(position, false);
                decisions.rejected.set(position, false);
            }
            false
        });
    }

    /// Revisit deferred work in both directions after a control change,
    /// expiry or explicit retry. A publish alone never requests a replay.
    pub fn refresh(&self) {
        self.tail.send_modify(|tail| tail.revision += 1);
    }

    /// Replace Safe's single priority window of missing references.
    pub fn seek(&self, ids: impl Iterator<Item = Id>) {
        let gaps: Vec<_> = ids.take(PAGE).collect();
        if !matches!(&*self.gaps.borrow(), Gaps::Window(old) if *old == gaps) {
            self.gaps.send_replace(Gaps::Window(gaps));
        }
    }

    /// Replace the General gap index. Assign new gaps positions *after*
    /// surviving work so a stream of new replies cannot starve old gaps.
    /// Each link needs only its cursor, regardless of the number of misses.
    pub fn seek_chat(&self, ids: impl Iterator<Item = Id>) {
        // Scan the history outside the watch lock. A duplicate, even from
        // another source, takes only the first occurrence's place.
        let mut wanted = BTreeMap::new();
        for (priority, id) in ids.enumerate() {
            wanted.entry(id).or_insert(priority);
        }
        self.gaps.send_if_modified(|gaps| {
            let (mut end, mut order) = match std::mem::take(gaps) {
                Gaps::General { end, order } => (end, order),
                Gaps::Window(_) => (0, BTreeMap::new()),
            };
            let count = order.len();
            order.retain(|_, id| wanted.remove(id).is_some());
            let changed = !wanted.is_empty() || count != order.len();
            let mut additions: Vec<_> = wanted.into_iter().collect();
            additions.sort_unstable_by_key(|&(_, priority)| priority);
            for (id, _) in additions {
                end += 1;
                order.insert(end, id);
            }
            *gaps = Gaps::General { end, order };
            changed
        });
    }

    pub fn page(&self, after: u64, through: u64) -> Vec<(u64, Id)> {
        if after >= through {
            return vec![];
        }
        self.order
            .range((after + 1)..=through)
            .rev()
            .take(PAGE)
            .map(|(&cursor, &id)| (cursor, id))
            .collect()
    }

    /// Safe and controls on either authenticated protocol. A full link
    /// also exchanges names if this feed opted in with `set_names`.
    pub fn session(
        &self,
        connection: Connection,
        events: mpsc::Sender<Event>,
    ) -> impl Future<Output = ()> + Send + 'static {
        self.start(None, connection, events, ChatKeys::default(), None)
    }

    /// Enable ordinary posts only on an authenticated full link. Check the
    /// negotiated protocol before even subscribing to the ordinary feed.
    pub fn session_full(
        &self,
        ordinary: &Feed,
        connection: Connection,
        events: mpsc::Sender<Event>,
    ) -> impl Future<Output = ()> + Send + 'static {
        self.session_full_with_hpke(ordinary, connection, events, false)
    }

    /// Opt in to receiving HPKE posts only with a usable account key.
    pub fn session_full_with_hpke(
        &self,
        ordinary: &Feed,
        connection: Connection,
        events: mpsc::Sender<Event>,
        hpke: bool,
    ) -> impl Future<Output = ()> + Send + 'static {
        self.session_full_with_keys(
            ordinary,
            connection,
            events,
            ChatKeys {
                chat_hpke: hpke,
                chat_slots: false,
            },
        )
    }

    pub fn session_full_with_keys(
        &self,
        ordinary: &Feed,
        connection: Connection,
        events: mpsc::Sender<Event>,
        keys: ChatKeys,
    ) -> impl Future<Output = ()> + Send + 'static {
        let chat = (connection.alpn() == transport::ALPN).then_some(ordinary);
        self.start(chat, connection, events, keys, None)
    }

    fn subscribe(&self, kind: Kind) -> (Lane, Work) {
        let decisions = Arc::new(Mutex::new(Decisions::default()));
        let mut links = self.links.lock().unwrap();
        links.retain(|link| link.strong_count() != 0);
        links.push(Arc::downgrade(&decisions));
        let (deferred, pending) = mpsc::channel(1);
        let (reoffer, requests) = mpsc::channel(1);
        let lane = Lane {
            kind,
            tail: self.tail.subscribe(),
            deferred,
            reoffer,
            decisions,
        };
        let work = Work {
            pending,
            requests,
            gaps: self.gaps.subscribe(),
        };
        (lane, work)
    }

    fn start(
        &self,
        ordinary: Option<&Feed>,
        connection: Connection,
        events: mpsc::Sender<Event>,
        keys: ChatKeys,
        voice: Option<oneshot::Receiver<voice::Subscription>>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let (safe, work) = self.subscribe(Kind::Safe);
        let (chat, chat_work) = ordinary.map(|feed| feed.subscribe(Kind::Chat)).unzip();
        let (names, name_work) = if connection.alpn() == transport::ALPN {
            names::Lane::subscribe(&self.names).unzip()
        } else {
            (None, None)
        };
        let (direct, direct_work) = self
            .direct
            .as_ref()
            .filter(|_| connection.alpn() == transport::ALPN)
            .map(direct::Lane::subscribe)
            .unzip();
        let (blocks, block_work) = self
            .blocks
            .as_ref()
            .filter(|_| direct.is_some())
            .map(blocks::Lane::subscribe)
            .unzip();
        let (couriers, courier_work) = self
            .couriers
            .as_ref()
            .filter(|_| connection.alpn() == transport::ALPN)
            .map(courier::Lane::subscribe)
            .unzip();
        let (copies, copy_work) = self
            .copies
            .as_ref()
            .filter(|_| connection.alpn() == transport::ALPN && ordinary.is_some())
            .map(copies::Lane::subscribe)
            .unzip();
        let link = Link {
            copies,
            blocks,
            couriers,
            direct,
            source: Source {
                endpoint: connection.remote_id(),
                connection: connection.stable_id(),
            },
            connection,
            events,
            safe,
            chat,
            names,
            keys,
            epochs: Mutex::default(),
            controls_sent: watch::Sender::default(),
        };
        async move {
            // One subscription per link. Wait for driver capacity separately
            // so backpressure cannot stall the reader between proof parts.
            let (subscribe, subscription) = oneshot::channel();
            let (voice_tx, voice_rx) = oneshot::channel();
            let voice_tx = voice.as_ref().map(|_| voice_tx);
            // Keep reads independent: simultaneous writers both need answers.
            // An old reader can decline chat without stopping Safe.
            tokio::select! {
                _ = link.read(subscribe, voice_tx) => {},
                _ = async {
                    link.sync_voice(voice, voice_rx).await;
                    // A declined or broken voice lane never closes chat.
                    std::future::pending::<()>().await
                } => {},
                Err(_) = async {
                    let (challenge, features, stream) = subscription.await.map_err(|_| closed())?;
                    link.emit(Action::ChatLive(challenge, features, stream)).await
                } => {},
                _ = link.sync(&link.safe, work) => {},
                Err(_) = link.sync_chat(chat_work) => {},
                _ = link.sync_direct(direct_work), if link.direct.is_some() => {},
                _ = link.sync_blocks(block_work), if link.blocks.is_some() => {},
                _ = link.sync_copies(copy_work), if link.copies.is_some() => {},
                _ = link.sync_couriers(courier_work), if link.couriers.is_some() => {},
                Err(_) = link.sync_names(name_work) => {},
                _ = link.connection.closed() => {},
            }
            link.connection.close(0u32.into(), b"end of network sync");
        }
    }
}

/// No reader, cursor or live directory on this connection. Offer only
/// the frozen public proofs needed to learn why membership ended. The
/// first inventory also discards any interrupted proof on the reader.
pub async fn notify_removal(retired: Retired, roster: &Roster) -> io::Result<()> {
    let connection = retired.connection();
    let notice = roster
        .removal_notice(connection.remote_id().as_bytes())
        .ok_or_else(|| io::Error::other("no removal for this endpoint"))?;
    let mut legacy = false;
    for page in notice.chunks(PAGE) {
        for id in missing_controls(connection, page.to_vec(), &mut legacy).await? {
            let proof = roster
                .control(&id)
                .ok_or_else(|| io::Error::other("missing removal proof"))?;
            if !matches!(
                Link::control(connection, &hex::encode(proof)).await?,
                Ack::Accepted { .. }
            ) {
                return Err(io::Error::other("removal proof refused"));
            }
        }
    }
    Ok(())
}

async fn missing_controls(
    connection: &Connection,
    controls: Vec<Id>,
    legacy: &mut bool,
) -> io::Result<Vec<Id>> {
    if !*legacy {
        let request = Request::Controls {
            controls: controls.clone(),
        };
        match query(connection, &request).await? {
            Reply::Fetch { want } => return requested(controls.into_iter(), &want),
            // Older readers accept proofs directly, without an inventory.
            Reply::Receipt(receipt) if receipt.outcome() == Code::Unsupported => {
                *legacy = true;
            }
            _ => return Err(io::Error::other("control inventory not understood")),
        }
    }
    Ok(controls)
}

struct Link {
    copies: Option<copies::Lane>,
    blocks: Option<blocks::Lane>,
    couriers: Option<courier::Lane>,
    direct: Option<direct::Lane>,
    connection: Connection,
    source: Source,
    events: mpsc::Sender<Event>,
    safe: Lane,
    chat: Option<Lane>,
    names: Option<names::Lane>,
    keys: ChatKeys,
    epochs: Mutex<EpochCache>,
    controls_sent: watch::Sender<Option<ControlsSent>>,
}

#[derive(Clone, Copy, PartialEq)]
struct ControlsSent {
    revision: u64,
    names_tip: Option<Id>,
}

type Subscription = oneshot::Sender<(Id, FolderSupport, SendStream)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Safe,
    Chat,
}

struct Lane {
    kind: Kind,
    tail: watch::Receiver<Tail>,
    deferred: mpsc::Sender<u64>,
    reoffer: mpsc::Sender<SendStream>,
    decisions: Arc<Mutex<Decisions>>,
}

impl Lane {
    fn record(&self, position: u64, ack: &Ack) {
        if !matches!(ack, Ack::Deferred { .. }) {
            let mut decisions = self.decisions.lock().unwrap();
            if matches!(ack, Ack::Rejected { .. }) && decisions.pending.contains(position) {
                decisions.rejected.set(position, true);
            }
            decisions.pending.set(position, false);
        }
    }
}

struct Work {
    pending: mpsc::Receiver<u64>,
    requests: mpsc::Receiver<SendStream>,
    gaps: watch::Receiver<Gaps>,
}

fn closed() -> io::Error {
    io::Error::other("network session closed")
}

fn rejected() -> Reply {
    Reply::deferred(Code::Refused, INVALID)
}

fn replaced() -> Ack {
    Ack::Deferred {
        reason: "route replaced".into(),
    }
}

impl Link {
    async fn sync_chat(&self, work: Option<Work>) -> io::Result<()> {
        match self.chat.as_ref().zip(work) {
            Some((lane, work)) => self.sync(lane, work).await,
            None => Ok(()),
        }
    }

    async fn sync(&self, lane: &Lane, work: Work) -> io::Result<()> {
        tokio::select! {
            // A peer can decline each optional operation independently.
            Err(error) = self.write(lane, work.requests) => Err(error),
            Err(error) = self.nudge(lane, work.pending) => Err(error),
            Err(error) = self.recover(lane, work.gaps) => Err(error),
            else => Ok(()),
        }
    }

    // Keep one wakeup per lane, even if a whole history was deferred.
    // Only a *local* revision can issue another request. In particular,
    // receiving a nudge never refreshes this feed or any other link.
    async fn nudge(&self, lane: &Lane, mut pending: mpsc::Receiver<u64>) -> io::Result<()> {
        let mut tail = lane.tail.clone();
        let mut attempted = 0;
        let mut since = pending.recv().await.ok_or_else(closed)?;
        loop {
            attempted = tail
                .wait_for(|t| t.revision > since.max(attempted))
                .await
                .map_err(|_| closed())?
                .revision;
            // Cover everything deferred before this request. A deferral
            // during the pass arms the next revision, never this one.
            let _ = pending.try_recv();
            let request = match lane.kind {
                Kind::Safe => Request::Fetch {
                    fetch: DEFERRED.into(),
                },
                Kind::Chat => Request::Chat(ChatRequest::Fetch {
                    chat_fetch: DEFERRED.into(),
                    keys: ChatKeys::default(),
                }),
            };
            since = match query(&self.connection, &request).await {
                Ok(Reply::Receipt(Receipt {
                    ack: Ack::Accepted { .. },
                    code: None,
                })) => pending.recv().await.ok_or_else(closed)?,
                Ok(Reply::Receipt(receipt)) if receipt.outcome() == Code::Unsupported => {
                    return Ok(());
                }
                // Before fetch existed, readers rejected unknown requests.
                Ok(Reply::Receipt(Receipt {
                    ack: Ack::Rejected { reason },
                    code: None,
                })) if reason == INVALID => return Ok(()),
                // Even "invalid network packet" with code refused can
                // mean a full queue. Retry only on another local change.
                _ => attempted,
            };
        }
    }

    async fn recover(&self, lane: &Lane, mut gaps: watch::Receiver<Gaps>) -> io::Result<()> {
        let mut cursor = LookupCursor::default();
        let mut controls = self.controls_sent.subscribe();
        loop {
            if lane.kind == Kind::Chat {
                controls
                    .wait_for(|sent| {
                        sent.is_some_and(|s| s.revision == self.safe.tail.borrow().revision)
                    })
                    .await
                    .map_err(|_| closed())?;
            }
            let next = cursor.next(&gaps.borrow_and_update());
            let Some(id) = next else {
                gaps.changed().await.map_err(|_| closed())?;
                continue;
            };
            let reply = lookup(&self.connection, lane.kind, &id, self.keys).await;
            let current = || cursor.current(&gaps.borrow(), &id);
            match (lane.kind, reply) {
                (Kind::Safe, Ok(Reply::Post(wire))) if current() => {
                    self.emit(Action::Recovered(id, wire)).await?;
                }
                (Kind::Chat, Ok(Reply::Chat(post))) if current() => {
                    if let Some((found, mut packet, digest)) = post.decode()
                        && found == id
                    {
                        if let Some(digest) = digest {
                            if !self.keys.chat_hpke {
                                continue;
                            }
                            let Some(epoch) = self.fetch_epoch(id, digest, current).await else {
                                continue;
                            };
                            packet.epoch = Some(epoch);
                        }
                        if !current() {
                            continue;
                        }
                        // A local decision, never a receipt to the holder.
                        self.ask(|tx| Action::ChatReceive(id, packet, tx)).await?;
                    }
                }
                (_, Ok(Reply::Receipt(receipt))) if receipt.outcome() == Code::Unsupported => {
                    return Ok(());
                }
                // Another holder can still respond. A dropped stream is
                // not grounds to disconnect or retry the same request.
                _ => {}
            }
        }
    }

    // Only recovery issues follow-up queries. Both readers remain free to
    // answer simultaneous lookups, even in the middle of an epoch push.
    async fn fetch_epoch(
        &self,
        id: Id,
        digest: Id,
        current: impl Fn() -> bool,
    ) -> Option<Arc<[u8]>> {
        let prefix = format!("{CHAT_EPOCH}{}:{}:", hex::encode(id), hex::encode(digest));
        let mut epoch = PendingEpoch::default();
        while current() {
            let request = ChatRequest::Fetch {
                chat_fetch: format!("{prefix}{}", epoch.bytes.len()),
                keys: self.keys,
            };
            let Reply::Epoch(part) = query(&self.connection, &request).await.ok()? else {
                return None;
            };
            epoch.append(part)?;
            if epoch.digest != digest {
                return None;
            }
            if epoch.bytes.len() == epoch.total {
                return epoch.take(digest);
            }
        }
        None
    }

    async fn emit(&self, action: Action) -> io::Result<()> {
        self.events
            .send(Event {
                source: self.source,
                action,
            })
            .await
            .map_err(|_| closed())
    }

    // Raw transfers have no JSON reply. Never stall the reader on a
    // transfer or interrupt either multipart assembly.
    fn try_serve(&self, action: Action) {
        let _ = self.events.try_send(Event {
            source: self.source,
            action,
        });
    }

    async fn ask<T>(&self, action: impl FnOnce(oneshot::Sender<T>) -> Action) -> io::Result<T> {
        let (answer, result) = oneshot::channel();
        self.emit(action(answer)).await?;
        result.await.map_err(|_| closed())
    }

    async fn receive(
        &self,
        lane: &Lane,
        action: impl FnOnce(oneshot::Sender<Ack>) -> Action,
    ) -> io::Result<Reply> {
        // A refresh can race the driver's answer or its delivery.
        let revision = lane.tail.borrow().revision;
        let ack = self.ask(action).await?;
        if matches!(ack, Ack::Deferred { .. }) {
            let _ = lane.deferred.try_send(revision);
        }
        Ok(Reply::receipt(ack))
    }

    async fn enqueue(lane: &Lane, stream: SendStream) -> io::Result<()> {
        // Never wait here for our writer: the other end may also
        // be waiting for us to answer its inventory or post.
        match lane.reoffer.try_send(stream) {
            Ok(()) => Ok(()),
            Err(error) => {
                let busy = Reply::deferred(Code::Refused, "reoffer pending");
                transport::respond(&mut error.into_inner(), &busy).await
            }
        }
    }

    async fn answer(
        &self,
        partial: &mut String,
        epoch: &mut PendingEpoch,
        subscribe: &mut Option<Subscription>,
        voice: &mut Option<oneshot::Sender<SendStream>>,
    ) -> io::Result<()> {
        let (mut stream, request) = transport::request(&self.connection).await?;
        let Some(Packet(request)) = request else {
            partial.clear();
            *epoch = PendingEpoch::default();
            return transport::respond(&mut stream, &rejected()).await;
        };
        // A lookup or the independent chat writer can share the stream
        // acceptor while the Safe writer is between parts of a control.
        if !matches!(
            request,
            Request::Fetch { .. }
                | Request::Control { .. }
                | Request::Part { .. }
                | Request::Direct(_)
                | Request::Blocks { .. }
                | Request::Copies { .. }
                | Request::Courier(_)
                | Request::Names(_)
                | Request::Voice { .. }
                | Request::Chat(_)
        ) {
            partial.clear();
        }
        let reply = match request {
            Request::Copies { copy_sync } => {
                if let Some(lane) = &self.copies {
                    lane.enqueue(copy_sync, stream);
                    return Ok(());
                }
                Ok(Reply::deferred(Code::Unsupported, UNSUPPORTED))
            }
            Request::Blocks { block_sync } => {
                if let Some(lane) = &self.blocks {
                    lane.enqueue(block_sync, stream);
                    return Ok(());
                }
                Ok(Reply::deferred(Code::Unsupported, UNSUPPORTED))
            }
            Request::Courier(request) => {
                if let Some(lane) = &self.couriers {
                    lane.enqueue(request, stream, self.check_controls().is_ok())
                        .await;
                } else {
                    let reply = Reply::deferred(Code::Unsupported, UNSUPPORTED);
                    let _ = transport::respond(&mut stream, &reply).await;
                }
                return Ok(());
            }
            Request::Voice { voice_sync } => {
                if voice_sync && let Some(tx) = voice.take().filter(|tx| !tx.is_closed()) {
                    if let Err(mut unused) = tx.send(stream) {
                        let _ = unused.reset(0u32.into());
                    }
                    return Ok(());
                }
                Ok(Reply::deferred(Code::Unsupported, UNSUPPORTED))
            }
            Request::Direct(request) => {
                if let Some(lane) = &self.direct {
                    lane.enqueue(request, stream).await;
                } else {
                    let reply = Reply::deferred(Code::Unsupported, UNSUPPORTED);
                    let _ = transport::respond(&mut stream, &reply).await;
                }
                return Ok(());
            }
            Request::Names(request) => {
                if let Some(names) = &self.names {
                    names.enqueue(request, stream);
                } else {
                    let reply = Reply::deferred(Code::Unsupported, UNSUPPORTED);
                    let _ = transport::respond(&mut stream, &reply).await;
                }
                return Ok(());
            }
            Request::Unsupported {} => Ok(Reply::deferred(Code::Unsupported, UNSUPPORTED)),
            Request::Chat(request) => match (&self.chat, request) {
                (
                    lane,
                    ChatRequest::Live {
                        chat_live,
                        folder_features,
                        folder_pages,
                    },
                ) => {
                    if lane.is_none() {
                        let _ = stream.reset(iroh_blobs::protocol::ERR_PERMISSION);
                    } else if chat_live.topic != FOLDERS {
                        let reply = Reply::deferred(Code::Unsupported, UNSUPPORTED);
                        let _ = transport::respond(&mut stream, &reply).await;
                    } else if let Some(sender) = subscribe.take() {
                        let support = if folder_pages {
                            FolderSupport::Pages
                        } else if folder_features {
                            FolderSupport::LargeFiles
                        } else {
                            FolderSupport::Legacy
                        };
                        let _ = sender.send((chat_live.challenge, support, stream));
                    } else {
                        let _ = stream.reset(iroh_blobs::protocol::ERR_PERMISSION);
                    }
                    return Ok(());
                }
                (
                    None,
                    ChatRequest::File(_) | ChatRequest::Block(_) | ChatRequest::FolderPage(_),
                ) => {
                    let _ = stream.reset(iroh_blobs::protocol::ERR_PERMISSION);
                    return Ok(());
                }
                (Some(_), ChatRequest::FolderPage(request)) => {
                    if request.valid() {
                        self.try_serve(Action::FolderPage(request, stream));
                    } else {
                        let _ = stream.reset(iroh_blobs::protocol::ERR_PERMISSION);
                    }
                    return Ok(());
                }
                (Some(_), ChatRequest::Block(request)) => {
                    self.try_serve(Action::ChatBlock(request, stream));
                    return Ok(());
                }
                (Some(_), ChatRequest::File(file)) => {
                    if let Some(request) = FileRequest::decode(file, self.source.endpoint) {
                        self.try_serve(Action::ChatFile(request, stream));
                    } else {
                        let _ = stream.reset(iroh_blobs::protocol::ERR_PERMISSION);
                    }
                    return Ok(());
                }
                (None, _) => Ok(Reply::deferred(Code::Unsupported, UNSUPPORTED)),
                (Some(_), ChatRequest::Inventory(inventory)) => {
                    *epoch = PendingEpoch::default();
                    if let Some(offer) = inventory.decode() {
                        self.ask(|tx| Action::ChatOffer(offer, tx))
                            .await
                            .map(|chat_want| Reply::ChatFetch {
                                chat_want,
                                keys: self.keys,
                            })
                    } else {
                        Ok(rejected())
                    }
                }
                (Some(_), ChatRequest::Epoch(_)) if !self.keys.chat_hpke => {
                    Ok(Reply::deferred(Code::Unsupported, UNSUPPORTED))
                }
                (Some(_), ChatRequest::Epoch(part)) => Ok(epoch.push(part)),
                (Some(lane), ChatRequest::Post(post)) => {
                    if let Some((id, packet)) = epoch.post(post) {
                        self.receive(lane, |tx| Action::ChatReceive(id, packet, tx))
                            .await
                    } else {
                        Ok(rejected())
                    }
                }
                (Some(lane), ChatRequest::Fetch { chat_fetch, keys }) => {
                    if chat_fetch == DEFERRED {
                        return Self::enqueue(lane, stream).await;
                    }
                    let reply = self.chat_lookup(&chat_fetch, keys).await;
                    // Abandoning a lookup cannot interrupt a control proof.
                    let _ = transport::respond(&mut stream, &reply).await;
                    return Ok(());
                }
            },
            Request::Controls { controls } => self
                .ask(|tx| Action::OfferControls(controls, tx))
                .await
                .map(|want| Reply::Fetch { want }),
            Request::Inventory { offer } => self
                .ask(|tx| Action::Offer(offer, tx))
                .await
                .map(|want| Reply::Fetch { want }),
            Request::Fetch { fetch } if fetch == DEFERRED => {
                return Self::enqueue(&self.safe, stream).await;
            }
            Request::Fetch { fetch } => {
                let Some(id) = decode_id(&fetch) else {
                    // An abandoned optional lookup cannot interrupt a proof.
                    let _ = transport::respond(&mut stream, &rejected()).await;
                    return Ok(());
                };
                self.ask(|tx| Action::Read(id, tx)).await.map(|wire| {
                    wire.map_or_else(|| Reply::deferred(Code::NotHeld, NOT_HELD), Reply::Post)
                })
            }
            Request::Post(wire) => {
                self.receive(&self.safe, |tx| Action::Receive(wire, tx))
                    .await
            }
            Request::Part { control_part } => {
                if control_part.len() != CONTROL_PART
                    || partial.len() + control_part.len() >= MAX_CONTROL_HEX
                {
                    partial.clear();
                    return transport::respond(&mut stream, &rejected()).await;
                }
                partial.push_str(&control_part);
                Ok(Reply::receipt(Ack::ACCEPTED))
            }
            Request::Control { control } => {
                let mut proof = std::mem::take(partial);
                if proof.len() + control.len() > MAX_CONTROL_HEX {
                    return transport::respond(&mut stream, &rejected()).await;
                }
                proof.push_str(&control);
                let (resume, result) = oneshot::channel();
                let answer = ControlReply {
                    pending: Some(Pending { stream, resume }),
                };
                // Even a dropped event returns the stream for a refusal.
                let _ = self.emit(Action::Control(proof, answer)).await;
                let ack;
                (stream, ack) = result.await.map_err(|_| closed())?;
                Ok(Reply::receipt(ack))
            }
        }
        .unwrap_or_else(|_| Reply::receipt(replaced()));
        transport::respond(&mut stream, &reply).await
    }

    async fn read(
        &self,
        subscribe: Subscription,
        mut voice: Option<oneshot::Sender<SendStream>>,
    ) -> io::Result<()> {
        let mut subscribe = Some(subscribe);
        let mut partial = String::new();
        let mut epoch = PendingEpoch::default();
        loop {
            if let Err(error) = self
                .answer(&mut partial, &mut epoch, &mut subscribe, &mut voice)
                .await
            {
                // A lost stream may have contained the end of this proof.
                // Never prepend its buffered parts to the next proof.
                partial.clear();
                epoch = PendingEpoch::default();
                if self.connection.close_reason().is_some() {
                    return Err(error);
                }
            }
        }
    }

    fn check_controls(&self) -> io::Result<()> {
        if self
            .controls_sent
            .borrow()
            .is_none_or(|s| s.revision != self.safe.tail.borrow().revision)
        {
            return Err(io::Error::other("waiting for controls"));
        }
        Ok(())
    }

    async fn read_chat(&self, id: Id, keys: ChatKeys) -> io::Result<Option<ChatPacket>> {
        let Some(chat) = self
            .ask(|answer| {
                Action::ChatRead(
                    id,
                    keys.chat_hpke,
                    ChatReply {
                        slots: keys.chat_slots,
                        answer,
                    },
                )
            })
            .await?
        else {
            return Ok(None);
        };
        if !keys.chat_hpke && (chat.archive.is_some() || chat.epoch.is_some()) {
            return Err(io::Error::other("unsolicited chat key material"));
        }
        if chat.packet.is_empty()
            || chat.packet.len() > MAX_CHAT
            || chat
                .archive
                .as_ref()
                .is_some_and(|a| a.is_empty() || a.len() > MAX_CHAT_ARCHIVE)
            || chat
                .epoch
                .as_ref()
                .is_some_and(|e| e.is_empty() || e.len() > MAX_EPOCH)
        {
            return Err(io::Error::other("invalid encrypted packet length"));
        }
        Ok(Some(chat))
    }

    async fn chat_lookup(&self, selector: &str, keys: ChatKeys) -> Reply {
        let (id, chunk) = if let Some(id) = selector.strip_prefix(CHAT_ID).and_then(decode_id) {
            (id, None)
        } else if keys.chat_hpke
            && let Some((id, digest, offset)) = epoch_selector(selector)
        {
            (id, Some((digest, offset)))
        } else {
            return rejected();
        };
        let chat = match self.read_chat(id, keys).await {
            Ok(Some(chat)) => chat,
            Ok(None) => return Reply::deferred(Code::NotHeld, NOT_HELD),
            Err(_) => return rejected(),
        };
        let digest = chat
            .epoch
            .as_ref()
            .map(|bytes| self.epochs.lock().unwrap().digest(bytes));
        match chunk {
            None => Reply::Chat(ChatPost::encode(id, &chat, digest)),
            Some((requested, offset)) => {
                let Some(bytes) = chat.epoch.filter(|_| digest == Some(requested)) else {
                    return Reply::deferred(Code::NotHeld, NOT_HELD);
                };
                if offset >= bytes.len() {
                    return rejected();
                }
                Reply::Epoch(EpochPart::encode(requested, &bytes, offset))
            }
        }
    }

    async fn push_epoch(&self, bytes: &Arc<[u8]>) -> io::Result<Option<Id>> {
        let digest = {
            let mut epochs = self.epochs.lock().unwrap();
            if epochs.unsupported {
                return Ok(None);
            }
            let digest = epochs.digest(bytes);
            if epochs.sent.contains(&digest) {
                return Ok(None);
            }
            digest
        };
        for offset in (0..bytes.len()).step_by(EPOCH_PART) {
            self.check_controls()?;
            let part = EpochPart::encode(digest, bytes, offset);
            match query(&self.connection, &part).await? {
                Reply::Receipt(Receipt {
                    ack: Ack::Accepted { .. },
                    code: None,
                }) => {}
                Reply::Receipt(receipt) if receipt.outcome() == Code::Unsupported => {
                    self.epochs.lock().unwrap().unsupported = true;
                    return Ok(None);
                }
                _ => return Err(io::Error::other("epoch chunk refused")),
            }
        }
        Ok(Some(digest))
    }

    async fn send_post(
        &self,
        lane: &Lane,
        position: u64,
        id: Id,
        keys: ChatKeys,
    ) -> io::Result<Option<Action>> {
        match lane.kind {
            Kind::Safe => {
                let Some(wire) = self.ask(|tx| Action::Read(id, tx)).await? else {
                    return Ok(None);
                };
                self.check_controls()?;
                let ack = exchange(&self.connection, &wire).await?;
                lane.record(position, &ack);
                Ok(Some(Action::Result(id, wire, ack)))
            }
            Kind::Chat => {
                let Some(packet) = self.read_chat(id, keys).await? else {
                    return Ok(None);
                };
                let digest = match &packet.epoch {
                    Some(bytes) => self.push_epoch(bytes).await?,
                    None => None,
                };
                self.check_controls()?;
                let post = ChatPost::encode(id, &packet, digest);
                let ack = exchange(&self.connection, &post).await?;
                if let Some(digest) = digest
                    && matches!(ack, Ack::Accepted { .. })
                {
                    self.epochs.lock().unwrap().accepted(digest);
                }
                lane.record(position, &ack);
                Ok(Some(Action::ChatResult(id, ack)))
            }
        }
    }

    async fn page(&self, lane: &Lane, mut entries: Vec<(u64, Id, bool)>) -> io::Result<()> {
        // A controls refresh can race the driver's page or packet read.
        self.check_controls()?;
        let request = match lane.kind {
            Kind::Safe => Request::Inventory {
                offer: entries.iter().map(|&(_, id, _)| id).collect(),
            },
            Kind::Chat => Request::Chat(ChatRequest::Inventory(ChatInventory::encode(&entries)?)),
        };
        let (want, keys) = match (lane.kind, query(&self.connection, &request).await?) {
            (Kind::Safe, Reply::Fetch { want }) => (want, ChatKeys::default()),
            (Kind::Chat, Reply::ChatFetch { chat_want, keys }) => (chat_want, keys),
            (Kind::Chat, Reply::Receipt(receipt)) if receipt.outcome() == Code::Unsupported => {
                return Err(io::ErrorKind::Unsupported.into());
            }
            _ => return Err(io::Error::other("inventory not understood")),
        };
        let mut wanted = requested(entries.iter().map(|&(_, id, _)| id), &want)?
            .into_iter()
            .peekable();
        // Remove skipped positions before sending anything. A reset in the
        // middle of the page must not bring them back on the next nudge.
        {
            let mut decisions = lane.decisions.lock().unwrap();
            entries.retain(|&(position, id, _)| {
                if wanted.next_if_eq(&id).is_some() {
                    return true;
                }
                decisions.pending.set(position, false);
                false
            });
        }
        for (position, id, _) in entries {
            // Mark before the read: a reset may lose a deferred receipt
            // and a concurrent retain must be able to clear the bit.
            lane.decisions.lock().unwrap().pending.set(position, true);
            // An expiry or removal can intervene between offer and fetch.
            match self.send_post(lane, position, id, keys).await? {
                Some(result) => self.emit(result).await?,
                None => lane.decisions.lock().unwrap().pending.set(position, false),
            }
        }
        Ok(())
    }

    async fn write(&self, lane: &Lane, mut requests: mpsc::Receiver<SendStream>) -> io::Result<()> {
        let mut tail = lane.tail.clone();
        let mut controls = self.controls_sent.subscribe();
        tail.mark_changed();
        let mut revision = tail.borrow().revision;
        let mut previous = None;
        let mut last_controls = None;
        loop {
            tokio::select! {
                result = tail.changed() => result.map_err(|_| closed())?,
                result = controls.changed(), if lane.kind == Kind::Chat => result.map_err(|_| closed())?,
                Some(mut stream) = requests.recv() => {
                    // The sole producer runs in our own select. Hold the
                    // queue slot until this pass completes so overlapping
                    // requests cannot queue another pass behind it.
                    let slot = lane.reoffer.try_reserve().expect("just received a request");
                    let result = self.history(lane, 0, u64::MAX, revision, true).await;
                    drop(slot);
                    if result.is_ok() {
                        // Acknowledges the pass, never a handoff.
                        let _ = transport::respond(&mut stream, &Reply::receipt(Ack::ACCEPTED)).await;
                    } else {
                        let _ = stream.reset(0u32.into());
                    }
                    continue;
                }
            }
            let current = *tail.borrow_and_update();
            revision = current.revision;
            if lane.kind == Kind::Chat {
                // Either notification may win when both feeds refresh.
                // Consume them together and rewind once per controls pass.
                let sent = *controls.borrow_and_update();
                if sent != last_controls {
                    previous = None;
                    last_controls = sent;
                }
            }
            // Failure restarts on the next publish or refresh, including
            // one during the failed stream.
            previous = match self.transfer(lane, previous, current).await {
                Ok(()) => Some(current),
                Err(e) if lane.kind == Kind::Chat && e.kind() == io::ErrorKind::Unsupported => {
                    return Ok(());
                }
                Err(_) => None,
            };
        }
    }

    async fn control(connection: &Connection, mut control: &str) -> io::Result<Ack> {
        if !control.is_ascii() || control.len() > MAX_CONTROL_HEX {
            return Err(io::Error::other("control exceeds transfer budget"));
        }
        while control.len() > CONTROL_PART {
            let (part, rest) = control.split_at(CONTROL_PART);
            let ack = exchange(
                connection,
                &Request::Part {
                    control_part: part.into(),
                },
            )
            .await?;
            if !matches!(ack, Ack::Accepted { .. }) {
                return Ok(ack);
            }
            control = rest;
        }
        // Refusing one issuer's new authority must not withhold unrelated
        // authors whose membership the peer can already verify.
        exchange(
            connection,
            &Request::Control {
                control: control.into(),
            },
        )
        .await
    }

    async fn controls(&self, revision: u64) -> io::Result<()> {
        let mut offset = 0;
        let mut legacy = false;
        while self.safe.tail.borrow().revision == revision {
            let controls = self
                .ask(|answer| Action::Controls {
                    offset,
                    limit: PAGE,
                    answer,
                })
                .await?;
            if controls.is_empty() {
                break;
            }
            let count = controls.len();
            // Serialize one proof at a time, always in dependency order.
            for id in missing_controls(&self.connection, controls, &mut legacy).await? {
                if let Some(proof) = self.ask(|tx| Action::Proof(id, tx)).await? {
                    Self::control(&self.connection, &proof).await?;
                }
            }
            if count < PAGE {
                break;
            }
            offset += PAGE;
        }
        Ok(())
    }

    async fn transfer(&self, lane: &Lane, previous: Option<Tail>, current: Tail) -> io::Result<()> {
        let after = if let Some(last) = previous.filter(|last| last.revision == current.revision) {
            last.end
        } else {
            if lane.kind == Kind::Safe {
                let names_tip = self.names.as_ref().map(names::Lane::tip);
                self.controls(current.revision).await?;
                self.controls_sent.send_replace(Some(ControlsSent {
                    revision: current.revision,
                    names_tip,
                }));
            }
            0
        };
        self.history(lane, after, current.end, current.revision, false)
            .await
    }

    async fn history(
        &self,
        lane: &Lane,
        after: u64,
        mut through: u64,
        revision: u64,
        replay: bool,
    ) -> io::Result<()> {
        while through > after {
            if replay {
                let Some(next) = lane.decisions.lock().unwrap().pending.newest(through) else {
                    break;
                };
                through = next;
            }
            if lane.tail.borrow().revision != revision {
                return Err(io::Error::other("history superseded by refresh"));
            }
            self.check_controls()?;
            let mut entries = match lane.kind {
                Kind::Safe => self
                    .ask(|answer| Action::Page {
                        after,
                        through,
                        answer,
                    })
                    .await?
                    .into_iter()
                    .map(|(position, id)| (position, id, false))
                    .collect(),
                Kind::Chat => {
                    self.ask(|answer| Action::ChatPage {
                        after,
                        through,
                        answer,
                    })
                    .await?
                }
            };
            let Some((last, ..)) = entries.last() else {
                break;
            };
            through = last - 1;
            {
                let decisions = lane.decisions.lock().unwrap();
                entries.retain(|&(position, ..)| {
                    if replay {
                        decisions.pending.contains(position)
                    } else {
                        !decisions.rejected.contains(position)
                    }
                });
            }
            if !entries.is_empty() {
                self.page(lane, entries).await?;
            }
        }
        Ok(())
    }
}

fn requested(entries: impl Iterator<Item = Id>, want: &[Id]) -> io::Result<Vec<Id>> {
    let mut remaining: BTreeSet<_> = want.iter().copied().collect();
    let ids: Vec<_> = entries.filter(|id| remaining.remove(id)).collect();
    if !remaining.is_empty() || ids.len() != want.len() {
        return Err(io::Error::other("invalid network history request"));
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn general_misses_exhaust_once_per_link_while_safe_keeps_one_window() {
        let safe = Feed::default();
        let chat = Feed::default();
        let ids = || (0..=128).map(|n| [n; 32]);
        safe.seek(ids());
        chat.seek_chat(ids());
        let mut safe_link = LookupCursor::default();
        let mut first = LookupCursor::default();
        let mut second = LookupCursor::default();
        for id in ids() {
            assert_eq!(first.next(&chat.gaps.borrow()), Some(id));
            assert_eq!(
                safe_link.next(&safe.gaps.borrow()),
                (usize::from(id[0]) < PAGE).then_some(id)
            );
        }
        assert_eq!(first.next(&chat.gaps.borrow()), None);
        chat.seek_chat(ids().rev().chain(ids()));
        assert_eq!(first.next(&chat.gaps.borrow()), None);
        assert_eq!(second.next(&chat.gaps.borrow()), Some([0; 32]));
        chat.seek_chat(std::iter::empty());
        assert_eq!(second.next(&chat.gaps.borrow()), None);
        chat.seek_chat(ids().rev());
        assert_eq!(first.next(&chat.gaps.borrow()), Some([128; 32]));
    }

    #[test]
    fn deferred_pages_seek_past_large_gaps_and_release_empty_blocks() {
        let mut deferred = Positions::default();
        let positions = [1, 63, 64, 65, 1 << 48, u64::MAX];
        for position in positions {
            deferred.set(position, true);
        }
        assert!(!deferred.contains(66));
        for position in positions.into_iter().rev() {
            assert_eq!(deferred.newest(u64::MAX), Some(position));
            assert!(deferred.contains(position));
            assert_eq!(
                deferred.newest(position - 1),
                positions.into_iter().rev().find(|&p| p < position)
            );
            deferred.set(position, false);
        }
        assert!(deferred.blocks.is_empty());
    }

    #[test]
    fn both_general_request_forms_negotiate_slots_independently_of_hpke() {
        for hpke in [false, true] {
            for slots in [false, true] {
                let keys = ChatKeys {
                    chat_hpke: hpke,
                    chat_slots: slots,
                };
                let mut want = json!({"chat_want":[]});
                let mut fetch = json!({"chat_fetch":"id:ab"});
                for wire in [&mut want, &mut fetch] {
                    if hpke {
                        wire["chat_hpke"] = json!(true);
                    }
                    if slots {
                        wire["chat_slots"] = json!(true);
                    }
                }
                assert_eq!(
                    json!(Reply::ChatFetch {
                        chat_want: vec![],
                        keys
                    }),
                    want
                );
                assert_eq!(
                    json!(ChatRequest::Fetch {
                        chat_fetch: "id:ab".into(),
                        keys
                    }),
                    fetch
                );
                want["future"] = json!(true);
                fetch["future"] = json!(true);
                let Packet(Reply::ChatFetch { keys: pushed, .. }) =
                    serde_json::from_value(want).unwrap()
                else {
                    panic!()
                };
                let Packet(Request::Chat(ChatRequest::Fetch { keys: fetched, .. })) =
                    serde_json::from_value(fetch).unwrap()
                else {
                    panic!()
                };
                for received in [pushed, fetched] {
                    assert_eq!((received.chat_hpke, received.chat_slots), (hpke, slots));
                }
            }
        }
    }

    #[test]
    fn neither_direction_accepts_ambiguous_or_critical_fields() {
        for invalid in [
            r#"{"offer":[],"control":null}"#,
            r#"{"fetch":"ab","controls":[]}"#,
            r#"{"control_part":"a","control":"b"}"#,
            r#"{"safe":"00","offer":[]}"#,
            r#"{"offer":[],"off\u0065r":[]}"#,
            r#"{"safe":"00","safe":"01"}"#,
            r#"{"chat_offer":[],"chat_off\u0065r":[]}"#,
            r#"{"chat_offer":[],"chat_fetch":"deferred"}"#,
            r#"{"chat_file":"ab","chat_fetch":"deferred"}"#,
            r#"{"chat_file":"ab","chat_fil\u0065":"cd","offset":0,"via":[]}"#,
            r#"{"chat_file":"ab","offset":0,"offset":0,"via":[]}"#,
            r#"{"chat_file":"ab","offset":0,"via":[],"via":[]}"#,
            r#"{"chat_file":"ab","offset":0,"via":[],"chat_hpke":true}"#,
            r#"{"chat_file":"ab","offset":-1,"via":[]}"#,
            r#"{"chat_file":"ab","offset":"0","via":[]}"#,
            r#"{"chat_file":"ab","offset":0}"#,
            r#"{"chat_file":"ab","via":[]}"#,
            r#"{"chat_file":"ab","offset":0,"via":[],"index":0}"#,
            r#"{"chat_fetch":"deferred","index":0}"#,
            r#"{"result":"accepted","index":0}"#,
            r#"{"result":"deferred","reason":"busy","via_courier":true}"#,
            r#"{"result":"accepted","via_courier":null}"#,
            r#"{"result":"accepted","via_courier":true,"via_courier":false}"#,
            r#"{"direct_sync":true,"via_courier":true}"#,
            r#"{"index":0}"#,
            r#"{"result":"accepted","offset":0}"#,
            r#"{"safe":"00","via":[]}"#,
            r#"{"chat_offer":[],"chat_archived":"0000000000000000","chat_archive\u0064":"0000000000000000"}"#,
            r#"{"chat_offer":[],"chat_archived":null}"#,
            r#"{"chat_archived":"0000000000000000"}"#,
            r#"{"offer":[],"chat_archived":"0000000000000000"}"#,
            r#"{"safe":"00","chat_archived":"0000000000000000"}"#,
            r#"{"chat":["ab","00"],"chat_archived":"0000000000000000"}"#,
            r#"{"chat_fetch":"deferred","chat_archived":"0000000000000000"}"#,
            r#"{"chat_want":[],"chat_archived":"0000000000000000"}"#,
            r#"{"result":"accepted","chat_archived":"0000000000000000"}"#,
            r#"{"chat_want":[],"want":[]}"#,
            r#"{"chat_want":[],"result":"accepted"}"#,
            r#"{"chat":null,"result":"accepted"}"#,
            r#"{"block_sync":"probe","direct_sync":true}"#,
            r#"{"copy_sync":{"heads":[null,0]},"direct_sync":true}"#,
            r#"{"copy_sync":{"heads":[null,0],"heads":[null,1]}}"#,
            r#"{"block_reply":"deferred","result":"accepted"}"#,
            r#"{"block_sync":{"view":"01","v\u0069ew":"02"}}"#,
            r#"{"block_reply":{"deferred":null,"deferred":null}}"#,
            r#"{"block_sync":"probe","requires":["unknown"]}"#,
            r#"{"chat":["ab","00"],"chat_archive":"01","chat_archiv\u0065":"02"}"#,
            r#"{"chat":["ab","00"],"chat_archive":null}"#,
            r#"{"chat_archive":"01"}"#,
            r#"{"safe":"00","chat_archive":"01"}"#,
            r#"{"chat_archive":"01","chat_offer":[]}"#,
            r#"{"chat_want":[],"chat_archive":"01"}"#,
            r#"{"chat_fetch":"deferred","chat_archive":"01"}"#,
            r#"{"result":"accepted","chat_archive":"01"}"#,
            r#"{"chat_epoch":[1],"chat_epoch":[2]}"#,
            r#"{"chat_epoch":[1],"result":"accepted"}"#,
            r#"{"chat":["ab","00"],"chat_epoch_id":"01","chat_epoch_\u0069d":"02"}"#,
            r#"{"chat":["ab","00"],"chat_epoch_id":null}"#,
            r#"{"chat_epoch_id":"01"}"#,
            r#"{"result":"accepted","chat_epoch_id":"01"}"#,
            r#"{"chat_want":[],"chat_hpke":true,"chat_hpk\u0065":false}"#,
            r#"{"chat_fetch":"id:ab","chat_hpke":true,"chat_hpke":false}"#,
            r#"{"chat_want":[],"chat_slots":true,"chat_slot\u0073":false}"#,
            r#"{"chat_fetch":"id:ab","chat_slots":true,"chat_slots":false}"#,
            r#"{"chat_want":[],"chat_slots":null}"#,
            r#"{"chat_fetch":"id:ab","chat_slots":1}"#,
            r#"{"chat_offer":[],"chat_slots":true}"#,
            r#"{"result":"accepted","chat_slots":true}"#,
            r#"{"folder_features":true}"#,
            r#"{"chat_offer":[],"folder_features":false}"#,
            r#"{"chat_fetch":"deferred","folder_features":true}"#,
            r#"{"result":"accepted","folder_features":true}"#,
            r#"{"chat_offer":[],"chat_hpke":true}"#,
            r#"{"chat":["ab","00"],"chat_hpke":true}"#,
            r#"{"result":"accepted","chat_hpke":true}"#,
            r#"{"fetch":"ab","chat_hpke":true}"#,
            r#"{"want":[],"result":"accepted"}"#,
            r#"{"result":"accepted","safe":"00"}"#,
            r#"{"result":"accepted","result":"deferred","reason":"busy"}"#,
            r#"{"want":[],"fetch":null}"#,
            r#"{"offer":[],"requires":["privacy"]}"#,
            r#"{"requires":null,"control":"00"}"#,
            r#"{"requires":[],"safe":"00","requires":[]}"#,
            r#"{"want":[],"critical":["filter"]}"#,
            r#"{"want":[],"code":"unsupported"}"#,
            r#"{"safe":"00","required":false}"#,
            r#"{"result":"accepted","requires":["stronger-receipt"]}"#,
            r#"{"result":"deferred","reason":"unsupported network packet","code":null}"#,
            r#"{"result":"deferred","reason":"busy","code":"refused","code":"unsupported"}"#,
        ] {
            assert!(
                serde_json::from_str::<Packet<Request>>(invalid).is_err(),
                "{invalid}"
            );
            assert!(
                serde_json::from_str::<Packet<Reply>>(invalid).is_err(),
                "{invalid}"
            );
            assert!(
                serde_json::from_str::<Packet<Receipt>>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn a_block_request_names_one_event_and_index_without_proxying() {
        let request = BlockRequest {
            event: [0xab; 32],
            index: 7,
        };
        let event = "ab".repeat(32);
        let wire = serde_json::to_string(&ChatRequest::Block(request)).unwrap();
        assert_eq!(wire, format!(r#"{{"chat_block":"{event}","index":7}}"#));
        assert!(matches!(
            serde_json::from_str(&wire),
            Ok(Packet(Request::Chat(ChatRequest::Block(found)))) if found == request
        ));
        assert!(serde_json::from_str::<Packet<Reply>>(&wire).is_err());
        // Both keys are unknown to readers predating block requests.
        let legacy = wire
            .replace("chat_block", "future_operation")
            .replace("index", "future_index");
        assert!(matches!(
            serde_json::from_str(&legacy),
            Ok(Packet(Request::Unsupported {}))
        ));
        for extended in [
            r#"{"future":true,"index":7,"chat_block":"$id"}"#,
            r#"{"chat_block":"$id","index":7,"requires":[],"future":[42]}"#,
        ] {
            assert!(matches!(
                serde_json::from_str(&extended.replace("$id", &event)),
                Ok(Packet(Request::Chat(ChatRequest::Block(found)))) if found == request
            ));
        }
        for invalid in [
            r#"{"chat_block":"$id"}"#,
            r#"{"chat_block":"ab","index":0}"#,
            r#"{"chat_block":null,"index":0}"#,
            r#"{"chat_block":"$id","index":-1}"#,
            r#"{"chat_block":"$id","index":1.0}"#,
            r#"{"chat_block":"$id","index":"1"}"#,
            r#"{"chat_block":"$id","index":18446744073709551616}"#,
            r#"{"chat_block":"$id","index":0,"ind\u0065x":1}"#,
            r#"{"chat_block":"$id","index":0,"chat_bloc\u006b":"$id"}"#,
            r#"{"chat_block":"$id","index":0,"via":[]}"#,
            r#"{"chat_block":"$id","index":0,"offset":0}"#,
            r#"{"chat_block":"$id","index":0,"chat_file":"$id","offset":0,"via":[]}"#,
            r#"{"chat_fetch":"deferred","chat_block":"$id"}"#,
            r#"{"safe":"00","chat_block":null}"#,
            r#"{"chat_block":"$id","index":0,"requires":["proxy"]}"#,
            r#"{"chat_block":"$id","index":0,"history":true}"#,
        ] {
            let invalid = invalid.replace("$id", &event);
            assert!(
                serde_json::from_str::<Packet<Request>>(&invalid).is_err(),
                "{invalid}"
            );
        }
        let uppercase = wire.replace(&event, &event.to_uppercase());
        assert!(serde_json::from_str::<Packet<Request>>(&uppercase).is_err());
    }

    #[test]
    fn page_queries_bind_one_revision_route_and_digest() {
        let query = FolderPage {
            revision: [0xab; 32],
            hash: [0xcd; 32],
            path: "写真".into(),
            row: Some(17),
        };
        let wire = serde_json::to_string(&ChatRequest::FolderPage(query.clone())).unwrap();
        let parse = |data: &str| serde_json::from_str::<Packet<Request>>(data);
        assert!(
            matches!(parse(&wire), Ok(Packet(Request::Chat(ChatRequest::FolderPage(q)))) if q == query)
        );
        assert!(serde_json::from_str::<Packet<Reply>>(&wire).is_err());
        let extend = |field| wire.replace('}', &format!(",{field}}}"));
        for field in [
            r#""via":[]"#,
            r#""folder_ro\u0077":0"#,
            r#""folder_path":"x""#,
            r#""chat_offer":[]"#,
            r#""requires":["future"]"#,
            r#""folder_features":true"#,
        ] {
            assert!(parse(&extend(field)).is_err(), "{field}");
        }
        assert!(parse(&extend(r#""optional":42"#)).is_ok());
        for row in ["-1", "null", "1.5", "\"17\""] {
            assert!(parse(&wire.replace(":17", &format!(":{row}"))).is_err());
        }
        assert!(parse(&wire.replace("ab", "AB")).is_err());
        assert!(parse(&wire.replace("folder_hash", "unknown")).is_err());
        assert!(parse(r#"{"chat_offer":[],"folder_path":"x"}"#).is_err());
        let named = FolderPage { row: None, ..query };
        let data = serde_json::to_string(&named).unwrap();
        assert!(
            matches!(parse(&data), Ok(Packet(Request::Chat(ChatRequest::FolderPage(q)))) if q == named)
        );
        for path in ["", "..", "/a", "a//b", "a/", "a/../b", &"a/".repeat(33)] {
            assert!(
                !FolderPage {
                    path: path.into(),
                    ..named.clone()
                }
                .valid()
            );
        }
    }

    #[test]
    fn live_subscription_is_one_strict_operation_with_a_canonical_challenge() {
        let challenge = "ab".repeat(32);
        let wire = serde_json::to_string(&ChatRequest::folders([0xab; 32])).unwrap();
        let original = json!({"chat_live":{"topic":"folders","challenge":challenge}});
        assert_eq!(
            serde_json::from_str::<Value>(&wire).unwrap(),
            json!({"chat_live":original["chat_live"],"folder_features":true})
        );
        // Readers predating the extension filter it away. Those predating
        // subscriptions skip both keys and return an unsupported receipt.
        let filtered = wire.replace("folder_features", "future_features");
        let legacy = filtered.replace("chat_live", "future_operation");
        assert!(matches!(
            serde_json::from_str(&legacy),
            Ok(Packet(Request::Unsupported {}))
        ));
        let paged = wire.replace("true", "true,\"folder_pages\":true");
        for (input, expected) in [
            (wire.as_str(), (true, false)),
            (&paged, (true, true)),
            (&filtered, (false, false)),
            (&original.to_string(), (false, false)),
            (&wire.replace("true", "false"), (false, false)),
        ] {
            let Packet(Request::Chat(ChatRequest::Live {
                chat_live,
                folder_features,
                folder_pages,
            })) = serde_json::from_str(input).unwrap()
            else {
                panic!("expected live subscription");
            };
            assert_eq!(chat_live.topic, "folders");
            assert_eq!(chat_live.challenge, [0xab; 32]);
            assert_eq!((folder_features, folder_pages), expected);
        }
        assert!(serde_json::from_str::<Packet<Reply>>(&wire).is_err());
        let body = r#""topic":"folders","challenge":"$id""#;
        for invalid in [
            r#"{"chat_live":{$body},"chat_liv\u0065":{$body}}"#,
            r#"{"chat_live":{$body,"top\u0069c":"folders"}}"#,
            r#"{"chat_live":{$body,"challeng\u0065":"$id"}}"#,
            r#"{"chat_live":{$body,"other":"value"}}"#,
            r#"{"chat_live":{$body,"folder_features":true}}"#,
            r#"{"chat_live":{$body},"folder_features":true,"folder_featur\u0065s":false}"#,
            r#"{"chat_live":{$body},"folder_features":null}"#,
            r#"{"chat_live":{$body},"folder_features":"true"}"#,
            r#"{"chat_live":{$body},"folder_features":1}"#,
            r#"{"chat_live":{$body},"folder_features":{}}"#,
            r#"{"chat_live":{$body},"folder_pages":true}"#,
            r#"{"chat_live":{$body},"folder_features":false,"folder_pages":true}"#,
            r#"{"chat_live":{$body},"folder_features":true,"folder_pages":null}"#,
            r#"{"chat_live":{$body},"folder_features":true,"folder_pages":true,"folder_pag\u0065s":false}"#,
            r#"{"chat_fetch":"deferred","folder_pages":false}"#,
            r#"{"folder_features":true,"chat_live":{"topic":"other","challenge":"$id"}}"#,
            r#"{"chat_live":{$body},"chat_offer":[]}"#,
            r#"{"control":"aa","chat_live":{$body}}"#,
            r#"{"chat_live":{$body},"result":"accepted"}"#,
            r#"{"chat_live":{$body},"requires":["future"]}"#,
            r#"{"chat_live":["folders","$id"]}"#,
            r#"{"chat_live":{"challenge":"$id"}}"#,
            r#"{"chat_live":{"topic":"folders"}}"#,
            r#"{"chat_live":null}"#,
        ] {
            let invalid = invalid.replace("$body", body).replace("$id", &challenge);
            assert!(
                serde_json::from_str::<Packet<Request>>(&invalid).is_err(),
                "{invalid}"
            );
        }
        for invalid in [
            "ab".into(),
            "ab".repeat(33),
            challenge.to_uppercase(),
            "gg".repeat(32),
        ] {
            let invalid = wire.replace(&challenge, &invalid);
            assert!(serde_json::from_str::<Packet<Request>>(&invalid).is_err());
        }
    }

    #[tokio::test]
    async fn only_full_links_route_folder_and_block_streams_and_keep_chat_independent() {
        use iroh::endpoint::{NetReportConfig, PortmapperConfig, ReadError, presets};
        async fn raw(out: &Connection, request: &impl Serialize) -> RecvStream {
            let (mut send, recv) = out.open_bi().await.unwrap();
            send.write_all(&serde_json::to_vec(request).unwrap())
                .await
                .unwrap();
            send.finish().unwrap();
            recv
        }
        let endpoint = || {
            iroh::Endpoint::builder(presets::Minimal)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .portmapper_config(PortmapperConfig::Disabled)
                .net_report_config(NetReportConfig::minimal())
                .alpns(transport::alpns())
                .bind()
        };
        let (client, server) = tokio::try_join!(endpoint(), endpoint()).unwrap();
        use FolderSupport::{LargeFiles, Legacy, Pages};
        for (alpn, general, features) in [
            (transport::TEXT_ALPN, true, Pages),
            (transport::ALPN, false, Pages),
            (transport::ALPN, true, Legacy),
            (transport::ALPN, true, LargeFiles),
            (transport::ALPN, true, Pages),
        ] {
            let (out, incoming) = tokio::join!(client.connect(server.addr(), alpn), async {
                server.accept().await.unwrap().await.unwrap()
            });
            let out = out.unwrap();
            let (safe, chat) = (Feed::default(), Feed::default());
            let (tx, mut events) = mpsc::channel(1);
            let queue = tx.clone();
            let session = if general {
                tokio::spawn(safe.session_full_with_hpke(&chat, incoming, tx, true))
            } else {
                tokio::spawn(safe.session(incoming, tx))
            };
            let Action::Controls { answer, .. } = events.recv().await.unwrap().action else {
                panic!("expected control inventory");
            };
            answer.send(vec![]).unwrap();
            // The default never opts into names, even on a full link.
            let probe: Value = transport::query(&out, &json!({"name_sync":false}))
                .await
                .unwrap();
            assert_eq!(probe["code"], "unsupported");
            let challenge = [0xab; 32];
            let block = BlockRequest {
                event: [0xcd; 32],
                index: 0,
            };
            let page = FolderPage {
                revision: [1; 32],
                hash: [2; 32],
                path: String::new(),
                row: Some(0),
            };
            if alpn != transport::ALPN || !general {
                for (opened, request) in [
                    (
                        subscribe_folders(&out, challenge).await,
                        ChatRequest::folders(challenge),
                    ),
                    (block.open(&out).await, ChatRequest::Block(block)),
                    (page.clone().open(&out).await, ChatRequest::FolderPage(page)),
                ] {
                    let mut recv = if alpn != transport::ALPN {
                        assert_eq!(opened.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
                        raw(&out, &request).await
                    } else {
                        opened.unwrap()
                    };
                    let mut byte = [0];
                    tokio::select! {
                        result = recv.read(&mut byte) => assert!(matches!(result, Err(ReadError::Reset(iroh_blobs::protocol::ERR_PERMISSION)))),
                        _ = events.recv() => panic!("General stream reached a Safe-only driver"),
                    }
                }
            } else {
                let proof = "cd".repeat(CONTROL_PART / 2);
                let epoch = vec![0xab; EPOCH_PART + 1];
                let digest = *blake3::hash(&epoch).as_bytes();
                let part = json!({"control_part":proof});
                assert_eq!(exchange(&out, &part).await.unwrap(), Ack::ACCEPTED);
                let first = EpochPart::encode(digest, &epoch, 0);
                assert_eq!(exchange(&out, &first).await.unwrap(), Ack::ACCEPTED);
                let mut data = block.open(&out).await.unwrap();
                let mut byte = [0];
                let event = tokio::select! {
                    event = events.recv() => event.unwrap(),
                    result = data.read(&mut byte) => panic!("lost block request: {result:?}"),
                };
                assert_eq!(event.source.endpoint, client.id());
                let Action::ChatBlock(found, mut response) = event.action else {
                    panic!("expected direct block request");
                };
                assert_eq!(found, block);
                // Hold the only driver slot until a later stream proves the
                // reader handled the subscription under backpressure.
                let full = queue.reserve().await.unwrap();
                let mut request =
                    json!({"chat_live":{"topic":"folders","challenge":hex::encode(challenge)}});
                if features != Legacy {
                    request["folder_features"] = true.into();
                }
                if features == Pages {
                    request["folder_pages"] = true.into();
                }
                let mut recv = raw(&out, &request).await;
                let last = EpochPart::encode(digest, &epoch, EPOCH_PART);
                assert_eq!(exchange(&out, &last).await.unwrap(), Ack::ACCEPTED);
                let mut duplicate = subscribe_folders(&out, [1; 32]).await.unwrap();
                assert!(matches!(
                    duplicate.read(&mut byte).await,
                    Err(ReadError::Reset(iroh_blobs::protocol::ERR_PERMISSION))
                ));
                drop(full);
                let event = tokio::select! {
                    event = events.recv() => event.unwrap(),
                    result = recv.read(&mut byte) => panic!("lost subscription: {result:?}"),
                };
                assert_eq!(event.source.endpoint, client.id());
                let Action::ChatLive(found, advertised, mut stream) = event.action else {
                    panic!("expected folder subscription");
                };
                assert_eq!(found, challenge);
                assert_eq!(advertised, features);
                let mut page_stream = page.clone().open(&out).await.unwrap();
                let event = tokio::select! {
                    event = events.recv() => event.unwrap(),
                    result = page_stream.read(&mut byte) => panic!("lost page request: {result:?}"),
                };
                assert_eq!(event.source.endpoint, client.id());
                let Action::FolderPage(found, mut reply) = event.action else {
                    panic!()
                };
                assert_eq!(found, page);
                reply.write_all(b"page").await.unwrap();
                reply.finish().unwrap();
                assert_eq!(page_stream.read_to_end(4).await.unwrap(), b"page");
                let unknown =
                    json!({"chat_live":{"topic":"future","challenge":hex::encode(challenge)}});
                let reply: Value = transport::query(&out, &unknown).await.unwrap();
                assert_eq!(reply["code"], "unsupported");
                let control = json!({"control":"ef"});
                let (ack, ()) = tokio::join!(exchange(&out, &control), async {
                    let Action::Control(found, answer) = events.recv().await.unwrap().action else {
                        panic!("expected control proof");
                    };
                    assert_eq!(found, proof + "ef");
                    answer.send(Ack::ACCEPTED).unwrap();
                });
                assert_eq!(ack.unwrap(), Ack::ACCEPTED);
                let post =
                    json!({"chat":[hex::encode([9; 32]),"ff"],"chat_epoch_id":hex::encode(digest)});
                let (ack, ()) = tokio::join!(exchange(&out, &post), async {
                    let Action::ChatReceive(_, packet, answer) =
                        events.recv().await.unwrap().action
                    else {
                        panic!("expected chat post");
                    };
                    assert_eq!(packet.epoch.as_deref(), Some(epoch.as_slice()));
                    answer.send(Ack::ACCEPTED).unwrap();
                });
                assert_eq!(ack.unwrap(), Ack::ACCEPTED);
                stream.write_all(b"live").await.unwrap();
                stream.finish().unwrap();
                assert_eq!(recv.read_to_end(4).await.unwrap(), b"live");
                response.write_all(b"block").await.unwrap();
                response.finish().unwrap();
                assert_eq!(data.read_to_end(5).await.unwrap(), b"block");
            }
            out.close(0u32.into(), b"done");
            session.await.unwrap();
        }
    }

    #[test]
    fn file_requests_bind_a_bounded_simple_path_to_the_authenticated_sender() {
        let sender = iroh::SecretKey::generate().public();
        let peer = hex::encode(sender.as_bytes());
        let other = hex::encode(iroh::SecretKey::generate().public().as_bytes());
        let event = "ab".repeat(32);
        let decode = |wire: Value| {
            let Packet(Request::Chat(ChatRequest::File(file))) =
                serde_json::from_value(wire).ok()?
            else {
                return None;
            };
            FileRequest::decode(file, sender)
        };
        let wire = json!({"chat_file":event,"offset":0,"via":[peer]});
        assert_eq!(
            decode(wire).unwrap(),
            FileRequest {
                event: [0xab; 32],
                offset: 0,
                via: vec![sender],
            }
        );
        let mut long: Vec<_> = (0..8)
            .map(|_| hex::encode(iroh::SecretKey::generate().public().as_bytes()))
            .collect();
        long.push(peer.clone());
        for invalid in [
            json!({"chat_file":"ab","offset":0,"via":[peer]}),
            json!({"chat_file":event.to_uppercase(),"offset":0,"via":[peer]}),
            json!({"chat_file":event,"offset":1,"via":[peer]}),
            json!({"chat_file":event,"offset":0,"via":[]}),
            json!({"chat_file":event,"offset":0,"via":["ab",peer]}),
            json!({"chat_file":event,"offset":0,"via":["AB".repeat(32),peer]}),
            json!({"chat_file":event,"offset":0,"via":[peer,other]}),
            json!({"chat_file":event,"offset":0,"via":[other,other,peer]}),
            json!({"chat_file":event,"offset":0,"via":long}),
        ] {
            assert!(decode(invalid.clone()).is_none(), "{invalid}");
        }
    }

    fn chat_offer(wire: Value) -> Option<Vec<(Id, bool)>> {
        let Packet(Request::Chat(ChatRequest::Inventory(inventory))) =
            serde_json::from_value(wire).ok()?
        else {
            return None;
        };
        inventory.decode()
    }

    #[test]
    fn archive_bits_follow_wire_order_across_a_full_page() {
        let entries: Vec<_> = (0..64)
            .map(|i| {
                let held = matches!(i, 0 | 3 | 60 | 62 | 63);
                (100 - u64::from(i), [i; 32], held)
            })
            .collect();
        let ids: Vec<_> = entries.iter().map(|&(_, id, _)| hex::encode(id)).collect();
        let wire = json!({"chat_offer":ids, "chat_archived":"d000000000000009"});
        let inventory = ChatInventory::encode(&entries).unwrap();
        assert_eq!(serde_json::to_value(inventory).unwrap(), wire);
        let expected: Vec<_> = entries
            .into_iter()
            .map(|(_, id, held)| (id, held))
            .collect();
        assert_eq!(chat_offer(wire).unwrap(), expected);
    }

    #[test]
    fn an_ordinary_offer_needs_no_archive_hint() {
        let id = [1; 32];
        let legacy = json!({"chat_offer":[hex::encode(id)]});
        let inventory = ChatInventory::encode(&[(1, id, false)]).unwrap();
        assert_eq!(serde_json::to_value(inventory).unwrap(), legacy);
        for wire in [
            legacy,
            json!({"chat_offer":[hex::encode(id)], "chat_archived":"0000000000000000"}),
        ] {
            assert_eq!(chat_offer(wire).unwrap(), [(id, false)]);
        }
    }

    #[test]
    fn an_archive_mask_must_be_canonical_and_fit_the_offer() {
        let ids: Vec<_> = (1..=4).map(|i| hex::encode([i; 32])).collect();
        for mask in [
            "",
            "1",
            "00000000000000001",
            "+000000000000001",
            "000000000000000g",
            "000000000000000A",
            "0000000000000010",
            "8000000000000000",
        ] {
            let wire = json!({"chat_offer":ids, "chat_archived":mask});
            assert!(chat_offer(wire).is_none(), "{mask}");
        }
    }

    #[test]
    fn a_page_cannot_authorize_other_or_repeated_reads() {
        let mut feed = Feed::default();
        for id in 1..=130 {
            feed.publish([id; 32]);
        }
        let newest = feed.page(0, 130);
        let offer = || newest.iter().map(|&(_, id)| id);
        assert_eq!(newest.len(), PAGE);
        assert_eq!(
            requested(offer(), &[[67; 32], [129; 32]]).unwrap(),
            [[129; 32], [67; 32]]
        );
        assert!(requested(offer(), &[[67; 32], [67; 32]]).is_err());
        assert!(requested(offer(), &[[66; 32]]).is_err());
        feed.retain(|id| id[0] > 64);
        feed.publish([131; 32]);
        assert_eq!(feed.page(0, 66), [(66, [66; 32]), (65, [65; 32])]);
        assert_eq!(feed.page(130, 131), [(131, [131; 32])]);
    }
}
