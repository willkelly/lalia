//! Replaceable public names. No name is a parent, a grant or a roster control.
use super::*;
use crate::labels::account_name;
use signed::Value::{Array, Bytes, Map, Text, Unsigned};

const KIND: &str = "accountName";
/// Includes the signed extensions and signature. Three distinct envelopes
/// must fit alongside the run witnesses of a trustee removal.
pub const MAX_ACCOUNT_NAME_BYTES: usize = 4096;

enum Write {
    Set,
    Carry,
}

/// Authenticated in one roster view. The original envelope, including
/// optional extensions, is the only representation for storage or relay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountName {
    genesis: Id,
    account: Id,
    revision: Id,
    authority: AccountAuthority,
    counter: u64,
    id: Id,
    name: String,
    wire: Vec<u8>,
}

impl AccountName {
    pub fn account(&self) -> Id {
        self.account
    }

    pub fn revision(&self) -> Id {
        self.revision
    }

    pub fn term(&self) -> Id {
        self.authority.term
    }

    pub(super) fn signer(&self) -> PublicKey {
        self.authority.root
    }

    pub fn counter(&self) -> u64 {
        self.counter
    }

    pub fn id(&self) -> Id {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn wire(&self) -> &[u8] {
        &self.wire
    }

    fn current(&self, roster: &Roster) -> bool {
        self.genesis == roster.pin.genesis
            && roster.account_authority(&self.revision) == Some(self.authority)
    }

    fn retained(&self, roster: &Roster) -> bool {
        self.genesis == roster.pin.genesis
            && roster.stored_name_authority(&self.revision) == Some(self.authority)
    }

    // Call only after verifying both records in the same term.
    fn outranks(&self, other: &Self) -> bool {
        (self.counter, self.id) > (other.counter, other.id)
    }
}

impl Roster {
    // Local storage only. A freeze can park even an invitation; another
    // path can restore that revision without changing its signing term.
    // Removal ends the register across every path and rival revision.
    fn stored_name_authority(&self, revision: &Id) -> Option<AccountAuthority> {
        let member = self.members.get(revision).filter(|m| m.removal.is_none())?;
        member.authority_term(None, &self.ancestry).ok()
    }

    /// Check the exact target revision, never a signer supplied by the sender.
    /// For a removal witness call this on `history_view` of the parents.
    pub fn verify_account_name(&self, revision: Id, wire: &[u8]) -> Result<AccountName, Error> {
        let authority = self
            .account_authority(&revision)
            .ok_or(Error::Unauthorized)?;
        AccountName::verify(&self.pin, &self.members[&revision], authority, wire)
    }
}

impl AccountName {
    pub(super) fn verify(
        pin: &Pin,
        member: &Member,
        authority: AccountAuthority,
        wire: &[u8],
    ) -> Result<Self, Error> {
        Self::authenticate(pin, member, authority, wire)?
            .1
            .ok_or(Error::Unsupported)
    }

    /// A removal can commit to a valid statement we cannot display. Even
    /// then, authenticate its ID and all fixed bindings before parking it.
    pub(super) fn authenticate(
        pin: &Pin,
        member: &Member,
        authority: AccountAuthority,
        wire: &[u8],
    ) -> Result<(Id, Option<Self>), Error> {
        if wire.len() > MAX_ACCOUNT_NAME_BYTES {
            return Err(signed::Error::Limit.into());
        }
        let revision = member.id;
        let account = member.stable;
        let record = signed::verify(wire, &[authority.root], &[])?;
        if record.kind() != KIND {
            return Err(Error::InvalidProof);
        }
        let opaque;
        let fields = match record.fields() {
            Some(fields) => fields,
            None => {
                let Array(fields) = signed::decode(record.field_bytes())? else {
                    return Err(Error::InvalidProof);
                };
                opaque = fields;
                &opaque
            }
        };
        let [
            Bytes(network),
            Bytes(genesis),
            Bytes(owner),
            Bytes(target),
            Bytes(term),
            Unsigned(counter),
            Text(name),
            Array(_),
            Map(_),
        ] = fields
        else {
            return Err(Error::InvalidProof);
        };
        if network != &pin.network || genesis != &pin.genesis {
            return Err(Error::WrongPin);
        }
        if owner != &account
            || target != &revision
            || term != &authority.term
            || *counter == 0
            || account_name(name).as_deref() != Some(name.as_str())
        {
            return Err(Error::InvalidProof);
        }
        let name = record.fields().map(|_| AccountName {
            genesis: pin.genesis,
            account,
            revision,
            authority,
            counter: *counter,
            id: record.id(),
            name: name.clone(),
            wire: wire.to_vec(),
        });
        Ok((record.id(), name))
    }
}

/// One winner per stable account. Check eligibility even when reading a
/// snapshot captured before a late merge. Clones share the signed records.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CurrentNames(Arc<BTreeMap<Id, Arc<AccountName>>>);

impl CurrentNames {
    pub fn get(&self, roster: &Roster, revision: &Id) -> Option<&AccountName> {
        let name = self.0.get(&roster.stable_account(revision)?)?;
        (name.revision == *revision && name.current(roster)).then_some(name)
    }

    pub fn iter<'a>(&'a self, roster: &'a Roster) -> impl Iterator<Item = &'a AccountName> {
        self.0
            .values()
            .map(AsRef::as_ref)
            .filter(|n| n.current(roster))
    }

    /// Local persistence only. Includes suppressed winners; use `iter`
    /// for relay and `get` for display and witnesses.
    pub fn snapshot_records<'a>(
        &'a self,
        roster: &'a Roster,
    ) -> impl Iterator<Item = (Id, &'a [u8])> {
        self.0
            .values()
            .filter(|n| n.retained(roster))
            .map(|n| (n.revision, n.wire()))
    }

    /// Drop removed or displaced terms when installing a new roster.
    #[must_use]
    pub fn revalidated(&self, roster: &Roster) -> Self {
        let mut next = self.clone();
        Arc::make_mut(&mut next.0).retain(|_, n| n.retained(roster));
        next
    }

    /// Reopen a local snapshot in one pass. Never silently discard a damaged
    /// record: the caller must not restart the local counter from zero.
    pub fn from_records<'a>(
        roster: &Roster,
        records: impl IntoIterator<Item = (Id, &'a [u8])>,
    ) -> Result<Self, Error> {
        let mut names = Self::default();
        for (revision, wire) in records {
            let authority = roster
                .stored_name_authority(&revision)
                .ok_or(Error::Unauthorized)?;
            let next =
                AccountName::verify(&roster.pin, &roster.members[&revision], authority, wire)?;
            if let Some(old) = names.0.get(&next.account) {
                if old.revision != revision {
                    return Err(Error::IdentityConflict);
                }
                if !next.outranks(old) {
                    continue;
                }
            }
            names.insert(next);
        }
        Ok(names)
    }

    fn insert(&mut self, next: AccountName) {
        Arc::make_mut(&mut self.0).insert(next.account, Arc::new(next));
    }

    /// Verify before comparing, even for stale or duplicate offers.
    pub fn merge(&self, roster: &Roster, revision: Id, wire: &[u8]) -> Result<Self, Error> {
        let next = roster.verify_account_name(revision, wire)?;
        if self
            .get(roster, &revision)
            .is_some_and(|old| !next.outranks(old))
        {
            return Ok(self.clone());
        }
        let mut winners = self.revalidated(roster);
        winners.insert(next);
        Ok(winners)
    }

    /// Prepare a replacement for durable publication. Check the root even
    /// on an idempotent retry. Only a winner in this term advances the clock.
    pub fn set(
        &self,
        roster: &Roster,
        revision: Id,
        root: &SigningKey,
        name: &str,
    ) -> Result<Self, Error> {
        self.sign(roster, revision, root, name, Write::Set)
    }

    /// Start a fresh term with the previous public name, even if it is
    /// identical to the signup fallback. Never replace a known winner.
    pub fn carry(
        &self,
        roster: &Roster,
        revision: Id,
        root: &SigningKey,
        name: &str,
    ) -> Result<Self, Error> {
        self.sign(roster, revision, root, name, Write::Carry)
    }

    fn sign(
        &self,
        roster: &Roster,
        revision: Id,
        root: &SigningKey,
        name: &str,
        write: Write,
    ) -> Result<Self, Error> {
        let authority = roster
            .account_authority(&revision)
            .ok_or(Error::Unauthorized)?;
        // Offline recovery remains available during a network-wide pause.
        // Only its new root can initialize that reset's empty register.
        let recovering = matches!(write, Write::Carry)
            && roster.members[&revision]
                .resets
                .contains_key(&authority.term);
        if (roster.requires_update() && !recovering) || public(root) != authority.root {
            return Err(Error::Unauthorized);
        }
        let name = account_name(name).ok_or(Error::InvalidProof)?;
        let old = self.get(roster, &revision);
        match write {
            Write::Carry if old.is_some() => return Err(Error::Stale),
            Write::Set
                if old
                    .map(AccountName::name)
                    .or_else(|| roster.display_name(&revision))
                    == Some(name.as_ref()) =>
            {
                return Ok(self.clone());
            }
            _ => {}
        }
        let counter = old
            .map_or(0, AccountName::counter)
            .checked_add(1)
            .ok_or(signed::Error::Limit)?;
        let fields = [
            Bytes(roster.pin.network.to_vec()),
            Bytes(roster.pin.genesis.to_vec()),
            Bytes(roster.members[&revision].stable.to_vec()),
            Bytes(revision.to_vec()),
            Bytes(authority.term.to_vec()),
            Unsigned(counter),
            Text(name.into_owned()),
            Array(vec![]),
            Map(vec![]),
        ];
        self.merge(roster, revision, &signed::sign(KIND, &fields, &[root])?)
    }
}
