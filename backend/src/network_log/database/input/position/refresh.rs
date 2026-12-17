//! Replay first arrivals with a bounded set of open statements. The
//! independent eager audit checks the result before the transaction commits.
use super::*;
use rusqlite::Statement;

pub(super) fn drained(db: &Connection) -> io::Result<()> {
    if db
        .query_row("SELECT EXISTS(SELECT 1 FROM general_work)", [], |r| {
            r.get(0)
        })
        .map_err(sql)?
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn rebuild(db: &Connection, roster: &Roster, archive: &Archive) -> io::Result<()> {
    // Only a rebuild from independently checked inputs may discard a
    // leftover queue. Never resume its instructions or clear on inspection.
    integrity(db, "general_work")?;
    db.execute_batch(
        "DELETE FROM general_work;
         DELETE FROM general_run;
         UPDATE general_event SET admitted=NULL,service=NULL,cause=NULL,slot=NULL;",
    )
    .map_err(sql)?;
    let room = General::open(roster).map_err(|_| invalid())?;
    let mut refresh = Refresh::new(db, &room, roster, archive)?;
    // A detached tip already proves its first edge, even if the packet
    // never arrives or another path needs it as an intermediate.
    for tip in room.witnesses(roster).map_err(|_| invalid())? {
        refresh.mark(tip.position(), tip.decision())?;
        match tip.previous(None).map_err(|_| invalid())? {
            WitnessStep::Previous(parent) => {
                refresh.mark(parent.position(), parent.decision())?;
            }
            WitnessStep::End => (),
            WitnessStep::Waiting => return Err(invalid()),
        }
    }
    // Finish each SELECT before modifying general_event. All historical
    // lookups are bounded by this occurrence, never later staged inputs.
    let mut next = db
        .prepare("SELECT first,event FROM general_event WHERE first>? ORDER BY first LIMIT 1")
        .map_err(sql)?;
    while let Some((first, event)) = next
        .query_row([refresh.through], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(sql)?
    {
        refresh.through = first;
        refresh.arrive(event)?;
    }
    Ok(())
}

type Position = (Id, u64, Id);

struct Refresh<'a> {
    room: &'a General,
    roster: &'a Roster,
    archive: &'a Archive,
    through: i64,
    lookup: Statement<'a>,
    packet: Statement<'a>,
    reach: Statement<'a>,
    decisions: Statement<'a>,
    enqueue: Statement<'a>,
    claimants: Statement<'a>,
    children: Statement<'a>,
    first: Statement<'a>,
    remove: Statement<'a>,
    classify: Statement<'a>,
}

impl<'a> Refresh<'a> {
    fn new(
        db: &'a Connection,
        room: &'a General,
        roster: &'a Roster,
        archive: &'a Archive,
    ) -> io::Result<Self> {
        let prepare = |sql_text: &str| db.prepare(sql_text).map_err(sql);
        Ok(Self {
            room,
            roster,
            archive,
            through: -1,
            lookup: prepare(
                "SELECT record,cause IS NOT NULL FROM general_event WHERE event=? AND first<=?",
            )?,
            packet: prepare(
                "SELECT wire FROM input JOIN general_event ON ordinal=first WHERE event=?",
            )?,
            reach: prepare("INSERT INTO general_run VALUES(?,?,?,?) ON CONFLICT DO NOTHING")?,
            decisions: prepare(
                "SELECT decision FROM general_run
                 WHERE device=? AND sequence=? AND event=? AND decision>?
                 ORDER BY decision LIMIT 1",
            )?,
            enqueue: prepare("INSERT INTO general_work VALUES(?,?) ON CONFLICT DO NOTHING")?,
            claimants: prepare(
                "INSERT INTO general_work
                 SELECT depth,event FROM general_claim c JOIN general_event g ON g.first=c.source
                 WHERE c.target=? AND c.source<? ON CONFLICT DO NOTHING",
            )?,
            children: prepare(
                "INSERT INTO general_work
                 SELECT depth,event FROM general_claim c JOIN general_event g ON g.first=c.source
                 WHERE c.target=?1 AND c.source<=?2 AND g.previous=?1 AND g.depth>?3
                 ON CONFLICT DO NOTHING",
            )?,
            first: prepare("SELECT depth,event FROM general_work ORDER BY depth,event LIMIT 1")?,
            remove: prepare("DELETE FROM general_work WHERE depth=? AND event=?")?,
            classify: prepare(
                "UPDATE general_event SET admitted=?,service=?,cause=?,slot=? WHERE event=?",
            )?,
        })
    }

    fn lookup(&mut self, event: Id) -> io::Result<Option<(GeneralPosition, bool)>> {
        let mut rows = self.lookup.query((event, self.through)).map_err(sql)?;
        let Some(row) = rows.next().map_err(sql)? else {
            return Ok(None);
        };
        let record = row
            .get_ref(0)
            .map_err(sql)?
            .as_blob()
            .map_err(|_| invalid())?;
        let fact = position(self.room, record)?;
        if fact.event() != event {
            return Err(invalid());
        }
        Ok(Some((fact, row.get(1).map_err(sql)?)))
    }

    fn mark(&mut self, (device, sequence, event): Position, decision: Id) -> io::Result<bool> {
        Ok(self
            .reach
            .execute((device, sequence.to_be_bytes(), event, decision))
            .map_err(sql)?
            == 1)
    }

    fn enqueue(&mut self, fact: &GeneralPosition) -> io::Result<()> {
        self.enqueue
            .execute((fact.depth().to_be_bytes(), fact.event()))
            .map_err(sql)?;
        Ok(())
    }

    fn next_decision(
        &mut self,
        fact: &GeneralPosition,
        after: Option<Id>,
    ) -> io::Result<Option<Id>> {
        let lower = after.as_ref().map_or(&[][..], |id| id.as_slice());
        self.decisions
            .query_row(
                (
                    fact.grant().device,
                    fact.sequence().to_be_bytes(),
                    fact.event(),
                    lower,
                ),
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)
    }

    fn extend(&mut self, start: &GeneralPosition, decision: Id) -> io::Result<()> {
        let device = start.grant().device;
        let mut sequence = start.sequence();
        let mut previous = start.previous();
        while let Some(event) = previous {
            sequence = sequence
                .checked_sub(1)
                .filter(|&n| n > 0)
                .ok_or_else(invalid)?;
            if !self.mark((device, sequence, event), decision)? {
                break;
            }
            let Some((fact, _)) = self.lookup(event)? else {
                break;
            };
            if fact.grant().device != device
                || fact.sequence() != sequence
                || !fact.witnessed_grant(self.roster, &decision)
            {
                break;
            }
            self.enqueue(&fact)?;
            previous = fact.previous();
        }
        Ok(())
    }

    fn arrive(&mut self, event: Id) -> io::Result<()> {
        let (fact, _) = self.lookup(event)?.ok_or_else(invalid)?;
        self.enqueue(&fact)?;
        self.claimants.execute((event, self.through)).map_err(sql)?;
        let mut after = None;
        while let Some(decision) = self.next_decision(&fact, after)? {
            if fact.witnessed_grant(self.roster, &decision) {
                self.extend(&fact, decision)?;
            }
            after = Some(decision);
        }
        while let Some((depth, event)) = self
            .first
            .query_row([], |r| Ok((r.get::<_, [u8; 8]>(0)?, r.get::<_, Id>(1)?)))
            .optional()
            .map_err(sql)?
        {
            if self.remove.execute((depth, event)).map_err(sql)? != 1 {
                return Err(invalid());
            }
            let (fact, rejected) = self.lookup(event)?.ok_or_else(invalid)?;
            if fact.depth().to_be_bytes() != depth {
                return Err(invalid());
            }
            if self.classify(&fact)? != rejected {
                // Once a header is known, only a change of invalidity can
                // propagate, and only to strictly deeper predecessor children.
                self.children
                    .execute((event, self.through, depth))
                    .map_err(sql)?;
            }
        }
        Ok(())
    }

    fn classify(&mut self, fact: &GeneralPosition) -> io::Result<bool> {
        let cause = fact
            .contradiction(|id| self.lookup(id))
            .map_err(|e| match e {
                PositionError::Read(error) => error,
                PositionError::Mismatch => invalid(),
            })?;
        let mut admitted = fact.permitted(self.roster, true, None);
        let mut service = fact.permitted(self.roster, false, None);
        let mut after = None;
        while let Some(decision) = self.next_decision(fact, after)? {
            if fact.witnessed_grant(self.roster, &decision) {
                admitted = true;
                service = true;
                break;
            }
            after = Some(decision);
        }
        let slot = if admitted && cause.is_none() {
            let mut rows = self.packet.query([fact.event()]).map_err(sql)?;
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            let packet = row
                .get_ref(0)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?;
            Some(slot_kind(
                self.room,
                self.roster,
                self.archive,
                fact,
                packet,
            )?)
        } else {
            None
        };
        if self
            .classify
            .execute((
                admitted,
                service,
                cause_tag(fact, cause)?,
                slot,
                fact.event(),
            ))
            .map_err(sql)?
            != 1
        {
            return Err(invalid());
        }
        Ok(cause.is_some())
    }
}
