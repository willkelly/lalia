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
    chat: AudienceId,
    version: u32,
}

impl CoreStore {
    pub fn window_source(&self) -> Result<WindowSource> {
        Ok(WindowSource {
            source: self.read_source(self.sync.config.network)?,
            trust: self.sync()?.shared_trust(),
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
