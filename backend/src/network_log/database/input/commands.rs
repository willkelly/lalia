//! Recall is local work, not a projection of chat. Only the frozen
//! authenticated legacy journal can supply its missing or hidden entries.
use super::*;
use crate::network_commands::migration::Snapshot;

impl Candidate {
    fn commands(&self, log: &Log, source: &Source, secret: &SigningKey) -> io::Result<Snapshot> {
        let [_, _, _, signing] = self.member;
        if secret.verifying_key().to_bytes() != signing {
            return Err(invalid());
        }
        Snapshot::inspect(
            &Archive::command_history(secret),
            self.genesis,
            source.commands(log)?.as_ref().map(|bytes| bytes.as_slice()),
        )
    }

    /// Import into the isolated candidate only. No worker, repair,
    /// quarantine or user-visible recall during migration.
    pub fn stage_commands(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        secret: &SigningKey,
    ) -> io::Result<()> {
        self.copy_commands(log, roster, archive, secret, |_| Ok(()))
    }

    pub(in crate::network_log::database) fn copy_commands(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        secret: &SigningKey,
        boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        let old = self.ready()?;
        let source = Source::read(log)?;
        let head = self.with_audited_general(log, roster, archive, &source, |s| Ok(s.head))?;
        let history = self.commands(log, &source, secret)?;
        self.commit(old, roster, Some(head), boundary, |tx| {
            tx.execute_batch("DELETE FROM command; DELETE FROM command_head;")
                .map_err(sql)?;
            tx.execute(
                "INSERT INTO command_head VALUES(1,?)",
                [history.extensions()?.as_slice()],
            )
            .map_err(sql)?;
            let mut insert = tx
                .prepare("INSERT INTO command VALUES(?,?,?)")
                .map_err(sql)?;
            for (ordinal, row) in (0i64..).zip(history.rows()) {
                let (visible, map) = row?;
                insert
                    .execute((ordinal, visible, map.as_slice()))
                    .map_err(sql)?;
            }
            compare(tx, &history)?;
            source.recheck(log)
        })?;
        source.recheck(log)
    }

    /// Recheck all retained maps and indexed recall against the exact
    /// locked source in this transaction. Return no commands or targets.
    pub fn audit_commands(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        secret: &SigningKey,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        self.with_audited_general(log, roster, archive, &source, |s| {
            compare(s.db, &self.commands(log, &source, secret)?)
        })
    }
}

fn compare(db: &Connection, history: &Snapshot) -> io::Result<()> {
    integrity(db, "command_head")?;
    integrity(db, "command")?;
    if !db
        .query_row(
            "SELECT count(*)=1 AND singleton=1 AND extensions=? FROM command_head",
            [history.extensions()?.as_slice()],
            |r| r.get::<_, bool>(0),
        )
        .map_err(sql)?
    {
        return Err(invalid());
    }
    let mut read = db
        .prepare("SELECT ordinal,visible,fields FROM command ORDER BY ordinal")
        .map_err(sql)?;
    let mut rows = read.query([]).map_err(sql)?;
    for (ordinal, expected) in (0i64..).zip(history.rows()) {
        let (visible, map) = expected?;
        let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
        if row.get::<_, i64>(0).map_err(sql)? != ordinal
            || row.get::<_, i64>(1).map_err(sql)? != i64::from(visible)
            || row
                .get_ref(2)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?
                != map.as_slice()
        {
            return Err(invalid());
        }
    }
    if rows.next().map_err(sql)?.is_some() {
        return Err(invalid());
    }
    for direction in ["ASC", "DESC"] {
        let mut read = db.prepare(&format!(
            "SELECT ordinal FROM command INDEXED BY command_visible WHERE visible=1 ORDER BY ordinal {direction}"
        )).map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        let mut visible = history.visible_ordinals();
        while let Some(row) = rows.next().map_err(sql)? {
            let next = if direction == "ASC" {
                visible.next()
            } else {
                visible.next_back()
            };
            let ordinal =
                usize::try_from(row.get::<_, i64>(0).map_err(sql)?).map_err(|_| invalid())?;
            if next != Some(ordinal) {
                return Err(invalid());
            }
        }
        if visible.next().is_some() {
            return Err(invalid());
        }
    }
    Ok(())
}
