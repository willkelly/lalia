//! Service-side directory verification. Never accept a peer's projection
//! of membership. The service retains the last verified control frontier
//! and checks inclusion before replacing that frontier.
use super::*;

#[cfg(test)]
mod tests;
#[cfg(all(
    feature = "recovery-worker",
    target_arch = "wasm32",
    target_os = "unknown"
))]
mod wasm;

/// Shared adapter for the native test driver and the Worker. The caller
/// supplies the service pin and saved frontier independently of the peer.
pub fn certify_json(bytes: &[u8]) -> Option<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        service: String,
        saved: Vec<Id>,
        proof: DirectoryProof,
        operation: Value,
    }
    let input: Input = serde_json::from_slice(bytes).ok()?;
    let pin = HEXLOWER
        .decode(input.service.as_bytes())
        .ok()?
        .try_into()
        .ok()?;
    input
        .proof
        .certify(&pin, &input.saved, &input.operation)
        .ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryProof {
    pin: Pin,
    directory: Directory,
    /// Original request frontier. Not required for cancellations or resets.
    #[serde(default)]
    frontier: Vec<Id>,
}

impl DirectoryProof {
    // Before the first upload only: identify the independently signed
    // signup for allocating verification work. This certifies neither an
    // admission nor a view. In particular it must never return current_tip.
    fn bootstrap(&self, service: &Id, operation: &Value) -> Result<Value, Error> {
        let genesis = self.pin.genesis;
        if bytes::<32>(&operation["network"])? != genesis {
            return Err(Error::WrongPin);
        }
        Directory {
            initial: self.directory.initial.clone(),
            genesis: self.directory.genesis.clone(),
            changes: Vec::new(),
        }
        .verify(&self.pin, genesis)?;
        let membership = bytes::<32>(&operation["membership"])?;
        let signup = if membership == genesis {
            &self.directory.initial
        } else {
            self.directory
                .changes
                .iter()
                .find_map(|change| match &change.action {
                    Action::Invite { proof, .. } if change.id == membership => Some(proof),
                    _ => None,
                })
                .ok_or(Error::Unauthorized)?
        };
        let member = signup.member(self.pin.network)?;
        let enrollment = member
            .recovery
            .enrollment
            .filter(|e| e.service == *service)
            .ok_or(Error::Unauthorized)?;
        if member.id != bytes::<32>(&operation["account"])? || !member.recovery.is_anchored() {
            return Err(Error::Unauthorized);
        }
        Ok(json!({
            "bootstrap": {"network": hex(genesis), "account": hex(member.id)}, "frontier": [],
            "enrollment": {
                "service": hex(enrollment.service), "link": hex(enrollment.link),
                "revision": hex(enrollment.revision),
            },
        }))
    }

    /// The service supplies its own key and saved frontier. A valid newer
    /// directory can invalidate an in-flight operation even when the actor
    /// is no longer authorized: return the view with null facts in that case.
    pub fn certify(&self, service: &Id, saved: &[Id], operation: &Value) -> Result<Value, Error> {
        if operation["kind"] == "bootstrap" && saved.is_empty() {
            return self.bootstrap(service, operation);
        }
        let scope = if matches!(
            operation["kind"].as_str(),
            Some("recover" | "observe" | "catch_up" | "directory_read")
        ) {
            operation
        } else {
            &operation["request"]
        };
        let account = bytes(&scope["account"])?;
        if bytes::<32>(&scope["network"])? != self.pin.genesis {
            return Err(Error::WrongPin);
        }
        let roster = self.directory.verify_extending(&self.pin, saved)?;
        let enrollment = roster
            .recovery_enrollment(&account)
            .filter(|e| e.service == *service)
            .ok_or(Error::Unauthorized)?;
        let admitted = roster.members[&account].admitted();
        let certified = if operation["kind"] == "sign_in" {
            // Never dispatch this via certify_actor: it can be applied to a
            // historical receipt view. Require the coordinator's exact saved
            // directory. The host must verify and consume the linked login.
            if self.frontier.is_empty() && saved == roster.history_frontier() {
                roster.certify_sign_in(account, *service, operation).ok()
            } else {
                None
            }
        } else if operation["kind"] == "directory_read" {
            let endpoint = bytes(&operation["endpoint"])?;
            roster
                .active(&endpoint)
                .map(|grant| json!({"signer":hex(grant.signing_key)}))
        } else if operation["kind"] == "catch_up" {
            // Permit members to learn about competing resets, even while
            // no code can act. Never serve later membership to a former member.
            admitted.then(|| json!({"read_directory":true}))
        } else if operation["kind"] == "receipt" {
            // Reading an earlier approval does not renew it. The member
            // must still be admitted, but the initiator may since have
            // been revoked, the root changed or the code replaced.
            if !admitted {
                None
            } else if self.frontier == roster.history_frontier() {
                roster
                    .certify_actor(account, &self.frontier, operation)
                    .ok()
            } else {
                let original = roster.history_view(&self.frontier)?;
                original
                    .certify_actor(account, &self.frontier, operation)
                    .ok()
            }
        } else {
            roster
                .certify_actor(account, &self.frontier, operation)
                .ok()
        };
        let mut facts = json!({
            "network": hex(self.pin.genesis), "account": hex(account),
            "current_tip": hex(roster.tip()), "frontier": roster.history_frontier(),
            "uploaders": roster.uploaders(&account),
            "enrollment": {
                "service": hex(enrollment.service), "link": hex(enrollment.link),
                "revision": hex(enrollment.revision),
            },
            "certified": certified,
        });
        // A status read may ask about a past approval and a present
        // reader together. Only the latter can authorize disclosure.
        if operation["kind"] == "receipt"
            && let Some(reader) = operation.get("reader")
        {
            facts["reader"] = match reader["kind"].as_str() {
                Some("catch_up") if admitted => json!({"read_directory":true}),
                Some("cancel") => roster
                    .certify_actor(account, &[], reader)
                    .unwrap_or(Value::Null),
                _ => Value::Null,
            };
        }
        Ok(facts)
    }
}

impl Roster {
    // Public keys for the cheap upload gate only. Status and operations
    // must always verify the directory and project authority afresh.
    fn uploaders(&self, account: &Id) -> Option<Value> {
        if !self.permits_recovery(account) {
            return None;
        }
        let member = self.members.get(account)?;
        let authority = self.recovery(account)?.signing;
        let mut devices = BTreeMap::new();
        if self.eligible(member) {
            for (&id, device) in &member.devices {
                if let Some(grant) = self.active_grant(member, id, device) {
                    devices.insert(hex(id), hex(grant.signing_key));
                }
            }
        }
        Some(json!({"authority": hex(authority), "devices": devices}))
    }

    /// Supply only the controls outside a previously delivered frontier.
    /// The coordinator must match `base` against its own verified tip.
    pub fn recovery_delta<'a>(
        &'a self,
        cursor: &[Id],
        frontier: Option<&'a [Id]>,
    ) -> Result<impl Serialize + 'a, Error> {
        #[derive(Serialize)]
        struct Delta<'a> {
            base: String,
            changes: Vec<&'a Change>,
            #[serde(skip_serializing_if = "Option::is_none")]
            frontier: Option<&'a [Id]>,
        }
        let known = self.ancestry.snapshot(cursor)?;
        let changes = self
            .directory
            .changes
            .iter()
            .filter(|change| !known.contains(&change.id))
            .collect();
        let base = records::set_root("network", &known.into_iter().collect::<Vec<_>>())?;
        Ok(Delta {
            base: hex(base),
            changes,
            frontier,
        })
    }

    fn certify_actor(&self, account: Id, frontier: &[Id], body: &Value) -> Result<Value, Error> {
        if !self.permits_recovery(&account) {
            return Err(Error::Unauthorized);
        }
        let member = &self.members[&account];
        let authority = self.recovery(&account).ok_or(Error::Unauthorized)?.signing;
        let mut facts = json!({
            "network": hex(self.pin.genesis), "account": hex(account), "authority": hex(authority),
        });
        match body["kind"].as_str() {
            Some("begin" | "finalize" | "receipt") => {
                let fields = &body["request"];
                let device = bytes(&fields["device"])?;
                let endpoint = member
                    .devices
                    .get(&device)
                    .ok_or(Error::Unauthorized)?
                    .endpoint;
                let signing = bytes(&fields["replacement"])?;
                let recipient = bytes(&fields["recipient"])?;
                let digest = bytes(&fields["wraps"])?;
                let attempt = fields["attempt"].as_u64().ok_or(Error::InvalidProof)?;
                let (mut request, current) =
                    self.replacement_claim(&endpoint, signing, recipient, digest, attempt)?;
                if self.history_frontier() != frontier {
                    let view = self.history_view(frontier)?;
                    let (original, then) =
                        view.replacement_claim(&endpoint, signing, recipient, digest, attempt)?;
                    request.tip = original.tip;
                    if request != original || !current.wraps.keys().eq(then.wraps.keys()) {
                        return Err(Error::Stale);
                    }
                }
                if request.public_fields() != *fields {
                    return Err(Error::InvalidProof);
                }
                facts["device"] = hex(request.device).into();
                facts["tip"] = hex(request.tip).into();
                facts["signer"] = hex(request.signer).into();
                facts["root"] = hex(request.root.unwrap_or_default()).into();
            }
            Some("cancel") if body["by"] == "old_code" => {}
            Some("cancel") if body["by"] == "signed_in_device" => {
                let device = bytes(&body["device"])?;
                let cert = member.devices.get(&device).ok_or(Error::Unauthorized)?;
                let grant = self.active(&cert.endpoint).ok_or(Error::Unauthorized)?;
                if grant.device != device || grant.account != account {
                    return Err(Error::Unauthorized);
                }
                facts["device"] = hex(device).into();
                facts["signer"] = hex(grant.signing_key).into();
            }
            Some("recover") => {
                // Only a verified, old-code-signed reset can supersede a
                // pending wait. Follow the first edge even after more resets.
                let old = bytes::<32>(&body["authority"])?;
                let mut successor = None;
                for (id, reset) in &member.resets {
                    if member
                        .recovery_at(Some(id), &self.ancestry)?
                        .is_some_and(|r| r.signing == old)
                        && successor.replace(reset.recovery.signing).is_some()
                    {
                        return Err(Error::IdentityConflict);
                    }
                }
                facts["authority"] = hex(old).into();
                facts["successor"] = hex(successor.ok_or(Error::Unauthorized)?).into();
            }
            _ => return Err(Error::InvalidProof),
        }
        Ok(facts)
    }
}
