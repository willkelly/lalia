//! Offline, body-free projection. The selection commits the original
//! evidence; compare derived rows again inside each audited snapshot.
use super::*;

type Key = (u64, Id);
type PathStep = ((Id, u64, Id), Id);

pub(super) struct Decision {
    pub(super) key: Key,
    pub(super) admitted: bool,
    pub(super) service: bool,
    pub(super) cause: Option<&'static str>,
    pub(super) slot: Option<&'static str>,
    pub(super) conflict: bool,
}

pub(in crate::network_log::database) struct Resolved {
    pub(super) decisions: Vec<Decision>,
    pub(super) paths: BTreeSet<PathStep>,
    pub(super) high: BTreeMap<Id, u64>,
}

impl Candidate {
    /// Build only after full staging, with no change to the signing floor.
    pub fn stage_general_positions(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
    ) -> io::Result<()> {
        self.resolve_positions(log, roster, archive, |_| Ok(()))
    }

    pub(in crate::network_log::database) fn resolve_positions(
        &mut self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        boundary: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        let source = Source::read(log)?;
        let old = self.ready()?;
        let (head, resolved, pages) =
            self.with_audited_general(log, roster, archive, &source, |s| {
                let pages = bridge::Projection::replay(&s, roster)?;
                Ok((s.head, s.resolved, pages))
            })?;
        self.commit(old, roster, Some(head), boundary, |tx| {
            refresh::rebuild(tx, roster, archive)?;
            integrity(tx, "general_event")?;
            resolved.compare(tx)?;
            bridge::rebuild(tx, roster, archive)?;
            pages.compare(tx, roster, archive)?;
            source.recheck(log)
        })
    }

    /// Never export these positions as messages, counts or authority.
    pub fn audit_general_positions(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
    ) -> io::Result<()> {
        self.with_audited_general(log, roster, archive, &Source::read(log)?, |s| {
            s.resolved.compare(s.db)?;
            bridge::Projection::replay(&s, roster)?.compare(s.db, roster, archive)
        })
    }
}

impl Resolved {
    pub(in crate::network_log::database::input) fn compare(
        &self,
        db: &Connection,
    ) -> io::Result<()> {
        // The caller has checked general_event in this transaction.
        refresh::drained(db)?;
        integrity(db, "general_run")?;
        let mut read = db.prepare(
            "SELECT device,sequence,event,decision FROM general_run ORDER BY device,sequence,event,decision"
        ).map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        for &((device, sequence, event), decision) in &self.paths {
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if row.get::<_, Id>(0).map_err(sql)? != device
                || row.get::<_, [u8; 8]>(1).map_err(sql)? != sequence.to_be_bytes()
                || row.get::<_, Id>(2).map_err(sql)? != event
                || row.get::<_, Id>(3).map_err(sql)? != decision
            {
                return Err(invalid());
            }
        }
        if rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        let mut read = db.prepare(
            "SELECT depth,event,admitted,service,cause,slot FROM general_event ORDER BY depth,event"
        ).map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        for d in &self.decisions {
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if key(row)? != d.key
                || row.get::<_, Option<i64>>(2).map_err(sql)? != Some(i64::from(d.admitted))
                || row.get::<_, Option<i64>>(3).map_err(sql)? != Some(i64::from(d.service))
                || row.get::<_, Option<String>>(4).map_err(sql)?.as_deref() != d.cause
                || row.get::<_, Option<String>>(5).map_err(sql)?.as_deref() != d.slot
            {
                return Err(invalid());
            }
        }
        if rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        self.compare_indexes(db)
    }

    pub(in crate::network_log::database) fn compare_indexes(
        &self,
        db: &Connection,
    ) -> io::Result<()> {
        // This maximum includes locally admitted but contradicted events.
        // It is deliberately distinct from max(sequence) over all evidence.
        let mut read = db
            .prepare(
                "SELECT device,max(sequence) FROM general_event INDEXED BY admitted_high
             WHERE admitted=1 GROUP BY device ORDER BY device",
            )
            .map_err(sql)?;
        let mut rows = read.query([]).map_err(sql)?;
        for (&device, &sequence) in &self.high {
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            if row.get::<_, Id>(0).map_err(sql)? != device
                || row.get::<_, [u8; 8]>(1).map_err(sql)? != sequence.to_be_bytes()
            {
                return Err(invalid());
            }
        }
        if rows.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        let slots = self.decisions.iter().filter(|d| d.slot.is_some());
        windows(db, Direction::Older, slots.clone().rev())?;
        windows(db, Direction::Newer, slots)
    }
}

fn key(row: &rusqlite::Row<'_>) -> io::Result<Key> {
    Ok((
        u64::from_be_bytes(row.get(0).map_err(sql)?),
        row.get(1).map_err(sql)?,
    ))
}

enum Direction {
    Older,
    Newer,
}

fn windows<'a>(
    db: &Connection,
    direction: Direction,
    mut expected: impl Iterator<Item = &'a Decision>,
) -> io::Result<()> {
    let (order, op) = match direction {
        Direction::Older => ("DESC", "<"),
        Direction::Newer => ("ASC", ">"),
    };
    let mut after: Option<Key> = None;
    loop {
        let bound = if after.is_some() {
            format!("AND (g.depth,g.event){op}(?,?)")
        } else {
            String::new()
        };
        // Each group contains this event. A second verified member of
        // either group disputes it, even across a window boundary.
        let mut read = db
            .prepare(&format!(
                "SELECT g.depth,g.event,g.slot,
              EXISTS(SELECT 1 FROM general_event s INDEXED BY verified_sequence
                     WHERE s.slot IS NOT NULL AND s.device=g.device AND s.sequence=g.sequence
                     LIMIT 1 OFFSET 1)
              OR EXISTS(SELECT 1 FROM general_event p INDEXED BY verified_parent
                     WHERE p.slot IS NOT NULL AND p.device=g.device AND p.previous IS g.previous
                     LIMIT 1 OFFSET 1)
             FROM general_event g INDEXED BY verified_order WHERE g.slot IS NOT NULL {bound}
             ORDER BY g.depth {order},g.event {order} LIMIT 100"
            ))
            .map_err(sql)?;
        let mut rows = match after {
            Some((depth, event)) => read.query((depth.to_be_bytes(), event)),
            None => read.query([]),
        }
        .map_err(sql)?;
        let start = after;
        while let Some(row) = rows.next().map_err(sql)? {
            let d = expected.next().ok_or_else(invalid)?;
            if key(row)? != d.key
                || row.get::<_, bool>(3).map_err(sql)? != d.conflict
                || row.get::<_, Option<String>>(2).map_err(sql)?.as_deref() != d.slot
            {
                return Err(invalid());
            }
            after = Some(d.key);
        }
        if start == after {
            return if expected.next().is_none() {
                Ok(())
            } else {
                Err(invalid())
            };
        }
    }
}
