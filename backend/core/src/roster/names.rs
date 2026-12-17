//! Project earlier displayName controls already in signed histories.
//! New writers use CurrentNames instead.
use super::*;
use crate::labels::account_name;
use std::borrow::Cow;

const NAME: &str = "displayName";

#[cfg(test)]
impl Roster {
    /// Construct an old-format claim for replay tests.
    pub(super) fn set_display_name(
        &self,
        account: Id,
        root: &SigningKey,
        name: &str,
    ) -> Result<Self, Error> {
        if self.requires_update() || self.account_root(&account) != Some(public(root)) {
            return Err(Error::Unauthorized);
        }
        let name = account_name(name).ok_or(Error::InvalidProof)?;
        if self.display_name(&account) == Some(name.as_ref()) {
            return Ok(self.clone());
        }
        self.extend(
            &[root],
            vec![account],
            self.history_frontier(),
            &self.members[&account],
            Action::Account {
                effect: "add".into(),
                critical: false,
                feature: NAME.into(),
                payload: name.into_owned().into_bytes(),
            },
        )
    }
}

impl Change {
    // As with signup names, unusable optional claims remain authenticated
    // and relayable. They cannot erase an earlier displayable claim.
    pub(super) fn name_claim(&self) -> Option<Cow<'_, str>> {
        match &self.action {
            Action::Account {
                effect,
                critical: false,
                feature,
                payload,
            } if effect == "add" && feature == NAME => {
                account_name(std::str::from_utf8(payload).ok()?)
            }
            _ => None,
        }
    }
}

/// The input contains only effective controls in parent-first order. Keep
/// the causal maxima, then break concurrent ties by signed ID. A single
/// running winner would let a superseded branch win in some relay orders.
pub(super) fn project(
    eligible: &[&Change],
    members: &mut BTreeMap<Id, Member>,
    ancestry: &Ancestry,
) {
    let mut claims = BTreeMap::<Id, BTreeMap<Id, Cow<'_, str>>>::new();
    for change in eligible {
        let Some(name) = change.name_claim() else {
            continue;
        };
        let account = change.issuers[0];
        // A removed person cannot rename their historical posts from an
        // unseen branch. Preserve claims witnessed by an effective cut.
        if members[&account].removal.as_ref().is_some_and(|cut| {
            !cut.decisions
                .iter()
                .any(|id| ancestry.includes(id, &change.id))
        }) {
            continue;
        }
        let current = claims.entry(account).or_default();
        current.retain(|id, _| !ancestry.includes(&change.id, id));
        current.insert(change.id, name);
    }
    for (account, mut names) in claims {
        let (_, name) = names.pop_last().unwrap();
        members.get_mut(&account).unwrap().display_name = Some(name.into_owned());
    }
}
