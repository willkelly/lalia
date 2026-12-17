//! One bounded historical position. Neither the header nor the result of
//! validating its claims grants current permission to serve a body.
use super::*;
use crate::history::Cause;
use std::collections::btree_map::Entry;

pub struct GeneralPosition {
    network: Id,
    conversation: Id,
    grant: PostGrant,
    pub(super) header: Header,
}

#[derive(Debug, Eq, PartialEq)]
pub enum PositionError<E> {
    Read(E),
    Mismatch,
}

impl General {
    /// Verify the original signed record from a local fact. Use the same
    /// detached-header checks as removal evidence, without installing it.
    pub fn inspect_position(&self, record: &[u8]) -> Result<GeneralPosition, Error> {
        if record.len() > Wire::MAX_BYTES {
            return Err(Error::Record(signed::Error::Limit));
        }
        let parts = [
            Text(Profile::General.tag().into()),
            Bytes(record.to_vec()),
            Array(vec![]),
        ];
        let checked = self
            .channel
            .inspect_packet(&parts, |_, _, _| true, true)?
            .ok_or(Error::Unauthorized)?;
        Ok(GeneralPosition {
            network: self.channel.history.network,
            conversation: self.channel.history.conversation,
            grant: checked.grant.clone(),
            header: checked.header,
        })
    }
}

impl GeneralPosition {
    pub(super) fn in_scope(&self, roster: &Roster) -> bool {
        roster.network() == self.network && roster.general_conversation() == Some(self.conversation)
    }

    pub fn grant(&self) -> &PostGrant {
        &self.grant
    }

    pub fn event(&self) -> Id {
        self.header.head.event
    }

    pub fn sequence(&self) -> u64 {
        self.header.head.sequence
    }

    pub fn depth(&self) -> u64 {
        self.header.head.depth
    }

    pub fn previous(&self) -> Option<Id> {
        self.header.previous
    }

    /// Includes the predecessor. Multiple devices can claim the same ID;
    /// retain every signed claim even though one lookup suffices.
    pub fn claims(&self) -> impl Iterator<Item = Id> + '_ {
        self.header.delta.iter().map(|head| head.event)
    }

    /// Supply the current fact and its invalidity, including for withheld
    /// witnesses. Only a missing fact returns Ok(None). A failed lookup
    /// stops the decision, even if another fact already proves a fault.
    pub fn contradiction<E>(
        &self,
        mut lookup: impl FnMut(Id) -> Result<Option<(Self, bool)>, E>,
    ) -> Result<Option<Cause>, PositionError<E>> {
        let mut facts = BTreeMap::new();
        let mut invalid = BTreeSet::new();
        for id in self.claims() {
            let Entry::Vacant(entry) = facts.entry(id) else {
                continue;
            };
            let fact = lookup(id).map_err(PositionError::Read)?;
            let header = if let Some((fact, rejected)) = fact {
                if fact.event() != id
                    || self.network != fact.network
                    || self.conversation != fact.conversation
                {
                    return Err(PositionError::Mismatch);
                }
                if rejected {
                    invalid.insert(id);
                }
                Some(fact.header)
            } else {
                None
            };
            entry.insert(header);
        }
        Ok(self
            .header
            .validate(|id| facts.get(id).and_then(Option::as_ref), &invalid)
            .err())
    }
}
