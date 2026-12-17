//! Reopen the exact signed page for a live locator. A writer needs
//! the prior body only to break a tie; an audit checks every winner.
use super::*;
use network_discord::{
    Cursor,
    projection::{Locator, Resolved, Winner},
};
use rusqlite::{Row, Statement};

fn winner(row: &Row<'_>) -> io::Result<Winner> {
    let first: Option<i64> = row.get(1).map_err(sql)?;
    let index: Option<i64> = row.get(2).map_err(sql)?;
    if first.is_some() != index.is_some() {
        return Err(invalid());
    }
    Ok(Winner {
        origin: row.get(0).map_err(sql)?,
        body: first.zip(index),
        identity_disputed: row.get(3).map_err(sql)?,
        text_disputed: row.get(4).map_err(sql)?,
    })
}

pub(super) fn compare(
    db: &Connection,
    expected: &Expected,
    roster: &Roster,
    archive: &Archive,
) -> io::Result<()> {
    integrity(db, "bridge_source")?;
    integrity(db, "bridge_winner")?;
    let mut source = db.prepare(
        "SELECT guild,channel,positions,observed,title FROM bridge_source ORDER BY guild,channel"
    ).map_err(sql)?;
    let mut sources = source.query([]).map_err(sql)?;
    for (key, count, title) in &expected.sources {
        let row = sources.next().map_err(sql)?.ok_or_else(invalid)?;
        if row.get::<_, [u8; 8]>(0).map_err(sql)? != key.guild.to_be_bytes()
            || row.get::<_, [u8; 8]>(1).map_err(sql)? != key.channel.to_be_bytes()
            || usize::try_from(row.get::<_, i64>(2).map_err(sql)?).ok() != Some(*count)
            || row.get::<_, Option<[u8; 8]>>(3).map_err(sql)?
                != title.as_ref().map(|t| t.observed_ms.to_be_bytes())
            || row.get::<_, Option<String>>(4).map_err(sql)?.as_deref()
                != title.as_ref().map(|t| t.name.as_str())
        {
            return Err(invalid());
        }
    }
    let mut read = db
        .prepare(
            "SELECT origin,first,row_number,identity_disputed,text_disputed,message,guild,channel
         FROM bridge_winner ORDER BY message,guild,channel",
        )
        .map_err(sql)?;
    let mut rows = read.query([]).map_err(sql)?;
    let room = General::open(roster).map_err(|_| invalid())?;
    let mut reader = Reader::new(db, roster, archive, &room)?;
    for (key, value) in &expected.winners {
        let (message, guild, channel) = *key;
        let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
        let current = winner(row)?;
        if row.get::<_, [u8; 8]>(5).map_err(sql)? != message.to_be_bytes()
            || row.get::<_, [u8; 8]>(6).map_err(sql)? != guild.to_be_bytes()
            || row.get::<_, [u8; 8]>(7).map_err(sql)? != channel.to_be_bytes()
            || &current != value
            || reader.resolve(*key, current)?.live() != value.body.is_some()
        {
            return Err(invalid());
        }
    }
    if sources.next().map_err(sql)?.is_some() || rows.next().map_err(sql)?.is_some() {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
impl Candidate {
    // Exercise the cold handoff inside the actual audited snapshot. This
    // is synthetic only: no policy adapter yet authorizes live exposure.
    pub(in crate::network_log::database) fn fixture_bridge(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        before_handoff: impl FnOnce(),
    ) -> io::Result<Vec<serde_json::Value>> {
        self.with_audited_general(log, roster, archive, &Source::read(log)?, |s| {
            s.resolved.compare(s.db)?;
            Projection::replay(&s, roster)?.compare(s.db, roster, archive)?;
            let mut reader = Reader::new(s.db, roster, archive, s.room)?;
            let mut views = Vec::new();
            for (key, collision) in window::read(s.db, None, window::Direction::Newer, None)? {
                let current = reader.get(key)?.ok_or_else(invalid)?;
                views.push(reader.resolve(key, current)?.view(key, collision));
            }
            before_handoff();
            Ok(views)
        })
    }
}

// Confined to one audited transaction with a fixed roster. Cache at
// most one authenticated page, never an authorization across snapshots.
struct Reader<'a> {
    roster: &'a Roster,
    archive: &'a Archive,
    room: &'a General,
    prior: Statement<'a>,
    revision: Statement<'a>,
    page: Statement<'a>,
    cached: Option<(i64, VerifiedPage)>,
}

impl<'a> Reader<'a> {
    fn new(
        db: &'a Connection,
        roster: &'a Roster,
        archive: &'a Archive,
        room: &'a General,
    ) -> io::Result<Self> {
        Ok(Self {
            roster, archive, room, cached: None,
            prior: db.prepare(
                "SELECT origin,first,row_number,identity_disputed,text_disputed FROM bridge_winner
                 WHERE message=? AND guild=? AND channel=?"
            ).map_err(sql)?,
            revision: db.prepare(
                "SELECT 1 FROM bridge_revision r
                 JOIN bridge_page p ON p.first=r.first AND p.guild=r.guild AND p.channel=r.channel
                 WHERE r.first=? AND r.row_number=? AND r.message=? AND r.guild=? AND r.channel=?"
            ).map_err(sql)?,
            page: db.prepare(
                "SELECT c.event,c.digest,i.wire FROM general_carrier c
                 JOIN general_event g ON g.first=c.ordinal AND g.event=c.event
                 JOIN input i ON i.ordinal=g.first
                 WHERE c.ordinal=? AND g.slot='event' AND g.service=1 AND i.control=0"
            ).map_err(sql)?,
        })
    }

    fn get(&mut self, (message, guild, channel): Cursor) -> io::Result<Option<Winner>> {
        let args = (
            message.to_be_bytes(),
            guild.to_be_bytes(),
            channel.to_be_bytes(),
        );
        let mut rows = self.prior.query(args).map_err(sql)?;
        rows.next().map_err(sql)?.map(winner).transpose()
    }

    fn load(
        &mut self,
        at: Locator,
        (message, guild, channel): Cursor,
    ) -> io::Result<&VerifiedPage> {
        let args = (
            at.0,
            at.1,
            message.to_be_bytes(),
            guild.to_be_bytes(),
            channel.to_be_bytes(),
        );
        if !self.revision.exists(args).map_err(sql)? {
            return Err(invalid());
        }
        if self.cached.as_ref().is_none_or(|(first, _)| *first != at.0) {
            self.cached = None;
            let mut rows = self.page.query([at.0]).map_err(sql)?;
            let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
            let page =
                checked_page(row, self.roster, self.archive, self.room)?.ok_or_else(invalid)?;
            self.cached = Some((at.0, page));
        }
        Ok(&self.cached.as_ref().ok_or_else(invalid)?.1)
    }

    fn resolve(&mut self, key: Cursor, current: Winner) -> io::Result<Resolved<'_>> {
        current.resolve(key, |at| self.load(at, key))
    }
}

pub(super) struct Writer<'a> {
    reader: Reader<'a>,
    source: Statement<'a>,
    count: Statement<'a>,
    put: Statement<'a>,
}

impl<'a> Writer<'a> {
    pub(super) fn new(
        db: &'a Connection,
        roster: &'a Roster,
        archive: &'a Archive,
        room: &'a General,
    ) -> io::Result<Self> {
        Ok(Self {
            reader: Reader::new(db, roster, archive, room)?,
            source: db.prepare(
                "INSERT INTO bridge_source(guild,channel,positions,observed,title) VALUES(?,?,0,?,?)
                 ON CONFLICT(guild,channel) DO UPDATE SET observed=excluded.observed,title=excluded.title
                 WHERE excluded.observed IS NOT NULL AND (bridge_source.observed IS NULL OR
                    (excluded.observed,excluded.title)>(bridge_source.observed,bridge_source.title))"
            ).map_err(sql)?,
            count: db.prepare(
                "UPDATE bridge_source SET positions=positions+? WHERE guild=? AND channel=?"
            ).map_err(sql)?,
            put: db.prepare(
                "INSERT INTO bridge_winner(message,guild,channel,origin,first,row_number,identity_disputed,text_disputed)
                 VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(message,guild,channel) DO UPDATE SET
                 origin=excluded.origin,first=excluded.first,row_number=excluded.row_number,
                 identity_disputed=excluded.identity_disputed,text_disputed=excluded.text_disputed"
            ).map_err(sql)?,
        })
    }

    pub(super) fn observe(&mut self, first: i64, page: &VerifiedPage) -> io::Result<()> {
        let guild = page.channel.guild.to_be_bytes();
        let channel = page.channel.channel.to_be_bytes();
        let title = page.title.as_ref();
        self.source
            .execute((
                guild,
                channel,
                title.map(|t| t.observed_ms.to_be_bytes()),
                title.map(|t| t.name.as_str()),
            ))
            .map_err(sql)?;
        let mut added = 0i64;
        for (row, message) in (0i64..).zip(page.ids()) {
            let id = message.to_be_bytes();
            let key = (message, page.channel.guild, page.channel.channel);
            let old = self.reader.get(key)?;
            added += i64::from(old.is_none());
            let next = page.update((first, row), old, |at| self.reader.load(at, key))?;
            let (ordinal, index) = next.body.unzip();
            self.put
                .execute((
                    id,
                    guild,
                    channel,
                    next.origin,
                    ordinal,
                    index,
                    next.identity_disputed,
                    next.text_disputed,
                ))
                .map_err(sql)?;
        }
        if added != 0 && self.count.execute((added, guild, channel)).map_err(sql)? != 1 {
            return Err(invalid());
        }
        Ok(())
    }
}
