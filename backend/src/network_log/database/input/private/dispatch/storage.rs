use super::*;

pub(in super::super) fn clear(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "DELETE FROM dispatch_wrap; DELETE FROM dispatch_plan;
        DELETE FROM dispatch_deadline; DELETE FROM dispatch_queue;",
    )
    .map_err(sql)
}

fn size(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<usize> {
    let n = row.get::<_, i64>(index)?;
    usize::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, n))
}

fn bound(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<usize>> {
    row.get::<_, Option<i64>>(index)?
        .map(|n| usize::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, n)))
        .transpose()
}

struct Plan<'a> {
    route: Route,
    body: Body,
    choice: Option<&'a Choice>,
}

impl Dispatch {
    fn plans(&self) -> impl Iterator<Item = Plan<'_>> {
        let complete = self.choices.iter().flat_map(|(&event, choices)| {
            choices.iter().map(move |(&courier, c)| Plan {
                route: Route {
                    event,
                    courier,
                    term: c.term,
                    expires: c.expires,
                },
                body: c.body,
                choice: Some(c),
            })
        });
        complete.chain(self.partial.iter().map(|p| Plan {
            route: p.route,
            body: p.body,
            choice: None,
        }))
    }

    fn wraps(&self) -> impl Iterator<Item = (bool, Id, usize, Id, &Wrap)> {
        let complete = self
            .jobs
            .iter()
            .map(|(&(courier, pos), j)| (false, courier, pos, j.event, &j.wrap));
        complete.chain(self.partial.iter().flat_map(|p| {
            p.wraps
                .iter()
                .enumerate()
                .map(move |(pos, w)| (true, p.route.courier, pos, p.route.event, w))
        }))
    }

    pub(in super::super) fn write(&self, db: &Connection) -> io::Result<()> {
        let mut insert = db
            .prepare("INSERT INTO dispatch_deadline VALUES(?,?,?)")
            .map_err(sql)?;
        for key @ (expires, event) in &self.deadlines {
            insert
                .execute((expires.to_be_bytes(), event, self.waiting.contains(key)))
                .map_err(sql)?;
        }
        let mut insert = db
            .prepare("INSERT INTO dispatch_queue VALUES(?,?)")
            .map_err(sql)?;
        for (courier, &next) in &self.next {
            insert.execute((courier, integer(next)?)).map_err(sql)?;
        }
        let mut insert = db
            .prepare("INSERT INTO dispatch_plan VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")
            .map_err(sql)?;
        for Plan {
            route: r,
            body,
            choice,
        } in self.plans()
        {
            insert
                .execute((
                    choice.is_none(),
                    r.event,
                    r.courier,
                    r.term,
                    r.expires.to_be_bytes(),
                    body.ordinal,
                    body.digest,
                    choice.map(|c| integer(c.positions.start)).transpose()?,
                    choice.map(|c| integer(c.positions.end)).transpose()?,
                    choice.is_some_and(|c| c.declined),
                    choice.is_some_and(|c| c.stored),
                    choice.is_some_and(|c| c.withdrawn),
                ))
                .map_err(sql)?;
        }
        let mut insert = db
            .prepare("INSERT INTO dispatch_wrap VALUES(?,?,?,?,?,?,?,?,?)")
            .map_err(sql)?;
        for (partial, courier, position, event, w) in self.wraps() {
            insert
                .execute((
                    partial,
                    courier,
                    integer(position)?,
                    event,
                    w.ordinal,
                    w.slot,
                    w.reader,
                    w.ticket,
                    w.digest,
                ))
                .map_err(sql)?;
        }
        Ok(())
    }

    pub(in super::super) fn compare(&self, db: &Connection) -> io::Result<()> {
        for table in [
            "dispatch_deadline",
            "dispatch_queue",
            "dispatch_plan",
            "dispatch_wrap",
        ] {
            integrity(db, table)?;
        }
        compare(
            db,
            "SELECT expires,event,waiting FROM dispatch_deadline ORDER BY expires,event",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            self.deadlines.iter().map(|k @ &(expires, event)| {
                (expires.to_be_bytes(), event, self.waiting.contains(k))
            }),
        )?;
        compare(
            db,
            "SELECT courier,next FROM dispatch_queue ORDER BY courier",
            |r| Ok((r.get(0)?, size(r, 1)?)),
            self.next.iter().map(|(&c, &n)| (c, n)),
        )?;
        compare(
            db,
            "SELECT partial,event,courier,term,expires,body,digest,start,stop,declined,stored,withdrawn
            FROM dispatch_plan ORDER BY partial,event,courier",
            |r| Ok((
                r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                r.get(6)?, bound(r,7)?, bound(r,8)?, r.get(9)?, r.get(10)?, r.get(11)?,
            )),
            self.plans().map(|Plan {route:r,body,choice}| {
                (
                    choice.is_none(), r.event, r.courier, r.term, r.expires.to_be_bytes(),
                    body.ordinal, body.digest, choice.map(|c|c.positions.start),
                    choice.map(|c|c.positions.end), choice.is_some_and(|c|c.declined),
                    choice.is_some_and(|c|c.stored), choice.is_some_and(|c|c.withdrawn),
                )
            }),
        )?;
        compare(
            db,
            "SELECT partial,courier,position,event,ordinal,slot,reader,ticket,digest
            FROM dispatch_wrap ORDER BY partial,courier,position",
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    size(r, 2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            },
            self.wraps().map(|(partial, courier, position, event, w)| {
                (
                    partial, courier, position, event, w.ordinal, w.slot, w.reader, w.ticket,
                    w.digest,
                )
            }),
        )
    }
}
