//! `CoreStore`: typed owner of the SQLite database (`structure-gate.md` §1 & §2).
//!
//! Exposes ZERO raw SQLite connections or callbacks. All writes commit atomically through
//! `commit_tx_plan` or `execute_command_tx`; all reads are typed and bounded.

use crate::db::Connection;
use anyhow::{Result, anyhow};
use lalia_contract::{FeatureDef, StoreDamageRow, WindowCursor, WindowPage, WindowReadError};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::AudienceId;
use lalia_proto::sender_keys::PersistedKeyBook;
use lalia_proto::wire::{WireError, decode};
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;

use crate::changes::Wakes;
use crate::checkpoint;
use crate::fault::FaultState;
use crate::rebuild::{
    ChatRunState, RebuildChunkOutcome, chat_run_state_conn, rebuild_chat_chunk_conn,
    store_damage_rows_conn,
};
use crate::registry::FeatureRegistry;
use crate::schema::{CoreConfig, init_schema};
use crate::tx::{CommitPlanResult, TxPlan, commit_tx_plan_inner};
use crate::window::{WindowVerifyCtx, query_window_conn};
use crate::worker::RebuildWorker;

/// A refused record never enters the transaction.
#[derive(Debug)]
pub enum CommitError {
    Damaged(crate::sync::Damaged),
    Stale,
    Conflict,
    Record(WireError),
    Storage(anyhow::Error),
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Damaged(damage) => damage.fmt(f),
            Self::Stale => f.write_str("staged facts are no longer current"),
            Self::Conflict => f.write_str("conflicting action id"),
            Self::Record(error) => error.fmt(f),
            Self::Storage(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for CommitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Damaged(damage) => damage,
            Self::Stale | Self::Conflict => return None,
            Self::Record(error) => error,
            Self::Storage(error) => error.as_ref(),
        })
    }
}

pub(crate) fn key_book(conn: &Connection) -> Result<PersistedKeyBook> {
    let raw: Option<Vec<u8>> = conn
        .query_row(
            "SELECT payload FROM sender_keys_store WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    match raw {
        Some(bytes) => {
            decode(&bytes).map_err(|e| anyhow!("damaged sender_keys_store payload: {e}"))
        }
        None => Ok(PersistedKeyBook {
            keys: Vec::new(),
            revoked_approvals: None,
            refused_approvals: None,
            confirmed_private_devices: None,
        }),
    }
}

/// Typed SQLite-backed store owning all tables, feature registry, and T1–T4 persistence.
pub struct CoreStore {
    pub(crate) sync: crate::sync::State,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) meter: crate::work::Meter,
    pub(crate) wakes: Wakes,
    pub(crate) conn: Connection,
    // Field order closes SQLite before releasing ownership on drop.
    writer: Option<std::fs::File>,
    view_version: u32,
    chunk_size: usize,
    pub(crate) unread_limit: u32,
    local_author: Option<AuthorId>,
    pub(crate) registry: FeatureRegistry,
    pub(crate) fault: FaultState,
    /// No waiting file gets a number below this one.
    pub(crate) next_draft_file: u32,
    /// By that number, for as long as the store is open.
    pub(crate) originals: BTreeMap<u32, crate::files::Original>,
}

impl CoreStore {
    pub fn open(config: CoreConfig, sync: crate::sync::Config) -> Result<Self> {
        Self::open_inner(config, sync, None)
    }

    pub fn open_locked(
        config: CoreConfig,
        sync: crate::sync::Config,
        writer: crate::Writer,
    ) -> Result<Self> {
        anyhow::ensure!(
            config.path.as_deref() == Some(writer.path()),
            "wrong profile lock"
        );
        Self::open_inner(config, sync, Some(writer))
    }

    fn open_inner(
        config: CoreConfig,
        sync: crate::sync::Config,
        held: Option<crate::Writer>,
    ) -> Result<Self> {
        crate::sqlite::check_version()?;
        let (db_path, writer) = match &config.path {
            Some(path) => {
                let writer = match held {
                    Some(writer) => writer,
                    None => crate::Writer::acquire(path)?,
                };
                (Some(writer.path), Some(writer.file))
            }
            None => (None, None),
        };
        let mut conn = Connection::new(match &db_path {
            Some(path) => rusqlite::Connection::open(path)?,
            None => rusqlite::Connection::open_in_memory()?,
        });
        let settings = crate::sqlite::SqliteSettings::expected(db_path.is_some());
        let empty = settings.check_format(conn.raw())?;
        crate::sync::check_mode(&conn, sync)?;
        settings.configure(conn.raw(), empty)?;
        let wakes = Wakes::default();
        if config.path.is_some() {
            checkpoint::install(conn.raw_mut(), wakes.global.clone())?;
        }
        let mut store = Self {
            sync: crate::sync::State::new(sync),
            #[cfg(any(test, feature = "test-support"))]
            meter: crate::work::Meter::default(),
            wakes,
            conn,
            writer,
            view_version: config.view_version,
            chunk_size: config.chunk_size.max(1),
            unread_limit: config.unread_limit,
            local_author: None,
            registry: FeatureRegistry::from_features(config.features),
            fault: FaultState::default(),
            next_draft_file: 0,
            originals: BTreeMap::new(),
        };
        #[cfg(any(test, feature = "test-support"))]
        store.meter.install(&mut store.conn)?;
        init_schema(&mut store)?;
        store.wakes.personal = crate::summary::personal(&store.conn)?;
        store.wakes.listed = crate::summary::listed(&store.conn)?;
        Ok(store)
    }

    /// Attempt a passive WAL checkpoint without giving up the writer.
    pub fn drain_checkpoints(&mut self) -> Result<()> {
        if self.writer.is_some() {
            checkpoint::drain(self.conn.raw(), &self.wakes.global)?;
        }
        Ok(())
    }

    /// After tasks stop, fence even retained node handles before yielding the writer.
    pub fn release_writer(&mut self) -> Result<()> {
        if self.writer.is_some() {
            self.drain_checkpoints()?;
            self.conn.raw().pragma_update(None, "query_only", true)?;
            let fenced: bool = self
                .conn
                .raw()
                .pragma_query_value(None, "query_only", |r| r.get(0))?;
            anyhow::ensure!(fenced, "failed to disable database writes");
            self.writer = None;
        }
        Ok(())
    }

    pub fn view_version(&self) -> u32 {
        self.view_version
    }

    pub fn is_readable(&self, chat: AudienceId) -> Result<bool> {
        crate::changes::is_readable(&self.conn, chat)
    }

    pub fn chat_token(&self, chat: AudienceId) -> u64 {
        self.wakes.tokens.get(&chat).copied().unwrap_or_default()
    }

    pub fn watch_state(&self) -> tokio::sync::watch::Receiver<u64> {
        self.wakes.global.state.subscribe()
    }

    pub fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    pub fn register_feature<F: FeatureDef>(&mut self) {
        self.registry.register::<F>();
    }

    pub fn set_local_author(&mut self, author: Option<AuthorId>) {
        self.local_author = author;
    }

    pub fn local_author(&self) -> Option<AuthorId> {
        self.local_author
    }

    pub fn pending_rebuild_chats(&self) -> Result<Vec<AudienceId>> {
        let mut stmt = self.conn.prepare(
            "SELECT chat FROM chats WHERE next IS NOT NULL AND length(chat) = 32 ORDER BY chat ASC",
        )?;
        Ok(stmt
            .query_map([], |r| Ok(AudienceId::from_bytes(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn chat_run_state(&self, aud: AudienceId) -> Result<Option<ChatRunState>> {
        chat_run_state_conn(&self.conn, aud)
    }

    pub fn store_damage_rows(&self) -> Result<Vec<StoreDamageRow>> {
        let mut out = store_damage_rows_conn(&self.conn)?;
        let extra = self
            .wakes
            .integrity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        out.extend(extra.values().cloned());
        Ok(out)
    }

    /// Start a fresh rebuild run for `aud` at `version` (`T1`).
    pub fn rebuild_view(&mut self, aud: AudienceId, version: u32) -> Result<ChatRunState> {
        let tx = self.conn.transaction()?;
        let mut changes = crate::changes::Changes::default();
        changes.lifecycle.insert(aud);
        // Without the personal chat the unread counts are unknown.
        changes.capture(&tx, aud)?;
        let st = crate::rebuild::start_chat_rebuild_tx(&tx, aud, version)?;
        changes.commit(tx, &mut self.wakes, &mut self.fault.plan)?;
        Ok(st)
    }

    /// Process ONE arrival-order rebuild chunk of at most `self.chunk_size` entries (`T1`).
    pub(crate) fn rebuild_chat_chunk(
        &mut self,
        aud: AudienceId,
        version: u32,
        partial: &mut Option<crate::refold::Partial>,
    ) -> Result<RebuildChunkOutcome> {
        #[cfg(any(test, feature = "test-support"))]
        let _scope = self.meter.resume(aud);
        rebuild_chat_chunk_conn(
            &mut self.conn,
            &mut self.wakes,
            &self.registry,
            self.local_author,
            aud,
            version,
            self.chunk_size,
            &mut self.fault.chunk,
            partial,
        )
    }

    /// ONE atomic transaction plan commit (`structure-gate.md` §2, `S2b/c/d`).
    pub fn commit_tx_plan(&mut self, plan: &TxPlan) -> Result<CommitPlanResult, CommitError> {
        plan.check_records().map_err(CommitError::Record)?;
        let tx = self
            .conn
            .transaction()
            .map_err(|e| CommitError::Storage(e.into()))?;
        commit_tx_plan_inner(
            tx,
            &mut self.wakes,
            &mut self.fault.plan,
            &self.registry,
            self.local_author,
            self.view_version,
            &mut self.sync,
            plan,
        )
        .map_err(|e| match e.downcast::<crate::sync::Damaged>() {
            Ok(damage) => CommitError::Damaged(damage),
            Err(e) => e
                .downcast::<CommitError>()
                .unwrap_or_else(CommitError::Storage),
        })
    }

    /// ONE shared generic bounded `window<F>` route with optional R9 verification (`S1`/`C6`/`C11`).
    pub fn window_with_worker<F: FeatureDef>(
        &self,
        chat: AudienceId,
        worker: &RebuildWorker,
        item: Option<&[u8]>,
        before: Option<&WindowCursor>,
        limit: usize,
        verify_ctx: Option<WindowVerifyCtx<'_>>,
    ) -> std::result::Result<WindowPage, WindowReadError> {
        let status = worker
            .chat_status(self, chat)
            .map_err(|e| WindowReadError::Store(e.to_string()))?;
        match query_window_conn::<F>(
            &self.conn,
            &self.registry,
            chat,
            status,
            item,
            before,
            limit,
            self.local_author,
            verify_ctx,
        ) {
            Ok(page) => Ok(page),
            Err(WindowReadError::StoreIntegrity(rows)) => {
                self.wakes.report_read_damage(&rows);
                Err(WindowReadError::StoreIntegrity(rows))
            }
            Err(e @ WindowReadError::Store(_)) => Err(e),
        }
    }

    // -------------------------------------------------------------------------
    // Sync and crypto-envelope persistence helpers
    // -------------------------------------------------------------------------

    pub fn load_latest_roster(&self) -> Result<Option<Vec<u8>>> {
        crate::meta::read(&self.conn, "latest_roster_env")
    }

    pub fn load_key_book(&self) -> Result<PersistedKeyBook> {
        key_book(&self.conn)
    }

    pub fn load_or_create_stream_id(
        &mut self,
        generate: impl FnOnce() -> Result<[u8; 16]>,
    ) -> Result<[u8; 16]> {
        if let Some(raw) = crate::meta::read::<Vec<u8>>(&self.conn, "local_stream_id")?
            && let Ok(sid) = <[u8; 16]>::try_from(raw)
        {
            return Ok(sid);
        }
        let sid = generate()?;
        crate::meta::save(&self.conn, "local_stream_id", &sid)?;
        Ok(sid)
    }
}
