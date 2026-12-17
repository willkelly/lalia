//! A founder can designate opaque storage, never a new reader.
use super::*;
use curve25519_dalek::edwards::CompressedEdwardsY;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    Designated,
    Lapsed,
    /// A revision naming the key, for operator diagnosis.
    Conflict(Id),
    Retired,
}

const SCOPE: &str = "historyStorage";
const FEATURE: &str = "holderKey";

impl Action {
    pub(super) fn holder_control(&self, genesis: Id) -> Option<(Id, Holder)> {
        let Self::Control {
            conversation,
            scope,
            effect,
            critical: true,
            feature,
            payload,
        } = self
        else {
            return None;
        };
        if *conversation != genesis || scope != SCOPE || feature != FEATURE {
            return None;
        }
        let state = match effect.as_str() {
            "grant" => Holder::Designated,
            "retire" => Holder::Retired,
            _ => return None,
        };
        let key = payload.as_slice().try_into().ok()?;
        CompressedEdwardsY(key).decompress_nist_full()?;
        Some((key, state))
    }
}

impl Member {
    pub(super) fn role_keys(&self) -> impl Iterator<Item = Id> + '_ {
        self.keys()
            .chain(self.devices.values().filter_map(|cert| cert.recipient_key))
            .chain(self.generations())
            .chain(self.reset_keys())
            .chain(self.recovery.role_keys())
    }
}

// Check the equivalent X25519 public key too: a holder knows the
// corresponding scalar even without a separately generated recipient key.
pub(super) fn aliases(key: Id) -> impl Iterator<Item = Id> {
    std::iter::once(key).chain(
        CompressedEdwardsY(key)
            .decompress()
            .map(|p| p.to_montgomery().to_bytes()),
    )
}

impl GeneralPolicy {
    pub(super) fn suppress_conflicting_holders(&mut self, members: &BTreeMap<Id, Member>) {
        if self.holders.is_empty() {
            return;
        }
        // A copied public recipient cannot invalidate the member graph.
        // Derive conflicts only after authenticating all sibling branches.
        let mut occupied = BTreeMap::new();
        for member in members.values() {
            for key in member.role_keys() {
                occupied.entry(key).or_insert(member.id);
            }
        }
        for (&key, state) in &mut self.holders {
            if *state != Holder::Retired
                && let Some(&revision) = aliases(key).find_map(|k| occupied.get(&k))
            {
                *state = Holder::Conflict(revision);
            }
        }
    }
}

impl Roster {
    /// Historical designations, retirements and conflicts.
    pub fn holders(&self) -> impl Iterator<Item = (Id, Holder)> + '_ {
        self.general
            .holders
            .iter()
            .map(|(&key, &state)| (key, state))
    }

    /// Historical authority only; never authorizes a new transfer.
    pub fn permits_holder(&self, key: &Id) -> bool {
        !self.requires_update()
            && self.general.holders.get(key) == Some(&Holder::Designated)
            && self
                .members
                .values()
                .find(|m| m.is_founder(&self.pin))
                .is_some_and(|founder| self.account_authority(&founder.id).is_some())
    }

    pub(super) fn check_not_holder(&self, keys: impl IntoIterator<Item = Id>) -> Result<(), Error> {
        if !self.general.holders.is_empty() {
            let reserved: BTreeSet<_> = self
                .general
                .holders
                .keys()
                .copied()
                .flat_map(aliases)
                .collect();
            if keys.into_iter().any(|key| reserved.contains(&key)) {
                return Err(Error::IdentityConflict);
            }
        }
        Ok(())
    }

    pub fn grant_holder(&self, founder: &SigningKey, endpoint: Id) -> Result<Self, Error> {
        self.change_holder(founder, endpoint, false)
    }

    pub fn retire_holder(&self, founder: &SigningKey, endpoint: Id) -> Result<Self, Error> {
        self.change_holder(founder, endpoint, true)
    }

    fn change_holder(
        &self,
        founder: &SigningKey,
        endpoint: Id,
        retire: bool,
    ) -> Result<Self, Error> {
        if self.requires_update() {
            return Err(Error::Unsupported);
        }
        let signer = self.founder(founder)?;
        match (self.general.holders.get(&endpoint), retire) {
            (Some(Holder::Retired), true) | (Some(Holder::Designated), false) => {
                return Ok(self.clone());
            }
            (Some(Holder::Conflict(_) | Holder::Retired), false) => {
                return Err(Error::IdentityConflict);
            }
            (None, _) => {
                let point = CompressedEdwardsY(endpoint)
                    .decompress_nist_full()
                    .ok_or(Error::InvalidProof)?;
                let recipient = point.to_montgomery().to_bytes();
                if self
                    .members
                    .values()
                    .flat_map(Member::role_keys)
                    .any(|k| k == endpoint || k == recipient)
                {
                    return Err(Error::IdentityConflict);
                }
            }
            _ => {}
        }
        self.extend(
            &[founder],
            vec![signer.id],
            self.history_frontier(),
            signer,
            Action::Control {
                conversation: self.pin.genesis,
                scope: SCOPE.into(),
                effect: if retire { "retire" } else { "grant" }.into(),
                critical: true,
                feature: FEATURE.into(),
                payload: endpoint.to_vec(),
            },
        )
    }
}
