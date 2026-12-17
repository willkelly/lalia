//! Full migration gate. Drive the eager reducer from the independent
//! locked journal, never from SQLite rows or the new batch classifier.
//! Both paths share stored(), Sealed::open and Sealed::verify. The wire
//! vectors and tamper tests, not this comparison, check that cryptography.
use super::*;
use std::collections::BTreeMap;

/// Derived tables have no independent rollback witness. Confine their use
/// to this exact audited snapshot. The first ordinals used for rebuilding
/// come directly from replay, never the derived SQL locators.
pub(super) struct Audited<'a> {
    // Reachable only in the inspect callback, on the transaction whose
    // full evidence and derived facts just matched independent replay.
    pub(super) db: &'a Connection,
    pub(super) room: &'a General,
    pub(super) local: Id,
    pub(super) head: Head,
    pub(super) resolved: position::Resolved,
    occurrences: BTreeMap<Id, (i64, bool)>,
    pub(super) checkpoint_found: bool,
    highest: Option<u64>,
    device: Id,
}

impl Audited<'_> {
    pub(super) fn first(&self, event: &Id) -> io::Result<i64> {
        self.occurrences
            .get(event)
            .map(|&(n, _)| n)
            .ok_or_else(invalid)
    }

    pub(super) fn high_water(&self) -> io::Result<Option<u64>> {
        let stored: Option<[u8; 8]> = self
            .db
            .query_row(
                "SELECT max(sequence) FROM general_event WHERE device=?",
                [self.device],
                |row| row.get(0),
            )
            .map_err(sql)?;
        if stored.map(u64::from_be_bytes) != self.highest {
            return Err(invalid());
        }
        Ok(self.highest)
    }
}

impl Candidate {
    pub fn audit_general(&self, log: &Log, roster: &Roster, archive: &Archive) -> io::Result<()> {
        self.with_audited_general(log, roster, archive, &Source::read(log)?, |_| Ok(()))
    }

    pub(super) fn with_audited_general<T>(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        source: &Source,
        inspect: impl FnOnce(Audited<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let db = self.db.unchecked_transaction().map_err(sql)?;
        let local = self.import_endpoint(roster)?;
        let [_, device, _, _] = self.member;
        let mut highest = None;
        let mut checkpoint_found = false;
        let head = Head::read(&db)?.ok_or_else(invalid)?;
        if head.source != source.proof {
            return Err(invalid());
        }
        let mut replay = Head::start(source.proof);
        let mut room = General::open(roster).map_err(|_| invalid())?;
        let mut occurrences = BTreeMap::new();
        let mut inputs = db
            .prepare("SELECT ordinal,control,wire FROM input ORDER BY ordinal")
            .map_err(sql)?;
        let mut events = db
            .prepare(
                "SELECT first,event,received,device,sequence,record,depth,previous
                 FROM general_event ORDER BY first",
            )
            .map_err(sql)?;
        let mut deposits = db.prepare(
            "SELECT deposit,event FROM general_event WHERE deposit IS NOT NULL ORDER BY deposit"
        ).map_err(sql)?;
        let mut receipts = db
            .prepare("SELECT ordinal,event FROM general_receipt ORDER BY ordinal")
            .map_err(sql)?;
        let mut carriers = db
            .prepare("SELECT ordinal,event,digest,units FROM general_carrier ORDER BY ordinal")
            .map_err(sql)?;
        let mut claims = db
            .prepare("SELECT source,ordinal,target FROM general_claim ORDER BY source,ordinal")
            .map_err(sql)?;
        let mut claims = claims.query([]).map_err(sql)?;
        let verifier = General::open(roster).map_err(|_| invalid())?;
        let mut inputs = inputs.query([]).map_err(sql)?;
        let mut events = events.query([]).map_err(sql)?;
        let mut deposits = deposits.query([]).map_err(sql)?;
        let mut receipts = receipts.query([]).map_err(sql)?;
        let mut carriers = carriers.query([]).map_err(sql)?;
        let count = log.import_prefix(local, roster.controls(), |n, frame| {
            let n = ordinal(n)?;
            let row = inputs.next().map_err(sql)?.ok_or_else(invalid)?;
            let (control, wire) = parts(frame);
            if row.get::<_, i64>(0).map_err(sql)? != n
                || row.get::<_, i64>(1).map_err(sql)? != i64::from(control)
                || row
                    .get_ref(2)
                    .map_err(sql)?
                    .as_blob()
                    .map_err(|_| invalid())?
                    != wire
            {
                return Err(invalid());
            }
            replay.push(n, control, wire)?;
            match frame {
                Frame::Packet([POST | ARCHIVED, ..]) => {
                    let saved = stored(wire)?;
                    let (object, inner) = saved.open(self.genesis, archive)?;
                    let post = room
                        .restore(&inner, saved.received)
                        .map_err(|_| invalid())?;
                    if post.id() != saved.id {
                        return Err(invalid());
                    }
                    if post.device() == device {
                        // Record even signatures later withdrawn by a cut or
                        // contradiction. The usable anchor can only cover them.
                        highest = highest.max(Some(post.sequence()));
                        checkpoint_found |= source.checkpoint() == Some(wire);
                    }
                    let (first, archived) = occurrences.entry(post.id()).or_insert((n, false));
                    if post.fresh() != (*first == n) {
                        return Err(invalid());
                    }
                    if object.verify(post.device(), post.signing_key())?.is_some() && !*archived {
                        compare(&mut deposits, n, post.id())?;
                        *archived = true;
                    }
                    // Inspect the offered bytes, never an earlier installed
                    // body substituted by the retention path on retry.
                    let offered = verifier.inspect(&inner).map_err(|_| invalid())?;
                    if let Some(payload) = offered.discord {
                        let row = compare(&mut carriers, n, post.id())?;
                        if row.get::<_, Id>(2).map_err(sql)? != *blake3::hash(&payload).as_bytes()
                            || row.get::<_, i64>(3).map_err(sql)?
                                != i64::try_from(network_discord::units(self.genesis, &payload)?)
                                    .map_err(|_| invalid())?
                        {
                            return Err(invalid());
                        }
                    }
                    if post.fresh() {
                        let row = compare(&mut events, n, post.id())?;
                        position::check(&verifier, row, n, post.record(), &mut claims)?;
                        if row.get::<_, i64>(2).map_err(sql)? != saved.received
                            || row.get::<_, Id>(3).map_err(sql)? != post.device()
                            || row.get::<_, [u8; 8]>(4).map_err(sql)?
                                != post.sequence().to_be_bytes()
                        {
                            return Err(invalid());
                        }
                        post.install();
                    }
                }
                Frame::Packet([RECEIPT, bytes @ ..]) => {
                    compare(&mut receipts, n, bytes.try_into().map_err(|_| invalid())?)?;
                }
                _ => {}
            }
            Ok(())
        })?;
        if ordinal(count)? != head.next || replay != head {
            return Err(invalid());
        }
        for rows in [
            &mut inputs,
            &mut events,
            &mut deposits,
            &mut receipts,
            &mut carriers,
            &mut claims,
        ] {
            if rows.next().map_err(sql)?.is_some() {
                return Err(invalid());
            }
        }
        // audit_positions also rechecks current roster authority.
        let oracle = room.audit_positions(roster).map_err(|_| invalid())?;
        let resolved = position::audit(&db, &room, roster, archive, &oracle)?;
        self.ready()?;
        let result = inspect(Audited {
            db: &db,
            room: &room,
            local,
            head,
            resolved,
            occurrences,
            highest,
            device,
            checkpoint_found,
        })?;
        source.recheck(log)?;
        self.ready()?;
        Ok(result)
    }
}

fn compare<'a, 'db>(
    rows: &'a mut rusqlite::Rows<'db>,
    n: i64,
    event: Id,
) -> io::Result<&'a rusqlite::Row<'db>> {
    let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
    if row.get::<_, i64>(0).map_err(sql)? != n || row.get::<_, Id>(1).map_err(sql)? != event {
        return Err(invalid());
    }
    Ok(row)
}
