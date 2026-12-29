//! An erase names an event, so the grant has to cover every version
//! that would be removed. Only the winning local version bought space.
use super::*;
use lalia_proto::app::{Root, read};
use lalia_proto::seal::signed_content_len;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EraseRefusal {
    Gone,
    Changed,
    OtherVersion,
    NotYours,
}

impl std::fmt::Display for EraseRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Gone => "gone already",
            Self::Changed => "changed",
            Self::OtherVersion => "another version belongs elsewhere",
            Self::NotYours => "not yours",
        })
    }
}

impl Read<'_> {
    /// Called on the writer immediately before the feature transaction.
    /// An unreadable version cannot be presumed to belong to this package.
    pub fn app_erase_target(
        &self,
        chat: AudienceId,
        package: &[u8],
        id: Root,
    ) -> Result<Result<u64, EraseRefusal>> {
        use EraseRefusal::*;
        let local = self.state.local();
        let roster = self.trust().roster();
        if id.audience != chat
            || !self.state.can_write(chat, local)
            || !roster
                .device_owner(local)
                .is_some_and(|m| roster.device_owner(id.device) == Some(m))
            || roster.is_bridge_device(id.device)
        {
            return Ok(Err(NotYours));
        }
        if erasing(self.db, chat)? {
            return Ok(Err(Changed));
        }
        let Some(n) = records::winner(self.db, chat, id.device, id.event)? else {
            return Ok(Err(
                if self.state.erased(self.db, chat, id.device, id.event)? {
                    Gone
                } else {
                    Changed
                },
            ));
        };
        let check = |number| -> Result<Option<usize>> {
            let Some(row) = Record::read(self.db, number)? else {
                return Ok(None);
            };
            if row.damage.is_some() || row.unavailable || row.status != Status::Admitted {
                return Ok(None);
            }
            let (env, records::Facts::Entry(entry)) =
                row.checked(self.trust(), chat, row.id, self.trust().body(chat))?
            else {
                return Ok(None);
            };
            if entry.has_erase()
                || entry.feature() != FeatureLabel::App
                || entry.signer() != id.device
                || entry.event() != id.event
            {
                return Ok(None);
            }
            let Some(payload) = crate::original::opened(self.db, &row.raw)? else {
                return Ok(None);
            };
            Ok(matches!(read(&payload), lalia_proto::app::Read::Known(op) if op.package == package)
                .then(|| signed_content_len(&env)))
        };
        if records::winner_id(self.db, chat, id.device, id.event)? != Some(id.hash) {
            return Ok(Err(Changed));
        }
        let Some(size) = check(n)? else {
            return Ok(Err(NotYours));
        };
        let mut stmt = self.db.prepare(
            "SELECT record_no FROM sync_records INDEXED BY sync_other_versions
             WHERE a=? AND signer=? AND event=? AND record_no<>? AND kind=0
               AND (status>1 OR damage IS NOT NULL OR displaced IS NOT NULL)",
        )?;
        let mut rows = stmt.query(params![
            crate::names::find(self.db, chat.as_bytes())?,
            crate::names::find(self.db, id.device.as_bytes())?,
            id.event.as_bytes(),
            n
        ])?;
        while let Some(row) = rows.next()? {
            if check(row.get(0)?)?.is_none() {
                return Ok(Err(OtherVersion));
            }
        }
        Ok(Ok(if id.device == local {
            u64::try_from(size)?
        } else {
            0
        }))
    }
}
