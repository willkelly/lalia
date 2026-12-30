//! Doc 2 UI-Backend typed seam (in-process via `flutter_rust_bridge`).
//!
//! Exposes `next_frame`, which the app calls in a loop, and `do_` operations backed directly by `lalia-node` (`iroh` + SQLite + `lalia-proto` reducers).

mod bridge;
mod channels;
mod commands;
#[cfg(feature = "highlight-trial")]
mod extension_points;
pub mod extension_window;
#[cfg(all(feature = "desktop-extensions", not(target_os = "linux")))]
compile_error!("The desktop extension host is available only on Linux.");
#[cfg(all(feature = "desktop-extensions", feature = "highlight-trial"))]
compile_error!("Build the disposable trial separately from the desktop host.");
#[cfg(all(
    any(feature = "highlight-trial", feature = "desktop-extensions"),
    any(target_os = "linux", target_os = "macos", windows)
))]
pub mod extensions;
pub mod folders;
#[cfg(feature = "highlight-trial")]
pub mod highlight;
#[cfg(target_os = "linux")]
mod house;
#[cfg(target_os = "linux")]
pub use house::{list_house, run_house, save_house};
#[cfg(feature = "test-support")]
mod observe;
#[cfg(all(
    feature = "highlight-trial",
    any(target_os = "linux", target_os = "macos", windows)
))]
pub mod packages;
#[cfg(all(feature = "desktop-extensions", not(feature = "highlight-trial")))]
mod packages;
#[cfg(not(feature = "test-support"))]
mod observe {
    pub(super) fn clock() -> std::sync::Arc<dyn lalia_node::Clock> {
        std::sync::Arc::new(lalia_node::SystemClock)
    }
}
mod profile;
#[cfg(feature = "convert")]
pub use profile::{
    check::{check_profile, left_checks},
    convert::convert_profile,
};
mod refusal;
mod window;
pub(crate) use bridge::mirrored;
pub use bridge::{
    Answered, Left, LookedAt, Mirror, Mirrored, MirroredReply, MirroredRow, MirroredState, News,
    Wished, admit_bridge, found_trial, join_bridge, prepare_bridge, sign_in_service,
};
pub mod files;
pub mod search;
pub mod subtitles;
pub mod voice;
use commands::{edit_command, post_command};
use files::attachments;
use folders::{FolderViewDto, FoldersDto};
#[cfg(feature = "test-support")]
pub use observe::{
    App, administer_session, cached_windows, choose_file, choose_picture, connect_sessions, looked,
    read_files, read_window, rows, session_node, wait,
};
use profile::Profile;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use flutter_rust_bridge::frb;
use lalia_node::DmError;
use lalia_node::fido2::{Fido2Provider, ProviderError};
use lalia_node::link_io::Route;
use lalia_node::roster::{DeviceProvenance, device_code};
use lalia_node::sync::app::{Channels, Directory, TimelineToken};
use lalia_node::sync::profile::{Admin, Ask, ChannelChange, NetworkChange, Newcomer, Wish};
use lalia_node::sync::{Confirmation, Ended, Node, Recovery, WriterName};
use lalia_node::{
    AlertLevel, Asked, AttachmentRef, BlobHash, FileKey, FileRef, SaveTo, clean_name, film_of,
};
use lalia_node::{
    AudienceId, ChatCommand, ChatFeature, ChatStatus, CommandOutcome, CommandRefusal,
    CommandRequest, DEFAULT_FIDO2_RP_ID, DeviceEnrollmentProof, DeviceId, DmRecoveryError,
    DraftRecord, FeatureDef, FeatureLabel, MAX_WINDOW_PAGE_SIZE, MemberId, MessageRef, NetworkId,
    NoteCommand, NotesFeature, PersonalCommand, PersonalFeature, Poll, PollChoice, ReactionState,
    RosterEffect, RosterEvent, RosterState, SignedEnvelope, SigningKey, X25519Public,
    chat_item_key, check_fido2_enroll_eligibility, decode_chat_item_key,
    derive_fido2_reader_device_id, derive_fido2_reader_secret, derive_fido2_salt,
    derive_personal_replica_id, roster_step,
};
use lalia_node::{Change, DmBody, TrustError};
use lalia_node::{UnreadCount, WindowCursor, WindowPart, WindowReadError};
use tokio::runtime::Runtime;

use crate::alerts::{Alert, Alerts, Now, level};
use crate::mentions::recipients;
use crate::view::{View, file, item_row};

pub use crate::error::ApiError;

// Rust callers match typed refusals. The app displays the reason, so the
// bridge must send the message rather than an opaque Rust handle.
#[frb(rust2dart(dart_type = "String", dart_code = "{}"))]
pub fn error_message(error: ApiError) -> String {
    error.to_string()
}

#[frb(dart2rust(dart_type = "String", dart_code = "{}"))]
pub fn message_error(message: String) -> ApiError {
    ApiError::Other(message)
}

fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to build lalia tokio runtime")
    })
}

fn sessions() -> &'static Mutex<HashMap<u64, Arc<SessionRuntime>>> {
    static MAP: OnceLock<Mutex<HashMap<u64, Arc<SessionRuntime>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

fn create_private_dir(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create dir {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod 0700 {}: {e}", dir.display()))?;
    }
    Ok(())
}

fn os_bytes<const N: usize>() -> Result<[u8; N], String> {
    lalia_node::os_bytes().map_err(|e| e.to_string())
}

fn parse_hex<const N: usize>(label: &str, s: &str) -> Result<[u8; N], String> {
    hex::decode(s)
        .map_err(|e| format!("invalid hex for {label}: {e}"))?
        .try_into()
        .map_err(|_| format!("{label} must be {N} bytes ({} hex chars)", N * 2))
}

fn parse_hex32(label: &str, s: &str) -> Result<[u8; 32], String> {
    parse_hex(label, s)
}

/// The app's ID of a message is its item key.
fn message_id(message: MessageRef) -> String {
    hex::encode(chat_item_key(message))
}

/// Only the form that [`message_id`] writes is an ID.
fn parse_message(id: &str) -> Result<MessageRef, String> {
    hex::decode(id)
        .ok()
        .and_then(|key| decode_chat_item_key(&key))
        .filter(|&message| message_id(message) == id)
        .ok_or_else(|| format!("invalid message id: {id}"))
}

fn parse_place(at: &str) -> Option<WindowCursor> {
    WindowCursor::from_bytes(&hex::decode(at).ok()?)
}

fn session_and_aud(
    session_id: u64,
    label: &str,
    hex_id: &str,
) -> Result<(Arc<SessionRuntime>, AudienceId), String> {
    Ok((
        get_session(session_id)?,
        AudienceId::from_bytes(parse_hex32(label, hex_id)?),
    ))
}

/// A device asking to be admitted to one network. Holds no secret.
#[derive(Debug, Clone, minicbor::Encode, minicbor::Decode)]
#[cbor(map)]
pub struct JoinRequest {
    #[n(0)]
    pub member_id_hex: String,
    #[n(1)]
    pub member_name: String,
    #[n(2)]
    pub device_id_hex: String,
    #[n(3)]
    pub enc_pub_hex: String,
    #[n(4)]
    pub enrollment_proof_hex: String,
}

/// The network as its admin exports it. An admitted device is listed in the roster.
#[derive(Debug, Clone, minicbor::Encode, minicbor::Decode)]
#[cbor(map)]
pub struct Join {
    #[n(0)]
    pub network_id_hex: String,
    #[n(1)]
    pub service_signer_hex: String,
    #[n(2)]
    pub default_chat_id_hex: String,
    #[cbor(n(3), with = "minicbor::bytes")]
    pub roster_cbor: Vec<u8>,
}

/// What a window shows: its chat, feature and item, as the app wrote them.
type Address = (String, FeatureDto, Option<String>);

#[frb(ignore)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed {
    chat: AudienceId,
    item: Option<Vec<u8>>,
    at: Option<WindowCursor>,
}

#[frb(ignore)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum NotParsed {
    /// Another version of Lalia has made it.
    Position,
    Other(String),
}

/// The windows that the app has open.
/// An address that cannot be parsed fails alone and never rejects `show_windows`.
#[frb(ignore)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ShowSpec {
    number: u64,
    #[cfg(feature = "installed-extensions")]
    extension_revision: u64,
    #[cfg(feature = "installed-extensions")]
    extension_panes: (u64, Vec<String>),
    windows: BTreeMap<Address, (WindowRequestDto, Result<Parsed, NotParsed>)>,
    /// The chats that somebody can see now.
    looking_at: BTreeSet<AudienceId>,
    /// The signs in search results and notifications can change independently
    /// of the open windows.
    writer_number: u64,
    writers: Vec<u64>,
}

struct SessionRuntime {
    #[cfg(all(
        any(feature = "highlight-trial", feature = "desktop-extensions"),
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    extensions: Option<packages::dialog::Controls>,
    member_id: MemberId,
    node: Arc<Node>,
    network_id: NetworkId,
    service_vk: DeviceId,
    /// Shown first while this device can read it, else the first readable channel.
    preferred_channel: Option<AudienceId>,
    /// Only a dev founder has a local service signing key.
    dev_roster_signer: Option<SigningKey>,
    closed_tx: tokio::sync::watch::Sender<bool>,
    /// [`voice::leave_deleted_films`]. It holds this session until it ends.
    leaves_films: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// V1: Authoritative visible windows `{ chat -> size }` tagged with monotonic `show_number`.
    show_tx: tokio::sync::watch::Sender<ShowSpec>,
    /// What the app's one reading loop holds. Locked while a frame is read.
    reader: Mutex<Reader>,
    /// Counts the calls for a frame. Only the newest one is answered.
    calls: tokio::sync::watch::Sender<u64>,
    /// The highest number of a search. Only that one is answered.
    searches: tokio::sync::watch::Sender<u64>,
    asked: Mutex<Option<search::Asked>>,
    mention_call: AtomicU64,
    mentions: Mutex<search::MentionList>,
    badge: Mutex<lalia_node::sync::search::Badge>,
    subtitles: Mutex<subtitles::Openings>,
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    films: crate::film::Films,
}

#[derive(Debug, Clone)]
pub struct ChannelViewDto {
    pub id_hex: String,
    pub name: String,
    pub kind: String,
    /// The other person of a chat of two.
    pub person_hex: Option<String>,
    pub archived: bool,
    pub unread_count: Option<u32>,
    pub status: StatusDto,
    /// The person's own choice for this chat. Absent like `alert`: what is
    /// saved can be replaced while the settings are prepared.
    pub own_alert: Option<AlertLevelDto>,
    /// The level in force. Absent while the settings are prepared.
    pub alert: Option<AlertLevelDto>,
    pub dimmed: bool,
    /// It has something that only a later version can show.
    pub needs_newer: bool,
    pub unconfirmed: u64,
    pub unconfirmed_at_leave: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionViewDto {
    pub emoji: String,
    pub authors: Vec<String>,
    pub member_endpoints: Vec<String>,
}

/// Every feature with items that the app can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeatureDto {
    Chat,
    Notes,
    Personal,
    Folders,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatusDto {
    Shown,
    Deleted,
    Damaged,
    /// An entry that only a later version knows. It has no body either.
    Unsupported,
}

/// Only the field of the window's feature is set, and none for a damaged row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodyDto {
    pub chat: Option<ChatBodyDto>,
    pub note: Option<NoteBodyDto>,
    pub setting: Option<SettingBodyDto>,
}

/// One item. The head means the same for every feature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRowDto {
    /// The item key in hex. A damaged row names no item: `entry:<device><event>`,
    /// or `nr:<number>` if even that is unreadable.
    pub id: String,
    pub status: RowStatusDto,
    /// Only carried. Rows arrive in order.
    pub place: i64,
    /// For [`WindowRequestDto::at`]. It stays good when the row is gone.
    pub at: String,
    pub changed: i64,
    /// The arrival number, or 0 if the row never counts as unread.
    pub unread: i64,
    pub author: String,
    pub author_device_hex: String,
    pub mine: bool,
    /// Absent for other members.
    pub delivered: Option<bool>,
    pub client_id: Option<String>,
    /// Why the row is damaged.
    pub reason: Option<String>,
    pub body: BodyDto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatBodyDto {
    /// The author's package claim on the original message line only.
    pub command_package: Option<Vec<u8>>,
    pub can_erase: bool,
    pub text: String,
    /// Each sign that Discord has for a channel, such as `<#123>`, once.
    pub channels: Vec<ChannelSignDto>,
    /// The clock of the sender. Only shown, never sorted by.
    pub posted_ms: i64,
    pub edited: bool,
    /// It has a part that this version cannot show.
    pub newer: bool,
    /// The part belongs to the text, so the message cannot be edited here.
    pub text_newer: bool,
    pub reply_to: Option<String>,
    /// The signed message names me. A later rename cannot transfer it.
    pub names_me: bool,
    /// Member IDs signed with this text. An old edit may have no list.
    pub mentioned_member_ids: Option<Vec<String>>,
    /// Local number of the winning edit that names me, for display reports.
    pub mention_version: Option<i64>,
    /// The reply is to one of my devices.
    pub answers_me: bool,
    pub reactions: Vec<ReactionViewDto>,
    /// How far a download is, and where the file is, stands in the frame.
    pub files: Vec<FileRefDto>,
    /// The text is then the question.
    pub poll: Option<PollBodyDto>,
    /// Of a message that a bridge brought here.
    pub outside: Option<OutsideDto>,
}

/// What a message keeps of the place it comes from (`bridge-origin.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideDto {
    /// The writer's number there. Absent if the message could not be read.
    pub writer_id: Option<String>,
    /// Two writers can have the same one.
    pub name: Option<String>,
    /// The writer is no person.
    pub program: bool,
    /// Discord's number for something that happened. Absent for a message.
    pub event: Option<u32>,
    /// The bridge's own words, never the writer's.
    pub words: Option<String>,
    pub stickers: Vec<String>,
    /// How many files are still only there.
    pub files: u32,
    /// Of the thread that this message began.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSignDto {
    pub sign: String,
    /// The channel need not be on this device.
    pub chat_id_hex: String,
}

/// A file as a message names it. Its part is its place in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRefDto {
    pub hash_hex: String,
    pub size: u64,
    /// Without path signs, control and direction characters.
    pub name: String,
    /// Of a picture, as its sender claims, within our limits. Both or none.
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// A file that waits in the message field, by its number there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftFileDto {
    pub number: u32,
    pub file: FileRefDto,
    /// The bytes that will be sent have unknown place data.
    pub may_have_place: bool,
}

/// A chosen file that is being read, by its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadingFileDto {
    pub number: u32,
    pub done: u64,
    /// 0 until its reading has begun.
    pub size: u64,
    /// The start already calls for a warning. The finished draft decides.
    pub may_have_place: bool,
}

/// What is known of the place and camera data of a waiting picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceDataDto {
    Removed,
    Kept,
    Unknown,
}

/// Red, green, blue and alpha, one byte each, row by row.
#[derive(Debug)]
pub struct PictureDto {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub delay_ms: u32,
    /// Given with the first frame only, and only if a second one exists.
    pub motion: Option<MovingPicture>,
}

/// The remaining frames of this opening. It does not keep the session alive.
#[frb(opaque)]
#[derive(Debug)]
pub struct MovingPicture {
    session: std::sync::Weak<SessionRuntime>,
    motion: lalia_pictures::Motion,
}

impl MovingPicture {
    /// None at the end, on damage or after closing the session.
    pub fn next(&self) -> Option<PictureDto> {
        let session = self.session.upgrade()?;
        if session.node.ended().is_some() || *session.closed_tx.borrow() {
            return None;
        }
        Some(PictureDto::frame(self.motion.advance()?, None))
    }
}

impl PictureDto {
    fn frame(frame: lalia_pictures::Frame, motion: Option<MovingPicture>) -> Self {
        Self {
            width: frame.pixels.shape.width,
            height: frame.pixels.shape.height,
            rgba: frame.pixels.rgba,
            delay_ms: frame.delay_ms,
            motion,
        }
    }
}

/// One use of a file: by an item, or waiting in the message field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileKeyDto {
    pub chat_id_hex: String,
    pub feature: FeatureDto,
    /// Empty for a waiting file. Its part is then its number.
    pub item: String,
    pub part: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStateDto {
    Draft,
    Fetching,
    /// Its turn has not come, or its source did not answer.
    Waiting,
    NobodyHasIt,
    NobodyOnline,
    /// Every device of the chat is online, and none has it.
    NobodyLeft,
    /// Those who have it have something else than the message says.
    Mismatch,
    /// Lalia's own store refuses the bytes, as `reason` says.
    StoreFault,
    Here,
    Saving,
    /// As `reason` says. It is tried again.
    CannotSave,
    /// The folder for it, `reason`, is not there. A click looks again, and in
    /// the folder of a share also the timer.
    NotThere,
    Saved,
    /// This device may not read the chat any more.
    NoAccess,
    /// The bytes are here, but reading them failed. It is tried again.
    Unreadable,
    /// Other files are given up for it.
    MakingRoom,
    /// It does not fit, as `reason` says.
    NoRoom,
    /// The disk of `from` has not answered that device yet.
    WaitingForDisk,
    /// Here, where the person has it, and nobody else has got it yet.
    OnlyHere,
    /// It is not any more where the person had it.
    Moved,
    /// The disk where the person has it does not answer.
    DiskAway,
}

/// A file that is kept, wanted or not sent yet. Without one, a file of a
/// message is only a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDto {
    pub key: FileKeyDto,
    pub file: FileRefDto,
    pub state: FileStateDto,
    pub done: u64,
    /// Whose device sends it now.
    pub from: Option<String>,
    pub reason: Option<String>,
    pub saved_path: Option<String>,
    pub place_data: Option<PlaceDataDto>,
    /// A waiting picture and its original can change places.
    pub original_known: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollBodyDto {
    pub choices: Vec<String>,
    /// How many choices one person may take.
    pub most: u32,
    /// Everybody who has a vote, once.
    pub votes: Vec<PollVoteDto>,
    pub closed: bool,
    /// The votes for each choice that the creator saw when closing.
    pub seen: Option<Vec<u32>>,
    /// This version does not understand all of the poll. Its numbers could be
    /// wrong, and every vote is refused.
    pub newer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollVoteDto {
    pub author: String,
    pub member_endpoint: String,
    pub mine: bool,
    /// The numbers of the choices, from 0, in order.
    pub choices: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteBodyDto {
    /// The first line of the text.
    pub title: String,
    pub text: String,
    /// Absent while the beginning of the note is not here. It cannot be
    /// edited until then.
    pub begun: Option<NoteActDto>,
    /// The last change of the text since then.
    pub changed: Option<NoteActDto>,
    /// The last deletion, if the row is deleted.
    pub deleted: Option<NoteActDto>,
    /// Some changes need a later version of the app.
    pub newer: bool,
    /// Texts whose surroundings are not here.
    pub pieces: Vec<NotePieceDto>,
    /// Who the characters of `text` are, from its start to its end. Empty in
    /// the list: only an open note follows them.
    pub origins: Vec<StretchDto>,
}

/// Characters of one entry that stand together. Numbers count Unicode scalar
/// values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StretchDto {
    /// As `entry` of an answer.
    pub entry: String,
    /// The number of the first one in the text of its entry.
    pub first: u32,
    pub len: u32,
}

/// Who did it, and when by their own clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteActDto {
    pub author: String,
    pub sent_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotePieceDto {
    pub author: String,
    pub text: String,
}

/// Without a chat this is the private Discord writer. A withdrawn choice
/// of writer or alert has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingBodyDto {
    pub chat_id_hex: Option<String>,
    pub discord_me: Option<String>,
    pub alert: Option<AlertLevelDto>,
    pub dimmed: Option<bool>,
    /// How far one writer is read, by the count in their posts.
    pub read: Option<i64>,
}

/// Each change reads the whole window again, so that it stays a part of the
/// chat, whatever is asked for. Older messages are reached by a position.
const MOST_MESSAGES: usize = 1_000;

/// At most `limit` items of a feature in a chat: the newest, those around the
/// position `at` of a row, or only `item`. A window has no more than 1,000
/// messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRequestDto {
    pub chat_id_hex: String,
    pub feature: FeatureDto,
    pub item: Option<String>,
    pub limit: u32,
    pub at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateDto {
    /// Without a row, the item is not on this device.
    Ready,
    /// `done` of `total` entries.
    Preparing,
    /// Preparing met the error in `text` and will go on.
    Stalled,
    NoAccess,
    /// `at` was made by another version of Lalia. Only the newest rows can be
    /// asked for.
    BadPosition,
    /// The address or the read failed, as `text` says.
    Failed,
}

/// Whether a chat, or a window on it, can be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusDto {
    pub state: StateDto,
    pub done: u64,
    pub total: u64,
    pub text: Option<String>,
}

/// Everything one window shows now. The first five fields are those of its
/// request, whatever the status.
#[derive(Debug, Clone)]
pub struct WindowDto {
    pub chat_id_hex: String,
    pub feature: FeatureDto,
    pub item: Option<String>,
    pub limit: u32,
    pub at: Option<String>,
    pub status: StatusDto,
    /// Absent if they are the same as in the frame before.
    pub rows: Option<Vec<ItemRowDto>>,
    /// How many of the rows stand before `at`, or all of them without it.
    pub older: u32,
    pub has_older: bool,
    pub has_newer: bool,
    /// Goes back with `do_mark_read`: what came later was not on this page.
    pub arrival: i64,
}

/// Everything the app shows now. It covers every commit up to `state_rev`.
#[derive(Debug, Clone)]
pub struct SessionFrameDto {
    pub number: u64,
    pub extension_runs: Vec<extension_window::ExtensionFrameDto>,
    pub show_number: u64,
    pub state_rev: u64,
    /// The last frame that may have changed earlier hits or their readers.
    pub mention_history: u64,
    /// The last frame that may have changed the reader's marks.
    pub mention_marks: u64,
    pub channels: ChannelsViewDto,
    pub windows: Vec<WindowDto>,
    /// The files of the shown chats. Absent if they are as in the last frame.
    pub files: Option<Vec<FileDto>>,
    /// The chosen files of all chats that are being read. They get a line in
    /// `files` once they wait.
    pub reading: Vec<ReadingFileDto>,
    pub alerts: AlertsDto,
    /// Answers for visible mentions. Absent if unchanged. A writer who is
    /// still being looked for has no answer in the list yet.
    pub writer_names: Option<Vec<WriterNameDto>>,
    /// The folders of this device. Absent if they are as in the last frame.
    pub folders: Option<FoldersDto>,
    /// The open views of folders that have an answer.
    pub folder_views: Vec<FolderViewDto>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterNameDto {
    pub writer: String,
    /// Absent once the reader knows there is no name.
    pub name: Option<String>,
}

/// All that is announced now. It is not a list of events: a frame that comes
/// twice or never changes nothing (`notifications.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertsDto {
    /// How often this session has rung.
    pub rings: u64,
    pub chats: Vec<AlertDto>,
}

/// The one notification of a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertDto {
    pub chat_id_hex: String,
    /// Grows with each new message in it.
    pub number: i64,
    pub count: u32,
    /// The announced message that is last in the chat.
    pub item: String,
    // The device, as in the rows. The app knows its name.
    pub author_device_hex: String,
    /// The writer's, for a message that a bridge brought here. Empty if that
    /// one could not be read.
    pub outside_name: Option<String>,
    /// Empty if it cannot be read now.
    pub text: String,
    /// As in a row: what stands in the text for a channel's name.
    pub channels: Vec<ChannelSignDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertLevelDto {
    Nothing,
    /// What names the person or answers them.
    Mentions,
    Everything,
}

/// Why nothing new was saved. Only `Later` can succeed without any other change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKindDto {
    Later,
    NoAccess,
    NotFound,
    /// The action ID was used before, for the item in the answer. That is
    /// absent if the store can no longer tell.
    Conflict,
    /// The message says something else than the person saw.
    Changed,
    TooLarge,
    /// The version that the command changes cannot be made again here.
    BaseChanged,
    Feature,
    Other,
}

/// The answer to every command. An error instead says nothing about
/// whether it was saved: send it again with the same action ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerDto {
    pub state_rev: u64,
    /// The key of the item that the command acted on.
    pub item: Option<String>,
    /// The entry that it wrote, or did when it was first sent. Absent for a
    /// change of a channel.
    pub entry: Option<String>,
    /// Its local number. A row whose `changed` is lower does not have it.
    pub nr: Option<i64>,
    pub refusal: Option<RefusalKindDto>,
    /// The sentence that tells a person about the refusal, or empty.
    pub reason: String,
}

/// A text that was not sent, or whose send has no answer yet.
#[derive(Debug, Clone)]
pub struct DraftDto {
    pub chat_id_hex: String,
    /// The message that it answers or edits, or empty.
    pub item_hex: String,
    /// Unique among the drafts of one item. If it is the ID of an action,
    /// saving that action removes the draft.
    pub action_id: String,
    pub text: String,
    /// For an edit: a fingerprint of the text that the person changes.
    pub base_fp_hex: String,
    /// The files that the action sends with the text. They are not saved with
    /// the draft: without them, a sent message would not be recognised.
    pub files: Vec<FileRefDto>,
}

#[derive(Debug, Clone)]
pub struct AudienceDeviceDto {
    pub audience_id_hex: String,
    pub device_hex: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct DmCreatedDto {
    pub dm_id_hex: String,
    pub reused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmLeftDto {
    pub record_id_hex: String,
    pub unconfirmed_at_leave: u64,
}

#[derive(Debug, Clone)]
pub struct Fido2EnrolledDto {
    pub reader_device_hex: String,
    pub roster_cbor: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStatusDto {
    NoHolder,
    Incomplete,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStopDto {
    DeviceRevoked,
    ReaderRevoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredDmDto {
    pub dm_id_hex: String,
    pub installed: u64,
    pub already_present: u64,
    pub unreadable_wrap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmRecoveryReportDto {
    pub chats: Vec<RecoveredDmDto>,
    pub installed: u64,
    pub already_present: u64,
    /// Number of chats with neither a new nor an existing key.
    pub unavailable: u64,
    pub recovery: RecoveryStatusDto,
    /// A revoked device or reader interrupted the walk. Only an
    /// uninterrupted Complete walk checked every chat.
    pub stopped: Option<RecoveryStopDto>,
}

/// What the app asks of the network. Whoever holds the key of the roster
/// decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkAskDto {
    /// The newest roster. It has no target.
    Read,
    ApproveDevice,
    RemoveDevice,
    RemoveMember,
    LetIn,
    MakeAdmin,
    RemoveAdmin,
}

#[derive(Debug, Clone)]
pub struct AskedDto {
    /// To be sent to the service. Absent if this device has answered itself.
    pub request: Option<Vec<u8>>,
    /// The word of the refusal, or nothing if it holds now.
    pub refused: Option<String>,
}

/// A change of a channel: done, refused, or to be asked of the service.
#[derive(Debug, Clone)]
pub struct ChannelAskDto {
    /// To be sent to the service. Absent if the answer is final.
    pub request: Option<Vec<u8>>,
    /// With a request, what this device expects by its own roster.
    pub answer: AnswerDto,
}

#[derive(Debug, Clone)]
pub struct NetworkNameDto {
    pub device_hex: String,
    /// An active House that told this device it keeps channel files.
    pub keeps_files: bool,
    /// What two people compare to know that they mean the same device.
    pub code: String,
    /// The first device of the person, or approved by a confirmed one.
    pub confirmed: bool,
    pub approved_by_hex: Option<String>,
    pub member_active: bool,
    pub founder: bool,
    /// May change channels and members.
    pub manages: bool,
    /// The person is an admin, and this computer may remove them.
    pub admin: bool,
    pub can_remove: bool,
    /// This computer may make the person an admin, or a member again.
    pub can_set_admin: bool,
    pub member_id_hex: String,
    pub display_name: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct PeerRouteDto {
    pub device_hex: String,
    pub status: String,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct FirstSyncDto {
    pub done: u32,
    pub total: u32,
    pub waiting: bool,
}

#[derive(Debug, Clone)]
pub struct ChannelsViewDto {
    pub online: bool,
    /// Our relays refuse this device. The service can say why.
    pub relay_refusals: u32,
    pub local_endpoint: String,
    pub network_id_hex: String,
    pub default_chat_id_hex: String,
    /// Holds the member's settings.
    pub personal_chat_id_hex: String,
    /// This computer has yet to get the member's read marks.
    pub waiting_for_marks: bool,
    /// Present until the last channel of the first sync is fetched.
    pub first_sync: Option<FirstSyncDto>,
    /// The selected Discord writer as an exact decimal ID, on our devices only.
    pub discord_me: Option<String>,
    pub channels: Vec<ChannelViewDto>,
    /// The person's choice for channels without one of their own. Absent
    /// while the settings are prepared.
    pub channel_alert: Option<AlertLevelDto>,
    /// Make and archive them, on this device.
    pub can_manage_channels: bool,
    pub can_rename_channels: bool,
    pub pending_readers: Vec<AudienceDeviceDto>,
    pub waiting: Vec<AudienceDeviceDto>,
    /// Private chats that are missing until another device sends them again.
    pub damaged_chats: u32,
    pub network_names: Vec<NetworkNameDto>,
    pub routes: Vec<PeerRouteDto>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionOpenDto {
    pub session_id: u64,
    pub local_endpoint: String,
    pub member_id_hex: String,
    pub device_id_hex: String,
    pub network_id_hex: String,
    pub service_signer_hex: String,
    pub default_chat_id_hex: String,
}

#[frb(sync)]
pub fn handshake_ping(message: String) -> String {
    format!("lalia-v2: {message}")
}

/// Reopen a profile that has joined a network. Works offline.
pub fn open_local_session(data_dir: String, local_only: bool) -> Result<SessionOpenDto, ApiError> {
    Profile::inspect(data_dir.into())?.reopen(local_only)
}

/// Whether an error says that another Lalia has the profile open. Then the app
/// waits with [`wait_for_profile`] and tries again. The app has every error as
/// its sentence, so only this side knows which one it is.
#[frb(sync)]
pub fn is_profile_in_use(message: String) -> bool {
    message == ApiError::ProfileInUse.to_string()
}

/// Whether an error says that a newer Lalia wrote the profile. Then an older
/// program is no way out, and this one only ends.
#[frb(sync)]
pub fn is_newer_profile(message: String) -> bool {
    message == ApiError::NewerProfile.to_string()
}

/// What a start of the app finds in a profile folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartStateDto {
    Open,
    /// The app offers to join a network.
    NotJoined,
    /// The keys are here, the database is not. The sign-in brings both back
    /// together with the newest roster.
    DatabaseLost,
    /// The database cannot be trusted. After [`go_on_without_database`] the
    /// state is `DatabaseLost`.
    DatabaseUnreadable,
    /// The same, but no service can give this profile the newest roster, so
    /// only a copy of the database helps.
    FounderUnreadable,
    /// The keys of this device are damaged or gone, and nobody else has them.
    /// The database needs them, so it is of no use without.
    IdentityUnreadable,
}

/// Only `Open` has a session.
pub struct StartDto {
    pub state: StartStateDto,
    pub session: Option<SessionOpenDto>,
}

/// As `open_local_session`, for a start that goes on without an open profile.
pub fn start_session(data_dir: String, local_only: bool) -> Result<StartDto, ApiError> {
    started(open_local_session(data_dir, local_only))
}

/// Only after the person chose this. The database goes into a dated folder in
/// the profile, and nothing is deleted.
pub fn go_on_without_database(data_dir: String) -> Result<StartDto, ApiError> {
    started(Profile::go_on(data_dir.into()))
}

fn started(opened: Result<SessionOpenDto, ApiError>) -> Result<StartDto, ApiError> {
    let (state, session) = match opened {
        Ok(session) => (StartStateDto::Open, Some(session)),
        Err(ApiError::ProfileNotJoined) => (StartStateDto::NotJoined, None),
        Err(ApiError::DatabaseLost) => (StartStateDto::DatabaseLost, None),
        Err(ApiError::Damaged { way_back: true }) => (StartStateDto::DatabaseUnreadable, None),
        Err(ApiError::Damaged { way_back: false }) => (StartStateDto::FounderUnreadable, None),
        Err(ApiError::InvalidIdentity) => (StartStateDto::IdentityUnreadable, None),
        Err(e) => return Err(e),
    };
    Ok(StartDto { state, session })
}

/// Found a network with this device as its only member.
pub fn create_profile(
    data_dir: String,
    member_name: String,
    local_only: bool,
) -> Result<SessionOpenDto, ApiError> {
    profile::check_name(&member_name)?;
    Profile::inspect(data_dir.into())?.create(member_name, local_only)
}

/// Save this device's keys, then ask to be admitted to the network of `join`.
/// A replacement device names the member it belongs to.
pub fn prepare_join(
    data_dir: String,
    member_name: String,
    existing_member_id_hex: Option<String>,
    join: Join,
) -> Result<JoinRequest, ApiError> {
    profile::check_name(&member_name)?;
    Profile::inspect(data_dir.into())?.prepare(member_name, existing_member_id_hex, &join)
}

/// What the service at sign-in needs to let this folder's device in. Its keys
/// are saved first, so asking again after any fault asks for the same device.
/// Nothing if the folder holds another person, another network or something
/// that cannot be read: then it stays as it is, and the app takes another one.
pub fn prepare_sign_in(
    data_dir: String,
    member_name: String,
    member_id_hex: String,
    network_id_hex: String,
    service_signer_hex: String,
) -> Result<Option<Vec<u8>>, ApiError> {
    let member = MemberId::from_bytes(parse_hex32("member_id", &member_id_hex)?);
    let network = NetworkId::from_bytes(parse_hex32("network_id", &network_id_hex)?);
    let service = DeviceId::from_bytes(parse_hex32("service_signer", &service_signer_hex)?);
    match Profile::inspect(data_dir.into()) {
        Ok(profile) => profile.sign_in(member_name, member, network, service),
        Err(
            ApiError::InvalidIdentity
            | ApiError::Unreadable(_)
            | ApiError::IncompatibleStore(_)
            | ApiError::Damaged { .. },
        ) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Add a device to the signed roster and to every channel.
pub fn admit_member_device(session_id: u64, request: JoinRequest) -> Result<Join, ApiError> {
    let rt = get_session(session_id)?;
    let proof = parse_hex::<64>("enrollment_proof", &request.enrollment_proof_hex)?;
    let admit = Wish::Admit(Newcomer {
        member: MemberId::from_bytes(parse_hex32("member_id", &request.member_id_hex)?),
        name: (!request.member_name.trim().is_empty()).then_some(request.member_name),
        device: DeviceId::from_bytes(parse_hex32("device_id", &request.device_id_hex)?),
        key: X25519Public::from_bytes(parse_hex32("enc_pub", &request.enc_pub_hex)?),
        proof: DeviceEnrollmentProof {
            signature: proof.into(),
        },
    });
    let admit = rt.administer(Admin::Wish(Box::new(admit)));
    Ok(rt.join_offer(runtime().block_on(admit)?)?)
}

/// Export the exact committed signed envelope, including additive fields.
pub fn export_join(session_id: u64) -> Result<Join, ApiError> {
    let rt = get_session(session_id)?;
    Ok(rt.join_offer(rt.node.export_roster()?)?)
}

/// Bind a prepared device to its network, or offer a joined one a newer roster.
pub fn open_joined_session(
    data_dir: String,
    join: Join,
    local_only: bool,
) -> Result<SessionOpenDto, ApiError> {
    Profile::inspect(data_dir.into())?.join(&join, None, local_only)
}

/// The same with the answer of the sign-in service. `service_time_ms` is what
/// its clock said then. After a lost database it is needed.
pub fn open_signed_in_session(
    data_dir: String,
    join: Join,
    service_time_ms: Option<u64>,
    local_only: bool,
) -> Result<SessionOpenDto, ApiError> {
    Profile::inspect(data_dir.into())?.join(&join, service_time_ms, local_only)
}

fn get_session(session_id: u64) -> Result<Arc<SessionRuntime>, String> {
    sessions()
        .lock()
        .unwrap()
        .get(&session_id)
        .cloned()
        .ok_or_else(|| format!("unknown session {session_id}"))
}

/// What the app was given last.
#[frb(ignore)]
#[derive(Default)]
struct Reader {
    #[cfg(feature = "installed-extensions")]
    extension_views: BTreeMap<u64, u64>,
    /// Of the last frame, or 0 before the first.
    number: u64,
    history: BTreeMap<AudienceId, TimelineToken>,
    mention_history: u64,
    marks: (Option<(AudienceId, u64)>, u64),
    mention_marks: u64,
    #[cfg(feature = "installed-extensions")]
    extension_revision: u64,
    /// The show, state and file numbers that frame covers.
    covers: (u64, u64, u64),
    /// The last request for writers and the node's answers to it.
    writer_revisions: (u64, u64),
    writer_names: Vec<WriterNameDto>,
    files: Vec<FileDto>,
    #[cfg(windows)]
    kept_copy: Option<PathBuf>,
    reading: Vec<ReadingFileDto>,
    folders: FoldersDto,
    answers: folders::Answers,
    windows: BTreeMap<Address, WatchedWindow>,
    alerts: Alerts,
    #[cfg(feature = "highlight-trial")]
    highlight: Option<highlight::Trial>,
}

#[frb(ignore)]
struct WatchedWindow {
    /// From before the read, so a change during it causes another read.
    /// A failed window has none and is always read again.
    token: Option<TimelineToken>,
    /// Without its rows.
    window: WindowDto,
    rows: Vec<ItemRowDto>,
}

impl SessionRuntime {
    fn end(&self, ended: Ended) -> SessionEndDto {
        match ended {
            Ended::Fault => SessionEndDto::MustRestart,
            Ended::Unreadable if self.dev_roster_signer.is_some() => {
                SessionEndDto::FounderUnreadable
            }
            Ended::Unreadable => SessionEndDto::DatabaseUnreadable,
        }
    }

    /// The newest state, if the app does not have it yet.
    fn frame(
        &self,
        reader: &mut Reader,
        last_number: u64,
    ) -> Result<Option<SessionFrameDto>, Ended> {
        let show = self.show_tx.borrow().clone();
        // Any other number: a new program, or one that lost the last answer.
        let taken = last_number != 0 && last_number == reader.number;
        #[cfg(feature = "installed-extensions")]
        let unchanged = taken && reader.extension_revision == show.extension_revision;
        #[cfg(not(feature = "installed-extensions"))]
        let unchanged = taken;
        let files_number = *self.node.watch_files().borrow();
        let state_number = *self.node.watch_state().borrow();
        let names = self.node.watch_writer_names();
        if unchanged
            && reader.covers == (show.number, state_number, files_number)
            && reader.writer_revisions == (show.writer_number, *names.borrow())
        {
            return Ok(None);
        }
        let chats = show.windows.values();
        let shown: Vec<_> = chats
            .filter_map(|(_, parsed)| Some(parsed.as_ref().ok()?.chat))
            .collect();
        let mut channels = self.node.channels(&shown, |chat| {
            reader.alerts.ask(chat, show.looking_at.contains(&chat))
        })?;
        #[cfg(feature = "highlight-trial")]
        if let Some(trial) = &mut reader.highlight {
            trial.observe(&channels, &show);
        }
        let alerts = self.alerts(&mut reader.alerts, &mut channels, &show.looking_at);
        // The views of folders tell of their files, but not of a film that is
        // watched.
        let files = self.node.files(&shown).into_iter();
        let files = files.filter(|(row, _)| {
            row.key.feature != FeatureLabel::Folders || film_of(&row.key).is_some()
        });
        let files: Vec<_> = files
            .map(|(row, state)| file(row, state, &channels.directory))
            .collect();
        let same_files = taken && reader.files == files;
        let reading = self.node.reading_files().into_iter();
        let reading: Vec<_> = reading
            .map(|file| ReadingFileDto {
                number: file.number,
                done: file.done,
                size: file.size,
                may_have_place: file.may_have_place,
            })
            .collect();
        let same_reading = taken && reader.reading == reading;
        let folders = folders::view(&self.node);
        let answers = self.node.folder_answers();
        let same_folders = taken && reader.folders == folders;
        let same_answers = taken && folders::same(&reader.answers, &answers);
        let same = same_files && same_reading && same_folders && same_answers;
        // A late Cancel can have removed the row before the disk answers.
        // Show the location even if there is no further change to any row.
        #[cfg(windows)]
        let same = {
            let kept = self.node.kept_copy();
            let unchanged = reader.kept_copy == kept;
            if let Some(path) = &kept {
                channels.problem.get_or_insert_with(|| {
                    format!("Cancel could not remove the file at {}.", path.display())
                });
            }
            reader.kept_copy = kept;
            same && unchanged
        };
        let covers = (show.number, channels.revision, files_number);
        let read_names = |revisions| -> Result<_, Ended> {
            if taken && reader.writer_revisions == revisions {
                return Ok(None);
            }
            let names = self.node.writer_names(&show.writers)?;
            let answers: Vec<_> = show
                .writers
                .iter()
                .zip(names)
                .filter_map(|(id, answer)| {
                    let name = match answer {
                        WriterName::Pending => return None,
                        WriterName::Absent => None,
                        WriterName::Named(name) => Some(name),
                    };
                    Some(WriterNameDto {
                        writer: id.to_string(),
                        name,
                    })
                })
                .collect();
            Ok((!taken || answers != reader.writer_names).then_some(answers))
        };
        let mut writer_revisions = (show.writer_number, *names.borrow());
        let mut writer_names = read_names(writer_revisions)?;
        if unchanged
            && same
            && writer_names.is_none()
            && (reader.covers.0, reader.covers.1) == (covers.0, covers.1)
        {
            // Something moved that the app does not see, in another chat or
            // on the way to a device.
            reader.covers = covers;
            reader.writer_revisions = writer_revisions;
            return Ok(None);
        }
        let (windows, store_error) =
            self.windows(show.windows, &channels, &mut reader.windows, taken);
        #[cfg(feature = "installed-extensions")]
        let extension_runs = {
            reader.extension_revision = show.extension_revision;
            if !taken {
                reader.extension_views.clear();
            }
            let runs = extensions::observe(self, reader, show.number, &show.looking_at, &channels);
            reader.extension_views = runs.iter().map(|f| (f.instance, f.revision)).collect();
            runs
        };
        #[cfg(not(feature = "installed-extensions"))]
        let extension_runs = Vec::new();
        // The windows themselves can uncover damage and withdraw a name.
        let after = *names.borrow();
        if after != writer_revisions.1 {
            writer_revisions.1 = after;
            writer_names = read_names(writer_revisions)?;
        }
        reader.files.clone_from(&files);
        reader.reading.clone_from(&reading);
        reader.folders.clone_from(&folders);
        let before = taken.then_some(&reader.answers);
        let folder_views = folders::answers(&answers, before, &channels.directory);
        reader.answers = answers;
        reader.number += 1;
        if reader.history != channels.history {
            reader.history = std::mem::take(&mut channels.history);
            reader.mention_history = reader.number;
        }
        if reader.marks != channels.marks {
            reader.marks = channels.marks;
            reader.mention_marks = reader.number;
        }
        reader.covers = covers;
        reader.writer_revisions = writer_revisions;
        if let Some(names) = &writer_names {
            reader.writer_names.clone_from(names);
        }
        Ok(Some(SessionFrameDto {
            number: reader.number,
            extension_runs,
            show_number: show.number,
            state_rev: channels.revision,
            mention_history: reader.mention_history,
            mention_marks: reader.mention_marks,
            channels: self.build_channels_view(channels, store_error),
            windows,
            files: (!same_files).then_some(files),
            reading,
            writer_names,
            alerts,
            folders: (!same_folders).then_some(folders),
            folder_views,
        }))
    }
}

/// Why a session gives no more frames, although it was not closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEndDto {
    /// The program has a fault. Nothing more can be read or saved.
    MustRestart,
    /// As the states of a start with these names. The app closes the session
    /// and asks.
    DatabaseUnreadable,
    FounderUnreadable,
}

/// Wait until there is something newer than the frame `last_number`, 0 for
/// none, and answer with the newest state. The answer is empty once the
/// session has closed or a newer call has come. See the table in `app-layer.md`.
pub async fn next_frame(
    session_id: u64,
    last_number: u64,
) -> Result<Option<SessionFrameDto>, SessionEndDto> {
    let Ok(rt) = get_session(session_id) else {
        return Ok(None);
    };
    let mut call = 0;
    rt.calls.send_modify(|n| {
        *n += 1;
        call = *n;
    });
    // Before the first look, so that nothing is missed between the two.
    let mut calls = rt.calls.subscribe();
    let mut closed = rt.closed_tx.subscribe();
    let mut show = rt.show_tx.subscribe();
    let mut state = rt.node.watch_state();
    let mut files = rt.node.watch_files();
    let mut names = rt.node.watch_writer_names();
    let mut ended = rt.node.watch_ended();
    loop {
        {
            // A frame reads in many steps. None of them waits for the work
            // behind them, except the first for one piece of it.
            let _quiet = rt.node.pause_work().await;
            let mut reader = rt.reader.lock().unwrap();
            if *rt.closed_tx.borrow() || *rt.calls.borrow() != call {
                return Ok(None);
            }
            if let Some(ended) = rt.node.ended() {
                return Err(rt.end(ended));
            }
            let frame = AssertUnwindSafe(|| rt.frame(&mut reader, last_number));
            match std::panic::catch_unwind(frame) {
                Ok(Ok(Some(frame))) => return Ok(Some(frame)),
                Ok(Ok(None)) => {}
                Ok(Err(ended)) => return Err(rt.end(ended)),
                // The next change is read from scratch. Trying again at once
                // could panic for ever.
                Err(_) => reader.windows.clear(),
            }
        }
        let woken = tokio::select! {
            woken = calls.changed() => woken,
            woken = closed.changed() => woken,
            woken = show.changed() => woken,
            woken = state.changed() => woken,
            woken = files.changed() => woken,
            woken = names.changed() => woken,
            woken = ended.changed() => woken,
        };
        if woken.is_err() {
            return Ok(None);
        }
    }
}

/// V1 / W2: Declare the session's entire set of open windows tagged with a
/// monotonic `show_number`. Highest `show_number` wins atomically; late older calls are ignored.
/// An address that cannot be parsed fails alone.
/// `looking_at` has the chats that are visible in a focused window. Nothing in
/// them is announced.
pub fn show_windows(
    session_id: u64,
    show_number: u64,
    windows: Vec<WindowRequestDto>,
    looking_at: Vec<String>,
) -> Result<(), String> {
    let rt = get_session(session_id)?;
    let mut parsed = BTreeMap::new();
    // The app adds a window at the end when a chat is opened.
    let mut opened = Vec::new();
    for w in windows {
        let address = w.parse();
        if let Ok(Parsed { chat, .. }) = &address {
            opened.push(*chat);
        }
        let key = (w.chat_id_hex.clone(), w.feature, w.item.clone());
        parsed.insert(key, (w, address));
    }
    let looking_at: Vec<_> = (looking_at.iter())
        .filter_map(|chat| parse_hex32("chat_id", chat).ok())
        .map(AudienceId::from_bytes)
        .collect();
    let mut chats = looking_at.clone();
    chats.extend(opened.into_iter().rev());
    rt.show_tx.send_if_modified(|cur| {
        if show_number > cur.number {
            // Serialize the priority with the same winning show declaration.
            rt.node.show(chats);
            cur.number = show_number;
            cur.windows = parsed;
            cur.looking_at = looking_at.into_iter().collect();
            true
        } else {
            false
        }
    });
    Ok(())
}

/// Replace the set of writers whose names are needed on screen. Like
/// `show_windows`, the highest numbered call wins, also when the set is empty.
pub fn show_writer_names(session_id: u64, number: u64, writers: Vec<String>) -> Result<(), String> {
    let rt = get_session(session_id)?;
    let mut writers = writers
        .into_iter()
        .map(|id| search::writer_id(&id).map(|n| n.get()))
        .collect::<Result<Vec<_>, _>>()?;
    writers.sort_unstable();
    writers.dedup();
    rt.show_tx.send_if_modified(|show| {
        if number <= show.writer_number {
            return false;
        }
        show.writer_number = number;
        show.writers = writers;
        true
    });
    Ok(())
}

fn request_of<C>(chat: AudienceId, action_id: String, command: C) -> CommandRequest<C> {
    CommandRequest {
        chat,
        action_id,
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command,
    }
}

fn run<F: FeatureDef>(
    session_id: u64,
    chat_id_hex: &str,
    action_id: String,
    command: F::Command,
) -> Result<AnswerDto, ApiError>
where
    F::Command: Send + 'static,
    F::Refuse: crate::error::Reason + Send + 'static,
{
    run_on::<F>(
        session_id,
        chat_id_hex,
        action_id,
        None,
        command,
        Vec::new(),
    )
}

/// `base` is the `changed` of the row that the person saw. The files that wait
/// under the numbers `waiting` go with it.
fn run_on<F: FeatureDef>(
    session_id: u64,
    chat_id_hex: &str,
    action_id: String,
    base: Option<i64>,
    command: F::Command,
    waiting: Vec<u32>,
) -> Result<AnswerDto, ApiError>
where
    F::Command: Send + 'static,
    F::Refuse: crate::error::Reason + Send + 'static,
{
    let (rt, chat) = session_and_aud(session_id, "chat_id", chat_id_hex)?;
    let target = F::command_target(&command);
    let permanent = F::erase_post(&command).is_some();
    let request = CommandRequest {
        base_nr: base,
        ..request_of(chat, action_id, command)
    };
    let outcome = runtime()
        .block_on(rt.node.command_with::<F>(request, waiting))
        .map_err(|e| e.to_string())?;
    let (item, entry, nr) = match outcome {
        CommandOutcome::Done {
            device,
            event_id,
            nr,
            ..
        } => (
            Some(target.saved_item(device, event_id)),
            Some(message_id(MessageRef { device, event_id })),
            Some(nr),
        ),
        CommandOutcome::Refused(refusal) => {
            let changed = permanent
                && matches!(
                    refusal,
                    CommandRefusal::NotFound
                        | CommandRefusal::Deleted
                        | CommandRefusal::NoAccess
                        | CommandRefusal::NotOpenYet { .. }
                        | CommandRefusal::Feature(_)
                );
            let mut answer = refused(&rt, refusal);
            if changed {
                let (kind, reason) = refusal::changed_post();
                answer.refusal = Some(kind);
                answer.reason = reason;
            }
            return Ok(answer);
        }
    };
    Ok(AnswerDto {
        state_rev: *rt.node.watch_state().borrow(),
        item: item.map(hex::encode),
        entry,
        nr,
        refusal: None,
        reason: String::new(),
    })
}

fn refused<R: crate::error::Reason>(rt: &SessionRuntime, refusal: CommandRefusal<R>) -> AnswerDto {
    let (kind, reason) = refusal::command(&refusal);
    let item = match refusal {
        CommandRefusal::Conflict(item) => item,
        _ => None,
    };
    AnswerDto {
        state_rev: *rt.node.watch_state().borrow(),
        item: item.map(hex::encode),
        entry: None,
        nr: None,
        refusal: Some(kind),
        reason,
    }
}

pub fn do_send_post(
    session_id: u64,
    chat_id_hex: String,
    client_msg_id: String,
    text: String,
    reply_to_ui_id_hex: Option<String>,
    files: Vec<files::LookedFileDto>,
) -> Result<AnswerDto, ApiError> {
    let reply_to = reply_to_ui_id_hex
        .as_deref()
        .map(parse_message)
        .transpose()?;
    let (waiting, files) = files
        .into_iter()
        .map(|looked| (looked.file.number, looked.file.file))
        .unzip();
    let attachments = attachments(files)?;
    if attachments.is_some() {
        let ready = runtime().block_on(get_session(session_id)?.node.files_ready());
        ready.map_err(|e| e.to_string())?;
    }
    let command = {
        let names = get_session(session_id)?.node.directory()?;
        post_command(text, reply_to, attachments, Some(&names), None)
    };
    run_on::<ChatFeature>(
        session_id,
        &chat_id_hex,
        client_msg_id,
        None,
        command,
        waiting,
    )
}

/// Ask a question. With `several`, a person may take every choice.
pub fn do_send_poll(
    session_id: u64,
    chat_id_hex: String,
    client_msg_id: String,
    question: String,
    choices: Vec<String>,
    several: bool,
) -> Result<AnswerDto, ApiError> {
    let most = several.then(|| u32::try_from(choices.len()).unwrap_or(u32::MAX));
    let poll = Poll {
        choices: choices
            .into_iter()
            .map(|text| PollChoice { text })
            .collect(),
        most,
    };
    run::<ChatFeature>(session_id, &chat_id_hex, client_msg_id, {
        let names = get_session(session_id)?.node.directory()?;
        post_command(question, None, None, Some(&names), Some(poll))
    })
}

/// My whole vote: it replaces the one before, and no choices take it back.
pub fn do_vote(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    target_ui_id_hex: String,
    choices: Vec<u32>,
) -> Result<AnswerDto, ApiError> {
    let choices = choices.into_iter().try_fold(0, |vote, n| {
        let bit = 1u32.checked_shl(n);
        Ok::<_, String>(vote | bit.ok_or_else(|| format!("no choice {n}"))?)
    })?;
    run::<ChatFeature>(
        session_id,
        &chat_id_hex,
        op_id,
        ChatCommand::Vote {
            target: parse_message(&target_ui_id_hex)?,
            choices,
        },
    )
}

/// Close my poll, or open it again.
pub fn do_close_poll(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    target_ui_id_hex: String,
    closed: bool,
) -> Result<AnswerDto, ApiError> {
    run::<ChatFeature>(
        session_id,
        &chat_id_hex,
        op_id,
        ChatCommand::Close {
            target: parse_message(&target_ui_id_hex)?,
            closed,
        },
    )
}

/// `base_fp_hex` is the SHA-256 of the text that the person saw. If the message
/// says something else by now, nothing is saved.
pub fn do_edit_post(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    target_ui_id_hex: String,
    text: String,
    base_fp_hex: Option<String>,
) -> Result<AnswerDto, ApiError> {
    let base = (base_fp_hex.as_deref())
        .map(|hex| parse_hex32("base_fp", hex))
        .transpose()?;
    let target = parse_message(&target_ui_id_hex)?;
    let names = get_session(session_id)?.node.directory()?;
    run::<ChatFeature>(
        session_id,
        &chat_id_hex,
        op_id,
        edit_command(target, text, base, Some(&names)),
    )
}

pub fn do_withdraw_post(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    target_ui_id_hex: String,
    for_good: bool,
) -> Result<AnswerDto, ApiError> {
    run::<ChatFeature>(
        session_id,
        &chat_id_hex,
        op_id,
        ChatCommand::Delete {
            target: parse_message(&target_ui_id_hex)?,
            for_good,
        },
    )
}

pub fn do_set_reaction(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    target_ui_id_hex: String,
    emoji: String,
    present: bool,
) -> Result<AnswerDto, ApiError> {
    let desired = if present {
        ReactionState::Present
    } else {
        ReactionState::Absent
    };
    run::<ChatFeature>(
        session_id,
        &chat_id_hex,
        op_id,
        ChatCommand::React {
            target: parse_message(&target_ui_id_hex)?,
            emoji,
            desired,
        },
    )
}

pub fn do_new_note(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    text: String,
) -> Result<AnswerDto, ApiError> {
    run::<NotesFeature>(session_id, &chat_id_hex, op_id, NoteCommand::New { text })
}

/// Take out `out` characters at `at` and put `text` there, in the text of
/// the row whose `changed` was `base`, together with the person's own
/// `entries` since then. Numbers count Unicode scalar values.
#[allow(clippy::too_many_arguments)]
pub fn do_edit_note(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    note_hex: String,
    base: i64,
    entries: Vec<String>,
    at: u32,
    out: u32,
    text: String,
) -> Result<AnswerDto, ApiError> {
    let entries = entries.iter().map(|id| parse_message(id));
    let command = NoteCommand::Edit {
        note: parse_message(&note_hex)?,
        entries: entries.collect::<Result<_, _>>()?,
        at,
        out,
        text,
    };
    run_on::<NotesFeature>(
        session_id,
        &chat_id_hex,
        op_id,
        Some(base),
        command,
        Vec::new(),
    )
}

/// Delete a note, or restore it.
pub fn do_set_note_deleted(
    session_id: u64,
    chat_id_hex: String,
    op_id: String,
    note_hex: String,
    deleted: bool,
) -> Result<AnswerDto, ApiError> {
    let note = parse_message(&note_hex)?;
    let command = if deleted {
        NoteCommand::Delete { note }
    } else {
        NoteCommand::Restore { note }
    };
    run::<NotesFeature>(session_id, &chat_id_hex, op_id, command)
}

/// Settings of a chat live in the member's own Personal chat.
/// The person saw the chat up to the row at this place, also if it cannot be
/// shown, in a window with this `arrival`.
/// Each writer whose mark rises gets one entry.
pub fn do_mark_read(
    session_id: u64,
    personal_chat_id_hex: String,
    chat_id_hex: String,
    op_id: String,
    at: String,
    arrival: i64,
) -> Result<AnswerDto, ApiError> {
    let (rt, chat) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    let end = parse_place(&at).ok_or_else(|| format!("invalid place: {at}"))?;
    let risen = match rt.node.read_marks(chat, &end, arrival)? {
        Ok(risen) => risen,
        Err(refusal) => return Ok(refused(&rt, refusal)),
    };
    let mut answer = AnswerDto {
        state_rev: *rt.node.watch_state().borrow(),
        item: None,
        entry: None,
        nr: None,
        refusal: None,
        reason: String::new(),
    };
    for (device, count) in risen {
        answer = run::<PersonalFeature>(
            session_id,
            &personal_chat_id_hex,
            format!("{op_id}/{}", hex::encode(device.as_bytes())),
            PersonalCommand::MarkRead(chat, device, count),
        )?;
        if answer.refusal.is_some() {
            break;
        }
    }
    Ok(answer)
}

pub fn do_set_dim(
    session_id: u64,
    personal_chat_id_hex: String,
    chat_id_hex: String,
    op_id: String,
    on: bool,
) -> Result<AnswerDto, ApiError> {
    let chat = AudienceId::from_bytes(parse_hex32("chat_id", &chat_id_hex)?);
    let command = PersonalCommand::SetDim(chat, on);
    run::<PersonalFeature>(session_id, &personal_chat_id_hex, op_id, command)
}

/// The person's own choice for a chat, or none any more. Without a chat it
/// is the one for channels that have none.
pub fn do_set_alert(
    session_id: u64,
    personal_chat_id_hex: String,
    chat_id_hex: Option<String>,
    op_id: String,
    level: Option<AlertLevelDto>,
) -> Result<AnswerDto, ApiError> {
    let chat = chat_id_hex.as_ref().unwrap_or(&personal_chat_id_hex);
    let chat = AudienceId::from_bytes(parse_hex32("chat_id", chat)?);
    let command = PersonalCommand::SetAlert(chat, level.map(Into::into));
    run::<PersonalFeature>(session_id, &personal_chat_id_hex, op_id, command)
}

/// The unsent texts of one chat replace the ones before, in this order.
/// They stay on this device.
pub fn do_save_drafts(
    session_id: u64,
    chat_id_hex: String,
    drafts: Vec<DraftDto>,
) -> Result<(), String> {
    let (rt, chat) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    let drafts = drafts
        .into_iter()
        .map(|d| {
            let item = (!d.item_hex.is_empty())
                .then(|| parse_message(&d.item_hex))
                .transpose()?;
            let base_fp = hex::decode(&d.base_fp_hex).map_err(|e| format!("base_fp_hex: {e}"))?;
            let command = match item {
                Some(target) if !base_fp.is_empty() => {
                    edit_command(target, d.text.clone(), None, None)
                }
                reply_to => {
                    post_command(d.text.clone(), reply_to, attachments(d.files)?, None, None)
                }
            };
            let draft = DraftRecord {
                feature: FeatureLabel::Chat,
                chat,
                item: ChatFeature::command_target(&command).item_bytes().to_vec(),
                action_id: d.action_id.clone(),
                text: d.text,
                base_nr: 0,
                base_fp,
            };
            Ok((draft, request_of(chat, d.action_id, command)))
        })
        .collect::<Result<_, String>>()?;
    runtime()
        .block_on(rt.node.save_drafts::<ChatFeature>(chat, drafts))
        .map_err(|e| e.to_string())
}

/// The words of a chat's notes that are not saved. A note can have more
/// than one draft. The app alone knows what is in its text. Its ID is never
/// that of an action, so only the next call of this function removes it.
pub fn do_save_note_drafts(
    session_id: u64,
    chat_id_hex: String,
    drafts: Vec<DraftDto>,
) -> Result<(), String> {
    let (rt, chat) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    let drafts = drafts.into_iter().map(|d| {
        let item = hex::decode(&d.item_hex).map_err(|e| format!("item_hex: {e}"))?;
        let draft = DraftRecord {
            feature: FeatureLabel::Notes,
            chat,
            item,
            action_id: d.action_id.clone(),
            text: d.text.clone(),
            base_nr: 0,
            base_fp: Vec::new(),
        };
        // Only its action ID counts here: it says if the draft was sent.
        let command = NoteCommand::New { text: d.text };
        Ok((draft, request_of(chat, d.action_id, command)))
    });
    let drafts = drafts.collect::<Result<_, String>>()?;
    runtime()
        .block_on(rt.node.save_drafts::<NotesFeature>(chat, drafts))
        .map_err(|e| e.to_string())
}

pub fn do_load_drafts(session_id: u64) -> Result<Vec<DraftDto>, String> {
    load_drafts(session_id, FeatureLabel::Chat)
}

pub fn do_load_note_drafts(session_id: u64) -> Result<Vec<DraftDto>, String> {
    load_drafts(session_id, FeatureLabel::Notes)
}

fn load_drafts(session_id: u64, feature: FeatureLabel) -> Result<Vec<DraftDto>, String> {
    let drafts = get_session(session_id)?
        .node
        .load_drafts(feature)
        .map_err(|e| e.to_string())?;
    Ok(drafts
        .into_iter()
        .map(|d| DraftDto {
            chat_id_hex: hex::encode(d.chat.as_bytes()),
            item_hex: hex::encode(d.item),
            action_id: d.action_id,
            text: d.text,
            base_fp_hex: hex::encode(d.base_fp),
            files: Vec::new(),
        })
        .collect())
}

/// Ask again after a newer roster: the question is about the one that this
/// device has. The target is a device or a member. `seen` counts only for
/// `MakeAdmin`: the confirmed devices of the person that the question showed.
/// If they are others now, the answer is `other_devices`.
pub fn ask_network(
    session_id: u64,
    ask: NetworkAskDto,
    target_hex: String,
    seen: Vec<String>,
) -> Result<AskedDto, ApiError> {
    let target = || parse_hex32("target", &target_hex);
    let device = || target().map(DeviceId::from_bytes);
    let member = || target().map(MemberId::from_bytes);
    let ask = match ask {
        NetworkAskDto::Read => Ask::Read,
        NetworkAskDto::ApproveDevice => Ask::Approve(device()?),
        NetworkAskDto::RemoveDevice => {
            Ask::Change(NetworkChange::RemoveDevice { device: device()? })
        }
        NetworkAskDto::RemoveMember => Ask::Change(NetworkChange::Remove { member: member()? }),
        NetworkAskDto::LetIn => Ask::Change(NetworkChange::LetIn { member: member()? }),
        NetworkAskDto::MakeAdmin => {
            let seen = seen.iter().map(|d| parse_hex32("seen", d));
            let seen = seen.map(|d| d.map(DeviceId::from_bytes));
            Ask::MakeAdmin(member()?, seen.collect::<Result<_, _>>()?)
        }
        NetworkAskDto::RemoveAdmin => Ask::Change(NetworkChange::SetAdmin {
            member: member()?,
            admin: false,
        }),
    };
    get_session(session_id)?.ask(ask)
}

/// The roster that the service answered with. An older one changes nothing.
pub fn take_roster(session_id: u64, roster_cbor: Vec<u8>) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let envelope = SignedEnvelope::from_bytes(&roster_cbor)?;
    let change = runtime()
        .block_on(rt.node.apply_roster(envelope))
        .map_err(|e| ApiError::Other(e.to_string()))?;
    if let Change::Roster { effects, .. } = change {
        for effect in effects {
            if let RosterEffect::Rejected(reason) = effect {
                return Err(reason.into());
            }
        }
    }
    Ok(())
}

/// After the service has answered and its roster is taken, ask again: the answer
/// is then about that roster. It names the new channel, also when asked again. If the same
/// action made a channel of another name before, a refusal names that one.
pub fn do_create_channel(
    session_id: u64,
    action_id: String,
    name: String,
) -> Result<ChannelAskDto, ApiError> {
    let rt = get_session(session_id)?;
    let id = rt.channel_id(&action_id);
    rt.change_channel(id, ChannelChange::Create { id, name })
}

/// `from` is the name that the person saw. A newer one is not overwritten.
pub fn do_rename_channel(
    session_id: u64,
    chat_id_hex: String,
    from: String,
    to: String,
) -> Result<ChannelAskDto, ApiError> {
    let (rt, id) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    rt.change_channel(id, ChannelChange::Rename { id, from, to })
}

/// The channel and its messages stay. Only the app stops writing there.
pub fn do_archive_channel(
    session_id: u64,
    chat_id_hex: String,
    archived: bool,
) -> Result<ChannelAskDto, ApiError> {
    let (rt, id) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    rt.change_channel(id, ChannelChange::Archive { id, archived })
}

/// The app's own choices on this device. Only the app reads what is in them.
/// With `keep_old` the ones before stay in a place of their own.
pub fn do_save_app_settings(
    session_id: u64,
    settings: Vec<u8>,
    keep_old: bool,
) -> Result<(), String> {
    let rt = get_session(session_id)?;
    runtime()
        .block_on(rt.node.save_app_settings(settings, keep_old))
        .map_err(|e| e.to_string())
}

pub fn do_load_app_settings(session_id: u64) -> Result<Option<Vec<u8>>, String> {
    get_session(session_id)?
        .node
        .load_app_settings()
        .map_err(|e| e.to_string())
}

/// Create locally. Other participants receive the chat by Introduce.
pub fn do_create_dm(
    session_id: u64,
    member_ids_hex: Vec<String>,
) -> Result<DmCreatedDto, ApiError> {
    let rt = get_session(session_id)?;
    let mut participants = vec![rt.member_id];
    for hex_id in member_ids_hex {
        participants.push(MemberId::from_bytes(parse_hex32("member_id", &hex_id)?));
    }
    participants.sort_unstable();
    participants.dedup();
    let body = match participants.as_slice() {
        [] | [_] => return Err(ApiError::Dm(DmError::TooFewParticipants)),
        &[a, b] => DmBody::direct(rt.network_id, [a, b]),
        _ => DmBody::group(rt.network_id, participants, os_bytes()?),
    }
    .map_err(|e| {
        if let TrustError::Wire(error) = e {
            ApiError::from(error)
        } else {
            ApiError::Other(format!("invalid private chat: {e:?}"))
        }
    })?;
    let id = body.id();
    let change =
        runtime()
            .block_on(rt.node.create_dm(body))
            .map_err(|e| match e.downcast::<DmError>() {
                Ok(reason) => ApiError::Dm(reason),
                Err(error) => ApiError::Other(error.to_string()),
            })?;
    Ok(DmCreatedDto {
        dm_id_hex: hex::encode(id.as_bytes()),
        reused: matches!(change, Change::Unchanged),
    })
}

/// A group member can leave once. Use the same action on every attempt,
/// including after a restart. Lookup of its receipt precedes access checks.
pub fn do_leave_dm(session_id: u64, dm_id_hex: String) -> Result<DmLeftDto, ApiError> {
    let rt = get_session(session_id)?;
    let dm_id = AudienceId::from_bytes(parse_hex32("dm_id", &dm_id_hex)?);
    if dm_id.is_direct_dm_id() {
        return Err(ApiError::Dm(DmError::DirectDmCannotBeLeft));
    }
    let request = lalia_node::sync::app::leave_request(dm_id, rt.member_id);
    let receipt = runtime()
        .block_on(rt.node.leave(dm_id, request))
        .map_err(|e| e.to_string())?;
    Ok(DmLeftDto {
        record_id_hex: hex::encode(receipt.id.as_bytes()),
        unconfirmed_at_leave: receipt.unconfirmed,
    })
}

/// Internal provider-parameterized FIDO2 enrollment helper (F1/F2/F4/F9):
/// - Checks device activity, roster signer availability, and non-empty
///   PIN BEFORE touching the hardware key!
/// - Uses a fresh random 32-byte `user_id` per enrollment so re-enrolling never overwrites an
///   existing resident credential on the same hardware key.
#[frb(ignore)]
pub fn do_enroll_fido2_reader_with_provider(
    session_id: u64,
    rp_id: Option<String>,
    pin: String,
    provider: &dyn Fido2Provider,
) -> Result<Fido2EnrolledDto, ApiError> {
    let rt = get_session(session_id)?;
    let rp = rp_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FIDO2_RP_ID.to_owned());
    check_fido2_enroll_eligibility(
        rt.node
            .active_principal(rt.member_id)
            .map_err(|e| e.to_string())?,
        rt.dev_roster_signer.is_some(),
        !pin.is_empty(),
    )
    .map_err(ApiError::Enrollment)?;

    runtime().block_on(rt.preflight_reader())?;
    let user = os_bytes()?;
    let salt = derive_fido2_salt(rt.network_id, rt.member_id);
    let hmac_secret = provider
        .enroll_resident_hmac_secret(&rp, &user, &salt, &pin)
        .map_err(ApiError::Provider)?;
    drop(pin);
    let reader_pub =
        derive_fido2_reader_secret(rt.network_id, rt.member_id, &hmac_secret).public_key();
    drop(hmac_secret);
    let reader_device = derive_fido2_reader_device_id(rt.network_id, rt.member_id, reader_pub);
    let roster_cbor = runtime()
        .block_on(rt.enroll_reader(reader_pub))
        .map_err(|error| ApiError::ReaderEnrolled {
            user,
            reader_device,
            reason: Box::new(error),
        })?;

    Ok(Fido2EnrolledDto {
        reader_device_hex: hex::encode(reader_device.as_bytes()),
        roster_cbor,
    })
}

/// Doc 4 FIDO2 enrollment via `libfido2` (secret material NEVER crosses FRB).
pub async fn do_enroll_fido2_reader(
    session_id: u64,
    rp_id: Option<String>,
    pin: String,
) -> Result<Fido2EnrolledDto, ApiError> {
    #[cfg(feature = "libfido2")]
    return runtime()
        .spawn_blocking(move || {
            do_enroll_fido2_reader_with_provider(
                session_id,
                rp_id,
                pin,
                &lalia_node::fido2::LibFido2Provider,
            )
        })
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(not(feature = "libfido2"))]
    {
        let _ = (session_id, rp_id, pin);
        Err(ApiError::Fido2Disabled)
    }
}

/// Reserve the foreground run before touch. The provider waits on the
/// calling thread, outside all locks and outside the writer.
#[frb(ignore)]
pub fn do_recover_dms_with_provider(
    session_id: u64,
    rp_id: Option<String>,
    pin: String,
    provider: &dyn Fido2Provider,
) -> Result<DmRecoveryReportDto, ApiError> {
    if pin.is_empty() {
        return Err(ApiError::Provider(ProviderError::PinRequired));
    }
    let rt = get_session(session_id)?;
    let rp = rp_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_FIDO2_RP_ID.to_owned());
    #[cfg(all(
        any(feature = "highlight-trial", feature = "desktop-extensions"),
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    let _extensions = rt.extensions.as_ref().map(|controls| controls.recovery());
    let run = rt
        .node
        .begin_recovery(rt.member_id, rt.closed_tx.subscribe())
        .map_err(ApiError::Recovery)?;
    let salt = derive_fido2_salt(rt.network_id, rt.member_id);
    let candidates = provider
        .assert_resident_hmac_secrets(&rp, &salt, &pin)
        .map_err(ApiError::Provider)?;
    drop(pin);
    let report = runtime()
        .block_on(run.recover(candidates))
        .map_err(ApiError::Recovery)?;
    let mut chats = Vec::with_capacity(report.chats.len());
    for (id, dm) in report.chats {
        chats.push(RecoveredDmDto {
            dm_id_hex: hex::encode(id.as_bytes()),
            installed: u64::try_from(dm.installed).map_err(|e| e.to_string())?,
            already_present: u64::try_from(dm.already_present).map_err(|e| e.to_string())?,
            unreadable_wrap: dm.unreadable_wrap,
        });
    }
    Ok(DmRecoveryReportDto {
        installed: chats.iter().map(|dm| dm.installed).sum(),
        already_present: chats.iter().map(|dm| dm.already_present).sum(),
        unavailable: chats
            .iter()
            .map(|dm| u64::from(dm.installed == 0 && dm.already_present == 0))
            .sum(),
        chats,
        recovery: match report.recovery {
            Recovery::NoHolder => RecoveryStatusDto::NoHolder,
            Recovery::Incomplete => RecoveryStatusDto::Incomplete,
            Recovery::Complete => RecoveryStatusDto::Complete,
        },
        stopped: match report.stopped {
            None => None,
            Some(DmRecoveryError::ReaderRevoked) => Some(RecoveryStopDto::ReaderRevoked),
            Some(DmRecoveryError::DeviceNotActive | DmRecoveryError::NotAMemberDevice) => {
                Some(RecoveryStopDto::DeviceRevoked)
            }
            Some(other) => return Err(ApiError::Recovery(other)),
        },
    })
}

/// Check the private chats here now. A later arrival needs another touch.
pub async fn do_recover_dms(
    session_id: u64,
    rp_id: Option<String>,
    pin: String,
) -> Result<DmRecoveryReportDto, ApiError> {
    #[cfg(feature = "libfido2")]
    return runtime()
        .spawn_blocking(move || {
            do_recover_dms_with_provider(
                session_id,
                rp_id,
                pin,
                &lalia_node::fido2::LibFido2Provider,
            )
        })
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(not(feature = "libfido2"))]
    {
        let _ = (session_id, rp_id, pin);
        Err(ApiError::Fido2Disabled)
    }
}

/// Confirm a waiting DM or Personal reader. The ordinary Share job supplies the wraps.
pub fn do_confirm_reader(
    session_id: u64,
    audience_id_hex: String,
    target_device_hex: String,
) -> Result<(), ApiError> {
    let (rt, chat) = session_and_aud(session_id, "audience_id", &audience_id_hex)?;
    let target = DeviceId::from_bytes(parse_hex32("target_device", &target_device_hex)?);
    match runtime()
        .block_on(rt.node.confirm_reader(chat, target))
        .map_err(|e| e.to_string())?
    {
        Confirmation::Saved | Confirmation::AlreadyReached => Ok(()),
        Confirmation::Refused => Err(ApiError::ReaderConfirmationRefused {
            audience: chat,
            reader: target,
        }),
    }
}

/// Appends warnings and panics to the file at `path`, without any text that
/// a person wrote (see `log.rs`).
#[frb(sync)]
pub fn start_log(path: String) -> Result<(), String> {
    crate::log::start(&path).map_err(|e| e.to_string())
}

/// Adds a line of the app to that file. After [`start_log`] every line goes
/// this way: two open files would write over each other.
#[frb(sync)]
pub fn log_line(text: String) {
    crate::log::line("app", &text);
}

/// Wait until no other Lalia has this profile open. Another one can be
/// faster, so opening can still be refused. The app cannot wait by itself: a
/// blocked thread of Dart keeps the whole process from ending, and a person
/// must be able to close the window.
pub async fn wait_for_profile(data_dir: String) -> Result<(), ApiError> {
    // The profile can belong to another session in this process. Its
    // close_session needs a bridge worker even on a single-core machine.
    runtime()
        .spawn_blocking(move || Profile::wait_until_free(data_dir.as_ref()))
        .await
        .map_err(|e| e.to_string())?
}

/// Save what was asked for and take no more. After this the process may end
/// at any moment; [`close_session`] still says goodbye to the network.
pub fn stop_session(session_id: u64) -> Result<(), String> {
    let Some(rt) = sessions().lock().unwrap().get(&session_id).cloned() else {
        return Ok(());
    };
    rt.closed_tx.send_replace(true);
    rt.subtitles.lock().unwrap().close();
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    rt.films.close();
    #[cfg(any(feature = "highlight-trial", feature = "desktop-extensions"))]
    shutdown_extensions(&rt);
    drop(rt.reader.lock());
    drop(rt.asked.lock());
    drop(rt.mentions.lock());
    drop(rt.badge.lock());
    runtime()
        .block_on(rt.node.stop())
        .map_err(|e| format!("{e:#}"))
}

pub fn close_session(session_id: u64) -> Result<(), String> {
    let Some(rt) = sessions().lock().unwrap().remove(&session_id) else {
        return Ok(());
    };
    // Retain closure even when a recovery caller has obtained the session
    // but has not yet subscribed to its close signal.
    rt.closed_tx.send_replace(true);
    rt.subtitles.lock().unwrap().close();
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    rt.films.close();
    #[cfg(any(feature = "highlight-trial", feature = "desktop-extensions"))]
    shutdown_extensions(&rt);
    // A frame or a search that is being read is finished first. None begins after it.
    drop(rt.reader.lock());
    // Closing waits here for a search, which has the database open on its own.
    // No test is red without this line.
    drop(rt.asked.lock());
    drop(rt.mentions.lock());
    drop(rt.badge.lock());
    let leaves_films = rt.leaves_films.lock().unwrap().take();
    runtime().block_on(async {
        if let Some(task) = leaves_films {
            // Else the database is still open when this answers. If the task
            // failed, it holds nothing any more, and the log has it.
            task.await.ok();
        }
        if rt.node.shutdown().await.is_err() {
            // A failed shutdown may retain the writer. Never let another
            // session reuse this process or expose profile data in the log.
            use std::io::Write;
            let status = match writeln!(std::io::stderr(), "Lalia: node shutdown failed; exiting") {
                Ok(()) => 1,
                Err(_) => 2,
            };
            std::process::exit(status);
        }
        Ok(())
    })
}

#[cfg(any(feature = "highlight-trial", feature = "desktop-extensions"))]
fn shutdown_extensions(rt: &SessionRuntime) {
    #[cfg(feature = "highlight-trial")]
    highlight::shutdown(rt);
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if let Some(controls) = &rt.extensions {
        controls.close();
        #[cfg(feature = "installed-extensions")]
        controls.runner.end();
        #[cfg(all(windows, feature = "installed-extensions"))]
        controls.home.close();
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
