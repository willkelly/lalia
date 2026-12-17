//! Bind the coordinator before the recovery code signs the account. Only
//! the coordinator knows which Discord identity owns the random link.
use super::*;
use crate::roster::{Roster, replacement::bytes as decode};
use data_encoding::HEXLOWER;
use ed25519_dalek::{Signature, Signer};
use serde_json::{Value as Json, json};

const EXTENSION: &str = "recoveryService";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enrollment {
    pub service: PublicKey,
    pub link: Id,
    pub revision: Id,
}

fn transcript(
    network: Id,
    root: PublicKey,
    revision: Id,
    service: PublicKey,
    nonce: Option<Id>,
    link: Id,
) -> Vec<u8> {
    let prefix: &[u8] = if nonce.is_some() {
        b"lalia/recovery/enroll\0"
    } else {
        b"lalia/recovery/enrolled\0"
    };
    let mut bytes = [prefix, &network, &root, &revision, &service].concat();
    if let Some(nonce) = nonce {
        bytes.extend(nonce);
    }
    bytes.extend(link);
    bytes
}

fn fields(network: Id, root: PublicKey, revision: Id, service: PublicKey) -> Json {
    json!({
        "network": HEXLOWER.encode(&network), "root": HEXLOWER.encode(&root),
        "revision": HEXLOWER.encode(&revision), "service": HEXLOWER.encode(&service),
    })
}

impl Member {
    pub(super) fn check_service(&self, service: PublicKey) -> Result<(), Error> {
        if self.root == service
            || self.history_key == Some(service)
            || self
                .devices
                .values()
                .flat_map(Certificate::all_keys)
                .any(|k| k == service)
        {
            return Err(Error::IdentityConflict);
        }
        Ok(())
    }
}

impl Account {
    fn before_enrollment(
        &self,
        network: Id,
        root: &SigningKey,
        service: PublicKey,
    ) -> Result<Id, Error> {
        let member = self.member(network)?;
        member.check_service(service)?;
        if public(root) != self.root
            || member.recovery.enrollment.is_some()
            || member.recovery.current().is_some()
            || member.history_key.is_none()
        {
            return Err(Error::Unauthorized);
        }
        Ok(member.id)
    }

    pub fn enrollment_request(
        &self,
        network: Id,
        root: &SigningKey,
        service: PublicKey,
        nonce: Id,
        link: Id,
    ) -> Result<Json, Error> {
        let revision = self.before_enrollment(network, root, service)?;
        let mut request = fields(network, self.root, revision, service);
        request["nonce"] = HEXLOWER.encode(&nonce).into();
        request["link"] = HEXLOWER.encode(&link).into();
        let signature = root.sign(&transcript(
            network,
            self.root,
            revision,
            service,
            Some(nonce),
            link,
        ));
        request["signature"] = HEXLOWER.encode(&signature.to_bytes()).into();
        Ok(request)
    }

    /// `service` is an independent pin, never discovered from the reply.
    /// Derive the recovery keys only after attaching this receipt.
    pub fn with_enrollment(
        mut self,
        network: Id,
        root: &SigningKey,
        service: PublicKey,
        link: Id,
        reply: &Json,
    ) -> Result<Self, Error> {
        let revision = self.before_enrollment(network, root, service)?;
        let signature = decode::<64>(&reply["signature"])?;
        let mut expected = fields(network, self.root, revision, service);
        expected["link"] = HEXLOWER.encode(&link).into();
        expected["signature"] = reply["signature"].clone();
        if expected != *reply {
            return Err(Error::InvalidProof);
        }
        let record = signed::verify(&self.record, &[self.root], SUPPORTED)?;
        let mut fields = record.fields().ok_or(Error::Unsupported)?.to_vec();
        let Some(Map(extensions)) = fields.last_mut() else {
            return Err(Error::InvalidProof);
        };
        let receipt = [service.as_slice(), &link, &signature].concat();
        extensions.push((EXTENSION.into(), Bytes(receipt)));
        self.record = signed::sign("account", &fields, &[root])?;
        self.verify(network)?;
        Ok(self)
    }
}

impl Enrollment {
    /// The nonce is private to the sign-in exchange and is not a
    /// permanent identifier in the directory.
    pub fn challenge(service: PublicKey, challenge: &Json) -> Result<Id, Error> {
        if challenge.as_object().is_none_or(|map| map.len() != 3)
            || decode::<32>(&challenge["service"])? != service
        {
            return Err(Error::InvalidProof);
        }
        let nonce = decode::<32>(&challenge["nonce"])?;
        let message = [b"lalia/recovery/challenge\0".as_slice(), &service, &nonce].concat();
        let signature = Signature::from_bytes(&decode(&challenge["signature"])?);
        signed::verify_signature(&service, &message, &signature)?;
        Ok(nonce)
    }

    pub(super) fn verify(
        network: Id,
        root: PublicKey,
        statement: &Statement,
    ) -> Result<Option<Self>, Error> {
        let Some(Map(extensions)) = statement.fields.last() else {
            return Err(Error::InvalidProof);
        };
        let Some((_, value)) = extensions.iter().find(|(k, _)| k == EXTENSION) else {
            return Ok(None);
        };
        let Bytes(receipt) = value else {
            return Err(Error::InvalidProof);
        };
        let (service, rest) = receipt
            .split_first_chunk::<32>()
            .ok_or(Error::InvalidProof)?;
        let (link, signature) = rest.split_first_chunk::<32>().ok_or(Error::InvalidProof)?;
        let signature = Signature::from_slice(signature).map_err(|_| Error::InvalidProof)?;
        let mut base = statement.clone();
        base.extensions().retain(|(k, _)| k != EXTENSION);
        let revision = signed::hash("record", &Array(base.unsigned(&[root])?))?;
        signed::verify_signature(
            service,
            &transcript(network, root, revision, *service, None, *link),
            &signature,
        )?;
        Ok(Some(Self {
            service: *service,
            link: *link,
            revision,
        }))
    }
}

impl Roster {
    /// An optional service receipt without the code's countersignature is
    /// not an enrolled recovery authority.
    pub fn recovery_enrollment(&self, account: &Id) -> Option<Enrollment> {
        self.members
            .get(account)
            .filter(|m| m.recovery.is_anchored())?
            .recovery
            .enrollment
    }
}
