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
mod checkpoint;
mod classify;
pub mod clock;
mod db;
mod effective;
pub mod fault;
mod fold;
mod meta;
#[cfg(any(test, feature = "test-support"))]
mod work;
#[cfg(any(test, feature = "test-support"))]
pub use work::RebuildWork;
#[cfg(any(test, feature = "test-support"))]
pub mod observe;
pub mod rebuild;
mod refold;
pub mod registry;
pub mod schema;
mod sqlite;
pub mod store;
mod summary;
pub mod sync;
pub mod timer;
pub mod tx;
pub mod window;
pub mod worker;
mod writer;

/// Stands in every library that holds the hooks for our tests, so that
/// `tool/desktop-pack.py` refuses to pack it.
#[cfg(feature = "test-support")]
const TEST_SUPPORT: &str = "lalia built with the hooks for tests";

pub use changes::StateObservation;
pub use checkpoint::MaintenanceProblem;
pub use clock::{Clock, SystemClock, unix_now_ms};
#[cfg(any(test, feature = "test-support"))]
pub use fault::StoreFault;
#[cfg(any(test, feature = "test-support"))]
pub use observe::{
    ChatWorkerInfo, CoreSnapshot, DEFAULT_SNAPSHOT_ROW_LIMIT, ManualClock, SnapshotChatRun,
    SnapshotCursor, SnapshotEntry, SnapshotItem, SnapshotSent, SnapshotVersion, WorkerObservation,
    snapshot,
};
pub use rebuild::ChatRunState;
#[cfg(any(test, feature = "test-support"))]
pub use refold::EntryVisits;
pub use registry::FeatureRegistry;
pub use schema::{CURRENT_VIEW_VERSION, CoreConfig, MAX_WINDOW_PAGE_SIZE, REBUILD_CHUNK_SIZE};
pub use sqlite::IncompatibleSqlite;
pub use store::{CommitError, CoreStore};
pub use summary::Summary;
pub use tx::{
    AcceptedEntryWrite, CommitPlanResult, ReadArrival, SentCommandWrite, StagedEnvelopeWrite,
    TxPlan,
};
pub use window::WindowVerifyCtx;
pub use worker::{
    REBUILD_BACKOFF_INITIAL_MS, REBUILD_BACKOFF_MAX_MS, RebuildWorker, StalledRun,
    StepWorkerOutcome,
};
pub use writer::{StoreInUse, Writer};
