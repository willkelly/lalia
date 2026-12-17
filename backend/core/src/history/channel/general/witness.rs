//! Follow one authenticated removal edge at a time. The cursor is tied to
//! the roster and the individual decision that supplied its admissions.
use super::*;

enum Source {
    Tip(Option<Id>),
    Predecessor,
}

pub struct GeneralWitness<'a> {
    roster: &'a Roster,
    decision: Id,
    position: runs::Position,
    source: Source,
}

pub enum WitnessStep<'a> {
    Previous(GeneralWitness<'a>),
    /// Keep this exact cursor for the missing packet.
    Waiting,
    /// No predecessor, or this decision does not admit the supplied link.
    End,
}

impl General {
    /// Eager audit oracle after rechecking this roster. Includes open
    /// ends; reaching a position does not prove its grant or its packet.
    pub fn removal_paths(
        &self,
        roster: &Roster,
    ) -> Result<impl Iterator<Item = (runs::Position, Id)> + '_, Error> {
        self.check_scope(roster)?;
        let (tip, runs) = self.channel.runs.get().ok_or(Error::Unauthorized)?;
        if *tip != roster.tip() {
            return Err(Error::Unauthorized);
        }
        Ok(runs.paths())
    }

    pub fn witnesses<'a>(
        &self,
        roster: &'a Roster,
    ) -> Result<impl Iterator<Item = GeneralWitness<'a>> + 'a, Error> {
        self.check_scope(roster)?;
        Ok(runs::tips(roster, self.channel.history.conversation).map(
            move |(decision, position, previous)| GeneralWitness {
                roster,
                decision,
                position,
                source: Source::Tip(previous),
            },
        ))
    }
}

impl<'a> GeneralWitness<'a> {
    pub fn decision(&self) -> Id {
        self.decision
    }

    /// Device, sequence and exact event ID. Reaching a position does
    /// not by itself verify the packet or its admission.
    pub fn position(&self) -> (Id, u64, Id) {
        self.position
    }

    fn admits(&self, fact: &GeneralPosition) -> bool {
        runs::follows(
            self.roster,
            &self.decision,
            self.position,
            fact.header.head,
            fact.grant(),
        )
    }

    /// Only an authenticated absence is None. A detached tip can continue
    /// without a packet. A missing intermediate waits at this exact step.
    pub fn previous(&self, fact: Option<&GeneralPosition>) -> Result<WitnessStep<'a>, Error> {
        let (device, sequence, event) = self.position;
        if fact.is_some_and(|fact| fact.event() != event || !fact.in_scope(self.roster)) {
            return Err(Error::Malformed);
        }
        let previous = match (&self.source, fact) {
            (Source::Tip(previous), _) => *previous,
            (Source::Predecessor, None) => return Ok(WitnessStep::Waiting),
            (Source::Predecessor, Some(f)) if self.admits(f) => f.previous(),
            (Source::Predecessor, Some(_)) => None,
        };
        let Some(id) = previous else {
            return Ok(WitnessStep::End);
        };
        if sequence <= 1 {
            return Err(Error::Malformed);
        }
        Ok(WitnessStep::Previous(Self {
            roster: self.roster,
            decision: self.decision,
            position: (device, sequence - 1, id),
            source: Source::Predecessor,
        }))
    }
}

impl GeneralPosition {
    /// Grant snapshot only. This does not establish that the decision
    /// witnessed this event. A checkpoint must prove exact reachability
    /// independently before using the grant or following its predecessor.
    pub fn witnessed_grant(&self, roster: &Roster, decision: &Id) -> bool {
        self.in_scope(roster) && roster.witnessed_grant(decision, self.grant())
    }

    /// Evaluate the local signing position separately from service. Start
    /// without a witness, then check each reached decision if required.
    /// This does not validate causal claims, body support or visibility.
    pub fn permitted(
        &self,
        roster: &Roster,
        local: bool,
        witness: Option<&GeneralWitness<'_>>,
    ) -> bool {
        self.in_scope(roster)
            && roster.allows(self.grant(), local, || {
                witness.is_some_and(|step| step.roster.tip() == roster.tip() && step.admits(self))
            })
    }
}
