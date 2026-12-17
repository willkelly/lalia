//! Compare against a locked peer replay. This does not release a packet,
//! grant, content key or body, or confer any authority on the candidate.
use super::*;
use crate::network_seal::Binding;

/// The peer's selected encrypted packet and inventory decision, after
/// replaying *all* occurrences through its sender-proof reducer.
pub struct ForwardSource<'a> {
    pub event: Id,
    pub packet: &'a [u8],
    pub offered: bool,
}

impl Candidate {
    /// Supply one original per event in event-ID order. Reverify the
    /// selected packet and its exact epoch binding independently of the
    /// peer's cached inventory decision. No fallback on a failed proof.
    pub fn audit_general_sources<'a>(
        &self,
        log: &Log,
        roster: &Roster,
        archive: &Archive,
        expected: impl IntoIterator<Item = io::Result<ForwardSource<'a>>>,
        mut grant_covers: impl FnMut(Id, Binding, u64) -> io::Result<bool>,
    ) -> io::Result<()> {
        self.with_audited_general(log, roster, archive, &Source::read(log)?, |snapshot| {
            let mut sources = snapshot
                .db
                .prepare(
                    "SELECT g.event,g.device,g.sequence,g.record,g.deposit,i.wire
                 FROM general_event g JOIN input i ON i.ordinal=coalesce(g.deposit,g.first)
                 WHERE i.control=0 ORDER BY g.event",
                )
                .map_err(sql)?;
            let mut rows = sources.query([]).map_err(sql)?;
            let mut count = 0;
            for expected in expected {
                let expected = expected?;
                let row = rows.next().map_err(sql)?.ok_or_else(invalid)?;
                let bytes = row
                    .get_ref(5)
                    .map_err(sql)?
                    .as_blob()
                    .map_err(|_| invalid())?;
                if bytes != expected.packet || row.get::<_, Id>(0).map_err(sql)? != expected.event {
                    return Err(invalid());
                }
                let frame = stored(bytes)?.verify(self.genesis, archive, snapshot.room)?;
                let post = frame.post();
                if post.event != expected.event
                    || post.grant.device != row.get::<_, Id>(1).map_err(sql)?
                    || post.sequence.to_be_bytes() != row.get::<_, [u8; 8]>(2).map_err(sql)?
                    || post.record
                        != row
                            .get_ref(3)
                            .map_err(sql)?
                            .as_blob()
                            .map_err(|_| invalid())?
                    || frame.binding().is_some()
                        != row.get::<_, Option<i64>>(4).map_err(sql)?.is_some()
                {
                    return Err(invalid());
                }
                let covered = match frame.binding() {
                    None => true,
                    Some(binding) if binding.grant.is_none() => binding.controls == roster.tip(),
                    Some(binding) => grant_covers(post.event, binding, post.sequence)?,
                };
                if expected.offered != (covered && snapshot.room.offers(roster, &post.event)) {
                    return Err(invalid());
                }
                count += 1;
            }
            if rows.next().map_err(sql)?.is_some() || count != snapshot.room.history().ids().count()
            {
                return Err(invalid());
            }
            Ok(())
        })
    }
}
