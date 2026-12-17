//! Independently check the original detached signed statements, their
//! causal indexes and the exact removal paths in a frozen candidate.
use super::*;
use lalia_core::history::{
    Cause, Projection, SlotState,
    channel::{GeneralPosition, PositionError, WitnessStep},
};
use std::collections::{BTreeMap, BTreeSet};

mod refresh;
mod resolved;
use resolved::Decision;
pub(in crate::network_log::database) use resolved::Resolved;

fn position(room: &General, record: &[u8]) -> io::Result<GeneralPosition> {
    room.inspect_position(record).map_err(|_| invalid())
}

fn cause_tag(fact: &GeneralPosition, cause: Option<Cause>) -> io::Result<Option<&'static str>> {
    Ok(match cause {
        None => None,
        Some(Cause::Delta) => Some("delta"),
        Some(Cause::Predecessor) => Some("predecessor"),
        Some(Cause::InvalidPredecessor(id)) if Some(id) == fact.previous() => {
            Some("invalidPredecessor")
        }
        _ => return Err(invalid()),
    })
}

fn slot_kind(
    room: &General,
    roster: &Roster,
    archive: &Archive,
    fact: &GeneralPosition,
    packet: &[u8],
) -> io::Result<&'static str> {
    let frame = stored(packet)?.verify(roster.pin().genesis, archive, room)?;
    if frame.post().event != fact.event() {
        return Err(invalid());
    }
    let supported = room
        .supports_kind(roster, frame.post().kind, &fact.grant().device)
        .map_err(|_| invalid())?;
    Ok(if supported { "event" } else { "unsupported" })
}

pub(super) fn check(
    verifier: &General,
    row: &rusqlite::Row<'_>,
    n: i64,
    original: &[u8],
    claims: &mut rusqlite::Rows<'_>,
) -> io::Result<()> {
    let record = row
        .get_ref(5)
        .map_err(sql)?
        .as_blob()
        .map_err(|_| invalid())?;
    if record != original {
        return Err(invalid());
    }
    let fact = position(verifier, record)?;
    if fact.event() != row.get::<_, Id>(1).map_err(sql)?
        || fact.grant().device != row.get::<_, Id>(3).map_err(sql)?
        || fact.sequence().to_be_bytes() != row.get::<_, [u8; 8]>(4).map_err(sql)?
        || fact.depth().to_be_bytes() != row.get::<_, [u8; 8]>(6).map_err(sql)?
        || fact.previous() != row.get::<_, Option<Id>>(7).map_err(sql)?
    {
        return Err(invalid());
    }
    for (ordinal, target) in (0i64..).zip(fact.claims()) {
        let claim = claims.next().map_err(sql)?.ok_or_else(invalid)?;
        if claim.get::<_, i64>(0).map_err(sql)? != n
            || claim.get::<_, i64>(1).map_err(sql)? != ordinal
            || claim.get::<_, Id>(2).map_err(sql)? != target
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(in crate::network_log::database) fn audit(
    db: &Connection,
    room: &General,
    roster: &Roster,
    archive: &Archive,
    oracle: &Projection,
) -> io::Result<Resolved> {
    integrity(db, "general_event")?;
    integrity(db, "general_claim")?;
    let mut read = db
        .prepare("SELECT record FROM general_event WHERE event=?")
        .map_err(sql)?;
    let mut lookup = |event: Id| -> io::Result<Option<GeneralPosition>> {
        let mut rows = read.query([event]).map_err(sql)?;
        let Some(row) = rows.next().map_err(sql)? else {
            return Ok(None);
        };
        let record = row
            .get_ref(0)
            .map_err(sql)?
            .as_blob()
            .map_err(|_| invalid())?;
        let fact = position(room, record)?;
        if fact.event() != event {
            return Err(invalid());
        }
        Ok(Some(fact))
    };
    let mut reached = BTreeMap::<_, Vec<_>>::new();
    for tip in room.witnesses(roster).map_err(|_| invalid())? {
        let mut next = Some(tip);
        while let Some(step) = next {
            let event = step.position().2;
            next = match step
                .previous(lookup(event)?.as_ref())
                .map_err(|_| invalid())?
            {
                WitnessStep::Previous(parent) => Some(parent),
                WitnessStep::Waiting | WitnessStep::End => None,
            };
            reached.entry(event).or_default().push(step);
        }
    }
    let mut rejected = BTreeSet::new();
    let mut verified = BTreeSet::new();
    let mut decisions = Vec::new();
    let mut slots = oracle.slots.iter().filter(|slot| slot.position_verified());
    let mut order = db
        .prepare(
            "SELECT g.record,i.wire FROM general_event g
                  JOIN input i ON i.ordinal=g.first ORDER BY g.depth,g.event",
        )
        .map_err(sql)?;
    let mut rows = order.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let fact = position(
            room,
            row.get_ref(0)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?,
        )?;
        let event = fact.event();
        let mut admitted = false;
        let mut service = false;
        for local in [true, false] {
            let allowed = fact.permitted(roster, local, None)
                || reached
                    .get(&event)
                    .into_iter()
                    .flatten()
                    .any(|step| fact.permitted(roster, local, Some(step)));
            if allowed
                != room.history().permits_event(
                    roster,
                    fact.grant(),
                    &event,
                    fact.sequence(),
                    local,
                )
            {
                return Err(invalid());
            }
            if local {
                admitted = allowed;
            } else {
                service = allowed;
            }
        }
        let cause = fact
            .contradiction(|id| {
                lookup(id).map(|found| found.map(|parent| (parent, rejected.contains(&id))))
            })
            .map_err(|error| match error {
                PositionError::Read(error) => error,
                PositionError::Mismatch => invalid(),
            })?;
        let mut kind = None;
        if let Some(cause) = cause {
            if oracle.causes.get(&event) != Some(&cause) {
                return Err(invalid());
            }
            rejected.insert(event);
        } else if admitted {
            let slot = slots.next().ok_or_else(invalid)?;
            // A detached header alone cannot classify the original body.
            let packet = row
                .get_ref(1)
                .map_err(sql)?
                .as_blob()
                .map_err(|_| invalid())?;
            let tag = match slot.state {
                SlotState::Event => "event",
                SlotState::Unsupported => "unsupported",
                _ => return Err(invalid()),
            };
            if slot.key.event() != event
                || slot.key.depth() != Some(fact.depth())
                || slot_kind(room, roster, archive, &fact, packet)? != tag
            {
                return Err(invalid());
            }
            verified.insert(event);
            kind = Some(tag);
        }
        decisions.push(Decision {
            key: (fact.depth(), event),
            admitted,
            service,
            cause: cause_tag(&fact, cause)?,
            slot: kind,
            conflict: oracle.text_conflicts.contains(&event),
        });
    }
    if rejected != oracle.invalid || slots.next().is_some() {
        return Err(invalid());
    }
    // Only verified positions can establish a conflict. A later sibling
    // also disputes the first, regardless of journal arrival order.
    let mut conflicts = BTreeSet::new();
    conflicts_by::<[u8; 8]>(
        db,
        "SELECT device,sequence,event FROM general_event ORDER BY device,sequence,event",
        &verified,
        &mut conflicts,
    )?;
    conflicts_by::<Option<Id>>(
        db,
        "SELECT device,previous,event FROM general_event ORDER BY device,previous,event",
        &verified,
        &mut conflicts,
    )?;
    if conflicts != oracle.text_conflicts {
        return Err(invalid());
    }
    let paths = reached
        .into_values()
        .flatten()
        .map(|step| (step.position(), step.decision()))
        .collect::<BTreeSet<_>>();
    if !room
        .removal_paths(roster)
        .map_err(|_| invalid())?
        .eq(paths.iter().copied())
    {
        return Err(invalid());
    }
    let mut high = BTreeMap::new();
    for (grant, sequence, _) in room.history().held_positions() {
        let max = high.entry(grant.device).or_insert(0);
        *max = sequence.max(*max);
    }
    Ok(Resolved {
        decisions,
        paths,
        high,
    })
}

fn conflicts_by<K: rusqlite::types::FromSql + Copy + Eq>(
    db: &Connection,
    query: &str,
    verified: &BTreeSet<Id>,
    conflicts: &mut BTreeSet<Id>,
) -> io::Result<()> {
    let mut group = db.prepare(query).map_err(sql)?;
    let mut rows = group.query([]).map_err(sql)?;
    let mut last = None;
    while let Some(row) = rows.next().map_err(sql)? {
        let event = row.get::<_, Id>(2).map_err(sql)?;
        if !verified.contains(&event) {
            continue;
        }
        let key = (
            row.get::<_, Id>(0).map_err(sql)?,
            row.get::<_, K>(1).map_err(sql)?,
        );
        if let Some((prev, other)) = last.replace((key, event))
            && prev == key
        {
            conflicts.extend([other, event]);
        }
    }
    Ok(())
}
