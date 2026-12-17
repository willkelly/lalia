//! Public evidence for lost-code coordination. Never take the service
//! verification key from the request, the helper or the signed response.
//! A notice is not a directory change. In particular a timer cannot
//! substitute for both a final signature and a fresh check of membership.
use super::*;
use data_encoding::HEXLOWER;
use ed25519_dalek::{Signature, Signer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub mod certification;
#[cfg(test)]
pub(super) mod fixture;
mod install;
#[cfg(test)]
mod tests;

const DAY_MS: u64 = 86_400_000;
const MAX_SAFE: u64 = (1 << 53) - 1;

fn wait_days(root: Option<Id>) -> u64 {
    if root.is_some() { 7 } else { 14 }
}

/// Derived from a verified directory and the proposed public backup.
/// The service needs the digest of the wraps, never the wraps themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    network: Id,
    account: Id,
    authority: Id,
    device: Id,
    tip: Id,
    signer: Id,
    root: Option<Id>,
    replacement: Id,
    recipient: Id,
    wraps: Id,
    attempt: u64,
}

#[derive(Clone, Debug)]
pub struct Approval {
    pub device: Signature,
    pub root: Option<Signature>,
    pub replacement: Signature,
}

#[derive(Clone, Debug)]
pub struct Pending {
    pub started: u64,
    pub signature: Signature,
}

#[derive(Clone, Debug)]
pub struct Finalized {
    pub pending: Pending,
    pub begin: Approval,
    pub finalize: Approval,
    pub changed: u64,
    pub signature: Signature,
}

/// Past approvals, not proof that the attempt or device is still current.
#[derive(Clone, Debug)]
pub enum Evidence {
    Pending(Pending),
    Finalized(Box<Finalized>),
}

/// Authenticated service state. A cancellation or supersession stops the
/// wait but does not itself certify a new authority.
#[derive(Clone, Debug)]
pub enum Notice {
    Pending(Pending),
    Cancelled,
    Superseded(Id),
    Finalized { changed: u64, signature: Signature },
}

pub enum Canceller<'a> {
    OldCode(&'a SigningKey),
    Device {
        endpoint: Id,
        signing: &'a SigningKey,
    },
}

impl<'a> Canceller<'a> {
    fn identify(
        self,
        current: &Roster,
        account: Id,
        authority: Id,
    ) -> Result<(&'a SigningKey, Option<Id>), Error> {
        match self {
            Self::OldCode(key) if public(key) == authority => Ok((key, None)),
            Self::Device { endpoint, signing } => {
                let grant = current.active(&endpoint).ok_or(Error::Unauthorized)?;
                if grant.account != account || grant.signing_key != public(signing) {
                    return Err(Error::Unauthorized);
                }
                Ok((signing, Some(grant.device)))
            }
            _ => Err(Error::Unauthorized),
        }
    }
}

pub(super) fn bytes<const N: usize>(value: &Value) -> Result<[u8; N], Error> {
    let text = value
        .as_str()
        .filter(|s| s.len() == 2 * N)
        .ok_or(Error::InvalidProof)?;
    let mut raw = [0; N];
    HEXLOWER
        .decode_mut(text.as_bytes(), &mut raw)
        .map_err(|_| Error::InvalidProof)?;
    Ok(raw)
}

pub(super) fn hex(id: Id) -> String {
    HEXLOWER.encode(&id)
}

fn signature(value: &Value) -> Result<Signature, Error> {
    Ok(Signature::from_bytes(&bytes(value)?))
}

impl Approval {
    pub fn signatures(&self) -> Value {
        let mut result = json!({
            "device": HEXLOWER.encode(&self.device.to_bytes()),
            "replacement": HEXLOWER.encode(&self.replacement.to_bytes()),
        });
        if let Some(root) = self.root {
            result["root"] = HEXLOWER.encode(&root.to_bytes()).into();
        }
        result
    }
}

impl Roster {
    /// Answer the pinned service's one-time challenge for a read only.
    /// Expiry is evaluated on the coordinator's clock.
    pub fn replacement_status(
        &self,
        account: Id,
        challenge: &Value,
        by: Canceller<'_>,
    ) -> Result<Value, Error> {
        self.service_challenge(account, challenge, by, false)
    }

    /// Reserve verification work for exactly this signed directory tip.
    /// The signature cannot read notices or authorize a replacement.
    pub fn replacement_upload(
        &self,
        account: Id,
        challenge: &Value,
        by: Canceller<'_>,
    ) -> Result<Value, Error> {
        self.service_challenge(account, challenge, by, true)
    }

    /// Read only the public roster of a linked network account. The
    /// reader may belong to a different account, even an unlinked one.
    pub fn directory_read(
        &self,
        account: Id,
        challenge: &Value,
        endpoint: Id,
        signing: &SigningKey,
    ) -> Result<Value, Error> {
        let proof = self.checked_challenge(account, challenge, false)?;
        if self
            .active(&endpoint)
            .is_none_or(|g| g.signing_key != public(signing))
        {
            return Err(Error::Unauthorized);
        }
        let network = self.pin.genesis;
        let tip = self.tip();
        let message = [
            b"lalia/recovery/directory-read\0".as_slice(),
            &proof.to_bytes(),
            &network,
            &account,
            &endpoint,
            &tip,
        ]
        .concat();
        Ok(json!({
            "network":hex(network), "account":hex(account), "endpoint":hex(endpoint),
            "tip":hex(tip), "challenge":challenge,
            "signature":HEXLOWER.encode(&signing.sign(&message).to_bytes()),
        }))
    }

    fn checked_challenge(
        &self,
        account: Id,
        challenge: &Value,
        upload: bool,
    ) -> Result<Signature, Error> {
        let service = self
            .recovery_enrollment(&account)
            .ok_or(Error::Unauthorized)?
            .service;
        if challenge.as_object().is_none_or(|map| map.len() != 4)
            || bytes::<32>(&challenge["service"])? != service
        {
            return Err(Error::Unauthorized);
        }
        let nonce = bytes::<32>(&challenge["nonce"])?;
        let issued = challenge["issued"]
            .as_u64()
            .filter(|n| *n <= MAX_SAFE)
            .ok_or(Error::InvalidProof)?;
        let proof = signature(&challenge["signature"])?;
        let message = [
            if upload {
                b"lalia/recovery/advance-challenge\0".as_slice()
            } else {
                b"lalia/recovery/status-challenge\0".as_slice()
            },
            &service,
            &nonce,
            &issued.to_be_bytes(),
        ]
        .concat();
        signed::verify_signature(&service, &message, &proof)?;
        Ok(proof)
    }

    fn service_challenge(
        &self,
        account: Id,
        challenge: &Value,
        by: Canceller<'_>,
        upload: bool,
    ) -> Result<Value, Error> {
        if !self.permits_recovery(&account) {
            return Err(Error::Unauthorized);
        }
        let proof = self.checked_challenge(account, challenge, upload)?;
        let authority = self.recovery(&account).ok_or(Error::Unauthorized)?.signing;
        let (key, device) = by.identify(self, account, authority)?;
        let network = self.pin.genesis;
        let mut read = [
            if upload {
                b"lalia/recovery/advance-proof\0".as_slice()
            } else {
                b"lalia/recovery/status-read\0".as_slice()
            },
            &proof.to_bytes(),
            &network,
            &account,
            &authority,
        ]
        .concat();
        read.push(u8::from(device.is_some()));
        if let Some(id) = device {
            read.extend(id);
        }
        let mut response = json!({
            "network": hex(network), "account": hex(account), "authority": hex(authority),
            "device": device.map(hex), "challenge": challenge,
        });
        if upload {
            let membership = self.members[&account]
                .admissions
                .first()
                .ok_or(Error::Unauthorized)?;
            response["membership"] = hex(*membership).into();
            response["tip"] = hex(self.tip()).into();
            read.extend(membership);
            read.extend(self.tip());
        }
        response["signature"] = HEXLOWER.encode(&key.sign(&read).to_bytes()).into();
        Ok(response)
    }

    /// Recompute at the cited frontier, both before signing and when
    /// accepting evidence. Only an initial device with the current root
    /// can use the shorter delay. A paired device never inherits it.
    pub fn replacement_request(
        &self,
        endpoint: &Id,
        next: &Recovery,
        attempt: u64,
    ) -> Result<Request, Error> {
        let (request, prior) = self.replacement_claim(
            endpoint,
            next.signing,
            next.recipient,
            next.wrap_digest(),
            attempt,
        )?;
        if !next.wraps.keys().eq(prior.wraps.keys()) {
            return Err(Error::InvalidProof);
        }
        Ok(request)
    }

    fn replacement_role(&self, endpoint: &Id) -> Result<(PostGrant, Option<Id>), Error> {
        let grant = self.active(endpoint).ok_or(Error::Unauthorized)?;
        let member = &self.members[&grant.account];
        if !member.recovery.is_anchored() {
            return Err(Error::Unauthorized);
        }
        let root = if member.devices[&grant.device].pairings.is_none() {
            Some(
                self.account_root(&grant.account)
                    .ok_or(Error::Unauthorized)?,
            )
        } else {
            None
        };
        Ok((grant, root))
    }

    /// Preview the same waiting period used to verify a signed receipt.
    pub fn replacement_days(&self, endpoint: &Id) -> Result<u64, Error> {
        let (_, root) = self.replacement_role(endpoint)?;
        Ok(wait_days(root))
    }

    fn replacement_claim(
        &self,
        endpoint: &Id,
        replacement: Id,
        recipient: Id,
        wraps: Id,
        attempt: u64,
    ) -> Result<(Request, &Recovery), Error> {
        // A founder restriction on outgoing chat cannot disable recovery.
        // The requesting device must still hold its own active certificate.
        if !(1..=MAX_SAFE).contains(&attempt) {
            return Err(Error::Unauthorized);
        }
        let (grant, root) = self.replacement_role(endpoint)?;
        let member = &self.members[&grant.account];
        let prior = self.recovery(&grant.account).ok_or(Error::Unauthorized)?;
        prior.check_keys(member, replacement, recipient)?;
        let initial = member.recovery.current().ok_or(Error::Unauthorized)?;
        if [initial.signing, initial.recipient]
            .into_iter()
            .chain(member.reset_keys())
            .any(|key| key == replacement || key == recipient)
        {
            return Err(Error::IdentityConflict);
        }
        Ok((
            Request {
                network: self.pin.genesis,
                account: grant.account,
                authority: prior.signing,
                device: grant.device,
                tip: self.tip(),
                signer: grant.signing_key,
                root,
                replacement,
                recipient,
                wraps,
                attempt,
            },
            prior,
        ))
    }
    /// Reconstruct the signed request at its original frontier, but never
    /// reuse it after losing a required key, device or history generation.
    pub fn resume_replacement(
        &self,
        frontier: &[Id],
        endpoint: &Id,
        next: &Recovery,
        attempt: u64,
    ) -> Result<Request, Error> {
        let mut now = self.replacement_request(endpoint, next, attempt)?;
        if self.history_frontier() == frontier {
            return Ok(now);
        }
        let original = self
            .history_view(frontier)?
            .replacement_request(endpoint, next, attempt)?;
        now.tip = original.tip;
        if now != original {
            return Err(Error::Stale);
        }
        Ok(original)
    }

    /// Cancellation does not require the initiating installation, its
    /// randomized ciphertexts or even its continued authorization. Recover
    /// only a cancellation target, never an approvable request, from the
    /// account's pinned service and a signed pending bundle.
    pub fn cancel_replacement(
        &self,
        account: &Id,
        evidence: &Value,
        by: Canceller<'_>,
    ) -> Result<Value, Error> {
        let (request, service) = self.notice_target(account, evidence)?;
        let Evidence::Pending(pending) = request.verify_evidence(&service, evidence)? else {
            return Err(Error::Stale);
        };
        request.cancellation(&service, &pending, self, by)
    }

    /// Authenticate a notification for the local recovery authority. This
    /// proves a transition, not freshness or permission to change the code.
    /// No unsigned "nothing pending" assertion is a signed notification.
    pub fn replacement_notice(&self, account: &Id, status: &Value) -> Result<Value, Error> {
        if status.as_object().is_none_or(|map| map.len() != 2) {
            return Err(Error::InvalidProof);
        }
        let evidence = &status["evidence"];
        let latest = &status["latest"];
        let (request, service) = self.notice_target(account, evidence)?;
        match request.verify_evidence(&service, evidence)? {
            Evidence::Finalized(_) if latest == &evidence["finalized"] => {}
            Evidence::Pending(_) if latest == &evidence["pending"] => {}
            Evidence::Pending(pending) => {
                if !matches!(
                    request.verify_notice(&service, latest, None)?,
                    Notice::Cancelled | Notice::Superseded(_)
                ) || latest["row"]["started"] != pending.started
                {
                    return Err(Error::InvalidProof);
                }
            }
            _ => return Err(Error::InvalidProof),
        }
        let mut row = latest["row"].clone();
        row["known_initiator"] = self.knows_initiator(&request).into();
        Ok(row)
    }

    fn knows_initiator(&self, request: &Request) -> bool {
        let member = &self.members[&request.account];
        member.devices.get(&request.device).is_some_and(|cert| {
            request.signer == cert.signing_key
                && request.root.is_some() == cert.pairings.is_none()
                && request.root.is_none_or(|key| {
                    key == member.root || member.successors.values().any(|k| *k == key)
                })
        })
    }

    // A helper or another installation may never have seen this device or
    // root. The pinned service's signature identifies the attempt for
    // display and cancellation only. The cancelling key is independently
    // checked against today's authority. Never sign an approval here.
    fn notice_target(&self, account: &Id, evidence: &Value) -> Result<(Request, Id), Error> {
        let service = self
            .recovery_enrollment(account)
            .ok_or(Error::Unauthorized)?
            .service;
        let authority = self.recovery(account).ok_or(Error::Unauthorized)?.signing;
        let target = &evidence["request"];
        let device = bytes(&target["device"])?;
        let signer = bytes(&target["signer"])?;
        let root = bytes(&target["root"])?;
        let root = (root != [0; 32]).then_some(root);
        let request = Request {
            network: self.pin.genesis,
            account: *account,
            authority,
            device,
            signer,
            root,
            tip: bytes(&target["tip"])?,
            replacement: bytes(&target["replacement"])?,
            recipient: bytes(&target["recipient"])?,
            wraps: bytes(&target["wraps"])?,
            attempt: target["attempt"]
                .as_u64()
                .filter(|n| (1..=MAX_SAFE).contains(n))
                .ok_or(Error::InvalidProof)?,
        };
        Ok((request, service))
    }
}

impl Request {
    pub fn requires_root(&self) -> bool {
        self.root.is_some()
    }

    /// Never deserialize untrusted request fields into a signing request.
    /// Both the peer and the service compare with independently verified facts.
    pub fn public_fields(&self) -> Value {
        json!({
            "network": hex(self.network),
            "account": hex(self.account),
            "authority": hex(self.authority),
            "device": hex(self.device),
            "tip": hex(self.tip),
            "signer": hex(self.signer),
            "root": hex(self.root.unwrap_or_default()),
            "replacement": hex(self.replacement),
            "recipient": hex(self.recipient),
            "wraps": hex(self.wraps),
            "attempt": self.attempt,
        })
    }

    pub fn binding(&self) -> Id {
        let mut hash = Sha256::new().chain_update(b"lalia/recovery/request\0");
        for field in [
            self.network,
            self.account,
            self.authority,
            self.device,
            self.tip,
            self.signer,
            self.root.unwrap_or_default(),
            self.replacement,
            self.recipient,
            self.wraps,
        ] {
            hash.update(field);
        }
        hash.chain_update(self.attempt.to_be_bytes())
            .finalize()
            .into()
    }

    fn operation(&self, pending: Option<&Pending>) -> Vec<u8> {
        match pending {
            None => [b"lalia/recovery/begin\0".as_slice(), &self.binding()].concat(),
            Some(notice) => [
                b"lalia/recovery/finalize\0".as_slice(),
                &self.binding(),
                &notice.signature.to_bytes(),
            ]
            .concat(),
        }
    }

    /// Pass the pinned service public key with the pending notice for
    /// finalization. No device signature can double as code acceptance.
    pub fn approve(
        &self,
        device: &SigningKey,
        root: Option<&SigningKey>,
        replacement: &SigningKey,
        pending: Option<(&PublicKey, &Pending)>,
    ) -> Result<Approval, Error> {
        if public(device) != self.signer
            || root.map(public) != self.root
            || public(replacement) != self.replacement
        {
            return Err(Error::Unauthorized);
        }
        if let Some((service, notice)) = pending {
            self.verify_pending(service, notice)?;
        }
        let message = self.operation(pending.map(|(_, notice)| notice));
        Ok(Approval {
            device: device.sign(&message),
            root: root.map(|key| key.sign(&message)),
            replacement: replacement.sign(&message),
        })
    }

    /// Target the signed pending attempt, even if unrelated roster changes
    /// happened since it began. Check the cancelling device in today's view.
    pub fn cancellation(
        &self,
        service: &PublicKey,
        pending: &Pending,
        current: &Roster,
        by: Canceller<'_>,
    ) -> Result<Value, Error> {
        self.verify_pending(service, pending)?;
        if current.pin.genesis != self.network
            || !current.permits_recovery(&self.account)
            || current
                .recovery(&self.account)
                .is_none_or(|r| r.signing != self.authority)
        {
            return Err(Error::Unauthorized);
        }
        let (key, device) = by.identify(current, self.account, self.authority)?;
        Ok(self.cancel_body(key, device, pending))
    }

    fn cancel_body(&self, key: &SigningKey, device: Option<Id>, pending: &Pending) -> Value {
        let mut body = json!({"kind": "cancel", "request": self.public_fields()});
        let mut message = [
            b"lalia/recovery/cancel\0".as_slice(),
            &self.binding(),
            &pending.signature.to_bytes(),
        ]
        .concat();
        if let Some(id) = device {
            message.push(1);
            message.extend(id);
            body["by"] = "signed_in_device".into();
            body["device"] = hex(id).into();
        } else {
            message.push(0);
            body["by"] = "old_code".into();
        }
        body["signature"] = HEXLOWER.encode(&key.sign(&message).to_bytes()).into();
        body
    }

    fn verify_approval(&self, approval: &Approval, pending: Option<&Pending>) -> Result<(), Error> {
        let message = self.operation(pending);
        signed::verify_signature(&self.signer, &message, &approval.device)?;
        signed::verify_signature(&self.replacement, &message, &approval.replacement)?;
        match (&self.root, &approval.root) {
            (Some(key), Some(sig)) => signed::verify_signature(key, &message, sig)?,
            (None, None) => {}
            _ => return Err(Error::Unauthorized),
        }
        Ok(())
    }

    fn read_approval(
        &self,
        signatures: &Value,
        pending: Option<&Pending>,
    ) -> Result<Approval, Error> {
        let count = 2 + usize::from(self.requires_root());
        if signatures.as_object().is_none_or(|map| map.len() != count) {
            return Err(Error::InvalidProof);
        }
        let approval = Approval {
            device: signature(&signatures["device"])?,
            replacement: signature(&signatures["replacement"])?,
            root: self
                .root
                .map(|_| signature(&signatures["root"]))
                .transpose()?,
        };
        self.verify_approval(&approval, pending)?;
        Ok(approval)
    }

    fn notice(&self, phase: &[u8], started: u64, eligible: u64, changed: u64) -> Vec<u8> {
        [
            b"lalia/recovery/".as_slice(),
            phase,
            b"\0",
            &self.binding(),
            &started.to_be_bytes(),
            &eligible.to_be_bytes(),
            &changed.to_be_bytes(),
        ]
        .concat()
    }

    fn deadline(&self, start: u64) -> Result<u64, Error> {
        let days = wait_days(self.root);
        start
            .checked_add(days * DAY_MS)
            .filter(|n| *n <= MAX_SAFE)
            .ok_or(Error::InvalidProof)
    }

    /// The service supplies signed Unix milliseconds. Local clock changes
    /// have no bearing on either the waiting period or finalization.
    pub fn verify_pending(&self, service: &PublicKey, pending: &Pending) -> Result<u64, Error> {
        let start = pending.started;
        let due = self.deadline(start)?;
        let message = self.notice(b"pending", start, due, start);
        signed::verify_signature(service, &message, &pending.signature)?;
        Ok(due)
    }

    /// Authenticate a service response before showing its contents.
    /// Compare all redundant public fields, not just the signed digest.
    pub fn verify_notice(
        &self,
        service: &PublicKey,
        response: &Value,
        pending: Option<&Pending>,
    ) -> Result<Notice, Error> {
        let row = &response["row"];
        let signature = signature(&response["signature"])?;
        let start = row["started"].as_u64().ok_or(Error::InvalidProof)?;
        let changed = row["changed"].as_u64().ok_or(Error::InvalidProof)?;
        let phase = row["phase"].as_str().ok_or(Error::InvalidProof)?;
        let due = self.deadline(start)?;
        if !(start..=MAX_SAFE).contains(&changed) {
            return Err(Error::InvalidProof);
        }
        let mut expected = json!({
            "network": hex(self.network), "account": hex(self.account),
            "authority": hex(self.authority), "attempt": self.attempt,
            "binding": hex(self.binding()), "device": hex(self.device),
            "authorizer": if self.root.is_some() { "original_root" } else { "active_paired" },
            "replacement": hex(self.replacement), "phase": phase,
            "started": start, "eligible": due, "changed": changed,
        });
        let mut message = self.notice(phase.as_bytes(), start, due, changed);
        let result = match (phase, pending) {
            ("pending", None) if changed == start => Notice::Pending(Pending {
                started: start,
                signature,
            }),
            ("finalized", Some(previous)) if previous.started == start && changed >= due => {
                self.verify_pending(service, previous)?;
                message.extend(previous.signature.to_bytes());
                Notice::Finalized { changed, signature }
            }
            ("cancelled", None) => {
                message.push(match row["by"].as_str() {
                    Some("old_code") => 0,
                    Some("signed_in_device") => 1,
                    _ => return Err(Error::InvalidProof),
                });
                expected["by"] = row["by"].clone();
                Notice::Cancelled
            }
            ("superseded", None) => {
                let successor = bytes(&row["successor"])?;
                if successor == self.authority {
                    return Err(Error::InvalidProof);
                }
                message.extend(successor);
                expected["successor"] = hex(successor).into();
                Notice::Superseded(successor)
            }
            _ => return Err(Error::InvalidProof),
        };
        if response.as_object().is_none_or(|map| map.len() != 2) || *row != expected {
            return Err(Error::InvalidProof);
        }
        signed::verify_signature(service, &message, &signature)?;
        Ok(result)
    }

    /// Verify the Worker's complete `approvalEvidence` against this
    /// independently reconstructed request and the pinned service key.
    pub fn verify_evidence(
        &self,
        service: &PublicKey,
        evidence: &Value,
    ) -> Result<Evidence, Error> {
        let count = evidence.as_object().ok_or(Error::InvalidProof)?.len();
        if !matches!(count, 3 | 5) || evidence["request"] != self.public_fields() {
            return Err(Error::InvalidProof);
        }
        let Notice::Pending(pending) = self.verify_notice(service, &evidence["pending"], None)?
        else {
            return Err(Error::InvalidProof);
        };
        let begin = self.read_approval(&evidence["begin"], None)?;
        if count == 3 {
            return Ok(Evidence::Pending(pending));
        }
        let Notice::Finalized { changed, signature } =
            self.verify_notice(service, &evidence["finalized"], Some(&pending))?
        else {
            return Err(Error::InvalidProof);
        };
        let finalize = self.read_approval(&evidence["finalize"], Some(&pending))?;
        Ok(Evidence::Finalized(Box::new(Finalized {
            pending,
            begin,
            finalize,
            changed,
            signature,
        })))
    }

    pub fn verify_finalized(&self, service: &PublicKey, proof: &Finalized) -> Result<(), Error> {
        let pending = &proof.pending;
        let due = self.verify_pending(service, pending)?;
        if !(due..=MAX_SAFE).contains(&proof.changed) {
            return Err(Error::InvalidProof);
        }
        self.verify_approval(&proof.begin, None)?;
        self.verify_approval(&proof.finalize, Some(pending))?;
        let mut message = self.notice(b"finalized", pending.started, due, proof.changed);
        message.extend(pending.signature.to_bytes());
        signed::verify_signature(service, &message, &proof.signature)?;
        Ok(())
    }
}
