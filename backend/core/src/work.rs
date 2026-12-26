//! Per-run SQLite statement accounting. A statement can be reset and reused
//! many times within one chunk; SQLite's VM counter spans all those executions.
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Result, ensure};
use lalia_proto::ids::AudienceId;
use rusqlite::StatementStatus;
use rusqlite::trace::{TraceEvent, TraceEventCodes};

use crate::db::Connection;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RebuildWork {
    pub total_vm_steps: u64,
    pub max_statement_vm_steps: u64,
    pub max_non_history_vm_steps: u64,
    pub max_history_steps_per_row: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveWork {
    pub rows: u64,
    pub max_statement_rows: u64,
    pub total_vm_steps: u64,
    pub max_statement_vm_steps: u64,
}

#[derive(Default)]
struct Statement {
    before: i32,
    rows: u64,
    history: bool,
}

#[derive(Default)]
struct Runs {
    active: Option<AudienceId>,
    work: BTreeMap<AudienceId, RebuildWork>,
    // A snapshot row mapper can execute a point lookup while the outer
    // cursor is paused. Each reset has its own VM baseline and row count.
    statements: Vec<Statement>,
    live: Option<LiveWork>,
}

impl Runs {
    fn record(&mut self, event: TraceEvent<'_>, history_floor: u64) {
        if self.active.is_none() && self.live.is_none() {
            return;
        }
        #[allow(
            clippy::wildcard_enum_match_arm,
            reason = "rusqlite TraceEvent is non-exhaustive; only the three enabled events count"
        )]
        match event {
            TraceEvent::Stmt(stmt, sql) => {
                self.statements.push(Statement {
                    before: stmt.get_status(StatementStatus::VmStep),
                    rows: 0,
                    history: sql == crate::fold::HISTORY_PAGE,
                });
            }
            TraceEvent::Row(_) => {
                if let Some(live) = &mut self.live {
                    live.rows += 1;
                }
                if let Some(stmt) = self.statements.last_mut() {
                    stmt.rows += 1;
                }
            }
            TraceEvent::Profile(stmt, _) => {
                let statement = self.statements.pop().unwrap_or_default();
                let steps = u64::from(
                    stmt.get_status(StatementStatus::VmStep)
                        .wrapping_sub(statement.before)
                        .cast_unsigned(),
                );
                if let Some(live) = &mut self.live {
                    live.max_statement_rows = live.max_statement_rows.max(statement.rows);
                    live.total_vm_steps += steps;
                    live.max_statement_vm_steps = live.max_statement_vm_steps.max(steps);
                }
                let Some(chat) = self.active else { return };
                let work = self.work.entry(chat).or_default();
                work.total_vm_steps += steps;
                work.max_statement_vm_steps = work.max_statement_vm_steps.max(steps);
                if statement.history {
                    work.max_history_steps_per_row = work
                        .max_history_steps_per_row
                        .max(steps.div_ceil(statement.rows.max(history_floor)));
                } else {
                    work.max_non_history_vm_steps = work.max_non_history_vm_steps.max(steps)
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct Meter(Arc<Mutex<Runs>>);

impl Meter {
    pub(crate) fn start_live(&self) -> Result<()> {
        let mut runs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(runs.live.is_none(), "live measurement already active");
        runs.live = Some(LiveWork::default());
        Ok(())
    }

    pub(crate) fn finish_live(&self) -> Result<LiveWork> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .live
            .take()
            .ok_or_else(|| anyhow::anyhow!("no live measurement active"))
    }

    pub(crate) fn install(&self, db: &mut Connection) -> Result<()> {
        let sink = Arc::clone(&self.0);
        let history_floor = u64::try_from(crate::REBUILD_CHUNK_SIZE)?;
        db.raw_mut().trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT
                | TraceEventCodes::SQLITE_TRACE_ROW
                | TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(move |event: TraceEvent<'_>| {
                note(&event);
                sink.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record(event, history_floor);
            }),
        )?;
        Ok(())
    }

    pub(crate) fn get(&self, chat: AudienceId) -> RebuildWork {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .work
            .get(&chat)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn start(&self, chat: AudienceId) -> Scope {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .work
            .remove(&chat);
        self.resume(chat)
    }

    pub(crate) fn resume(&self, chat: AudienceId) -> Scope {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).active = Some(chat);
        Scope(Arc::clone(&self.0))
    }
}

pub(crate) struct Scope(Arc<Mutex<Runs>>);

impl Drop for Scope {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).active = None;
    }
}

/// Every text that ran, and whether it ever gave a row. A wrong comparison
/// only ever says "nothing", which no history notices. The processes of a
/// landing add to one file, and `landing_tests.py selects` reads it.
type Texts = Mutex<(File, HashMap<String, bool>)>;
#[allow(clippy::expect_used, reason = "no text may be lost")]
static TEXTS: LazyLock<Option<Texts>> = LazyLock::new(|| {
    let path = std::env::var_os("LALIA_SELECTS")?;
    let file = File::options().append(true).create(true).open(path);
    let file = file.expect("the file that LALIA_SELECTS names");
    Some(Mutex::new((file, HashMap::new())))
});

/// A store installs its meter over this one, and the meter notes as well.
#[allow(clippy::expect_used, reason = "no text may be lost")]
pub(crate) fn note_texts(mut db: rusqlite::Connection) -> rusqlite::Connection {
    if TEXTS.is_some() {
        db.trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT | TraceEventCodes::SQLITE_TRACE_ROW,
            Some(|event: TraceEvent<'_>| note(&event)),
        )
        .expect("a connection that can be traced");
    }
    db
}

#[allow(clippy::expect_used, reason = "no text may be lost")]
fn note(event: &TraceEvent<'_>) {
    let Some(texts) = &*TEXTS else { return };
    #[allow(
        clippy::wildcard_enum_match_arm,
        reason = "rusqlite TraceEvent is non-exhaustive; the end of a statement says nothing here"
    )]
    let (sql, row) = match event {
        TraceEvent::Stmt(stmt, _) => (stmt.sql(), false),
        TraceEvent::Row(stmt) => (stmt.sql(), true),
        _ => return,
    };
    let (file, seen) = &mut *texts.lock().unwrap_or_else(|e| e.into_inner());
    if seen.get(&*sql).is_none_or(|had| row && !had) {
        let words: Vec<_> = sql.split_whitespace().collect();
        let line = format!("{}\t{}\n", u8::from(row), words.join(" "));
        file.write_all(line.as_bytes()).expect("one more text");
        seen.insert(sql.to_string(), row);
    }
}
