//! Local, independent approval of one exact three-trustee statement.
//! Exchange only proposals and contributions. Nothing in a proposal is
//! trusted; reconstruct the statement from the current verified roster.

use super::*;
use ed25519_dalek::{Signature, Signer};
use signed::Value::{Array, Bytes, Text};

const QUORUM: &str = "lalia/history/trustee-quorum";
const DEVICE_QUORUM: &str = "lalia/history/device-quorum";

/// Account IDs here and in `Proposal` are signed revision IDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Decision {
    Trust(Id),
    WithdrawTrust(Id),
    Remove(Id),
}

/// Inspect all fields before consenting. Each trustee supplies their own
/// signed run tips when contributing a removal vote. `parents`
/// lists sorted frontier IDs (older proposals list every control). `tip`
/// commits to the entire snapshot, including genesis and all ancestors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub network: Id,
    pub genesis: Id,
    pub tip: Id,
    pub parents: Vec<Id>,
    pub trustees: [Id; 3],
    pub decision: Decision,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contribution {
    trustee: Id,
    statement: Id,
    pub heads: Vec<Head>,
    #[serde(default, skip_serializing_if = "NameWitness::legacy")]
    name: NameWitness,
    signature: Vec<u8>,
}

struct Ballot {
    id: Id,
    parents: usize,
    action: Action,
    statement: Statement,
    observed: BTreeSet<Id>,
    keys: Vec<PublicKey>,
    // Indexed by revision ID. Signatures on the wire are sorted by root.
    roots: BTreeMap<Id, PublicKey>,
    target_authority: Option<AccountAuthority>,
}

// A trustee approves a decision ID in a distinct signing domain.
fn message(id: Id) -> Result<Vec<u8>, Error> {
    Ok(signed::encode(&Array(vec![
        Text("lalia/history/trustee-approval".into()),
        Bytes(id.to_vec()),
    ]))?)
}

fn verify_approval(root: &PublicKey, id: Id, signature: &[u8]) -> Result<(), Error> {
    let invalid = Error::Record(signed::Error::InvalidSignature);
    let signature = Signature::from_slice(signature).map_err(|_| invalid)?;
    signed::verify_signature(root, &message(id)?, &signature).map_err(|_| invalid)
}

impl Statement {
    fn quorum_tag(&self) -> &'static str {
        if self.has_positions() {
            DEVICE_QUORUM
        } else {
            QUORUM
        }
    }

    fn decision_id(&self, sorted: &[PublicKey]) -> Result<Id, Error> {
        if !sorted.is_sorted_by(|a, b| a < b) {
            return Err(Error::Unauthorized);
        }
        Ok(signed::hash("record", &Array(self.unsigned(sorted)?))?)
    }

    // Even an unknown proof must refer to the exact reconstructed statement.
    pub(super) fn verify_quorum(
        &self,
        wire: &[u8],
        mut keys: [PublicKey; 3],
        id: Id,
    ) -> Result<(), Error> {
        keys.sort_unstable();
        if self.decision_id(&keys)? != id {
            return Err(Error::InvalidProof);
        }
        let Array(proof) = signed::decode(wire)? else {
            return Err(Error::InvalidProof);
        };
        let [Text(tag), payload] = proof.as_slice() else {
            return Err(Error::InvalidProof);
        };
        if tag != self.quorum_tag() {
            return Err(match tag.as_str() {
                QUORUM | DEVICE_QUORUM => Error::InvalidProof,
                _ => Error::Unsupported,
            });
        }
        let Array(votes) = payload else {
            return Err(Error::InvalidProof);
        };
        if votes.len() != keys.len() {
            return Err(Error::InvalidProof);
        }
        let ids = if self.has_positions() {
            let [a, b, c] = self.approvals()?;
            [
                a.decision_id(&keys)?,
                b.decision_id(&keys)?,
                c.decision_id(&keys)?,
            ]
        } else {
            [id; 3]
        };
        for ((root, vote), approval) in keys.iter().zip(votes).zip(ids) {
            let Bytes(signature) = vote else {
                return Err(Error::InvalidProof);
            };
            verify_approval(root, approval, signature)?;
        }
        Ok(())
    }
}

impl Ballot {
    fn approval(
        &self,
        roster: &Roster,
        heads: &[Head],
        name: &NameWitness,
    ) -> Result<(Id, Option<AccountName>), Error> {
        let Action::Remove { account, .. } = &self.action else {
            return if heads.is_empty() && name.legacy() {
                Ok((self.id, None))
            } else {
                Err(Error::InvalidProof)
            };
        };
        heads::check_vote(self.parents, heads, !name.legacy())?;
        let witnessed =
            name.verify(&roster.pin, &roster.members[account], self.target_authority)?;
        heads::verify(
            &roster.pin,
            roster.general_conversation(),
            &roster.members,
            &roster.members[account],
            heads,
            |id| self.observed.contains(id),
        )?;
        let id = self
            .statement
            .with_positions(vec![name.observation(heads)?])
            .decision_id(&self.keys)?;
        Ok((id, witnessed))
    }

    fn check(
        &self,
        roster: &Roster,
        vote: &Contribution,
    ) -> Result<(PublicKey, Option<AccountName>), Error> {
        if vote.statement != self.id {
            return Err(Error::InvalidProof);
        }
        let root = self.roots.get(&vote.trustee).ok_or(Error::Unauthorized)?;
        let (id, name) = self.approval(roster, &vote.heads, &vote.name)?;
        verify_approval(root, id, &vote.signature)?;
        Ok((*root, name))
    }

    fn winner<'a>(&self, roster: &Roster, names: &'a CurrentNames) -> Option<&'a AccountName> {
        let Action::Remove { account, .. } = self.action else {
            return None;
        };
        names
            .get(roster, &account)
            .filter(|n| self.target_authority.is_some_and(|a| a.term == n.term()))
    }
}

impl Roster {
    /// Prepare an unsigned request using the exact current control set.
    /// Input order is immaterial; duplicate trustees fail.
    pub fn propose(&self, mut trustees: [Id; 3], decision: Decision) -> Result<Proposal, Error> {
        trustees.sort_unstable();
        let proposal = Proposal {
            network: self.network(),
            genesis: self.pin.genesis,
            tip: self.tip(),
            parents: self.ancestry.frontier(),
            trustees,
            decision,
        };
        self.review(&proposal)?;
        Ok(proposal)
    }

    /// Validate before presenting the proposal and this ID for local consent.
    /// The digest names the decision, before individual witnesses are added.
    pub fn review(&self, proposal: &Proposal) -> Result<Id, Error> {
        Ok(self.ballot(proposal)?.id)
    }

    /// Resolve the pinned snapshot for e.g. checking the admission behind
    /// each removal witness. Use `review` to also check decision authority.
    pub fn proposal_controls(&self, proposal: &Proposal) -> Result<BTreeSet<Id>, Error> {
        if proposal.network != self.network() || proposal.genesis != self.pin.genesis {
            return Err(Error::WrongPin);
        }
        let observed = self.ancestry.snapshot(&proposal.parents)?;
        if records::set_root("network", &observed.iter().copied().collect::<Vec<_>>())?
            != proposal.tip
        {
            return Err(Error::InvalidProof);
        }
        Ok(observed)
    }

    /// Sign only the statement the local trustee reviewed and approved.
    /// For removals add this trustee's witnessed run tips.
    pub fn contribute(
        &self,
        root: &SigningKey,
        proposal: &Proposal,
        approved: Id,
        heads: Vec<Head>,
    ) -> Result<Contribution, Error> {
        self.vote(root, proposal, approved, heads, None)
    }

    /// The public name eligible in both the local and proposed views.
    pub fn proposal_name<'a>(
        &self,
        proposal: &Proposal,
        names: &'a CurrentNames,
    ) -> Result<Option<&'a AccountName>, Error> {
        Ok(self.ballot(proposal)?.winner(self, names))
    }

    /// Sign this trustee's observation, without trusting other voters' views.
    pub fn contribute_with_names(
        &self,
        root: &SigningKey,
        proposal: &Proposal,
        approved: Id,
        heads: Vec<Head>,
        names: &CurrentNames,
    ) -> Result<Contribution, Error> {
        self.vote(root, proposal, approved, heads, Some(names))
    }

    fn vote(
        &self,
        root: &SigningKey,
        proposal: &Proposal,
        approved: Id,
        heads: Vec<Head>,
        names: Option<&CurrentNames>,
    ) -> Result<Contribution, Error> {
        let ballot = self.ballot(proposal)?;
        if ballot.id != approved {
            return Err(Error::InvalidProof);
        }
        let key = public(root);
        let (&trustee, _) = ballot
            .roots
            .iter()
            .find(|(_, k)| **k == key)
            .ok_or(Error::Unauthorized)?;
        let name = match names {
            Some(names) if matches!(proposal.decision, Decision::Remove(_)) => {
                NameWitness::observe(ballot.winner(self, names))
            }
            _ => NameWitness::Legacy,
        };
        let (id, _) = ballot.approval(self, &heads, &name)?;
        Ok(Contribution {
            trustee,
            statement: approved,
            heads,
            name,
            signature: root.sign(&message(id)?).to_bytes().to_vec(),
        })
    }

    /// Return the authenticated trustee account ID, not just a claimed vote.
    pub fn check_contribution(
        &self,
        proposal: &Proposal,
        vote: &Contribution,
    ) -> Result<Id, Error> {
        self.check_contribution_with_name(proposal, vote)
            .map(|(trustee, _)| trustee)
    }

    /// Review the signer's own observation, not the reviewer's current name.
    pub fn check_contribution_with_name(
        &self,
        proposal: &Proposal,
        vote: &Contribution,
    ) -> Result<(Id, Option<AccountName>), Error> {
        let (_, name) = self.ballot(proposal)?.check(self, vote)?;
        Ok((vote.trustee, name))
    }

    /// Combine three independent approvals in any order.
    pub fn combine(&self, proposal: &Proposal, votes: &[Contribution]) -> Result<Self, Error> {
        if votes.len() != proposal.trustees.len() {
            return Err(Error::Unauthorized);
        }
        let ballot = self.ballot(proposal)?;
        let mut ordered = BTreeMap::new();
        for vote in votes {
            let (root, _) = ballot.check(self, vote)?;
            if ordered.insert(root, vote).is_some() {
                return Err(Error::Unauthorized);
            }
        }
        let mut action = ballot.action;
        let id = if let Action::Remove { heads, names, .. } = &mut action {
            *names = NameWitness::ordered(ordered.values().map(|vote| &vote.name));
            heads::removal_limit(
                proposal.parents.len(),
                ordered.values().map(|vote| vote.heads.as_slice()),
                false,
                names.iter().filter(|n| !n.legacy()).count(),
            )?;
            let positions = ordered
                .values()
                .map(|vote| vote.name.observation(&vote.heads))
                .collect::<Result<_, _>>()?;
            let id = ballot
                .statement
                .with_positions(positions)
                .decision_id(&ballot.keys)?;
            heads.extend(ordered.values().map(|vote| vote.heads.clone()));
            id
        } else {
            ballot.id
        };
        let change = Change {
            id,
            issuers: proposal.trustees.to_vec(),
            parents: proposal.parents.clone(),
            action,
            wire: signed::encode(&Array(vec![
                Text(ballot.statement.quorum_tag().into()),
                Array(
                    ordered
                        .into_values()
                        .map(|vote| Bytes(vote.signature.clone()))
                        .collect(),
                ),
            ]))?,
        };
        if self.tip() == proposal.tip {
            return self.apply_local(change);
        }
        // A decision based on an older snapshot is a concurrent branch.
        // Project the union, never apply it as a delta over the latest tip.
        let mut directory = self.directory.clone();
        let target = change.governed().unwrap();
        directory.changes.push(change);
        let next = directory.verify_extending(&self.pin, &self.controls)?;
        let member = &next.members[&target];
        let effective = match proposal.decision {
            Decision::Trust(_) => next.eligible(member) && member.trust.contains(&ballot.id),
            Decision::WithdrawTrust(_) => member.admitted() && member.trust.is_empty(),
            Decision::Remove(_) => member.removal.is_some(),
        };
        if !effective {
            return Err(Error::Stale);
        }
        Ok(next)
    }

    // Authenticate the original snapshot, not just the fact that some
    // currently trusted keys signed a digest. A subset must itself be
    // closed under dependencies and authorize the proposed decision.
    fn check_snapshot(
        &self,
        proposal: &Proposal,
        observed: &BTreeSet<Id>,
        target: &Member,
        action: &Action,
    ) -> Result<Option<AccountAuthority>, Error> {
        let mut original = Directory {
            initial: self.directory.initial.clone(),
            genesis: self.directory.genesis.clone(),
            changes: vec![],
        };
        for change in &self.directory.changes {
            if observed.contains(&change.id) {
                original.changes.push(change.clone());
                continue;
            }
            // A new term for the target needs fresh consent. Acts BY
            // the subject outside the proposed cut are concurrent; the
            // projection suppresses votes from a withdrawn trustee.
            if change.governed().is_some_and(|id| {
                id == target.id
                    || (matches!(action, Action::Remove { .. })
                        && self.members[&id].root == target.root)
            }) {
                return Err(Error::Stale);
            }
        }
        let original = original.verify(&self.pin, proposal.tip)?;
        let before = original.governance_target(target.id, action)?;
        // All three actions target accounts. A second invitation cannot
        // change the term of office or invalidate an existing approval.
        if before.trust != target.trust {
            return Err(Error::Stale);
        }
        for id in proposal.trustees {
            let signer = original
                .members
                .get(&id)
                .filter(|m| original.eligible(m) && !m.trust.is_empty())
                .ok_or(Error::Unauthorized)?;
            // A later re-grant cannot revive an approval from an old term.
            if signer.trust.is_disjoint(&self.members[&id].trust)
                || original.account_root(&id) != self.account_root(&id)
            {
                return Err(Error::Stale);
            }
        }
        Ok(original.account_authority(&target.id))
    }

    fn ballot(&self, proposal: &Proposal) -> Result<Ballot, Error> {
        let observed = self.proposal_controls(proposal)?;
        if !proposal.trustees.is_sorted_by(|a, b| a < b) {
            return Err(Error::InvalidProof);
        }
        let (id, action) = match &proposal.decision {
            Decision::Trust(id) => (*id, Action::Trust(*id)),
            Decision::WithdrawTrust(id) => (*id, Action::WithdrawTrust(*id)),
            Decision::Remove(account) => (
                *account,
                Action::Remove {
                    account: *account,
                    heads: Vec::new(),
                    names: Vec::new(),
                },
            ),
        };
        let outdated = proposal.tip != self.tip();
        let denied = if outdated {
            Error::Stale
        } else {
            Error::Unauthorized
        };
        let target = self.governance_target(id, &action).map_err(|_| denied)?;
        let mut roots = BTreeMap::new();
        for trustee in proposal.trustees {
            let signer = self
                .members
                .get(&trustee)
                .filter(|m| m.id != id && self.eligible(m) && !m.trust.is_empty())
                .ok_or(denied)?;
            roots.insert(trustee, self.account_root(&signer.id).ok_or(denied)?);
        }
        let target_authority = if outdated {
            self.check_snapshot(proposal, &observed, target, &action)?
        } else {
            self.account_authority(&id)
        };
        let statement = Statement::control(
            self.network(),
            &proposal.parents,
            &proposal.trustees,
            target,
            &action,
        )?;
        let mut keys: Vec<_> = roots.values().copied().collect();
        keys.sort_unstable();
        Ok(Ballot {
            id: statement.decision_id(&keys)?,
            parents: proposal.parents.len(),
            statement,
            observed,
            keys,
            action,
            roots,
            target_authority,
        })
    }
}
