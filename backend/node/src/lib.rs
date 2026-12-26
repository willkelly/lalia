//! Audience synchronization over authenticated iroh device links.
//!
//! Registers built-in features on every open and delegates saved state to `lalia-core`.

pub mod fido2;

mod api_support;
mod device_links;
mod entropy;
mod fault;
#[cfg(any(unix, windows))]
pub mod film;
pub mod link_io;
mod link_timer;
mod own_folder;
pub use link_timer::LinkClock;
#[cfg(any(test, feature = "test-support"))]
mod observe;
mod publish;
#[cfg(any(test, feature = "test-support"))]
mod schedule;
pub mod service_client;
pub mod sync;
mod tasks;
pub mod voice;

use anyhow::Result;
pub use api_support::{blake3_hash, decode_cbor, encode_cbor};
pub use ed25519_dalek::SigningKey;
pub use entropy::Entropy;
pub use lalia_contract::FileRef;
pub use lalia_contract::{
    AcceptedInput, AimOutcome, ChatStatus, CommandActor, CommandContext, CommandOutcome,
    CommandRefusal, CommandRequest, CommandTarget, DraftRecord, EventKey, FeatureDef, FeatureOps,
    ItemAim, ItemRowView, ItemStatus, NotShown, StageError, StoreDamageRow, UnreadCount,
    WindowCursor, WindowPage, WindowPart, WindowReadError, WindowRow, command_identity,
};
#[cfg(any(test, feature = "test-support"))]
pub use lalia_core::fault::StoreFault;
#[cfg(any(test, feature = "test-support"))]
pub use lalia_core::observe::{
    ChatWorkerInfo, CoreSnapshot, DEFAULT_SNAPSHOT_ROW_LIMIT, ManualClock, SnapshotChatRun,
    SnapshotEntry, SnapshotItem, SnapshotSent, WorkerObservation, run_sql,
};
pub use lalia_core::search;
#[cfg(feature = "convert")]
pub use lalia_core::unfit_steps;
pub use lalia_core::{
    Asked, Bytes, FileKey, FileRow, FolderUse, PlaceData, Save, SaveTo, film_of, folder_film,
    is_below, unread_film, unread_of,
};
pub use lalia_core::{
    CURRENT_VIEW_VERSION, ChatRunState, Clock, CoreConfig, CoreStore, FIRST_FORM, Failed,
    FeatureRegistry, IncompatibleStore, MAX_WINDOW_PAGE_SIZE, MaintenanceProblem,
    REBUILD_BACKOFF_INITIAL_MS, REBUILD_BACKOFF_MAX_MS, REBUILD_CHUNK_SIZE, RebuildWorker,
    STORE_FORM, StalledRun, StepWorkerOutcome, SystemClock, Unreadable, flush, guarded,
    is_disk_full,
};
pub use lalia_features::{
    ChatCommand, ChatFeature, ChatItemData, ChatItemState, ChatRefuse, MENTION_LIMIT,
    builtin_features, chat_item_key, decode_chat_item_key,
};
pub use lalia_features::{FolderList, FolderState, FoldersCommand, FoldersFeature, FoldersRefuse};
pub use lalia_features::{
    NoteAct, NoteCommand, NoteItemData, NotePiece, NoteRefuse, NotesFeature, Stretch,
};
pub use lalia_features::{PersonalCommand, PersonalFeature, PersonalRefuse};
pub use lalia_proto::chat::{
    AttachmentRef, AuthorId as ChatAuthorId, MessageRef, Poll, PollChoice, ReactionState,
    derive_personal_replica_id,
};
pub use lalia_proto::dm::{
    DEFAULT_FIDO2_RP_ID, DmError, DmRecoveryError, EnrollmentError, HmacSecretOutput,
    check_fido2_enroll_eligibility, derive_fido2_reader_device_id, derive_fido2_reader_secret,
    derive_fido2_salt, verify_fido2_reader,
};
pub use lalia_proto::files::clean_name;
pub use lalia_proto::ids::{
    AudienceId, BlobHash, DeviceId, EntryHash, EventId, MemberId, NetworkId, X25519Public,
    derive_channel_id,
};
pub use lalia_proto::mirror::mirrored_channel;
pub use lalia_proto::origin;
pub use lalia_proto::personal::{AlertLevel, ItemRef, PersonalPayload, Setting};
pub use lalia_proto::roster::{
    self, AudienceKind, AudienceRecord, DeviceEnrollmentProof, DeviceKind, DeviceProvenance,
    DeviceRecord, MemberRecord, Role, RosterActor, RosterBody, RosterEffect, RosterEvent,
    RosterState, TypedRosterRequest, create_initial_roster,
    propose_request as propose_roster_request, sign_device_enrollment, sign_roster,
    step as roster_step, step_mut as roster_step_mut,
};
pub use lalia_proto::sender_keys::X25519Secret;
pub use lalia_proto::service::{self, Request as ServiceJoin};
pub use lalia_proto::signer::good_channel_name;
pub use lalia_proto::sync_gate::FeatureLabel;
pub use lalia_proto::trust::{Change, DmBody, TrustError};
pub use lalia_proto::wire::{MAX_RECORD_BYTES, RecordTooLarge, SignedEnvelope, WireError};
#[cfg(feature = "test-support")]
pub use own_folder::disk_of_folder;
use ring::rand::{SecureRandom, SystemRandom};
use std::sync::Arc;

pub fn os_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| anyhow::anyhow!("OS CSPRNG failed"))?;
    Ok(buf)
}

enum RouterShutdown {
    Running,
    Interrupted,
    Failed(Arc<n0_future::task::JoinError>),
    Stopped,
}
