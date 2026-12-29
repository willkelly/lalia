//! The new reader must see the old reader's marks before competing with them.
//! A new outbound key, even one used to save settings, says nothing about this.
use super::*;
use crate::meta;
use lalia_proto::chat::derive_personal_replica_id;

const PENDING: &str = "pending_marks";

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingMarks {
    Compare,
    Open,
}

fn pending(db: &Connection) -> Result<Option<PendingMarks>> {
    Ok(match meta::read::<Vec<u8>>(db, PENDING)?.as_deref() {
        None => None,
        Some(b"compare") => Some(PendingMarks::Compare),
        Some(b"open") => Some(PendingMarks::Open),
        Some(_) => anyhow::bail!("invalid pending read marks"),
    })
}

pub(crate) fn waiting_for_marks(db: &Connection) -> Result<bool> {
    Ok(pending(db)?.is_some())
}

impl Read<'_> {
    /// The member has earlier settings to get from another device.
    pub fn waiting_for_marks(&self) -> Result<bool> {
        waiting_for_marks(self.db)
    }
}

impl State {
    /// At startup, on a new roster and on Personal work. A comparison can
    /// finish before the wraps arrive, or the last recheck can finish offline.
    pub(crate) fn update_marks(
        &self,
        tx: &Transaction<'_>,
        joining: bool,
        action: Option<&Action>,
    ) -> Result<bool> {
        let old = pending(tx)?;
        let next = self.next_marks(tx, old, joining, action)?;
        if next != old {
            match next {
                Some(PendingMarks::Compare) => meta::save(tx, PENDING, b"compare")?,
                Some(PendingMarks::Open) => meta::save(tx, PENDING, b"open")?,
                None => {
                    tx.execute("DELETE FROM meta WHERE k=?", [PENDING])?;
                }
            }
        }
        Ok(old.is_some() != next.is_some())
    }

    fn next_marks(
        &self,
        db: &Connection,
        old: Option<PendingMarks>,
        joining: bool,
        action: Option<&Action>,
    ) -> Result<Option<PendingMarks>> {
        let local = self.local();
        let roster = self.trust.roster();
        let Some(person) = roster.device_owner(local) else {
            return Ok(None);
        };
        let home = derive_personal_replica_id(self.config.network, person);
        if !roster.can_read(local, home) || roster.first_devices(person).contains(&local) {
            return Ok(None);
        }
        let mut others = roster.active_readers(home);
        others.remove(&local);
        if others.is_empty() {
            // Also the last one left after removing a lost computer.
            return Ok(None);
        }
        others.retain(|&d| roster.is_confirmed(d));
        if !roster.is_confirmed(local) {
            let waiting = !others.is_empty()
                || db
                    .prepare(
                        "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?)
                 AND status>1 AND status IN (?,?) LIMIT 1",
                    )?
                    .exists(params![
                        home.as_bytes(),
                        Status::Key as u8,
                        Status::HeldSeal as u8
                    ])?;
            return Ok(waiting.then_some(PendingMarks::Compare));
        }
        // An upgrade cannot tell a late key from one that has been
        // missing for months. Never put a settled reader back on hold.
        if others.is_empty() || old.is_none() && !joining {
            return Ok(None);
        }
        let compared = matches!(action, Some(Action::Complete {
            session, clean_through: Some(_), ..
        }) if session.audience == home && others.contains(&session.peer));
        if !compared && old != Some(PendingMarks::Open) {
            return Ok(Some(PendingMarks::Compare));
        }
        // A held entry may never be admitted. Drain the work that can
        // admit it, without waiting for a seal nobody has.
        let working = db
            .prepare("SELECT 1 FROM sync_jobs WHERE kind IN (?,?,?) AND a=? LIMIT 1")?
            .exists(params![
                JobKind::Wraps as u8,
                JobKind::Seals as u8,
                JobKind::Recheck as u8,
                home.as_bytes()
            ])?;
        Ok((working || needs_key(db, home, &others)?).then_some(PendingMarks::Open))
    }
}

// Only a confirmed sender can be counted on to share a missing key.
fn needs_key(db: &Connection, home: AudienceId, senders: &BTreeSet<DeviceId>) -> Result<bool> {
    const { assert!(Status::Key as u8 == 3) };
    let mut keys = db.prepare(
        "SELECT 1 FROM sync_records WHERE a=(SELECT short FROM names WHERE id=?)
         AND sender=(SELECT short FROM names WHERE id=?) AND status=3 LIMIT 1",
    )?;
    for sender in senders {
        if keys.exists(params![home.as_bytes(), sender.as_bytes()])? {
            return Ok(true);
        }
    }
    Ok(false)
}
