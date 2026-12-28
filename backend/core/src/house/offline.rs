//! Inspection of a stopped House. Never create tables, recover a transfer
//! or grant access on the strength of a pin alone.
use super::*;
use crate::sync::{self, Config};
use lalia_proto::service::HouseLine;
use std::path::PathBuf;

pub enum CopyState {
    Kept(i64),
    Damaged(i64),
    Bridge,
    Mount(PathBuf),
    Missing,
}

pub struct ChannelFile {
    pub chat: AudienceId,
    pub channel: String,
    pub name: String,
    pub hash: BlobHash,
    pub size: u64,
    pub withdrawn: bool,
    pub copy: CopyState,
}

impl crate::Writer {
    /// Stream the readable aliases. The roots include previously shared
    /// folders that may no longer be in the operator's configuration.
    pub fn house_files(
        &self,
        config: Config,
        only: Option<BlobHash>,
        mut visit: impl FnMut(ChannelFile) -> Result<()>,
    ) -> Result<Vec<PathBuf>> {
        let mut db = self.read_only()?;
        let tx = db.transaction()?;
        crate::sqlite::SqliteSettings::expected(true).check_format(tx.raw())?;
        sync::check_mode(&tx, config)?;
        let trust = sync::State::saved_roster(&tx, config)?;
        let roster = trust.roster();
        let member = HouseLine::member(config.network, config.local);
        ensure!(
            roster.device_owner(config.local) == Some(member)
                && roster.is_device_active(config.local)
                && !roster.is_admin(member),
            "House needs an active ordinary member."
        );
        // A crash can leave a reviewed folder awaiting publication.
        let mut roots = tx.prepare("SELECT root FROM shares")?;
        let roots = roots
            .query_map([], |r| r.get::<_, String>(0).map(PathBuf::from))?
            .collect::<rusqlite::Result<_>>()?;
        macro_rules! sources {
            ($filter:literal) => { concat!(
            "SELECT s.chat,s.hash,s.size,s.name,s.origin,p.state,p.kept_at,b.reached,
                    EXISTS(SELECT 1 FROM house_sources t WHERE t.chat=s.chat AND t.hash=s.hash
                           AND t.size=s.size AND t.origin=1)
             FROM house_sources s JOIN chat_access a ON a.chat=s.chat
             LEFT JOIN house_pins p ON p.hash=s.hash AND p.size=s.size
             LEFT JOIN file_bytes b ON b.chat=s.chat AND b.hash=s.hash",
             $filter,
             " ORDER BY s.chat,s.item,s.part,s.hash,s.size"
            ) };
        }
        let mut aliases = tx.prepare(if only.is_some() {
            sources!(" WHERE s.hash=?1")
        } else {
            sources!("")
        })?;
        let mut rows = aliases.query(rusqlite::params_from_iter(
            only.iter().map(BlobHash::as_bytes),
        ))?;
        let mut mount = tx.prepare(
            "SELECT h.root,m.path FROM shared_files m JOIN shares h ON h.share=m.share
             WHERE m.hash=?1 AND m.size=?2 AND h.chat=?3 AND h.share<>x''
             ORDER BY h.share,m.path LIMIT 1",
        )?;
        while let Some(r) = rows.next()? {
            let chat = AudienceId::from_bytes(r.get(0)?);
            if !chat.is_channel_id() || !roster.can_read(config.local, chat) {
                continue;
            }
            let hash = BlobHash::from_bytes(r.get(1)?);
            let size = read_u64(r, 2)?;
            let state = r.get::<_, Option<i64>>(5)?;
            let received = r.get::<_, Option<i64>>(7)? == Some(i64::try_from(size)?);
            let copy = if state == Some(2) && received {
                CopyState::Kept(r.get(6)?)
            } else if state == Some(1)
                && received
                && let Some(date) = r.get(6)?
            {
                CopyState::Damaged(date)
            } else if r.get(8)? {
                CopyState::Bridge
            } else if let Some(path) =
                mount
                    .query_row(
                        params![hash.as_bytes(), i64::try_from(size)?, chat.as_bytes()],
                        |row| {
                            Ok(PathBuf::from(row.get::<_, String>(0)?)
                                .join(row.get::<_, String>(1)?))
                        },
                    )
                    .optional()?
            {
                CopyState::Mount(path)
            } else {
                CopyState::Missing
            };
            visit(ChannelFile {
                chat,
                channel: roster
                    .audience_initial_name(chat)
                    .unwrap_or_default()
                    .to_owned(),
                hash,
                size,
                name: r.get(3)?,
                withdrawn: r.get::<_, i64>(4)? == -1,
                copy,
            })?;
        }
        Ok(roots)
    }
}
