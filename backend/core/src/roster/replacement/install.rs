//! A finalized code change is a standalone signed decision at the exact
//! frontier approved by the device and service. Replays therefore have the
//! same ID, even when unrelated controls arrived during the wait.
use super::*;
use signed::Value::{Array, Bytes, Unsigned};

#[cfg(test)]
mod tests;

const FEATURE: &str = "replaceRecovery";

impl Recovery {
    pub(super) fn wrap_digest(&self) -> Id {
        let mut digest = Sha256::new().chain_update(b"lalia/recovery/wraps\0");
        for (generation, ciphertext) in &self.wraps {
            digest.update(generation);
            digest.update(ciphertext);
        }
        digest.finalize().into()
    }
}

impl Change {
    pub(in crate::roster) fn replacement(&self) -> Option<&[u8]> {
        match &self.action {
            Action::Account {
                critical: true,
                effect,
                feature,
                payload,
            } if effect == "replace" && feature == FEATURE => Some(payload),
            _ => None,
        }
    }
}

impl Finalized {
    fn payload(&self, request: &Request, next: &Recovery) -> Result<Vec<u8>, Error> {
        let mut signatures = Vec::new();
        for approval in [&self.begin, &self.finalize] {
            signatures.extend(approval.device.to_bytes());
            signatures.extend(approval.replacement.to_bytes());
            if let Some(root) = approval.root {
                signatures.extend(root.to_bytes());
            }
        }
        signatures.extend(self.pending.signature.to_bytes());
        signatures.extend(self.signature.to_bytes());
        Ok(signed::encode(&Array(vec![
            Bytes(request.device.to_vec()),
            Bytes(next.signing.to_vec()),
            Bytes(next.recipient.to_vec()),
            Bytes(rekey::wraps::pack(&next.wraps)),
            Unsigned(request.attempt),
            Unsigned(self.pending.started),
            Unsigned(self.changed),
            Bytes(signatures),
        ]))?)
    }
}

impl Member {
    pub(in crate::roster) fn accept_replacement(
        &mut self,
        pin: &Pin,
        change: &Change,
        payload: &[u8],
        ancestry: &Ancestry,
    ) -> Result<(), Error> {
        let service = self
            .recovery
            .enrollment
            .filter(|_| self.recovery.is_anchored())
            .ok_or(Error::Unauthorized)?
            .service;
        let Array(fields) = signed::decode(payload)? else {
            return Err(Error::InvalidProof);
        };
        let [
            Bytes(device),
            Bytes(signing),
            Bytes(recipient),
            Bytes(wraps),
            Unsigned(attempt),
            Unsigned(started),
            Unsigned(changed),
            Bytes(signatures),
        ] = fields.as_slice()
        else {
            return Err(Error::InvalidProof);
        };
        if !(1..=MAX_SAFE).contains(attempt) {
            return Err(Error::InvalidProof);
        }
        let id = |v: &[u8]| v.try_into().map_err(|_| Error::InvalidProof);
        let device: Id = id(device)?;
        let next = Recovery {
            signing: id(signing)?,
            recipient: id(recipient)?,
            wraps: rekey::wraps::unpack(wraps).map_err(|_| Error::InvalidProof)?,
        };
        change.check_statement(pin.network, self, &[next.signing])?;
        let cert = self.devices.get(&device).ok_or(Error::Unauthorized)?;
        let root = self.authority(Some(&change.id), ancestry)?;
        let prior = self
            .recovery_at(Some(&change.id), ancestry)?
            .ok_or(Error::Unauthorized)?;
        let controls = ancestry.snapshot(&change.parents)?;
        let request = Request {
            network: pin.genesis,
            account: self.id,
            authority: prior.signing,
            device,
            tip: records::set_root("network", &controls.into_iter().collect::<Vec<_>>())?,
            signer: cert.signing_key,
            root: cert.pairings.is_none().then_some(root),
            replacement: next.signing,
            recipient: next.recipient,
            wraps: next.wrap_digest(),
            attempt: *attempt,
        };
        let (chunks, rest) = signatures.as_chunks::<64>();
        if !rest.is_empty() || chunks.len() != if request.requires_root() { 8 } else { 6 } {
            return Err(Error::InvalidProof);
        }
        let mut chunks = chunks.iter().map(Signature::from_bytes);
        let mut approval = || Approval {
            device: chunks.next().unwrap(),
            replacement: chunks.next().unwrap(),
            root: request.root.and_then(|_| chunks.next()),
        };
        let proof = Finalized {
            begin: approval(),
            finalize: approval(),
            pending: Pending {
                started: *started,
                signature: chunks.next().unwrap(),
            },
            changed: *changed,
            signature: chunks.next().unwrap(),
        };
        request.verify_finalized(&service, &proof)?;
        self.recovery.replacements.insert(change.id, (device, next));
        Ok(())
    }

    // `self` is restricted to the authenticated parent snapshot. A valid
    // service signature cannot grant a device membership or skip a generation.
    pub(in crate::roster) fn check_replacement(
        &self,
        change: &Change,
        ancestry: &Ancestry,
        disputed: &BTreeSet<Id>,
    ) -> Result<(), Error> {
        let (device, next) = &self.recovery.replacements[&change.id];
        let cert = self.devices.get(device).ok_or(Error::Unauthorized)?;
        let root = self.authority(Some(&change.id), ancestry)?;
        if cert.paths(self).next().is_none()
            || self.rotation.disabled(device)
            || cert.keys().any(|key| disputed.contains(&key))
            || root != self.root && disputed.contains(&root)
        {
            return Err(Error::Unauthorized);
        }
        let initial = self.recovery.current().ok_or(Error::Unauthorized)?;
        if [initial.signing, initial.recipient]
            .into_iter()
            .chain(
                self.resets
                    .values()
                    .flat_map(|r| [r.recovery.signing, r.recovery.recipient]),
            )
            .chain(
                self.recovery
                    .replacements
                    .iter()
                    .filter(|(id, _)| **id != change.id)
                    .flat_map(|(_, (_, r))| [r.signing, r.recipient]),
            )
            .any(|k| k == next.signing || k == next.recipient)
        {
            return Err(Error::IdentityConflict);
        }
        next.check(self)
    }
}

impl Roster {
    /// Authenticate a retry after the directory was installed but before
    /// cleanup or a successful response. Only the current code qualifies.
    pub fn installed_replacement(&self, account: &Id, evidence: &Value) -> Result<(), Error> {
        let member = self.members.get(account).ok_or(Error::Unauthorized)?;
        let current = self.recovery(account).ok_or(Error::Unauthorized)?;
        let (id, (device, backup)) = member
            .recovery
            .replacements
            .iter()
            .find(|(_, (_, backup))| backup.signing == current.signing)
            .ok_or(Error::Unauthorized)?;
        let changes = &self.directory.changes;
        let change = &changes[changes
            .binary_search_by_key(id, |c| c.id)
            .map_err(|_| Error::InvalidProof)?];
        let original = self.history_view(&change.parents)?;
        let request = original.replacement_request(
            &member.devices[device].endpoint,
            backup,
            evidence["request"]["attempt"]
                .as_u64()
                .ok_or(Error::InvalidProof)?,
        )?;
        let service = self
            .recovery_enrollment(account)
            .ok_or(Error::Unauthorized)?
            .service;
        let Evidence::Finalized(proof) = request.verify_evidence(&service, evidence)? else {
            return Err(Error::InvalidProof);
        };
        if Some(proof.payload(&request, backup)?.as_slice()) != change.replacement() {
            return Err(Error::InvalidProof);
        }
        Ok(())
    }

    /// Install only the backed-up code. No root, membership, device or
    /// history key is changed by this operation.
    pub fn replace_recovery(
        &self,
        frontier: &[Id],
        endpoint: &Id,
        next: &Recovery,
        code: &SigningKey,
        evidence: &Value,
    ) -> Result<Self, Error> {
        let attempt = evidence["request"]["attempt"]
            .as_u64()
            .ok_or(Error::InvalidProof)?;
        let request = self.resume_replacement(frontier, endpoint, next, attempt)?;
        if public(code) != next.signing {
            return Err(Error::Unauthorized);
        }
        self.check_not_holder([next.signing, next.recipient])?;
        let account = request.account;
        let service = self
            .recovery_enrollment(&account)
            .ok_or(Error::Unauthorized)?
            .service;
        let Evidence::Finalized(proof) = request.verify_evidence(&service, evidence)? else {
            return Err(Error::InvalidProof);
        };
        let action = Action::Account {
            effect: "replace".into(),
            critical: true,
            feature: FEATURE.into(),
            payload: proof.payload(&request, next)?,
        };
        let issuers = vec![account];
        let statement = Statement::control(
            self.network(),
            frontier,
            &issuers,
            &self.members[&account],
            &action,
        )?;
        let wire = statement.sign(&[code])?;
        let id = statement.verify(&wire, &[next.signing])?;
        let mut directory = self.directory.clone();
        directory.changes.push(Change {
            id,
            issuers,
            parents: frontier.to_vec(),
            wire,
            action,
        });
        let result = directory.verify_extending(&self.pin, &self.controls)?;
        if result.recovery(&account) != Some(next) || !result.permits_recovery(&account) {
            return Err(Error::Stale);
        }
        Ok(result)
    }
}
