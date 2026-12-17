//! Each remover commits to their own observation. Detached records are
//! shared only within one decision, never looked up in the live register.
use super::*;
use signed::Value::{self, Array, Bytes, Null};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum NameWitness {
    #[default]
    Legacy,
    Absent,
    Record {
        id: Id,
        wire: Vec<u8>,
    },
    Shared(Id),
}

impl NameWitness {
    pub(super) fn observe(name: Option<&AccountName>) -> Self {
        match name {
            None => Self::Absent,
            Some(name) => Self::Record {
                id: name.id(),
                wire: name.wire().to_vec(),
            },
        }
    }

    pub(super) fn legacy(&self) -> bool {
        matches!(self, Self::Legacy)
    }

    pub(super) fn observation(&self, heads: &[Head]) -> Result<Value, Error> {
        let positions = records::positions(heads)?;
        let choice = match self {
            Self::Legacy => return Ok(positions),
            Self::Absent => Null,
            Self::Record { id, .. } | Self::Shared(id) => Bytes(id.to_vec()),
        };
        Ok(Array(vec![positions, choice]))
    }

    pub(super) fn ordered<'a>(votes: impl Iterator<Item = &'a Self>) -> Vec<Self> {
        let mut seen = BTreeSet::new();
        let choices: Vec<_> = votes
            .map(|vote| match vote {
                Self::Record { id, .. } if !seen.insert(*id) => Self::Shared(*id),
                _ => vote.clone(),
            })
            .collect();
        if choices.iter().all(Self::legacy) {
            vec![]
        } else {
            choices
        }
    }

    pub(super) fn verify(
        &self,
        pin: &Pin,
        target: &Member,
        authority: Option<AccountAuthority>,
    ) -> Result<Option<AccountName>, Error> {
        match self {
            Self::Legacy | Self::Absent => Ok(None),
            Self::Shared(_) => Err(Error::InvalidProof),
            Self::Record { id, wire } => {
                let authority = authority.ok_or(Error::Unauthorized)?;
                let (actual, name) = AccountName::authenticate(pin, target, authority, wire)?;
                if actual != *id {
                    return Err(Error::InvalidProof);
                }
                Ok(name)
            }
        }
    }
}

impl Change {
    pub(super) fn has_name_record(&self) -> bool {
        matches!(&self.action, Action::Remove { names, .. }
            if names.iter().any(|n| matches!(n, NameWitness::Record { .. })))
    }

    // Authenticate every detached copy, even for duplicate control IDs.
    // Projection separately checks eligibility at the exact signed parents.
    pub(super) fn removal_name(
        &self,
        pin: &Pin,
        members: &BTreeMap<Id, Member>,
        ancestry: &Ancestry,
    ) -> Result<Option<AccountName>, Error> {
        let Action::Remove { account, names, .. } = &self.action else {
            return Ok(None);
        };
        if names.is_empty() {
            return Ok(None);
        }
        let target = &members[account];
        let authority = target.authority_term(Some(&self.id), ancestry).ok();
        let mut seen = BTreeSet::new();
        let mut records = Vec::new();
        for witness in names {
            if let NameWitness::Shared(id) = witness
                && seen.contains(id)
            {
                continue;
            }
            let name = witness.verify(pin, target, authority)?;
            if let NameWitness::Record { id, .. } = witness
                && !seen.insert(*id)
            {
                return Err(Error::InvalidProof);
            }
            records.extend(name);
        }
        Ok(records
            .into_iter()
            .max_by_key(|name| (name.counter(), name.id())))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum CutName {
    #[default]
    Legacy,
    Witnessed(Option<String>),
}

impl CutName {
    pub(super) fn select<'a>(
        cuts: impl Iterator<Item = &'a Change>,
        winners: &BTreeMap<Id, AccountName>,
        ancestry: &Ancestry,
    ) -> Self {
        let mut terms = BTreeMap::new();
        let mut result = Self::Legacy;
        for cut in cuts {
            if matches!(&cut.action, Action::Remove { names, .. } if !names.is_empty()) {
                result = Self::Witnessed(None);
            }
            if let Some(name) = winners.get(&cut.id) {
                let rank = (name.counter(), name.id(), cut.issuers.len() == 1, cut.id);
                let entry = terms
                    .entry((name.revision(), name.term()))
                    .or_insert((rank, name));
                if rank > entry.0 {
                    *entry = (rank, name);
                }
            }
        }
        // An initial term is the revision ID, not a control in Ancestry.
        // Resolve causal maxima before breaking ties between rival branches.
        let winner = terms
            .iter()
            .filter(|&(&(revision, term), _)| {
                !terms.keys().any(|&(other, later)| {
                    revision == other
                        && term != later
                        && (term == revision
                            || later != revision && ancestry.includes(&later, &term))
                })
            })
            .map(|(_, value)| value)
            .max_by_key(|((_, _, founder, decision), _)| (*founder, *decision));
        if let Some((_, name)) = winner {
            result = Self::Witnessed(Some(name.name().to_owned()));
        }
        result
    }
}
