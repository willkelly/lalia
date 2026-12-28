//! Saved half of Lalia (`structure-gate.md` §1 & §2).
//!
//! Owns all SQLite tables, the runtime `FeatureRegistry`, T1 chunked rebuild run/worker/timer,
//! T2 single-transaction commands, T3 row classification, T4 item fold, `Clock`, `StoreFault`,
//! and read-only `observe::snapshot`. Depends ONLY on `lalia-proto` and `lalia-contract` (never
//! on `lalia-features`, `lalia-node`, or `iroh*`).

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

mod changes;
#[cfg(feature = "convert")]
mod check;
mod checkpoint;
mod classify;
pub mod clock;
#[cfg(feature = "convert")]
pub mod convert;
mod db;
mod effective;
pub mod fault;
pub mod files;
mod fold;
pub mod folders;
pub mod house;
mod lost;
mod meta;
mod names;
mod ordinary;
mod original;
mod page;
#[cfg(any(test, feature = "test-support"))]
mod work;
#[cfg(any(test, feature = "test-support"))]
pub use work::RebuildWork;
#[cfg(any(test, feature = "test-support"))]
pub mod observe;
mod reader;
pub mod rebuild;
mod refold;
pub mod registry;
pub mod schema;
pub mod search;
mod sqlite;
pub mod store;
mod summary;
pub mod sync;
pub mod tx;
mod unreadable;
pub mod window;
pub mod worker;
mod writer;
mod writer_names;

pub use changes::{Edit, StateObservation};
#[cfg(feature = "convert")]
pub use check::Checked;
pub use checkpoint::MaintenanceProblem;
pub use clock::{Clock, SystemClock, unix_now_ms};
#[cfg(any(test, feature = "test-support"))]
pub use fault::StoreFault;
pub use files::{
    Asked, Bytes, Chosen, Collected, FILE_LIMIT, FileKey, FileRow, Original, OwnPath, PathState,
    PlaceData, Save, SaveTo,
};
pub use folders::{
    FolderUse, FolderWish, Follow, LISTS_BY_THEMSELVES, OwnShare, ReadFile, SharedContent,
    SharedFile, film_of, folder_film, is_below, unread_film, unread_of, waiting_hash, wish_hash,
};
pub use lost::flush;
#[cfg(any(test, feature = "test-support"))]
pub use observe::{
    ChatWorkerInfo, CoreSnapshot, DEFAULT_SNAPSHOT_ROW_LIMIT, ManualClock, SnapshotChatRun,
    SnapshotCursor, SnapshotEntry, SnapshotItem, SnapshotSent, SnapshotVersion, WorkerObservation,
    snapshot,
};
pub use ordinary::ItemPlace;
pub use page::{Ready as ReadyPage, fitting};
pub use rebuild::ChatRunState;
#[cfg(any(test, feature = "test-support"))]
pub use refold::EntryVisits;
pub use registry::{Failed, FeatureRegistry, guarded};
#[cfg(feature = "convert")]
pub use schema::unfit_steps;
pub use schema::{
    CURRENT_VIEW_VERSION, CoreConfig, FIRST_FORM, MAX_WINDOW_PAGE_SIZE, REBUILD_CHUNK_SIZE,
    STORE_FORM,
};
pub use sqlite::{IncompatibleSqlite, is_disk_full};
pub use store::{CommitError, CoreStore, UnreadableRecord};
pub use summary::{Place, Summary, UnreadRow};
pub use sync::IncompatibleStore;
pub use tx::{AcceptedEntryWrite, CommitPlanResult, SentCommandWrite, StagedEnvelopeWrite, TxPlan};
pub use unreadable::Unreadable;
pub use window::WindowVerifyCtx;
pub use worker::{
    REBUILD_BACKOFF_INITIAL_MS, REBUILD_BACKOFF_MAX_MS, RebuildWorker, StalledRun,
    StepWorkerOutcome,
};
pub use writer::{StoreInUse, Writer};
pub use writer_names::WriterName;
