//! Service-authorized additive sign-in. Only the full projected roster
//! grants membership. History unlock is independent of adding a writer.
use super::*;
use signed::Value::{self, Array, Bytes, Map, Text, Unsigned};

mod grant;
pub use grant::Addition;
pub(super) use grant::{Checked, Evidence};
mod service;

#[cfg(test)]
pub(super) mod tests;

pub const MAX_PROOF: usize = 4096;
const ORIGIN: &str = "https://auth.wilk.dev";
const RECEIPT: &str = "signInDevice";
const WINDOW_MS: u64 = 600_000;
const SKEW_MS: u64 = 120_000;
const MAX_SAFE: u64 = (1 << 53) - 1;

/// Historical evidence for the local sibling alert, including grants
/// since disputed or revoked. This is not a current authorization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notice {
    pub grant: Id,
    pub revision: Id,
    pub device: Id,
    pub endpoint: Id,
    pub issued_ms: u64,
}

impl Roster {
    pub fn sign_in_notices(&self, revision: Id) -> impl Iterator<Item = Notice> + '_ {
        self.sign_ins
            .values()
            .filter(move |n| n.revision == revision)
            .copied()
    }

    /// Review one outstanding grant. The signed cut independently checks
    /// both parent views during replay, even if this device is offline.
    pub fn can_remove_sign_in(&self, endpoint: &Id, grant: Id) -> bool {
        let Some(notice) = self.sign_ins.get(&grant) else {
            return false;
        };
        let Some(local) = self.active(endpoint) else {
            return false;
        };
        if self.requires_update()
            || local.account != notice.revision
            || local.device == notice.device
            || self
                .active(&notice.endpoint)
                .is_none_or(|g| g.device != notice.device || g.account != local.account)
        {
            return false;
        }
        let member = &self.members[&local.account];
        let mut admissions = BTreeSet::new();
        let mut parents = None;
        for change in &self.directory.changes {
            if let Action::SignIn {
                evidence,
                admission,
                ..
            } = &change.action
                && evidence.grant == grant
            {
                admissions.insert(*admission);
                if member.devices[&notice.device].authorized(admission, |id| *id == change.id)
                    && member.admissions.contains(admission)
                {
                    parents = Some(&change.parents);
                }
            }
        }
        parents
            .and_then(|ids| self.history_view(ids).ok())
            .is_some_and(|before| {
                before.members[&local.account].admissions == admissions
                    && before
                        .active(endpoint)
                        .is_some_and(|g| g.device == local.device && g.account == local.account)
            })
    }

    /// Local alerts, not revocation authority. A concurrent addition or a
    /// disputed grant still merits review; only a verified cut resolves it.
    pub fn sibling_notices(&self, endpoint: &Id) -> Vec<Notice> {
        if self.sign_ins.is_empty() {
            return Vec::new();
        }
        let Some(local) = self.active(endpoint) else {
            return Vec::new();
        };
        let member = &self.members[&local.account];
        let mut notices: BTreeMap<_, _> = self
            .sign_in_notices(local.account)
            .filter(|n| {
                n.device != local.device && !member.rotation.revoked.contains_key(&n.device)
            })
            .map(|n| (n.grant, n))
            .collect();
        if let Some(paths) = &member.devices[&local.device].pairings {
            // A grant has one control per admission. Don't show an old
            // addition just because a second proof path arrived later.
            for change in &self.directory.changes {
                if let Action::SignIn { evidence, .. } = &change.action
                    && notices.contains_key(&evidence.grant)
                    && paths
                        .iter()
                        .all(|(_, path)| self.ancestry.includes(path, &change.id))
                {
                    notices.remove(&evidence.grant);
                }
            }
        }
        let mut notices: Vec<_> = notices.into_values().collect();
        notices.sort_unstable_by_key(|n| (n.issued_ms, n.grant));
        notices
    }
}

fn bytes(id: Id) -> Value {
    Bytes(id.to_vec())
}

fn bounded(len: usize) -> Result<(), Error> {
    if len > MAX_PROOF {
        return Err(signed::Error::Limit.into());
    }
    Ok(())
}

pub struct Request<'a> {
    view: &'a Roster,
    revision: Id,
    request: DeviceRequest,
    attempt: Id,
    service: Id,
    device: Id,
    scope: Value,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Proof(Error),
    ClockBehind,
    Expired,
}

impl Request<'_> {
    fn interval(issued: u64, expires: u64) -> Result<(), Error> {
        if expires <= issued || expires > MAX_SAFE || expires - issued > WINDOW_MS {
            return Err(Error::InvalidProof);
        }
        Ok(())
    }

    fn receipt(service: Id, wire: &[u8]) -> Result<Checked, Error> {
        bounded(wire.len())?;
        let record = signed::verify(wire, &[service], &[])?;
        let [scope, Unsigned(issued), Unsigned(expires), _, Map(_)] =
            record.fields().ok_or(Error::Unsupported)?
        else {
            return Err(Error::InvalidProof);
        };
        if record.kind() != RECEIPT {
            return Err(Error::InvalidProof);
        }
        Self::interval(*issued, *expires)?;
        Ok(Checked {
            scope: scope.clone(),
            issued: *issued,
            expires: *expires,
            grant: record.id(),
        })
    }

    fn checked(&self, receipt: &[u8]) -> Result<Checked, Error> {
        let checked = Self::receipt(self.service, receipt)?;
        if checked.scope != self.scope {
            return Err(Error::InvalidProof);
        }
        Ok(checked)
    }
}
