//! General admission and scoped Discord claims are separate decisions.
//! Keep each selected page (including rejections), but never its body.
use super::*;
use network_discord::{
    ChannelId, VerifiedPage,
    projection::{Expected, Replay},
};
use std::collections::BTreeMap;

mod window;
mod winner;

struct Page {
    event: Id,
    digest: Id,
    accepted: Option<(ChannelId, Vec<u64>)>,
}

pub(super) struct Projection {
    pages: BTreeMap<i64, Page>,
    expected: Expected,
}

impl Projection {
    // Core chooses the complete set in channel order from the locked
    // journal. Reorder by first occurrence, never by deposit or receipt.
    pub(super) fn replay(snapshot: &audit::Audited<'_>, roster: &Roster) -> io::Result<Self> {
        let mut ordered = BTreeMap::new();
        for (event, bytes) in snapshot
            .room
            .discord_carriers(roster)
            .map_err(|_| invalid())?
        {
            if ordered
                .insert(snapshot.first(&event)?, (event, Zeroizing::new(bytes)))
                .is_some()
            {
                return Err(invalid());
            }
        }
        let mut pages = BTreeMap::new();
        let mut replay = Replay::default();
        for (first, (event, payload)) in ordered {
            let accepted = match VerifiedPage::unpack(roster, &payload) {
                Ok(verified) => {
                    let keys = (verified.channel, verified.ids().collect());
                    replay.observe(first, verified)?;
                    Some(keys)
                }
                Err(_) => None,
            };
            let page = Page {
                event,
                digest: *blake3::hash(&payload).as_bytes(),
                accepted,
            };
            pages.insert(first, page);
        }
        Ok(Self {
            pages,
            expected: replay.finish()?,
        })
    }

    pub(super) fn compare(
        &self,
        db: &Connection,
        roster: &Roster,
        archive: &Archive,
    ) -> io::Result<()> {
        integrity(db, "bridge_page")?;
        integrity(db, "bridge_revision")?;
        // A missing carrier must not hide a surplus page via an inner join.
        let mut pages = db
            .prepare(
                "SELECT p.first,c.event,c.digest,p.guild,p.channel
             FROM bridge_page p LEFT JOIN general_carrier c ON c.ordinal=p.first ORDER BY p.first",
            )
            .map_err(sql)?;
        let mut revisions = db
            .prepare(
                "SELECT first,row_number,guild,channel,message FROM bridge_revision
             ORDER BY first,row_number",
            )
            .map_err(sql)?;
        let mut pages = pages.query([]).map_err(sql)?;
        let mut revisions = revisions.query([]).map_err(sql)?;
        for (&first, page) in &self.pages {
            let row = pages.next().map_err(sql)?.ok_or_else(invalid)?;
            let channel = page.accepted.as_ref().map(|(key, _)| key);
            if row.get::<_, i64>(0).map_err(sql)? != first
                || row.get::<_, Id>(1).map_err(sql)? != page.event
                || row.get::<_, Id>(2).map_err(sql)? != page.digest
                || row.get::<_, Option<[u8; 8]>>(3).map_err(sql)?
                    != channel.map(|k| k.guild.to_be_bytes())
                || row.get::<_, Option<[u8; 8]>>(4).map_err(sql)?
                    != channel.map(|k| k.channel.to_be_bytes())
            {
                return Err(invalid());
            }
            if let Some((key, messages)) = &page.accepted {
                for (index, message) in (0i64..).zip(messages) {
                    let row = revisions.next().map_err(sql)?.ok_or_else(invalid)?;
                    if row.get::<_, i64>(0).map_err(sql)? != first
                        || row.get::<_, i64>(1).map_err(sql)? != index
                        || row.get::<_, [u8; 8]>(2).map_err(sql)? != key.guild.to_be_bytes()
                        || row.get::<_, [u8; 8]>(3).map_err(sql)? != key.channel.to_be_bytes()
                        || row.get::<_, [u8; 8]>(4).map_err(sql)? != message.to_be_bytes()
                    {
                        return Err(invalid());
                    }
                }
            }
        }
        if pages.next().map_err(sql)?.is_some() || revisions.next().map_err(sql)?.is_some() {
            return Err(invalid());
        }
        winner::compare(db, &self.expected, roster, archive)?;
        window::compare(db, &self.expected)
    }
}

// Both queries select the admitted first occurrence and bind these
// columns in the same order. Only a bad inner claim is a rejection.
fn checked_page(
    row: &rusqlite::Row<'_>,
    roster: &Roster,
    archive: &Archive,
    room: &General,
) -> io::Result<Option<VerifiedPage>> {
    let wire = row
        .get_ref(2)
        .map_err(sql)?
        .as_blob()
        .map_err(|_| invalid())?;
    let frame = stored(wire)?.verify(roster.pin().genesis, archive, room)?;
    let payload = frame.post().discord.as_ref().ok_or_else(invalid)?;
    if row.get::<_, Id>(0).map_err(sql)? != frame.post().event
        || row.get::<_, Id>(1).map_err(sql)? != *blake3::hash(payload).as_bytes()
    {
        return Err(invalid());
    }
    Ok(VerifiedPage::unpack(roster, payload).ok())
}

// Drive the writer solely from verified SQL positions, not the oracle.
pub(super) fn rebuild(db: &Connection, roster: &Roster, archive: &Archive) -> io::Result<()> {
    db.execute_batch(
        "DELETE FROM bridge_winner; DELETE FROM bridge_source;
         DELETE FROM bridge_revision; DELETE FROM bridge_page;",
    )
    .map_err(sql)?;
    let room = General::open(roster).map_err(|_| invalid())?;
    let mut winners = winner::Writer::new(db, roster, archive, &room)?;
    let mut select = db
        .prepare(
            "SELECT c.event,c.digest,i.wire,c.ordinal FROM general_carrier c
         JOIN general_event g ON g.first=c.ordinal AND g.event=c.event
         JOIN input i ON i.ordinal=c.ordinal
         WHERE g.slot='event' AND g.service=1 AND i.control=0 ORDER BY c.ordinal",
        )
        .map_err(sql)?;
    let mut page = db
        .prepare("INSERT INTO bridge_page(first,guild,channel) VALUES(?,?,?)")
        .map_err(sql)?;
    let mut revision = db
        .prepare(
            "INSERT INTO bridge_revision(first,row_number,guild,channel,message) VALUES(?,?,?,?,?)",
        )
        .map_err(sql)?;
    let mut rows = select.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let first: i64 = row.get(3).map_err(sql)?;
        let Some(verified) = checked_page(row, roster, archive, &room)? else {
            page.execute((first, rusqlite::types::Null, rusqlite::types::Null))
                .map_err(sql)?;
            continue;
        };
        let guild = verified.channel.guild.to_be_bytes();
        let channel = verified.channel.channel.to_be_bytes();
        page.execute((first, guild, channel)).map_err(sql)?;
        for (index, message) in (0i64..).zip(verified.ids()) {
            revision
                .execute((first, index, guild, channel, message.to_be_bytes()))
                .map_err(sql)?;
        }
        winners.observe(first, &verified)?;
    }
    Ok(())
}
