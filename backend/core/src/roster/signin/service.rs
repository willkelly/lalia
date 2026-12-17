//! One exact request from the authenticated app. Never sign caller-supplied bytes.
use super::*;
use data_encoding::HEXLOWER;
use replacement::{bytes as parse_id, hex};
use serde_json::{Value as Json, json};

impl<'a> Request<'a> {
    pub fn new(
        view: &'a Roster,
        revision: Id,
        service: Id,
        request: &DeviceRequest,
        attempt: Id,
    ) -> Result<Self, Error> {
        bounded(request.wire().len())?;
        let enrollment = view
            .recovery_enrollment(&revision)
            .ok_or(Error::Unauthorized)?;
        if view.requires_update() || service != enrollment.service {
            return Err(Error::Unauthorized);
        }
        let member = view
            .members
            .get(&revision)
            .filter(|m| view.eligible(m))
            .ok_or(Error::Unauthorized)?;
        view.recovery(&revision).ok_or(Error::Unauthorized)?;
        view.history_key(&revision).ok_or(Error::Unauthorized)?;
        let device = request.verify(view.pin, revision)?;
        view.check_new_device(member, request)?;
        let scope = member.sign_in_scope(view.pin, &view.ancestry, view.tip(), device, attempt)?;
        Ok(Self {
            scope,
            view,
            revision,
            request: request.clone(),
            attempt,
            service,
            device,
        })
    }

    pub fn packet(&self) -> Json {
        json!({
            "network": hex(self.view.pin.genesis), "account": hex(self.revision),
            "tip": hex(self.view.tip()), "attempt": hex(self.attempt),
            "device": self.request,
        })
    }
}

fn wire(value: &Json) -> Result<Vec<u8>, Error> {
    let text = value.as_str().ok_or(Error::InvalidProof)?;
    bounded(text.len().div_ceil(2))?;
    HEXLOWER
        .decode(text.as_bytes())
        .map_err(|_| Error::InvalidProof)
}

impl Roster {
    pub(in crate::roster) fn certify_sign_in(
        &self,
        revision: Id,
        service: Id,
        operation: &Json,
    ) -> Result<Json, Error> {
        let packet = &operation["request"];
        let device = &packet["device"];
        bounded(device["wire"].as_array().ok_or(Error::InvalidProof)?.len())?;
        let request = DeviceRequest::deserialize(device).map_err(|_| Error::InvalidProof)?;
        let attempt = parse_id(&packet["attempt"])?;
        let current = Request::new(self, revision, service, &request, attempt)?;
        if *packet != current.packet() {
            return Err(Error::InvalidProof);
        }
        let mut facts = json!({
            "device": hex(current.device), "endpoint": hex(request.endpoint()),
            "attempt": hex(attempt), "stable": hex(self.members[&revision].stable),
        });
        let phase = operation["phase"].as_str().ok_or(Error::InvalidProof)?;
        // Require the exact operation shape. Never accept signing inputs,
        // actor overrides or receipt fields from another phase.
        let allowed: &[&str] = match phase {
            "issue" => &["issued", "expires"],
            "check" => &["issued", "expires", "receipt"],
            _ => return Err(Error::InvalidProof),
        };
        if operation
            .as_object()
            .ok_or(Error::InvalidProof)?
            .keys()
            .any(|k| {
                !matches!(k.as_str(), "kind" | "request" | "phase")
                    && !allowed.contains(&k.as_str())
            })
        {
            return Err(Error::InvalidProof);
        }
        let issued = operation["issued"].as_u64().ok_or(Error::InvalidProof)?;
        let expires = operation["expires"].as_u64().ok_or(Error::InvalidProof)?;
        Request::interval(issued, expires)?;
        let fields = [
            current.scope.clone(),
            Unsigned(issued),
            Unsigned(expires),
            Array(vec![]),
            Map(vec![]),
        ];
        if phase == "issue" {
            let (message, prefix) = signed::external_signature(RECEIPT, &fields, service)?;
            bounded(prefix.len() + 64)?;
            facts["message"] = HEXLOWER.encode(&message).into();
            facts["prefix"] = HEXLOWER.encode(&prefix).into();
        } else {
            let receipt = wire(&operation["receipt"])?;
            let checked = signed::verify(&receipt, &[service], &[])?;
            if checked.kind() != RECEIPT || checked.fields() != Some(&fields) {
                return Err(Error::InvalidProof);
            }
            facts["checked"] = true.into();
        }
        Ok(facts)
    }
}
