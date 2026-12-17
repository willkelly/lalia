//! Offline comparison only. Never serve results from a candidate: private
//! policy and suppression have not been migrated yet.
use super::{audit::Audited, *};
use lalia_core::{
    GENERAL_CHAT,
    history::channel::{Row, native_chat},
    history::search::{Coverage, Scan},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

mod ordered;

struct Document {
    id: i64,
    event: Id,
    chat: String,
    depth: u64,
    body: Zeroizing<String>,
}

struct Projection(Vec<Document>);

impl Projection {
    fn replay(snapshot: &Audited<'_>, roster: &Roster) -> io::Result<Self> {
        let mut docs = Vec::new();
        let mut add = |chat: &str, rows: Vec<Row>| -> io::Result<()> {
            for row in rows {
                let Some((_, post)) = row.message else {
                    continue;
                };
                let body = Zeroizing::new(post.text);
                if post.chat != chat {
                    return Err(invalid());
                }
                let event = row.slot.key.event();
                docs.push(Document {
                    id: snapshot.first(&event)?,
                    event,
                    chat: post.chat,
                    depth: row.slot.key.depth().ok_or_else(invalid)?,
                    body,
                });
            }
            Ok(())
        };
        add(GENERAL_CHAT, snapshot.room.rows().map_err(|_| invalid())?)?;
        if roster.general_channels() {
            let native = snapshot
                .room
                .native_channels_for_reader(roster, &snapshot.local)
                .map_err(|_| invalid())?;
            for (scope, channel) in native.channels {
                add(&native_chat(&scope), channel.rows)?;
            }
        }
        // Core returns each timeline oldest first. Retain its independent
        // order for the search oracle, including ties and conflicts.
        Ok(Self(docs))
    }

    #[cfg(test)]
    fn rebuild(&self, db: &Connection) -> io::Result<()> {
        // The previous content might itself be wrong. Discard the entire
        // posting list before replacing content, not just known old terms.
        db.execute_batch(
            "INSERT INTO search_fts(search_fts) VALUES('delete-all');
             DELETE FROM search_doc;",
        )
        .map_err(sql)?;
        let mut insert = db
            .prepare("INSERT INTO search_doc(id,event,chat,depth,body) VALUES(?,?,?,?,?)")
            .map_err(sql)?;
        for doc in &self.0 {
            insert
                .execute((
                    doc.id,
                    doc.event,
                    &doc.chat,
                    doc.depth.to_be_bytes(),
                    doc.body.as_str(),
                ))
                .map_err(sql)?;
        }
        // Offline only. A live update must not optimize the entire index.
        db.execute_batch("INSERT INTO search_fts(search_fts) VALUES('rebuild'),('optimize');")
            .map_err(sql)?;
        self.audit(db)
    }

    fn audit(&self, db: &Connection) -> io::Result<()> {
        integrity(db, "search_doc")?;
        let count: i64 = db
            .query_row("SELECT count(*) FROM search_doc NOT INDEXED", [], |r| {
                r.get(0)
            })
            .map_err(sql)?;
        if usize::try_from(count).ok() != Some(self.0.len()) {
            return Err(invalid());
        }
        let mut read = db
            .prepare("SELECT event,chat,depth,body FROM search_doc WHERE id=?")
            .map_err(sql)?;
        for doc in &self.0 {
            let mut rows = read.query([doc.id]).map_err(sql)?;
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if row.get::<_, Id>(0).map_err(sql)? != doc.event
                || row
                    .get_ref(1)
                    .map_err(sql)?
                    .as_str()
                    .map_err(|_| invalid())?
                    != doc.chat
                || row.get::<_, [u8; 8]>(2).map_err(sql)? != doc.depth.to_be_bytes()
                || row
                    .get_ref(3)
                    .map_err(sql)?
                    .as_str()
                    .map_err(|_| invalid())?
                    != doc.body.as_str()
            {
                return Err(invalid());
            }
        }
        db.execute_batch("INSERT INTO search_fts(search_fts,rank) VALUES('integrity-check',1);")
            .map_err(sql)
    }

    fn query(
        &self,
        db: &Connection,
        chat: &str,
        literal: &str,
        cancelled: &AtomicBool,
        check: impl FnMut(Id) -> io::Result<()>,
    ) -> io::Result<()> {
        let timeline = self.0.iter().rev().filter(|doc| doc.chat == chat);
        // A NUL in the input to the tokenizer can also affect coverage
        // after that byte, even when the needle itself contains no NUL.
        let indexed = literal.chars().nth(2).is_some()
            && !literal.contains('\0')
            && !timeline.clone().any(|doc| doc.body.contains('\0'));
        if indexed {
            let mut quoted = Zeroizing::new(String::with_capacity(2 * literal.len() + 2));
            quoted.push('"');
            for c in literal.chars() {
                if c == '"' {
                    quoted.push('"');
                }
                quoted.push(c);
            }
            quoted.push('"');
            visit(
                db,
                "SELECT event FROM search_fts JOIN search_doc ON id=search_fts.rowid
                 WHERE search_fts MATCH ? AND chat=? AND instr(search_doc.body,?)>0
                 ORDER BY depth DESC,event DESC",
                (quoted.as_str(), chat, literal),
                cancelled,
                check,
            )
        } else {
            self.ordered(db, chat, literal, cancelled, check)
        }
    }

    fn ordered(
        &self,
        db: &Connection,
        chat: &str,
        literal: &str,
        cancelled: &AtomicBool,
        mut check: impl FnMut(Id) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut timeline = self.0.iter().rev().filter(|doc| doc.chat == chat);
        let mut generation = [0; 32];
        random(&mut generation)?;
        let upper = timeline.clone().next().map(|doc| (doc.depth, doc.event));
        let mut scan = Scan::new(generation, upper);
        loop {
            let offer = match scan.offer() {
                Some(empty) => empty,
                None => ordered::read(db, &mut scan, chat, literal, cancelled, |key, id| {
                    let doc = timeline.next().ok_or_else(invalid)?;
                    if key != (doc.depth, doc.event) || id != doc.id {
                        return Err(invalid());
                    }
                    Ok(())
                })?,
            };
            running(cancelled)?;
            let slice = scan.consume(offer).ok_or_else(invalid)?;
            for (_, event) in slice.hits {
                check(event)?;
            }
            match slice.coverage {
                Coverage::More => (),
                Coverage::Complete if timeline.next().is_none() => return Ok(()),
                _ => return Err(invalid()),
            }
        }
    }

    fn compare(
        &self,
        db: &Connection,
        chat: &str,
        literal: &str,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        let mut expected = self
            .0
            .iter()
            .rev()
            .filter(|doc| doc.chat == chat && doc.body.contains(literal));
        self.query(db, chat, literal, cancelled, |event| {
            if expected.next().map(|doc| doc.event) != Some(event) {
                return Err(invalid());
            }
            Ok(())
        })?;
        if expected.next().is_some() {
            return Err(invalid());
        }
        Ok(())
    }
}

fn visit(
    db: &Connection,
    query: &str,
    params: impl rusqlite::Params,
    cancelled: &AtomicBool,
    mut check: impl FnMut(Id) -> io::Result<()>,
) -> io::Result<()> {
    let mut statement = db.prepare(query).map_err(sql)?;
    let mut rows = statement.query(params).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        running(cancelled)?;
        check(row.get(0).map_err(sql)?)?;
    }
    Ok(())
}

fn running(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

impl Candidate {
    /// Synthetic fixtures only. Production must build search last, after
    /// verifying suppression, erasure and private policy for every source.
    #[cfg(test)]
    pub(in crate::network_log::database) fn rebuild_general_search(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
    ) -> io::Result<()> {
        self.rebuild_search(log, roster, archive, |_| Ok(()))
    }

    #[cfg(test)]
    pub(in crate::network_log::database) fn rebuild_search(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        let old = self.ready()?;
        let (head, docs) =
            self.with_audited_general(log, roster, archive, &source, |snapshot| {
                Ok((snapshot.head, Projection::replay(&snapshot, roster)?))
            })?;
        self.commit(old, roster, Some(head), boundary, |tx| {
            docs.rebuild(tx)?;
            source.recheck(log)
        })
    }

    #[cfg(test)]
    pub(in crate::network_log::database) fn fixture_matches(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        chat: &str,
        literal: &str,
    ) -> io::Result<Vec<Id>> {
        self.with_audited_general(log, roster, archive, &Source::read(log)?, |snapshot| {
            let docs = Projection::replay(&snapshot, roster)?;
            docs.audit(snapshot.db)?;
            let mut ids = Vec::new();
            docs.query(
                snapshot.db,
                chat,
                literal,
                &AtomicBool::new(false),
                |event| {
                    ids.push(event);
                    Ok(())
                },
            )?;
            Ok(ids)
        })
    }

    /// Check every document and the complete newest-first literal result
    /// against core. No text, counts or IDs leave the migration audit.
    pub fn audit_general_search(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        chat: &str,
        literal: &str,
    ) -> io::Result<()> {
        self.audit_search(log, roster, archive, chat, literal, &AtomicBool::new(false))
    }

    /// Use a fresh one-way stop flag per operation. The connection is
    /// exclusively borrowed until the SQL progress hook is removed.
    pub fn audit_general_search_until(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        chat: &str,
        literal: &str,
        cancelled: Arc<AtomicBool>,
    ) -> io::Result<()> {
        running(&cancelled)?;
        let flag = Arc::clone(&cancelled);
        self.with_progress(
            move || flag.load(Ordering::Acquire),
            |db| db.audit_search(log, roster, archive, chat, literal, &cancelled),
        )?;
        running(&cancelled)
    }

    fn with_progress(
        &mut self,
        stop: impl FnMut() -> bool + Send + 'static,
        read: impl FnOnce(&Self) -> io::Result<()>,
    ) -> io::Result<()> {
        self.db.progress_handler(512, Some(stop)).map_err(sql)?;
        let result = read(self);
        if let Err(error) = self.db.progress_handler(0, None::<fn() -> bool>) {
            self.selected = None;
            return Err(sql(error));
        }
        result
    }

    fn audit_search(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        chat: &str,
        literal: &str,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        if !(1..=256).contains(&literal.len()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.with_audited_general(log, roster, archive, &Source::read(log)?, |snapshot| {
            running(cancelled)?;
            let docs = Projection::replay(&snapshot, roster)?;
            docs.audit(snapshot.db)?;
            docs.compare(snapshot.db, chat, literal, cancelled)
        })
    }
}
