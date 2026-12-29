//! A caller-owned cursor. No recovery job or credential in the database.
use super::*;
use lalia_proto::ids::KeyId;
use lalia_proto::sync::T;

#[derive(Clone, Copy, Default)]
pub struct RecoveryCursor {
    after: Option<AudienceId>,
    within: Option<(AudienceId, WrapPosition)>,
}

#[derive(Clone, Copy)]
struct WrapPosition(DeviceId, KeyId, DeviceId, EntryHash);

pub struct RecoveryPage {
    pub audience: AudienceId,
    pub readable: bool,
    pub wraps: Vec<SignedEnvelope>,
    pub next: RecoveryCursor,
}

impl Read<'_> {
    /// Visit at most one DM per turn, including empty and inaccessible
    /// ones. Reserve space for the DM and all wrap probes and originals.
    pub fn recovery_page(
        &self,
        reader: DeviceId,
        cursor: RecoveryCursor,
    ) -> Result<Option<RecoveryPage>> {
        let (a, position) = match cursor.within {
            Some((a, p)) => (a, Some(p)),
            None => {
                let after = cursor.after.as_ref().map_or(&[][..], |a| a.as_bytes());
                let Some(a) = self
                    .db
                    .query_row(
                        "SELECT a FROM sync_bodies WHERE a>? ORDER BY a LIMIT 1",
                        [after],
                        |r| Ok(AudienceId::from_bytes(r.get(0)?)),
                    )
                    .optional()?
                else {
                    return Ok(None);
                };
                (a, None)
            }
        };
        let trust = self.trust();
        let mut page = RecoveryPage {
            audience: a,
            readable: trust.body(a).is_some()
                && trust.rights(self.state.config.local, a).reads
                && trust.rights(reader, a).reads,
            wraps: Vec::new(),
            next: RecoveryCursor {
                after: Some(a),
                within: None,
            },
        };
        if !page.readable {
            return Ok(Some(page));
        }

        let limit = T.min(jobs::OPEN).min((jobs::K - 1) / 3);
        let after: (&[u8], &[u8], &[u8], &[u8]) = match &position {
            Some(WrapPosition(s, k, d, id)) => {
                (s.as_bytes(), k.as_bytes(), d.as_bytes(), id.as_bytes())
            }
            None => (&[], &[], &[], &[]),
        };

        // sync_coverage also orders competing originals within a key.
        // A failed opening must not hide a later, usable wrap of that key.
        let mut stmt = self.db.prepare(
            "SELECT (SELECT id FROM names WHERE short=sender),(SELECT id FROM names WHERE short=key_id),(SELECT id FROM names WHERE short=signer),id FROM sync_records
             WHERE a=(SELECT short FROM names WHERE id=?) AND recipient=(SELECT short FROM names WHERE id=?) AND kind=1 AND damage IS NULL
             AND (sender,key_id,signer,id)>(ifnull((SELECT short FROM names WHERE id=?),0),
             (SELECT short FROM names WHERE id=?),(SELECT short FROM names WHERE id=?),?)
             ORDER BY sender,key_id,signer,id LIMIT ?",
        )?;
        let mut rows = stmt.query(params![
            a.as_bytes(),
            reader.as_bytes(),
            after.0,
            after.1,
            after.2,
            after.3,
            i64::try_from(limit)?
        ])?;
        for i in 1..=limit {
            let Some(row) = rows.next()? else { break };
            let sender = DeviceId::from_bytes(row.get(0)?);
            let key = KeyId::from_bytes(row.get(1)?);
            let signer = DeviceId::from_bytes(row.get(2)?);
            let id = EntryHash::from_bytes(row.get(3)?);
            if i == limit {
                page.next.within = Some((a, WrapPosition(sender, key, signer, id)));
            }
            if trust.wrap_roles(a, signer, sender, reader) {
                let env = self.saved_envelope(a, id)?.context("missing reader wrap")?;
                if !self.installed(a, sender, key)? {
                    page.wraps.push(env);
                }
            }
        }
        Ok(Some(page))
    }
}
