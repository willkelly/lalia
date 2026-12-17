//! Reconstruct the signed service scope in the exact parent view.
use super::*;

// Issuer, incarnation, three keys, device, admission, grant and attempt.
const DETACHED_IDS: usize = 9;

/// Only the original signed paths, for resuming a local installation. No
/// projection or authorization survives serialization; replay against the
/// exact pending request and its independently verified parent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Addition(Vec<Change>);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::roster) struct Evidence {
    pub(in crate::roster) grant: Id,
    pub(in crate::roster) attempt: Id,
    pub(super) receipt: Vec<u8>,
}

pub(in crate::roster) struct Checked {
    pub(super) scope: Value,
    pub(in crate::roster) issued: u64,
    pub(super) expires: u64,
    pub(in crate::roster) grant: Id,
}

impl Member {
    // The caller supplies a member restricted to the exact parent view.
    pub(super) fn sign_in_scope(
        &self,
        pin: Pin,
        ancestry: &Ancestry,
        tip: Id,
        device: Id,
        attempt: Id,
    ) -> Result<Value, Error> {
        if !self.recovery.is_anchored() || self.rotation.forked {
            return Err(Error::Unauthorized);
        }
        let enrollment = self.recovery.enrollment.ok_or(Error::Unauthorized)?;
        self.authority_term(None, ancestry)?;
        self.recovery_at(None, ancestry)?
            .ok_or(Error::Unauthorized)?;
        Ok(Array(vec![
            Text(ORIGIN.into()),
            bytes(enrollment.service),
            bytes(enrollment.link),
            bytes(pin.genesis),
            bytes(self.id),
            bytes(tip),
            bytes(device),
            bytes(attempt),
        ]))
    }
}

impl Evidence {
    pub(in crate::roster) fn charge(
        &self,
        parents: usize,
        request: &DeviceRequest,
        control: usize,
    ) -> Result<usize, Error> {
        let mut total = 0;
        for len in [request.wire().len(), self.receipt.len(), control] {
            bounded(len)?;
            total += len;
        }
        // Reserve space for the detached IDs and their JSON framing.
        if heads::wire_limit(parents, std::iter::empty(), true)? < total + 1024 {
            return Err(signed::Error::Limit.into());
        }
        Ok(DETACHED_IDS + total.div_ceil(size_of::<Id>()))
    }

    pub(in crate::roster) fn authenticate(&self, target: &Member) -> Result<Checked, Error> {
        if !target.recovery.is_anchored() {
            return Err(Error::Unauthorized);
        }
        let service = target
            .recovery
            .enrollment
            .ok_or(Error::Unauthorized)?
            .service;
        let checked = Request::receipt(service, &self.receipt)?;
        if checked.grant != self.grant {
            return Err(Error::InvalidProof);
        }
        Ok(checked)
    }
}

impl Checked {
    pub(in crate::roster) fn authorize(
        &self,
        pin: Pin,
        change: &Change,
        member: &Member,
        ancestry: &Ancestry,
    ) -> Result<(), Error> {
        let Action::SignIn {
            device,
            request,
            admission,
            evidence,
            ..
        } = &change.action
        else {
            return Err(Error::InvalidProof);
        };
        if !member.admissions.contains(admission) {
            return Err(Error::Unauthorized);
        }
        member.check_device(&request.certificate(), true)?;
        let ids = ancestry.snapshot(&change.parents)?;
        let tip = records::set_root("network", &ids.into_iter().collect::<Vec<_>>())?;
        if self.scope != member.sign_in_scope(pin, ancestry, tip, *device, evidence.attempt)? {
            return Err(Error::InvalidProof);
        }
        Ok(())
    }
}

impl Request<'_> {
    /// Produce a candidate roster for reconciliation with any newer evidence.
    /// Check the clock only when first signing. Reopens use resume_device.
    pub fn sign_device(
        &self,
        signer: &SigningKey,
        receipt: &[u8],
        now_ms: u64,
    ) -> Result<(Roster, Addition), Failure> {
        let checked = self.checked(receipt).map_err(Failure::Proof)?;
        if checked.issued.saturating_sub(now_ms) > SKEW_MS {
            return Err(Failure::ClockBehind);
        }
        if now_ms >= checked.expires {
            return Err(Failure::Expired);
        }
        self.sign_paths(signer, receipt, checked.grant)
            .map_err(Failure::Proof)
    }

    fn sign_paths(
        &self,
        signer: &SigningKey,
        receipt: &[u8],
        grant: Id,
    ) -> Result<(Roster, Addition), Error> {
        if public(signer) != self.request.signing_key() {
            return Err(Error::Unauthorized);
        }
        let evidence = Evidence {
            grant,
            attempt: self.attempt,
            receipt: receipt.to_vec(),
        };
        let parents = self.view.history_frontier();
        let target = &self.view.members[&self.revision];
        let paths = target.admissions.len();
        if paths + self.view.controls.len() > MAX_SET_IDS {
            return Err(signed::Error::Limit.into());
        }
        let mut addition = Addition(Vec::with_capacity(paths));
        for (index, &admission) in target.admissions.iter().enumerate() {
            let issuers = vec![self.revision];
            let action = Action::SignIn {
                device: self.device,
                request: self.request.clone(),
                admission,
                evidence: Box::new(evidence.clone()),
            };
            let statement =
                Statement::control(self.view.network(), &parents, &issuers, target, &action)?;
            let wire = statement.sign(&[signer])?;
            if index == 0 {
                // Each path differs only by a fixed-size admission ID and
                // signature. Reserve the full batch before expanding it.
                let detached = evidence.charge(parents.len(), &self.request, wire.len())?;
                if paths > self.view.directory.check_budget()? / (1 + parents.len() + detached) {
                    return Err(signed::Error::Limit.into());
                }
            }
            let id = statement.verify(&wire, &[self.request.signing_key()])?;
            addition.0.push(Change {
                id,
                issuers,
                parents: parents.clone(),
                action,
                wire,
            });
        }
        Ok((self.resume_device(&addition)?, addition))
    }

    /// Historical replay, with no signing keys and no clock. A partial set
    /// of paths can be valid on the network but cannot finish installation.
    pub fn resume_device(&self, addition: &Addition) -> Result<Roster, Error> {
        let admissions = &self.view.members[&self.revision].admissions;
        if addition.0.is_empty() || addition.0.len() != admissions.len() {
            return Err(Error::InvalidProof);
        }
        let mut grant = None;
        let parents = self.view.history_frontier();
        for (change, expected) in addition.0.iter().zip(admissions) {
            let Action::SignIn {
                device,
                request,
                admission,
                evidence,
            } = &change.action
            else {
                return Err(Error::InvalidProof);
            };
            if change.parents != parents
                || change.issuers != [self.revision]
                || admission != expected
                || *device != self.device
                || request.wire() != self.request.wire()
                || evidence.attempt != self.attempt
                || grant.is_some_and(|g| g != evidence.grant)
            {
                return Err(Error::InvalidProof);
            }
            grant = Some(evidence.grant);
        }
        let mut directory = self.view.directory.clone();
        directory.changes.extend_from_slice(&addition.0);
        let next = directory.verify_extending(&self.view.pin, &self.view.controls)?;
        if !next
            .sign_in_notices(self.revision)
            .any(|n| Some(n.grant) == grant && n.device == self.device)
            || next
                .active(&self.request.endpoint())
                .is_none_or(|g| g.device != self.device || g.account != self.revision)
        {
            return Err(Error::Unauthorized);
        }
        Ok(next)
    }
}
