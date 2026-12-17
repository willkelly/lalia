//! Compare Safe's independent body-free signing checkpoint with the
//! locked peer's usable anchor and *all* signed positions in SQLite.
use super::*;
use crate::network_log::safe::{FORWARDED, HELD, POST, PRIVATE_WITNESS, UNVERIFIED, WITHDRAWN};
use lalia_core::{
    history::channel::{Channel, SigningAnchor},
    safe::Wire,
};

fn timed(data: &[u8]) -> io::Result<(i64, &[u8])> {
    let (time, packet) = data.split_first_chunk::<8>().ok_or_else(invalid)?;
    Ok((i64::from_be_bytes(*time), packet))
}

fn scan(
    db: &Connection,
    roster: &Roster,
    device: Id,
    signing: Id,
) -> io::Result<Option<SigningAnchor>> {
    let mut room = Channel::from_roster(roster).map_err(|_| invalid())?;
    let mut highest = None;
    let mut inputs = db
        .prepare("SELECT wire FROM input WHERE control=0 ORDER BY ordinal")
        .map_err(sql)?;
    let mut rows = inputs.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let wire = row
            .get_ref(0)
            .map_err(sql)?
            .as_blob()
            .map_err(|_| invalid())?;
        let packet = match wire {
            [POST, data @ ..] => {
                let (time, packet) = timed(data)?;
                let wrapped = Wire::wrap(packet).ok_or_else(invalid)?;
                if let Some(post) = room
                    .stage_known(&wrapped, time, |_, _, _| true)
                    .map_err(|_| invalid())?
                {
                    post.install();
                } else {
                    room.remember_withdrawn_at(&wrapped, time)
                        .map_err(|_| invalid())?;
                }
                packet
            }
            [UNVERIFIED | WITHDRAWN | HELD, data @ ..] => timed(data)?.1,
            [FORWARDED, data @ ..] => timed(data)?.1.get(32..).ok_or_else(invalid)?,
            [PRIVATE_WITNESS, packet @ ..] => packet,
            _ => continue,
        };
        if let Some((sequence, _)) = Channel::safe_signature(roster, device, signing, packet) {
            highest = highest.max(Some(sequence));
        }
    }
    // Negative evidence is applied after all ordinary packets. An
    // unpromoted pending record cannot establish a continuation tip.
    let mut proofs = db.prepare(
        "SELECT wire FROM input WHERE control=0 AND substr(wire,1,1) IN (?,?,?) ORDER BY ordinal"
    ).map_err(sql)?;
    let mut rows = proofs
        .query([[PRIVATE_WITNESS], [WITHDRAWN], [HELD]])
        .map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let wire = row
            .get_ref(0)
            .map_err(sql)?
            .as_blob()
            .map_err(|_| invalid())?;
        let packet = match wire {
            [PRIVATE_WITNESS, packet @ ..] => packet,
            [WITHDRAWN | HELD, data @ ..] => timed(data)?.1,
            _ => return Err(invalid()),
        };
        room.remember_withdrawn(&Wire::wrap(packet).ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    }
    room.update_roster(roster).map_err(|_| invalid())?;
    let anchor = room.signing_anchor(device).map_err(|_| invalid())?;
    if highest != anchor.as_ref().map(|a| a.sequence) {
        return Err(invalid());
    }
    Ok(anchor)
}

impl Candidate {
    /// Supply the channel from the peer's locked History::inspect of
    /// this exact prefix. Compare signing anchors only, not the full
    /// withdrawal or waiting sets. Never restores a writer or authority.
    pub fn verify_safe_floor(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        replay: &Channel,
    ) -> io::Result<()> {
        let [_, device, _, signing] = self.member;
        let source = Source::read(log)?;
        let checkpoint = source.safe.as_ref().ok_or_else(invalid)?.as_slice();
        self.with_audited_general(log, roster, archive, &source, |snapshot| {
            let eager = replay.signing_anchor(device).map_err(|_| invalid())?;
            let selected = scan(snapshot.db, roster, device, signing)?;
            if selected.is_none() && eager.is_none() && checkpoint == signing {
                return Ok(());
            }
            let (Some(actual), Some(expected), [POST, data @ ..]) = (selected, eager, checkpoint)
            else {
                return Err(invalid());
            };
            let (received, header) = timed(data)?;
            if (actual.sequence, actual.id, actual.received_ms)
                != (expected.sequence, expected.id, expected.received_ms)
                || received != actual.received_ms
                || header != actual.wire.bytes().map_err(|_| invalid())?
                || header != expected.wire.bytes().map_err(|_| invalid())?
                || Channel::safe_signature(roster, device, signing, header)
                    != Some((actual.sequence, actual.id))
            {
                return Err(invalid());
            }
            Ok(())
        })
    }
}
