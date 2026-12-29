//! A first comparison covers what the peer had at the start. Later
//! arrivals, missing keys and repairs can all outlive the progress line.
use super::*;
use crate::changes::chat_status;
use lalia_contract::ChatStatus;

impl Read<'_> {
    /// Open channels in the first sync that have not yet been fetched.
    pub fn channels_to_fetch(&self) -> Result<BTreeSet<AudienceId>> {
        Ok(self
            .db
            .prepare("SELECT unhex(substr(k,7)) FROM meta WHERE k GLOB 'fetch:*'")?
            .query_map([], |r| r.get(0).map(AudienceId::from_bytes))?
            .collect::<rusqlite::Result<_>>()?)
    }
}

impl State {
    /// Only the first roster starts the wait. A roster can also leave
    /// nobody to compare with. Check on open in case an older app took it.
    pub(super) fn first_channels(&self, db: &Connection, joining: bool) -> Result<()> {
        let roster = self.trust.roster();
        let local = self.local();
        let pending = Read { db, state: self }.channels_to_fetch()?;
        if pending.is_empty() && !joining {
            return Ok(());
        }
        let peers = roster.known_devices();
        let channels = if joining {
            roster.audience_ids()
        } else {
            pending.into_iter().collect()
        };
        for a in channels {
            let fetch = a.is_channel_id()
                && !roster.audience_archived(a)
                && self.trust.rights(local, a).reads
                && peers
                    .iter()
                    .any(|&p| self.trust.session(p, a) == trust::SyncScope::Full);
            if joining && fetch {
                db.execute(
                    "INSERT INTO meta(k,v) VALUES('fetch:'||hex(?),X'00')
                     ON CONFLICT(k) DO NOTHING",
                    [a.as_bytes()],
                )?;
            } else if !joining && !fetch {
                db.execute("DELETE FROM meta WHERE k='fetch:'||hex(?)", [a.as_bytes()])?;
            } else if !joining && matches!(chat_status(db, a, 0, None)?, ChatStatus::Ready { .. }) {
                channel_ready(db, a)?;
            }
        }
        Ok(())
    }
}

/// The comparison can finish while a view is being rebuilt. Either
/// transaction can be the last, including after a restart offline.
pub(crate) fn channel_ready(db: &Connection, a: AudienceId) -> Result<bool> {
    Ok(db.execute(
        "DELETE FROM meta WHERE k='fetch:'||hex(?) AND v=X'01'",
        [a.as_bytes()],
    )? != 0)
}

impl Batch<'_, '_> {
    pub(super) fn compared(&mut self, a: AudienceId) -> Result<()> {
        // Keep repeat comparisons read-only. Even an UPDATE matching no
        // rows takes the SQLite write lock and fires the commit hook.
        if !a.is_channel_id()
            || !self
                .tx
                .prepare("SELECT 1 FROM meta WHERE k='fetch:'||hex(?) AND v=X'00'")?
                .exists([a.as_bytes()])?
        {
            return Ok(());
        }
        self.tx.execute(
            "UPDATE meta SET v=X'01' WHERE k='fetch:'||hex(?)",
            [a.as_bytes()],
        )?;
        if matches!(chat_status(self.tx, a, 0, None)?, ChatStatus::Ready { .. }) {
            self.pending.channels_changed |= channel_ready(self.tx, a)?;
        }
        Ok(())
    }
}
