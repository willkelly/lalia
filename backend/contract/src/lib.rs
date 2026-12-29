//! Leaf feature contract and value types for Lalia (`structure-gate.md` §1).
//!
//! Depends ONLY on `lalia-proto`. Defines `FeatureDef`, its pure fold helpers,
//! typed command/refusal/status/window/draft/damage value types, and type-erased
//! `FeatureOps` registered explicitly at `lalia-core` open time.

#![deny(
    unused_must_use,
    clippy::let_underscore_must_use,
    clippy::let_underscore_future,
    clippy::wildcard_enum_match_arm,
    clippy::todo,
    clippy::unimplemented,
    clippy::dbg_macro
)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::collections::BTreeMap;

use lalia_proto::chat::{AuthorId, Count, MAX_ORDER_TIMESTAMP_MS};
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, EntryRef, EventId, MemberId};
use lalia_proto::personal::AlertLevel;
use lalia_proto::sender_keys::CryptoError;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{RecordTooLarge, WireError};
use minicbor::{Decode, Encode};
use zeroize::Zeroizing;

/// Where an entry belongs (`core-tables.md` T3 & T4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemAim {
    Create,
    On(Vec<u8>),
    Slot(Vec<u8>),
    /// From a later version. It changes the item that it names, else it gets
    /// a row of its own. Its time is only a guess, unless `signed_time_ms`
    /// says that this version can read it.
    Newer {
        on: Option<Vec<u8>>,
        signed_time_ms: Option<i64>,
    },
    /// A kind that no version uses any more. It shows nothing.
    Retired,
    /// Malformed payload: NEVER folded into any item; gets its own T3 damage row keyed by `nr`.
    Damaged {
        signed_time_ms: Option<i64>,
    },
}

/// Outcome of classifying a live entry's payload for a registered feature (`core-tables.md` T3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AimOutcome {
    Item(Vec<u8>),
    Newer {
        signed_time_ms: Option<i64>,
    },
    Damaged {
        signed_time_ms: Option<i64>,
    },
    /// The feature panicked while it read the payload.
    Failed {
        signed_time_ms: Option<i64>,
    },
    /// Kept without a row: a retired kind, or a feature that is not registered.
    Nothing,
}

/// Compact CBOR metadata stored in `items.data` for an independent T3 damage row.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct DamageItemData {
    #[n(0)]
    pub nr: i64,
    #[n(1)]
    pub reason: String,
}

/// Typed per-chat status (`core-tables.md` T1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatStatus {
    Ready {
        version: u32,
    },
    Preparing {
        version: u32,
        next_nr: i64,
        done: u64,
        total: u64,
    },
    Stalled {
        version: u32,
        next_nr: i64,
        done: u64,
        total: u64,
        error: String,
    },
    Denied,
}

/// Typed unread count (`core-tables.md` T1): NEVER `Known(0)` when preparing/stalled/denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadCount {
    Known(u64),
    Unknown,
    None,
}

/// Failures while staging a local command, before any persistent change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageError {
    EntropyUnavailable,
    BlindPeer,
    Crypto(CryptoError),
    Wire(WireError),
}

impl From<WireError> for StageError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

impl From<CryptoError> for StageError {
    fn from(error: CryptoError) -> Self {
        Self::Crypto(error)
    }
}

impl std::fmt::Display for StageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EntropyUnavailable => f.write_str("OS randomness unavailable"),
            Self::BlindPeer => f.write_str("blind peer cannot author entries"),
            Self::Crypto(reason) => write!(f, "encryption failed: {reason:?}"),
            Self::Wire(reason) => reason.fmt(f),
        }
    }
}

impl<R> From<StageError> for CommandRefusal<R> {
    fn from(error: StageError) -> Self {
        if let StageError::Wire(WireError::RecordTooLarge(size))
        | StageError::Crypto(CryptoError::Wire(WireError::RecordTooLarge(size))) = error
        {
            Self::RecordTooLarge(size)
        } else {
            Self::Staging(error)
        }
    }
}

/// Typed command refusal (`core-tables.md` T2 + PINNED 14:45). Zero string matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandRefusal<R> {
    NoAccess,
    NotOpenYet {
        done: u64,
        total: u64,
    },
    NotFound,
    /// A permanent erase reached a restored store before the action.
    Deleted,
    StampOverflow,
    /// The action ID already saved other content, for this item if it is known.
    Conflict(Option<Vec<u8>>),
    FromFuture {
        base_nr: i64,
        max_nr: i64,
    },
    BaseGone {
        base_nr: i64,
    },
    FingerprintMismatch,
    Feature(R),
    RecordTooLarge(RecordTooLarge),
    Staging(StageError),
    StoreError(String),
    /// Nothing was saved, and nothing will be until the disk has room.
    DiskFull,
    /// The feature panicked. Nothing was signed or saved.
    Failed,
}

impl<R: std::fmt::Display> std::fmt::Display for CommandRefusal<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAccess => write!(f, "send denied (draft retained): no access"),
            Self::NotOpenYet { done, total } => {
                write!(f, "chat preparing ({done} of {total}, draft retained)")
            }
            Self::NotFound => write!(f, "target item not found"),
            Self::Deleted => write!(f, "deleted"),
            Self::StampOverflow => write!(f, "saved timestamp cannot advance"),
            Self::Conflict(_) => write!(f, "refusing to resend action_id with different content"),
            Self::FromFuture { base_nr, max_nr } => {
                write!(f, "base_nr {base_nr} exceeds max_nr {max_nr}")
            }
            Self::BaseGone { base_nr } => write!(f, "base_nr {base_nr} can no longer be rebuilt"),
            Self::FingerprintMismatch => write!(f, "base fingerprint mismatch"),
            Self::Feature(why) => write!(f, "{why}"),
            Self::RecordTooLarge(size) => size.fmt(f),
            Self::Staging(why) => write!(f, "cannot prepare command: {why}"),
            Self::StoreError(err) => write!(f, "store error: {err}"),
            Self::DiskFull => write!(f, "the disk is full"),
            Self::Failed => write!(f, "the feature failed on this command"),
        }
    }
}

/// Typed outcome of `command<F>` (`core-tables.md` T2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome<R> {
    Done {
        device: DeviceId,
        event_id: EventId,
        nr: i64,
        replayed: bool,
    },
    Refused(CommandRefusal<R>),
}

/// Target classification derived by `FeatureDef::command_target` so callers NEVER pass
/// inconsistent `needs_existing_item` / target / fingerprint fields (`S1`/`C11`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandTarget {
    /// Creates a new item (`needs_existing_item = false`; `draft_scope` is the draft `item` key).
    New { draft_scope: Vec<u8> },
    /// Creates a distinct item but needs a live, resolved parent.
    NewOn(Vec<u8>),
    /// Targets an existing item (`needs_existing_item = true`; core folds it into `now`).
    Existing(Vec<u8>),
    /// A member setting.
    Slot(Vec<u8>),
}

impl CommandTarget {
    pub fn item_bytes(&self) -> &[u8] {
        match self {
            Self::New { draft_scope } => draft_scope.as_slice(),
            Self::NewOn(k) | Self::Existing(k) | Self::Slot(k) => k.as_slice(),
        }
    }

    /// The item that the command acted on, once saved as this entry.
    pub fn saved_item(self, device: DeviceId, event: EventId) -> Vec<u8> {
        match self {
            Self::New { .. } | Self::NewOn(_) => default_item_key(device, event),
            Self::Existing(item) | Self::Slot(item) => item,
        }
    }

    pub fn needs_existing_item(&self) -> bool {
        matches!(self, Self::NewOn(_) | Self::Existing(_))
    }
}

/// Wire timestamps outside the representable range have no ordering value.
pub fn checked_stamp(stamp: i64) -> Option<i64> {
    (stamp <= MAX_ORDER_TIMESTAMP_MS).then_some(stamp)
}

/// A new item follows only places that are less than this ahead of its own clock.
pub const FOLLOW_LIMIT_MS: i64 = 86_400_000;

/// The year 3000. A device signs no later reading of its own clock, so that
/// it can still change its own writes after its clock stood at the end.
pub const CLOCK_CEILING_MS: i64 = 32_503_680_000_000;

/// The reading of the own clock that a command works with.
pub fn clock_reading(now: i64) -> i64 {
    now.min(CLOCK_CEILING_MS)
}

/// The first place that a new item ignores.
pub fn follow_limit(now: i64) -> i64 {
    clock_reading(now).saturating_add(FOLLOW_LIMIT_MS)
}

/// The count of a new item: how far its device is in the chat. It rises
/// with each one, also after a restore, because it follows the clock. It
/// travels inside the encryption, since a clock would tell a holder more
/// than the public hour does.
pub fn next_count(now: i64, last: i64) -> Option<i64> {
    checked_count(clock_reading(now).max(last.checked_add(1)?))
}

/// An item without a count in this range is shown, but is never unread.
pub fn checked_count(count: i64) -> Option<i64> {
    checked_stamp(count).filter(|&n| n > 0)
}

/// What a command's stamp has to respect besides the sender's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampRule {
    /// An import keeps its requested time, but never lies in the future.
    Import(i64),
    /// A new item lies above the highest place held below `follow_limit` in
    /// its chat and feature.
    Follow(Option<i64>),
    /// A replacement beats the latest write that it competes with.
    Beat(Option<i64>),
}

/// T2: the signed stamp of a write. Only the sender applies the limit, so
/// receivers cannot disagree at its border, and one absurd stamp can
/// neither drag a chat away nor stop new items. The ceiling cuts only the
/// own clock: what a rule adds to another stamp may lie above it.
pub fn command_stamp(now: i64, rule: StampRule) -> Option<i64> {
    let now = clock_reading(now);
    checked_stamp(match rule {
        StampRule::Import(requested) => now.min(requested),
        StampRule::Follow(Some(top)) => now.max(top.saturating_add(1).min(MAX_ORDER_TIMESTAMP_MS)),
        StampRule::Beat(Some(winner)) => now.max(winner.checked_add(1)?),
        StampRule::Follow(None) | StampRule::Beat(None) => now,
    })
}

/// Generic command input for ONE shared `command<F>` route (`S1`/`C11`).
/// Operation, target, `needs_existing_item`, and request fingerprint are ALL derived by the core
/// from `F` so callers cannot supply inconsistent metadata.
#[derive(Debug, Clone)]
pub struct CommandRequest<C> {
    pub chat: AudienceId,
    pub action_id: String,
    pub base_nr: Option<i64>,
    pub base_fingerprint: Option<[u8; 32]>,
    pub explicit_event_id: Option<EventId>,
    pub command: C,
}

/// A place in the order of a chat, as the store sorts it. Where the lines for
/// damaged entries stand is told apart, so none meets a message of its time.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WindowCursor {
    pub place: i64,
    pub damage: bool,
    /// Orders what has the same place. Only the store makes it.
    pub tie: Vec<u8>,
}

impl WindowCursor {
    /// For whoever only carries it. It stays good when its row is gone. The
    /// first byte says how the rest is made.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![1];
        bytes.extend(self.place.to_be_bytes());
        bytes.push(self.damage.into());
        bytes.extend(&self.tie);
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (place, rest) = bytes.strip_prefix(&[1])?.split_first_chunk()?;
        let (damage, tie) = match rest.split_first()? {
            (0, tie) => (false, tie),
            (1, tie) => (true, tie),
            _ => return None,
        };
        Some(Self {
            place: i64::from_be_bytes(*place),
            damage,
            tie: tie.to_vec(),
        })
    }
}

/// Which rows a page has. In each the oldest row comes first.
#[derive(Debug, Clone, Copy)]
pub enum WindowPart<'a> {
    Newest,
    Before(&'a WindowCursor),
    /// With the row that stands there.
    From(&'a WindowCursor),
}

/// One row returned by the ONE shared `window<F>` route (`S1`/`C11`, `core-tables.md` T1/T3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowRow {
    Item {
        item_key: Vec<u8>,
        /// The signed stamp that orders the item, equal on every device.
        place: i64,
        view: ItemRowView,
        /// Of the entry that made the item, or that set the slot.
        author: Option<AuthorId>,
        entry: Option<(DeviceId, EventId)>,
        client_id: Option<String>,
        /// Only a verified primary read can confirm delivery of a local entry.
        delivered: bool,
        /// A verified, unprotected Chat post of this member.
        can_erase: bool,
        /// Winning entry and whether it names me, if it replaces the original recipients.
        recipients: Option<(i64, bool)>,
        /// Signed names of the text on display, including on my own messages.
        mentioned: Option<Vec<MemberId>>,
    },
    /// An entry or an item that cannot be shown. It never counts as unread.
    NotShown {
        /// Can repeat in a page. Only `entry` identifies the row.
        nr: i64,
        /// Absent only if the store was altered.
        entry: Option<(DeviceId, EventId)>,
        /// Empty for an entry that names no item.
        item_key: Vec<u8>,
        place: i64,
        why: NotShown,
        /// For the log and the details. Nothing may depend on this text.
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotShown {
    /// This device has wrong bytes.
    Damaged,
    /// Only a later version knows what it is.
    Newer,
    /// The feature panicked. A newer version of it can show the row.
    Failed,
}

impl NotShown {
    pub const fn status(self) -> ItemStatus {
        match self {
            Self::Damaged => ItemStatus::Damaged,
            Self::Newer => ItemStatus::Newer,
            Self::Failed => ItemStatus::Failed,
        }
    }
}

/// Bounded page returned by the ONE shared `window<F>` route (`limit <= 50`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowPage {
    pub status: ChatStatus,
    pub rows: Vec<WindowRow>,
    /// Where each row stands. A row does not say it itself.
    pub places: Vec<WindowCursor>,
    /// On the side to which the page was read.
    pub has_more: bool,
    /// The oldest row of the page, if there are more before it.
    pub older_cursor: Option<WindowCursor>,
    /// The first row after the page. Only a page read `From` a place has it.
    pub newer_cursor: Option<WindowCursor>,
    /// The latest entry number of the store when these rows were read. What
    /// a reader saw in this window arrived no later.
    pub arrival: i64,
}

/// Typed read error returned by `window<F>`. `StoreIntegrity`: some items do not
/// match their signed entries, so the page is refused and none of it is shown.
/// The node then has the entries sent again or rebuilds the view. An item that a
/// rebuild cannot cure is a `WindowRow::NotShown` (`core-tables.md` T1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowReadError {
    StoreIntegrity(Vec<StoreDamageRow>),
    Store(String),
}

impl std::fmt::Display for WindowReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StoreIntegrity(rows) => {
                write!(
                    f,
                    "local store integrity check failed ({} damaged row(s))",
                    rows.len()
                )
            }
            Self::Store(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for WindowReadError {}

/// Generic post-admission entry input for ONE shared `receive_accepted<F>` route (`S1`/`C11`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedInput {
    pub chat: AudienceId,
    pub device: DeviceId,
    pub event_id: EventId,
    pub author: AuthorId,
    pub signed_time_ms: Option<i64>,
    pub payload: Vec<u8>,
}

/// Persisted draft record (`core-tables.md` T2 DRAFT).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftRecord {
    pub feature: FeatureLabel,
    pub chat: AudienceId,
    pub item: Vec<u8>,
    pub action_id: String,
    pub text: String,
    pub base_nr: i64,
    pub base_fp: Vec<u8>,
}

/// Store-level damage row for untrusted `(chat, nr)` entries (`core-tables.md` T3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreDamageRow {
    pub chat_raw: Vec<u8>,
    pub nr: i64,
    pub device_raw: Vec<u8>,
    pub event_raw: Vec<u8>,
    pub reason: String,
}

/// Who may author a given payload (`core-items.md` §2 `who`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteWho {
    Anyone,
    Creator,
}

/// A declaration that these signed-order extrema suffice to reproduce the
/// full fold. Roles are numbered by position; a boundary refers to an
/// earlier role. Identity is the Create with the default device/event key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reduction {
    Identity,
    First(WriteWho),
    LastBefore {
        role: usize,
        who: WriteWho,
    },
    /// One winner per (author, feature-defined group).
    LastPerGroup,
}

impl Reduction {
    pub const fn who(self) -> WriteWho {
        match self {
            Self::Identity | Self::LastPerGroup => WriteWho::Anyone,
            Self::First(who) | Self::LastBefore { who, .. } => who,
        }
    }
}

/// The feature assigns each ordinary item entry to one declared role.
pub struct Rank {
    pub role: usize,
    pub group: Vec<u8>,
}

pub struct ReductionPlan<T> {
    pub roles: &'static [Reduction],
    pub role: fn(&T) -> usize,
    /// Invoked only for LastPerGroup. The author prefix is implicit.
    pub group: fn(&T) -> &[u8],
}

impl<T> ReductionPlan<T> {
    const fn validate(&self) {
        assert!(!self.roles.is_empty(), "empty reduction plan");
        let mut identity = false;
        let mut needs_creator = false;
        let mut i = 0;
        while i < self.roles.len() {
            let rule = self.roles[i];
            needs_creator |= matches!(rule.who(), WriteWho::Creator);
            match rule {
                Reduction::Identity => {
                    assert!(!identity, "duplicate identity");
                    identity = true;
                }
                Reduction::LastBefore { role, .. } => {
                    assert!(role < i, "forward reduction boundary");
                    assert!(
                        matches!(
                            self.roles[role],
                            Reduction::First(_) | Reduction::LastBefore { .. }
                        ),
                        "boundary must select a single ordered row"
                    );
                }
                Reduction::First(_) | Reduction::LastPerGroup => {}
            }
            // OPEN: where anyone may write the last version, a stamp at the
            // maximum stops everybody. Such a feature needs its own rule.
            assert!(
                matches!(rule, Reduction::Identity | Reduction::LastPerGroup)
                    || matches!(rule.who(), WriteWho::Creator),
                "shared single winner without a rule for its stamps"
            );
            i += 1;
        }
        assert!(identity || !needs_creator, "creator role requires identity");
    }
}

/// Persisted `items.status` discriminant (`core-items.md` §2 `show`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum ItemStatus {
    Shown = 0,
    Deleted = 2,
    Damaged = 3,
    /// An entry of a later version, with a row like a damaged one.
    Newer = 4,
    Failed = 5,
}

impl ItemStatus {
    pub fn from_i64(v: i64) -> Option<Self> {
        match v {
            0 => Some(Self::Shown),
            2 => Some(Self::Deleted),
            3 => Some(Self::Damaged),
            4 => Some(Self::Newer),
            5 => Some(Self::Failed),
            _ => None,
        }
    }
}

/// One decoded, live, authorized entry fed to `FeatureDef::start` / `FeatureDef::add`.
#[derive(Debug, Clone, Copy)]
pub struct ItemEntry<'a, T = ()> {
    pub device: DeviceId,
    pub event_id: EventId,
    pub author: AuthorId,
    pub stamp_ms: i64,
    pub nr: i64,
    pub payload: &'a [u8],
    pub decoded: T,
}

/// Raw row loaded from `entries` for one `(chat, feature, item)` before core filtering.
/// Includes departure marks (`mark != 0`) and preserves corrupt authors (`author == None`)
/// so the core always computes `changed = MAX(nr)` and surfaces damaged rows visibly.
#[derive(Debug, Clone, Copy)]
pub struct RawEntryRow<'a> {
    pub device: DeviceId,
    pub event_id: EventId,
    pub author: Option<AuthorId>,
    pub stamp_ms: i64,
    pub nr: i64,
    pub mark: bool,
    pub payload: &'a [u8],
}

/// Pure materialized row output of `FeatureDef::show` (`core-items.md` §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRowView {
    pub status: ItemStatus,
    /// Places the item: the signed stamp of the entry that the row names.
    /// The core sets it, whatever `show` says.
    pub stamp: i64,
    /// The time shown to people. Order never depends on it.
    pub time: i64,
    pub after: Option<Vec<u8>>,
    /// `0` if this item can never be unread; otherwise the `nr` of its Create.
    /// The core sets it to `0` while no Create is here.
    pub unread: i64,
    /// The checked count of the Create's device. Read marks compare it, so
    /// it is present exactly when `unread` is not 0.
    pub count: Option<i64>,
    /// Highest `nr` across ALL valid `entries` rows for this item (marks included).
    pub changed: i64,
    /// Small CBOR metadata (`items.data`); never carries large note bodies.
    pub data: Vec<u8>,
    /// Optional searchable body text stored in `item_texts(row, text)`.
    pub text: Option<String>,
}

/// Actor metadata passed to `FeatureDef::decide`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandActor {
    pub author: AuthorId,
    pub device: DeviceId,
    pub event_key: EventKey,
    pub action_id: String,
}

/// Inputs resolved in the same transaction as the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandContext<'a> {
    pub actor: &'a CommandActor,
    /// Live payloads in the order requested by `command_originals`.
    pub originals: Vec<Vec<u8>>,
    pub stamp_ms: i64,
    /// The sender's own clock, or the requested time of an import.
    pub sent_ms: i64,
    /// The next count of the device in this chat, for a new item only.
    pub count: Option<Count>,
}

/// An item's contribution to a different chat's summary.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub enum SummaryEffect {
    #[n(0)]
    /// The member has seen what the device made up to this count.
    ReadUpTo(#[n(0)] AudienceId, #[n(1)] DeviceId, #[n(2)] i64),
    #[n(1)]
    Dim(#[n(0)] AudienceId, #[n(1)] bool),
    #[n(2)]
    Alert(#[n(0)] AudienceId, #[n(1)] Option<AlertLevel>),
}

impl SummaryEffect {
    pub fn target(&self) -> AudienceId {
        match self {
            Self::ReadUpTo(chat, ..) | Self::Dim(chat, _) | Self::Alert(chat, _) => *chat,
        }
    }
}

/// Pure result of `FeatureDef::decide` with feature-typed refusals (NO strings!).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecideResult<R> {
    Write(Vec<u8>),
    Refuse(R),
}

/// Extract an item's optional contribution to the chat list.
pub type SummaryEffectFn<S> = fn(&S) -> Option<SummaryEffect>;

/// Pure feature contract over ONE item (`structure-gate.md` §1 + `core-tables.md` T2/T4).
pub trait FeatureDef: 'static {
    type State: Clone + Send + 'static;
    /// Carried from classification through authorization and the fold.
    type Decoded;
    type Command;
    type Refuse: std::fmt::Debug + std::fmt::Display + Clone + PartialEq + Eq;
    const LABEL: FeatureLabel;
    /// What saved entries become, as a digest of fixed inputs. A test works it
    /// out (`view_versions.rs`), so nobody chooses it.
    const VIEW_VERSION: u32;
    /// Absent for features where every historical contribution matters.
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = None;
    /// Show an item from its other entries while its Create is not here. A
    /// change that only the creator may make still waits, and the core
    /// refuses a command for one.
    const SHOWS_WITHOUT_CREATE: bool = false;
    /// Allocate a device count for each new item. Quiet operations such
    /// as App entries never participate in the unread sequence.
    const COUNTS_CREATES: bool = true;
    /// Only a granted input may write. Even new items must wait for READY.
    const NEEDS_GRANT: bool = false;

    /// No write on an item competes with another: their order is only shown.
    /// Each then follows what its writer held of the item, as a new item
    /// follows its chat, so nobody's stamp can stop a later write.
    const WRITES_FOLLOW: bool = false;

    /// Declaring this capability confines commands to the member's personal audience.
    const SUMMARY_EFFECT: Option<SummaryEffectFn<Self::State>> = None;
    /// Exact winning entries in this chat and feature required for `decide`.
    fn command_originals(_: &Self::Command) -> Vec<EntryRef> {
        Vec::new()
    }

    /// Ask the writer to name the verified post and its edits on a withdrawal.
    fn erase_post(_: &Self::Command) -> Option<lalia_proto::chat::MessageRef> {
        None
    }

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded);
    /// The count that a Create carries, if the feature has unread items.
    fn count(_decoded: &Self::Decoded) -> Option<i64> {
        None
    }
    fn who(entry: &ItemEntry<'_, Self::Decoded>) -> WriteWho {
        match Self::REDUCTION {
            Some(plan) => plan.roles[(plan.role)(&entry.decoded)].who(),
            None => WriteWho::Anyone,
        }
    }
    fn start(create: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State>;
    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>);
    fn show(state: &Self::State, local_author: Option<AuthorId>) -> ItemRowView;
    /// Read from the fold only. The saved view keeps the original recipients.
    fn recipients(_state: &Self::State, _local: AuthorId) -> Option<Recipients> {
        None
    }
    /// Display only. Absent and explicitly empty lists differ on older edits.
    fn mentioned(_state: &Self::State) -> Option<&[MemberId]> {
        None
    }
    /// External writer of a shown item. A writer without a name supersedes
    /// earlier spellings too.
    fn writer(_data: &[u8]) -> Option<(u64, Option<String>)> {
        None
    }
    /// The files that this item names now. A deleted item names none.
    fn files(_state: &Self::State) -> Vec<FileRef> {
        Vec::new()
    }
    /// The names of these files as they are shown, from what `show` has made of
    /// the item. None if that cannot be read.
    fn file_names(_data: &[u8]) -> Option<Vec<String>> {
        Some(Vec::new())
    }

    /// Canonical base-check fingerprint of a materialized item view (T2 step 5).
    fn view_fingerprint(view: &ItemRowView) -> [u8; 32] {
        default_view_fingerprint(view)
    }

    fn command_op(cmd: &Self::Command) -> &'static str;
    fn command_target(cmd: &Self::Command) -> CommandTarget;
    /// The original time of an imported item. Native commands have none.
    fn requested_time_ms(_cmd: &Self::Command) -> Option<i64> {
        None
    }
    fn command_fingerprint(cmd: &Self::Command) -> Result<Vec<u8>, Self::Refuse>;
    fn decide(
        now: Option<&Self::State>,
        base: Option<&Self::State>,
        context: &CommandContext<'_>,
        cmd: &Self::Command,
    ) -> DecideResult<Self::Refuse>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Primary {
    pub device: DeviceId,
    pub event: EventId,
    pub create_nr: Option<i64>,
}

impl Primary {
    fn of<T>(entry: &ItemEntry<'_, T>, create_nr: Option<i64>) -> Self {
        Self {
            device: entry.device,
            event: entry.event_id,
            create_nr,
        }
    }
}

/// Local facts of an explicit replacement. Never encoded in a saved view.
#[derive(Clone, Copy)]
pub struct Recipients {
    pub role: usize,
    pub creator: AuthorId,
    pub original: bool,
    pub version: i64,
    pub named: bool,
}

pub struct Projection {
    pub view: ItemRowView,
    pub recipients: Option<Recipients>,
    pub mentioned: Option<Vec<MemberId>>,
    pub primary: Primary,
    pub effect: Option<SummaryEffect>,
    pub files: Vec<FileRef>,
    /// The entry that names each of these files, and its device. In an item that
    /// others may change it need not be the maker of the item. This is the
    /// device after whose entry the file first shows, so no entry may make a
    /// file show that an earlier entry of another device brought.
    pub named_by: BTreeMap<BlobHash, Naming>,
    /// For each part in `files`, the entry that put this content in that
    /// place. Moving a file or adding a second copy does not change `named_by`.
    pub placed_by: Vec<Naming>,
}

/// The entry with which an item names a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Naming {
    pub device: DeviceId,
    pub nr: i64,
}

/// A file that an item names. Its part is its place in the item's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    pub hash: BlobHash,
    pub size: u64,
    pub name: String,
    /// Width and height that the item claims for a picture.
    pub shape: Option<(u32, u32)>,
}

/// Type-erased row fold function stored in `FeatureOps`.
pub type FoldRowFn = fn(&[u8], &[RawEntryRow<'_>], Option<AuthorId>) -> Option<Projection>;
pub type WriterFn = fn(&[u8]) -> Option<(u64, Option<String>)>;

/// Candidates for one item, using the signed times decoded from the payloads.
/// Combine pages by retaining the first Create and the last Slot per author.
pub struct FoldPage<'a> {
    pub changed: i64,
    pub create: Option<ItemEntry<'a>>,
    pub on: Vec<ItemEntry<'a>>,
    pub slots: Vec<ItemEntry<'a>>,
}

/// A selected item's reducer. Only owned feature state survives a page boundary.
pub trait RowFold: Send {
    fn add(&mut self, row: ItemEntry<'_>);
    fn finish(self: Box<Self>, changed: i64, local_author: Option<AuthorId>) -> Option<Projection>;
}

pub type StartFoldFn = fn(Option<ItemEntry<'_>>) -> Option<Box<dyn RowFold>>;
pub type AimFn = fn(DeviceId, EventId, &[u8]) -> (AimOutcome, i64, Option<Rank>);

/// Type-erased feature vtable registered explicitly into `lalia-core` at open time (`S1`/`C11`).
#[derive(Clone, Copy)]
pub struct FeatureOps {
    pub label: FeatureLabel,
    pub view_version: u32,
    pub shows_without_create: bool,
    roles: &'static [Reduction],
    pub aim: AimFn,
    pub readable_signed_time: fn(&[u8]) -> Option<i64>,
    pub count: fn(&[u8]) -> Option<i64>,
    pub fold_row: FoldRowFn,
    pub writer: WriterFn,
    pub select: for<'a> fn(&[u8], &[RawEntryRow<'a>]) -> FoldPage<'a>,
    pub start_fold: StartFoldFn,
    pub view_fingerprint: fn(&ItemRowView) -> [u8; 32],
}

impl ItemAim {
    fn signed_time(&self, stamp: i64) -> Option<i64> {
        match self {
            Self::Create | Self::On(_) | Self::Slot(_) => Some(stamp),
            Self::Damaged { signed_time_ms } | Self::Newer { signed_time_ms, .. } => {
                *signed_time_ms
            }
            Self::Retired => None,
        }
    }
}

/// Apply the wire ceiling to every registered feature, including readable
/// timestamps on otherwise unrecognized or damaged records.
fn classify<F: FeatureDef>(payload: &[u8]) -> (ItemAim, i64, F::Decoded) {
    let (aim, stamp, decoded) = F::aim(payload);
    if aim
        .signed_time(stamp)
        .is_some_and(|ms| checked_stamp(ms).is_none())
    {
        return (
            ItemAim::Damaged {
                signed_time_ms: None,
            },
            0,
            decoded,
        );
    }
    (aim, stamp, decoded)
}

impl FeatureOps {
    pub const fn roles(&self) -> &'static [Reduction] {
        self.roles
    }

    pub const fn of<F: FeatureDef>() -> Self {
        fn aim_fn<F: FeatureDef>(
            device: DeviceId,
            event_id: EventId,
            payload: &[u8],
        ) -> (AimOutcome, i64, Option<Rank>) {
            let (aim, stamp, decoded) = classify::<F>(payload);
            let out = match aim {
                ItemAim::Create => AimOutcome::Item(default_item_key(device, event_id)),
                ItemAim::On(k) | ItemAim::Slot(k) | ItemAim::Newer { on: Some(k), .. } => {
                    AimOutcome::Item(k)
                }
                ItemAim::Newer {
                    on: None,
                    signed_time_ms,
                } => AimOutcome::Newer { signed_time_ms },
                ItemAim::Retired => AimOutcome::Nothing,
                ItemAim::Damaged { signed_time_ms } => AimOutcome::Damaged { signed_time_ms },
            };
            let rank = match (&out, F::REDUCTION) {
                (AimOutcome::Item(_), Some(plan)) => {
                    let role = (plan.role)(&decoded);
                    let group = match plan.roles[role] {
                        Reduction::LastPerGroup => (plan.group)(&decoded).to_vec(),
                        Reduction::Identity
                        | Reduction::First(_)
                        | Reduction::LastBefore { .. } => Vec::new(),
                    };
                    Some(Rank { role, group })
                }
                _ => None,
            };
            (out, stamp, rank)
        }
        fn readable_signed_time_fn<F: FeatureDef>(payload: &[u8]) -> Option<i64> {
            let (aim, stamp, _) = classify::<F>(payload);
            aim.signed_time(stamp)
        }
        Self {
            label: F::LABEL,
            view_version: F::VIEW_VERSION,
            shows_without_create: F::SHOWS_WITHOUT_CREATE,
            roles: const {
                match F::REDUCTION {
                    Some(plan) => {
                        assert!(
                            !F::SHOWS_WITHOUT_CREATE,
                            "nothing reduces a history without its Create yet"
                        );
                        plan.validate();
                        plan.roles
                    }
                    None => &[],
                }
            },
            aim: aim_fn::<F>,
            readable_signed_time: readable_signed_time_fn::<F>,
            count: |payload| F::count(&classify::<F>(payload).2).and_then(checked_count),
            fold_row: project::<F>,
            writer: F::writer,
            select: select_page::<F>,
            start_fold: start_fold::<F>,
            view_fingerprint: F::view_fingerprint,
        }
    }
}

/// Default canonical 48-byte `item` key (`device[0..32] || event_id[0..16]`).
pub fn default_item_key(device: DeviceId, event_id: EventId) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(device.as_bytes());
    out.extend_from_slice(event_id.as_bytes());
    out
}

/// Decode a 48-byte default `item` key back into `(DeviceId, EventId)`.
pub fn decode_default_item_key(bytes: &[u8]) -> Option<(DeviceId, EventId)> {
    let dev_slice = bytes.get(..32)?;
    let ev_slice = bytes.get(32..48)?;
    if bytes.len() != 48 {
        return None;
    }
    let dev: [u8; 32] = dev_slice.try_into().ok()?;
    let ev: [u8; 16] = ev_slice.try_into().ok()?;
    Some((DeviceId::from_bytes(dev), EventId::from_bytes(ev)))
}

/// Default canonical fingerprint over all visible fields of an `ItemRowView`.
pub fn default_view_fingerprint(view: &ItemRowView) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"lalia.item_view.fingerprint.v1\0");
    h.update(&(view.status as i64).to_be_bytes());
    h.update(&view.stamp.to_be_bytes());
    match view.after.as_deref() {
        Some(a) => {
            h.update(&[1u8]);
            h.update(&(a.len() as u32).to_be_bytes());
            h.update(a);
        }
        None => {
            h.update(&[0u8]);
        }
    }
    h.update(&(view.data.len() as u32).to_be_bytes());
    h.update(&view.data);
    match view.text.as_deref() {
        Some(t) => {
            h.update(&[1u8]);
            h.update(&(t.len() as u32).to_be_bytes());
            h.update(t.as_bytes());
        }
        None => {
            h.update(&[0u8]);
        }
    }
    *h.finalize().as_bytes()
}

/// The secret of one device behind the event ids of its commands. Everyone who
/// holds an entry sees its event id, also a blind holder. Without this key
/// it cannot test guesses of an action or a text against the id.
#[derive(Clone, PartialEq, Eq)]
pub struct EventKey(Zeroizing<[u8; 32]>);

impl EventKey {
    /// Derived again whenever it is needed: a restored store of the same
    /// device must give the same ids. Never save it.
    pub fn of(signing_key: &[u8; 32]) -> Self {
        Self(Zeroizing::new(blake3::derive_key(
            "lalia/command-event-id/v1",
            signing_key,
        )))
    }
}

impl std::fmt::Debug for EventKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventKey(..)")
    }
}

/// Canonical deterministic entry ID of a command. The request fingerprint keeps a draft
/// that a restored store sends again with different text from replacing the first post.
pub fn derive_command_event_id(
    key: &EventKey,
    chat: AudienceId,
    operation: &str,
    action_id: &str,
    fingerprint: &[u8; 32],
) -> EventId {
    let mut h = blake3::Hasher::new_keyed(&key.0);
    h.update(b"lalia.command.event_id.v1\0");
    h.update(chat.as_bytes());
    h.update(&(operation.len() as u32).to_be_bytes());
    h.update(operation.as_bytes());
    h.update(&(action_id.len() as u32).to_be_bytes());
    h.update(action_id.as_bytes());
    h.update(fingerprint);
    let out = h.finalize();
    let mut id = [0u8; 16];
    id.copy_from_slice(&out.as_bytes()[..16]);
    EventId::from_bytes(id)
}

/// Deterministic request fingerprint stored in `sent` (`core-items.md` §1 `sent`):
/// commits to `(chat, operation, target, base_nr, base_fingerprint, content)` — NEVER the timestamp!
pub fn derive_request_fingerprint(
    chat: AudienceId,
    operation: &str,
    target: &CommandTarget,
    base_nr: Option<i64>,
    base_fingerprint: Option<&[u8; 32]>,
    content: &[u8],
) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"lalia.command.fingerprint.v1\0");
    h.update(chat.as_bytes());
    h.update(&(operation.len() as u32).to_be_bytes());
    h.update(operation.as_bytes());
    h.update(&[u8::from(target.needs_existing_item())]);
    let target_item = target.item_bytes();
    h.update(&(target_item.len() as u32).to_be_bytes());
    h.update(target_item);
    match base_nr {
        Some(n) => {
            h.update(&[1u8]);
            h.update(&n.to_be_bytes());
        }
        None => {
            h.update(&[0u8]);
        }
    }
    match base_fingerprint {
        Some(fp) => {
            h.update(&[1u8]);
            h.update(fp);
        }
        None => {
            h.update(&[0u8]);
        }
    }
    h.update(&(content.len() as u32).to_be_bytes());
    h.update(content);
    *h.finalize().as_bytes()
}

/// What one action ID stands for once it is saved.
pub fn request_fingerprint<F: FeatureDef>(
    req: &CommandRequest<F::Command>,
) -> Result<[u8; 32], F::Refuse> {
    Ok(derive_request_fingerprint(
        req.chat,
        F::command_op(&req.command),
        &F::command_target(&req.command),
        req.base_nr,
        req.base_fingerprint.as_ref(),
        &F::command_fingerprint(&req.command)?,
    ))
}

/// T2: the event id and the fingerprint of one request.
pub fn command_identity<F: FeatureDef>(
    key: &EventKey,
    req: &CommandRequest<F::Command>,
) -> Result<(EventId, [u8; 32]), F::Refuse> {
    let fingerprint = request_fingerprint::<F>(req)?;
    let event = req.explicit_event_id.unwrap_or_else(|| {
        let operation = F::command_op(&req.command);
        derive_command_event_id(key, req.chat, operation, &req.action_id, &fingerprint)
    });
    Ok((event, fingerprint))
}

/// Core-driven fold over one item's raw `entries` rows (`core-tables.md` T3 & T4).
///
/// The core handles ALL of:
/// - `changed = MAX(nr)` across ALL valid live rows + valid departure marks (damaged rows excluded)
/// - Skipping departure marks (`mark == true`) from content
/// - Never folding damaged rows into an item so damaged edits NEVER hide a healthy `Create`
/// - Filtering `Slot` entries to the single newest winner per `(slot_name, author)` BEFORE `F::add`
/// - Running `Create` first, then remaining allowed entries in signed order
///   `(stamp_ms, device, event_id)`, checking `WriteWho::Creator` against `Create.author`
/// - Returning `None` when only `On` entries exist without a `Create` (waiting),
///   unless the feature declares `SHOWS_WITHOUT_CREATE`
pub fn fold_feature_state<F: FeatureDef>(
    item_key: &[u8],
    rows: &[RawEntryRow<'_>],
) -> (Option<F::State>, i64, bool) {
    let (state, changed, damaged) = fold::<F>(item_key, rows);
    (state.map(|item| item.state), changed, damaged)
}

/// One item as a command sees it, if its entries make a row.
pub fn fold_feature<F: FeatureDef>(item_key: &[u8], rows: &[RawEntryRow<'_>]) -> Option<Folded<F>> {
    fold::<F>(item_key, rows).0
}

pub struct Folded<F: FeatureDef> {
    pub state: F::State,
    creator: Option<AuthorId>,
    // The entry that the row names, and its stamp.
    primary: Option<(Primary, i64)>,
    named_by: BTreeMap<BlobHash, Naming>,
    parts: Vec<(BlobHash, u64, Naming)>,
}

/// T2: the stamp of the latest write that this new one competes with. The
/// fold compares the writes of the creator's chain with each other, and the
/// last write of one author in a group or Slot with their earlier ones. No
/// other write can change which of them counts, so no other author can
/// block this one.
///
/// A reduced history has the last write of each group and Slot. `chain` is
/// then the latest stamp of the creator's chain, also of ignored writes.
pub fn stamp_to_beat<F: FeatureDef>(
    item_key: &[u8],
    rows: &[RawEntryRow<'_>],
    chain: Option<i64>,
    author: AuthorId,
    payload: &[u8],
) -> Option<i64> {
    let Selection {
        create, on, slots, ..
    } = select::<F>(item_key, rows);
    let (aim, _, decoded) = classify::<F>(payload);
    if matches!(aim, ItemAim::Slot(_)) {
        return slots.get(&author).map(|e| e.stamp_ms);
    }
    if create.is_none() && !F::SHOWS_WITHOUT_CREATE {
        return None;
    }
    // `who` wants an entry, and the new one is not signed yet. Its device and
    // event are those of any other here, and mean nothing.
    let near = create.as_ref().or(on.first())?;
    let mine = ItemEntry {
        device: near.device,
        event_id: near.event_id,
        author,
        stamp_ms: 0,
        nr: 0,
        payload,
        decoded,
    };
    match F::who(&mine) {
        WriteWho::Creator => {
            // Without the Create nobody knows which writes are the creator's.
            let create = create?;
            on.iter()
                .filter(|e| e.author == create.author && matches!(F::who(e), WriteWho::Creator))
                .map(|e| e.stamp_ms)
                .chain([create.stamp_ms])
                .chain(chain)
                .max()
        }
        WriteWho::Anyone => on
            .iter()
            .filter(|e| e.author == author && same_group::<F>(e, &mine))
            .map(|e| e.stamp_ms)
            .max(),
    }
}

// Two writes that anyone may make. A plan puts each of them into a group. A
// feature without a plan has only one.
fn same_group<F: FeatureDef>(a: &ItemEntry<'_, F::Decoded>, b: &ItemEntry<'_, F::Decoded>) -> bool {
    match F::REDUCTION {
        Some(plan) => {
            let [a, b] = [&a.decoded, &b.decoded];
            let role = (plan.role)(a);
            role == (plan.role)(b) && (plan.group)(a) == (plan.group)(b)
        }
        None => matches!(F::who(a), WriteWho::Anyone),
    }
}

struct Selection<'a, T> {
    create: Option<ItemEntry<'a, T>>,
    on: Vec<ItemEntry<'a, T>>,
    slots: BTreeMap<AuthorId, ItemEntry<'a, T>>,
    changed: i64,
    damaged: bool,
}

fn select<'a, F: FeatureDef>(
    item_key: &[u8],
    rows: &[RawEntryRow<'a>],
) -> Selection<'a, F::Decoded> {
    let (mut changed, mut has_damaged) = (0i64, false);
    let mut create_entry: Option<ItemEntry<'_, F::Decoded>> = None;
    let mut on_entries = Vec::new();
    let mut slot_winners: BTreeMap<AuthorId, ItemEntry<'_, F::Decoded>> = BTreeMap::new();

    for r in rows {
        if r.mark {
            changed = changed.max(r.nr);
            continue;
        }
        let Some(author) = r.author else {
            has_damaged = true;
            continue;
        };
        let (aim, stamp_ms, decoded) = classify::<F>(r.payload);
        let entry = ItemEntry {
            decoded,
            device: r.device,
            event_id: r.event_id,
            author,
            stamp_ms,
            nr: r.nr,
            payload: r.payload,
        };
        match aim {
            ItemAim::Create if default_item_key(r.device, r.event_id).as_slice() == item_key => {
                changed = changed.max(r.nr);
                if create_entry.as_ref().is_none_or(|c| {
                    (entry.stamp_ms, entry.device, entry.event_id)
                        < (c.stamp_ms, c.device, c.event_id)
                }) {
                    create_entry = Some(entry);
                }
            }
            ItemAim::On(t) | ItemAim::Newer { on: Some(t), .. } if t.as_slice() == item_key => {
                changed = changed.max(r.nr);
                on_entries.push(entry);
            }
            ItemAim::Slot(s) if s.as_slice() == item_key => {
                changed = changed.max(r.nr);
                if slot_winners.get(&author).is_none_or(|cur| {
                    (entry.stamp_ms, entry.device, entry.event_id)
                        > (cur.stamp_ms, cur.device, cur.event_id)
                }) {
                    slot_winners.insert(author, entry);
                }
            }
            ItemAim::Newer { on: None, .. } | ItemAim::Retired => {}
            ItemAim::Newer { on: Some(_), .. }
            | ItemAim::Create
            | ItemAim::On(_)
            | ItemAim::Slot(_)
            | ItemAim::Damaged { .. } => {
                has_damaged = true;
            }
        }
    }

    Selection {
        create: create_entry,
        on: on_entries,
        slots: slot_winners,
        changed,
        damaged: has_damaged,
    }
}

fn with_decoded<T, U>(entry: ItemEntry<'_, T>, decoded: U) -> ItemEntry<'_, U> {
    ItemEntry {
        device: entry.device,
        event_id: entry.event_id,
        author: entry.author,
        stamp_ms: entry.stamp_ms,
        nr: entry.nr,
        decoded,
        payload: entry.payload,
    }
}

fn select_page<'a, F: FeatureDef>(key: &[u8], rows: &[RawEntryRow<'a>]) -> FoldPage<'a> {
    let page = select::<F>(key, rows);
    let raw = |entry| with_decoded(entry, ());
    FoldPage {
        changed: page.changed,
        create: page.create.map(raw),
        on: page.on.into_iter().map(raw).collect(),
        slots: page.slots.into_values().map(raw).collect(),
    }
}

impl<F: FeatureDef> Folded<F> {
    fn start(create: Option<&ItemEntry<'_, F::Decoded>>) -> Option<Self> {
        let mut folded = Self {
            state: F::start(create)?,
            creator: create.map(|e| e.author),
            primary: create.map(|e| (Primary::of(e, Some(e.nr)), e.stamp_ms)),
            named_by: BTreeMap::new(),
            parts: Vec::new(),
        };
        if let Some(create) = create {
            folded.note_files(create);
        }
        Some(folded)
    }

    /// What the item names since the last entry was named by this one.
    fn note_files(&mut self, by: &ItemEntry<'_, F::Decoded>) {
        let by = Naming {
            device: by.device,
            nr: by.nr,
        };
        let files = F::files(&self.state);
        let is_named = |hash: &BlobHash| files.iter().any(|file| file.hash == *hash);
        self.named_by.retain(|hash, _| is_named(hash));
        self.parts.truncate(files.len());
        for (part, file) in files.iter().enumerate() {
            self.named_by.entry(file.hash).or_insert(by);
            let placed = (file.hash, file.size, by);
            if let Some(old) = self.parts.get_mut(part) {
                if (old.0, old.1) != (file.hash, file.size) {
                    *old = placed;
                }
            } else {
                self.parts.push(placed);
            }
        }
    }

    /// Only the creator may make this change, and nobody can say yet who
    /// that is, because the Create is not here.
    pub fn waits_for_creator(&self, author: AuthorId, payload: &[u8]) -> bool {
        let (None, Some((near, _))) = (self.creator, self.primary) else {
            return false;
        };
        let (aim, stamp_ms, decoded) = classify::<F>(payload);
        let entry = ItemEntry {
            device: near.device,
            event_id: near.event,
            author,
            stamp_ms,
            nr: 0,
            payload,
            decoded,
        };
        matches!(aim, ItemAim::On(_)) && matches!(F::who(&entry), WriteWho::Creator)
    }

    fn apply(&mut self, e: &ItemEntry<'_, F::Decoded>) {
        let allowed = match self.creator {
            Some(creator) => creator == e.author,
            None => !F::SHOWS_WITHOUT_CREATE,
        };
        if !allowed && matches!(F::who(e), WriteWho::Creator) {
            return;
        }
        // Without a Create the row names its last entry, as in a Slot. An
        // item that waits for its Create names the first one, so that it
        // keeps its place while more arrive.
        if self.creator.is_none() && !(F::SHOWS_WITHOUT_CREATE && self.primary.is_some()) {
            self.primary = Some((Primary::of(e, None), e.stamp_ms));
        }
        F::add(&mut self.state, e);
        self.note_files(e);
    }

    /// The row, with everything in it that the core decides.
    pub fn projection(&self, changed: i64, local_author: Option<AuthorId>) -> Option<Projection> {
        let (primary, stamp) = self.primary?;
        let mut view = F::show(&self.state, local_author);
        view.changed = changed;
        view.stamp = stamp;
        if primary.create_nr.is_none() {
            view.unread = 0;
            view.count = None;
        }
        Some(Projection {
            view,
            recipients: local_author.and_then(|me| F::recipients(&self.state, me)),
            mentioned: F::mentioned(&self.state).map(<[_]>::to_vec),
            primary,
            effect: F::SUMMARY_EFFECT.and_then(|effect| effect(&self.state)),
            files: F::files(&self.state),
            named_by: self.named_by.clone(),
            placed_by: self.parts.iter().map(|&(_, _, by)| by).collect(),
        })
    }
}

// The selector already checked the header and classified the payload. Rehydrate
// the feature's private decoded value only for candidates read back from staging.
fn selected_entry<F: FeatureDef>(row: ItemEntry<'_>) -> ItemEntry<'_, F::Decoded> {
    with_decoded(row, F::aim(row.payload).2)
}

fn start_fold<F: FeatureDef>(create: Option<ItemEntry<'_>>) -> Option<Box<dyn RowFold>> {
    Some(Box::new(Folded::<F>::start(
        create.map(selected_entry::<F>).as_ref(),
    )?))
}

impl<F: FeatureDef> RowFold for Folded<F> {
    fn add(&mut self, row: ItemEntry<'_>) {
        self.apply(&selected_entry::<F>(row));
    }

    fn finish(self: Box<Self>, changed: i64, local_author: Option<AuthorId>) -> Option<Projection> {
        self.projection(changed, local_author)
    }
}

fn fold<F: FeatureDef>(
    item_key: &[u8],
    rows: &[RawEntryRow<'_>],
) -> (Option<Folded<F>>, i64, bool) {
    let Selection {
        create,
        mut on,
        slots,
        changed,
        damaged,
    } = select::<F>(item_key, rows);
    if create.is_none() && !F::SHOWS_WITHOUT_CREATE {
        // On entries wait for their Create. Independent slots can start now.
        on.clear();
    }
    on.extend(slots.into_values());
    if create.is_none() && on.is_empty() {
        return (None, changed, damaged);
    }
    on.sort_by_key(|e| (e.stamp_ms, e.device, e.event_id));
    let Some(mut folded) = Folded::<F>::start(create.as_ref()) else {
        return (None, changed, damaged || create.is_some());
    };
    for entry in &on {
        folded.apply(entry);
    }
    let shown = folded.primary.is_some().then_some(folded);
    (shown, changed, damaged)
}

/// Core-driven fold + `show` (`core-tables.md` T3 & T4): damaged rows are NEVER folded into
/// healthy items (they live independently as `is_damage = 1` rows keyed by `nr`).
pub fn fold_feature_row<F: FeatureDef>(
    item_key: &[u8],
    rows: &[RawEntryRow<'_>],
    local_author: Option<AuthorId>,
) -> Option<ItemRowView> {
    project::<F>(item_key, rows, local_author).map(|p| p.view)
}

fn project<F: FeatureDef>(
    item_key: &[u8],
    rows: &[RawEntryRow<'_>],
    local_author: Option<AuthorId>,
) -> Option<Projection> {
    let (state, changed, _) = fold::<F>(item_key, rows);
    state?.projection(changed, local_author)
}
