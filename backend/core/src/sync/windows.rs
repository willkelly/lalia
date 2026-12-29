//! Verified pages and the originals they name, all at one instant.
use super::*;
use crate::reader::Source;
use crate::window::{WindowVerifyCtx, query_window_conn};
use lalia_contract::{ChatStatus, FeatureDef, WindowPage, WindowPart};

/// Take this from the writer, then open the file elsewhere. The caller
/// must keep the store open until the read has finished.
pub struct WindowSource {
    source: Source,
    trust: Arc<Trust>,
    config: Config,
}

pub enum Windows<'a> {
    Denied,
    Preparing,
    Ready(Snapshot<'a>),
}

/// Only a readable, ready chat can have one. No handle to the connection
/// or reference to the snapshot can escape the read.
pub struct Snapshot<'a> {
    db: &'a Connection,
    of: &'a Source,
    trust: &'a Trust,
    config: Config,
    saved_roster: Option<Box<Trust>>,
    chat: AudienceId,
    version: u32,
}

impl CoreStore {
    pub fn window_source(&self) -> Result<WindowSource> {
        Ok(WindowSource {
            source: self.read_source(self.sync.config.network)?,
            trust: self.sync()?.shared_trust(),
            config: self.sync.config,
        })
    }
}

impl WindowSource {
    /// Access, readiness and the book of keys all come from this transaction.
    /// A failure here never publishes damage from a possibly obsolete page.
    pub fn read<T>(
        self,
        chat: AudienceId,
        read: impl FnOnce(Windows<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut reader = self.source.open()?;
        let answer = (|| {
            let (of, tx) = reader.snapshot()?;
            let status = crate::changes::chat_status(&tx, chat, of.view_version, None)?;
            read(match status {
                ChatStatus::Denied => Windows::Denied,
                ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => Windows::Preparing,
                ChatStatus::Ready { version } => Windows::Ready(Snapshot {
                    db: &tx,
                    of,
                    trust: &self.trust,
                    config: self.config,
                    saved_roster: None,
                    chat,
                    version,
                }),
            })
        })();
        // Even a cancelled read can have discovered an unreadable file.
        ensure!(!reader.is_unreadable(), crate::Unreadable);
        answer
    }
}

fn winner_withdrawn(
    db: &Connection,
    chat: AudienceId,
    device: DeviceId,
    event: EventId,
) -> Result<Option<bool>> {
    let Some(n) = records::winner(db, chat, device, event)? else {
        return Ok(None);
    };
    Ok(Some(db.query_row(
        "SELECT damage IS NOT NULL FROM sync_records WHERE record_no=?",
        [n],
        |r| r.get(0),
    )?))
}

impl Read<'_> {
    pub fn withdrawn(&self, chat: AudienceId, device: DeviceId, event: EventId) -> Result<bool> {
        Ok(winner_withdrawn(self.db, chat, device, event)? == Some(true))
    }
}

impl Snapshot<'_> {
    /// Approximate signed bytes of the admitted App winners. The package is
    /// inside the operation. This accounting read grants no authority and
    /// never replaces verification when an original is actually used.
    pub fn app_space(
        &self,
        local: DeviceId,
        package: &[u8],
        everyone: bool,
        active: impl Fn() -> bool,
    ) -> Result<(u64, u64)> {
        use crate::original;
        use lalia_proto::app::{Read, read};
        // Newer and malformed entries have a notice instead of an
        // ordinary item. Walk the two disjoint App ranges once each.
        macro_rules! winners {
            ($index:literal, $item:literal) => {
                concat!(
                    "SELECT ",
                    original::content_columns!(),
                    ",ifnull(r.size,0),e.device=?3 FROM entries e INDEXED BY ",
                    $index,
                    " LEFT JOIN sync_records r ON r.record_no=e.record
                      WHERE e.chat=?1 AND e.feature=?2 AND (?4 OR e.device=?3)
                        AND e.nr>=1 AND e.mark=0 AND e.item ",
                    $item
                )
            };
        }
        let mut stmt = self.db.prepare(concat!(
            winners!("idx_entries_ordinary", "IS NULL"),
            " UNION ALL ",
            winners!("idx_entries_item", "IS NOT NULL")
        ))?;
        let mut rows = stmt.query(params![
            crate::names::find(self.db, self.chat.as_bytes())?,
            FeatureLabel::App.to_tag(),
            crate::names::find(self.db, local.as_bytes())?,
            everyone,
        ])?;
        let (mut own, mut total) = (0u64, 0u64);
        while let Some(row) = rows.next()? {
            ensure!(active(), "App count cancelled");
            let mine = row.get::<_, Option<bool>>(8)?.unwrap_or(false);
            let bytes = original::content(self.db, row, 0)?;
            let charge = match bytes.as_deref().map(read) {
                Some(Read::Known(op)) => op.package == package,
                // Until repair or upgrade, every local package accounts
                // for these bytes. Never guess a foreign package.
                _ => mine,
            };
            if charge {
                let size = crate::schema::read_u64(row, 7)?;
                total = total.checked_add(size).context("App space overflow")?;
                if mine {
                    own += size;
                }
            }
        }
        Ok((own, total))
    }

    /// Entries in arrival order, including backdated ones. Charge every
    /// feature against the limit. These are lookup keys, not verified rows.
    /// Only extend an earlier read while its history token holds.
    pub fn arrivals<F: FeatureDef>(
        &self,
        after: i64,
        through: i64,
        limit: usize,
    ) -> Result<Arrivals> {
        ensure!(limit > 0 && after <= through, "invalid arrival range");
        let mut stmt = self.db.prepare(
            "SELECT nr,feature,device,event FROM entries
             WHERE chat=?1 AND nr>?2 AND nr<=?3 ORDER BY nr LIMIT ?4",
        )?;
        let mut rows = stmt.query(params![
            crate::names::find(self.db, self.chat.as_bytes())?,
            after,
            through,
            i64::try_from(limit)?
        ])?;
        let mut page = Arrivals {
            through,
            checked: 0,
            entries: Vec::new(),
        };
        while let Some(row) = rows.next()? {
            page.checked += 1;
            if page.checked == limit {
                page.through = row.get(0)?;
            }
            if row.get::<_, u32>(1)? == F::LABEL.to_tag() {
                page.entries.push((
                    crate::names::device(self.db, row.get(2)?)?,
                    EventId::from_bytes(row.get(3)?),
                ));
            }
        }
        Ok(page)
    }

    /// Preserve positions even for broken originals. Such rows have no
    /// content and must never count towards a complete answer.
    pub fn page<F: FeatureDef>(
        &self,
        item: Option<&[u8]>,
        part: WindowPart<'_>,
        limit: usize,
    ) -> Result<WindowPage> {
        Ok(query_window_conn::<F>(
            self.db,
            &self.of.registry,
            self.chat,
            ChatStatus::Ready {
                version: self.version,
            },
            item,
            part,
            limit,
            self.of.local_author,
            &self.of.sync,
            Some(WindowVerifyCtx {
                network_id: self.of.network,
                show_damaged: true,
            }),
        )?)
    }

    /// None if the winning entry has no saved original at all.
    pub fn winner_withdrawn(&self, device: DeviceId, event: EventId) -> Result<Option<bool>> {
        winner_withdrawn(self.db, self.chat, device, event)
    }

    pub fn winner(&self, device: DeviceId, event: EventId) -> Result<Option<EntryHash>> {
        records::winner_id(self.db, self.chat, device, event)
    }

    /// Use the writer's decision in this transaction. The roster when the
    /// window was requested may predate the first listing of the device.
    /// A protected winner with this exact hash remains readable.
    pub fn erased(&mut self, id: lalia_proto::app::Root) -> Result<bool> {
        if id.audience != self.chat
            || !self
                .db
                .prepare(
                    "SELECT 1 FROM sync_erased WHERE a=(SELECT short FROM names WHERE id=?)
                 AND device=(SELECT short FROM names WHERE id=?) AND event=?",
                )?
                .exists(params![
                    self.chat.as_bytes(),
                    id.device.as_bytes(),
                    id.event.as_bytes()
                ])?
        {
            return Ok(false);
        }
        let trust = match &self.saved_roster {
            Some(trust) => trust,
            None => self
                .saved_roster
                .insert(Box::new(State::saved_roster(self.db, self.config)?)),
        };
        Ok(
            erase::erased_by_owner(self.db, trust, self.chat, id.device, id.event)?
                && self.winner(id.device, id.event)? != Some(id.hash),
        )
    }

    /// As in `Read::verified`, check the saved commitment and metadata.
    /// For entries, `Trust::saved_entry` uses only the immutable network
    /// binding. Never use an earlier roster to classify an entry or read
    /// a control record here.
    pub fn verified_entry(&self, id: EntryHash) -> Result<Option<SignedEnvelope>> {
        let Some(row) = Record::load(self.db, self.chat, id)? else {
            return Ok(None);
        };
        if row.kind != Kind::Entry || row.status != Status::Admitted || row.damage.is_some() {
            return Ok(None);
        }
        let (env, _) = row.checked(self.trust, self.chat, id, None)?;
        Ok(Some(env))
    }
}

pub struct Arrivals {
    /// Last number examined, including gaps and unrelated entries.
    pub through: i64,
    pub checked: usize,
    pub entries: Vec<(DeviceId, EventId)>,
}
