//! The first root identifies the person. A separate chain decides which
//! key can sign for that person at a particular authenticated frontier.
use super::*;
use signed::Value::{Array, Bytes, Map};

const ROOT: &str = "root";
const ACCEPT: &str = "netAcceptRoot";

/// The effective signing key and the revision, rotation or reset that installed it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccountAuthority {
    pub root: PublicKey,
    pub term: Id,
}

impl Change {
    pub(super) fn succession(&self) -> Option<&[u8]> {
        match &self.action {
            Action::Account {
                effect,
                critical: true,
                feature,
                payload,
            } if effect == "replace" && feature == ROOT => Some(payload),
            _ => None,
        }
    }

    pub(super) fn current_authority(
        &self,
        members: &BTreeMap<Id, Member>,
        at: Option<&Id>,
        ancestry: &Ancestry,
    ) -> bool {
        // Invitations depend on the certifying path. Routine root changes
        // never undo a device cut, even a concurrent one, or discard a
        // recovery slot. A code-authorized recovery is a separate decision.
        matches!(self.action, Action::Invite { .. })
            || self.reset().is_some()
            || self.replacement().is_some()
            || self.issuers.iter().all(|issuer| {
                let member = &members[issuer];
                // Every reset fences off the previous root's unseen branch.
                // Learning of that branch before a *later* reset must never
                // ratify it retroactively.
                if !member.survives_resets(&self.id, at, ancestry) {
                    return false;
                }
                if matches!(self.action, Action::Revoke { .. }) || self.enrollment().is_some() {
                    return true;
                }
                if matches!(self.action, Action::SignIn { .. })
                    && member.recovery.replacements.keys().any(|id| {
                        at.is_none_or(|snapshot| ancestry.includes(snapshot, id))
                            && !ancestry.includes(id, &self.id)
                            && !ancestry.includes(&self.id, id)
                    })
                {
                    return false;
                }
                member.successors.keys().all(|id| {
                    *id == self.id
                        || at.is_some_and(|snapshot| !ancestry.includes(snapshot, id))
                        || !member.survives_resets(id, at, ancestry)
                        || ancestry.includes(id, &self.id)
                        || ancestry.includes(&self.id, id)
                })
            })
    }
}

fn acceptance(
    pin: &Pin,
    account: Id,
    from: Id,
    parents: &[Id],
) -> Result<Vec<signed::Value>, Error> {
    Ok(vec![
        Bytes(pin.genesis.to_vec()),
        Bytes(account.to_vec()),
        Bytes(from.to_vec()),
        Bytes(records::set_root("parents", parents)?.to_vec()),
        Array(vec![]),
        Map(vec![]),
    ])
}

impl Member {
    // A pinned code is independent of the root that requested a freeze.
    // Keep applying that freeze to decisions made before the reset, but
    // never allow a compromised root to disable recovery itself.
    pub(super) fn freeze_active(&self, freeze: &Id, at: Option<&Id>, ancestry: &Ancestry) -> bool {
        at.is_none_or(|decision| ancestry.includes(decision, freeze))
            && self.resets.keys().all(|reset| {
                at.is_some_and(|decision| !ancestry.includes(decision, reset))
                    || ancestry.includes(freeze, reset)
            })
    }

    pub(super) fn survives_resets(
        &self,
        change: &Id,
        at: Option<&Id>,
        ancestry: &Ancestry,
    ) -> bool {
        self.resets.keys().all(|id| {
            change == id
                || at.is_some_and(|snapshot| !ancestry.includes(snapshot, id))
                || ancestry.includes(change, id)
                || ancestry.includes(id, change)
        })
    }

    // Keep all transitions for historical verification. Never choose a
    // branch by its ID or by its order of arrival.
    pub(super) fn authority(&self, at: Option<&Id>, ancestry: &Ancestry) -> Result<Id, Error> {
        Ok(self.authority_term(at, ancestry)?.root)
    }

    pub(super) fn authority_term(
        &self,
        at: Option<&Id>,
        ancestry: &Ancestry,
    ) -> Result<AccountAuthority, Error> {
        let reset = self.latest_reset(at, ancestry)?;
        let mut last = reset.as_ref().map(|id| (id, self.successors[id]));
        for (id, key) in &self.successors {
            if at.is_some_and(|decision| !ancestry.includes(decision, id))
                || reset.is_some_and(|r| !ancestry.includes(id, &r))
            {
                continue;
            }
            if let Some((prior, _)) = last {
                if ancestry.includes(prior, id) {
                    continue;
                }
                if !ancestry.includes(id, prior) {
                    return Err(Error::IdentityConflict);
                }
            }
            last = Some((id, *key));
        }
        let (&term, root) = last.unwrap_or((&self.id, self.root));
        Ok(AccountAuthority { root, term })
    }

    pub(super) fn accept_root(
        &mut self,
        pin: &Pin,
        change: &Change,
        from: Id,
        payload: &[u8],
        ancestry: &Ancestry,
    ) -> Result<(), Error> {
        let (key, wire) = payload
            .split_first_chunk::<32>()
            .ok_or(Error::InvalidProof)?;
        let proof = signed::verify(wire, &[*key], &[])?;
        let expected = acceptance(pin, self.id, from, &change.parents)?;
        if proof.kind() != ACCEPT || proof.fields() != Some(expected.as_slice()) {
            return Err(Error::InvalidProof);
        }
        if *key == self.root
            || self
                .successors
                .iter()
                .any(|(id, k)| key == k && ancestry.includes(&change.id, id))
        {
            return Err(Error::IdentityConflict);
        }
        self.successors.insert(change.id, *key);
        Ok(())
    }

    pub(super) fn check_root(&self, change: &Change, ancestry: &Ancestry) -> Result<(), Error> {
        let key = self.successors[&change.id];
        if self
            .devices
            .values()
            .flat_map(Certificate::all_keys)
            .chain(self.generations())
            .any(|k| k == key)
            || self.recovery.reserved_at(key, &change.id, ancestry)
            || self.reset_keys().any(|k| k == key)
        {
            return Err(Error::IdentityConflict);
        }
        Ok(())
    }
}

impl Roster {
    /// The active root, distinct from the immutable account identifier.
    pub fn account_root(&self, account: &Id) -> Option<Id> {
        Some(self.account_authority(account)?.root)
    }

    /// Resolve the term and its signer together, only for an eligible revision.
    pub fn account_authority(&self, revision: &Id) -> Option<AccountAuthority> {
        let member = self.members.get(revision).filter(|m| m.admitted())?;
        self.clear_authority(member)
    }

    /// Routine replacement requires consent from both keys. Devices,
    /// recovery and all history generations remain bound to the admission.
    pub fn rotate_root(
        &self,
        account: Id,
        previous: &SigningKey,
        next: &SigningKey,
    ) -> Result<Self, Error> {
        let from = public(previous);
        if self.requires_update() || self.account_root(&account) != Some(from) {
            return Err(Error::Unauthorized);
        }
        let new = public(next);
        self.check_not_holder([new])?;
        if self
            .members
            .values()
            .any(|member| member.keys().any(|k| k == new))
        {
            return Err(Error::IdentityConflict);
        }
        let parents = self.history_frontier();
        let mut payload = new.to_vec();
        payload.extend(signed::sign(
            ACCEPT,
            &acceptance(&self.pin, account, from, &parents)?,
            &[next],
        )?);
        let action = Action::Account {
            effect: "replace".into(),
            critical: true,
            feature: ROOT.into(),
            payload,
        };
        let issuers = vec![account];
        let statement = Statement::control(
            self.network(),
            &parents,
            &issuers,
            &self.members[&account],
            &action,
        )?;
        let wire = statement.sign(&[previous])?;
        let id = statement.verify(&wire, &[from])?;
        let mut directory = self.directory.clone();
        directory.changes.push(Change {
            id,
            issuers,
            parents,
            action,
            wire,
        });
        directory.verify_extending(&self.pin, &self.controls)
    }
}
