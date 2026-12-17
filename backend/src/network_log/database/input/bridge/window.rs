//! Position-only seeks. A collision is global to the snowflake, even
//! while paging within a single source or on either side of a cursor.
use super::*;
use network_discord::Cursor;

type Position = (Cursor, bool);

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Older,
    Newer,
}

pub(super) fn read(
    db: &Connection,
    source: Option<ChannelId>,
    direction: Direction,
    after: Option<Cursor>,
) -> io::Result<Vec<Position>> {
    let (op, order) = match direction {
        Direction::Older => ("<", "DESC"),
        Direction::Newer => (">", "ASC"),
    };
    let mut args = Vec::new();
    let (index, scope, sort) = if let Some(key) = source {
        if after.is_some_and(|(_, g, c)| (g, c) != (key.guild, key.channel)) {
            return Err(invalid());
        }
        args.extend([key.guild.to_be_bytes(), key.channel.to_be_bytes()]);
        (
            "INDEXED BY bridge_order",
            "guild=? AND channel=?",
            format!("message {order}"),
        )
    } else {
        (
            "",
            "1",
            format!("message {order},guild {order},channel {order}"),
        )
    };
    let bound = if let Some((message, guild, channel)) = after {
        args.push(message.to_be_bytes());
        if source.is_some() {
            format!("AND message{op}?")
        } else {
            args.extend([guild.to_be_bytes(), channel.to_be_bytes()]);
            format!("AND (message,guild,channel){op}(?,?,?)")
        }
    } else {
        String::new()
    };
    let mut stmt = db
        .prepare(&format!(
            "SELECT message,guild,channel,
                EXISTS(SELECT 1 FROM bridge_winner other
                       WHERE other.message=w.message LIMIT 1 OFFSET 1)
         FROM bridge_winner w {index} WHERE {scope} {bound} ORDER BY {sort} LIMIT 100"
        ))
        .map_err(sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(args)).map_err(sql)?;
    let mut positions = Vec::new();
    while let Some(row) = rows.next().map_err(sql)? {
        let cursor = (
            u64::from_be_bytes(row.get(0).map_err(sql)?),
            u64::from_be_bytes(row.get(1).map_err(sql)?),
            u64::from_be_bytes(row.get(2).map_err(sql)?),
        );
        positions.push((cursor, row.get(3).map_err(sql)?));
    }
    Ok(positions)
}

fn check(db: &Connection, source: Option<ChannelId>, expected: &[Position]) -> io::Result<()> {
    for direction in [Direction::Newer, Direction::Older] {
        let mut remaining = expected.iter();
        let mut after = None;
        loop {
            let positions = read(db, source, direction, after)?;
            if positions.len() != remaining.len().min(100) {
                return Err(invalid());
            }
            if positions.is_empty() {
                break;
            }
            for position in positions {
                let next = match direction {
                    Direction::Older => remaining.next_back(),
                    Direction::Newer => remaining.next(),
                };
                if next != Some(&position) {
                    return Err(invalid());
                }
                after = Some(position.0);
            }
        }
    }
    Ok(())
}

pub(super) fn compare(db: &Connection, expected: &Expected) -> io::Result<()> {
    let mut positions = Vec::with_capacity(expected.winners.len());
    for group in expected.winners.chunk_by(|(a, _), (b, _)| a.0 == b.0) {
        positions.extend(group.iter().map(|(key, _)| (*key, group.len() > 1)));
    }
    check(db, None, &positions)?;
    positions.sort_unstable_by_key(|&((message, guild, channel), _)| (guild, channel, message));
    for group in positions.chunk_by(|&((_, g, c), _), &((_, h, d), _)| (g, c) == (h, d)) {
        let ((_, guild, channel), _) = group[0];
        check(db, Some(ChannelId { guild, channel }), group)?;
    }
    Ok(())
}
