//! Offline lost-code exchange. The service verifies public membership
//! evidence and a digest of the proposed wraps. Only a checked finalization
//! permits publishing those wraps and changing the recovery authority.
use super::*;
use lalia_core::roster::{
    Recovery,
    replacement::{Canceller, Evidence},
};
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepared {
    frontier: Vec<Id>,
    backup: Recovery,
    begin: Value,
}

impl Prepared {
    fn request(
        &self,
        roster: &Roster,
        local: EndpointId,
        attempt: u64,
    ) -> Result<roster::replacement::Request> {
        let request = roster
            .resume_replacement(&self.frontier, local.as_bytes(), &self.backup, attempt)
            .map_err(invalid)?;
        if request.public_fields() != self.begin["request"] {
            return Err("replacement does not match the saved request".into());
        }
        Ok(request)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatchUp {
    pin: Pin,
    directory: roster::Directory,
}

pub(super) fn merge_view(dir: &Path, file: &Path) -> Result<()> {
    let proof: CatchUp = read(file)?;
    let local = existing_identity(dir)?.public();
    let (mut directory, mut log, signing) = Directory::open(dir, local)?;
    let account = directory.check_identity(local, &signing)?.account;
    if directory.roster.pin() != proof.pin
        || directory.roster.recovery_enrollment(&account).is_none()
    {
        return Err("directory does not match this enrolled network".into());
    }
    // The service is a courier. It cannot erase controls or replace our
    // pin, routes or device. Keep even adverse evidence such as a valid
    // revocation of this installation.
    directory.roster = directory.roster.merge(&proof.directory).map_err(invalid)?;
    directory.publish(dir, &mut log)
}

// A catch-up request identifies the account without disclosing our
// membership history, including branches the service has never seen.
pub(super) fn scope(dir: &Path) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, mut log, device) = Directory::open(dir, local)?;
    let account = directory.check_identity(local, &device)?.account;
    check_service(&directory.roster, account)?;
    let scope = json!({
        "network": hex::encode(directory.roster.pin().genesis),
        "account": hex::encode(account),
    });
    log.checkpoint()?;
    writeln!(io::stdout().lock(), "{scope}")?;
    Ok(())
}

fn saved_path(dir: &Path, signing: Id, attempt: u64) -> PathBuf {
    dir.join(format!(
        "network.replacement-{}-{attempt}",
        hex::encode(signing)
    ))
}

#[derive(Serialize)]
pub(super) struct ServiceProof<'a> {
    pin: Pin,
    directory: &'a roster::Directory,
    #[serde(skip_serializing_if = "Option::is_none")]
    frontier: Option<Vec<Id>>,
}

#[derive(Serialize)]
struct View<P> {
    network: String,
    account: String,
    membership: String,
    cursor: Vec<Id>,
    proof: P,
}

// Fail locally before saving a new attempt that the service cannot verify.
// Old-code cancellation against the coordinator's saved view and offline
// recovery remain independent of the size of the local directory.
pub(super) fn service_proof(roster: &Roster) -> Result<ServiceProof<'_>> {
    let proof = ServiceProof {
        pin: roster.pin(),
        directory: roster.directory(),
        frontier: None,
    };
    if serde_json::to_vec(&proof)?.len() > 10 * 1024 * 1024
        || serde_json::to_vec(&roster.history_frontier())?.len() > 512 * 1024
    {
        return Err("membership history exceeds the recovery service limit; offline recovery remains available".into());
    }
    Ok(proof)
}

// Transfer public membership evidence explicitly, without local routes,
// login credentials, unpublished ciphertexts or profile files.
pub(super) fn view(dir: &Path, attempt: Option<u64>, since: Option<&Path>) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, mut log, device) = Directory::open(dir, local)?;
    let grant = directory.check_identity(local, &device)?;
    let account = grant.account;
    let roster = &directory.roster;
    roster
        .recovery_enrollment(&account)
        .ok_or("no recovery service enrolled at signup")?;
    let mut proof = service_proof(roster)?;
    if let Some(attempt) = attempt {
        let prior = roster.recovery(&account).ok_or("missing recovery backup")?;
        let prepared: Prepared = read(&saved_path(dir, prior.signing, attempt))?;
        prepared.request(roster, local, attempt)?;
        proof.frontier = Some(prepared.frontier);
    }
    log.checkpoint()?;
    if let Some(path) = since {
        let cursor: Vec<Id> = read(path)?;
        let delta = roster
            .recovery_delta(&cursor, proof.frontier.as_deref())
            .map_err(invalid)?;
        write_view(roster, grant, delta)
    } else {
        write_view(roster, grant, proof)
    }
}

fn write_view(roster: &Roster, grant: PostGrant, proof: impl Serialize) -> Result<()> {
    let body = View {
        network: hex::encode(roster.pin().genesis),
        account: hex::encode(grant.account),
        membership: hex::encode(grant.membership),
        cursor: roster.history_frontier(),
        proof,
    };
    writeln!(io::stdout().lock(), "{}", serde_json::to_string(&body)?)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    latest: Value,
    evidence: Value,
}

pub(super) fn install(dir: &Path, file: &Path, from_status: bool) -> Result<()> {
    let evidence: Value = if from_status {
        let Status { latest, evidence } = read(file)?;
        // The complete proof below authenticates this exact final notice,
        // including on retries after the old authority has been replaced.
        if latest.is_null() || latest != evidence["finalized"] {
            return Err("expected the current finalization".into());
        }
        evidence
    } else {
        read(file)?
    };
    let request = &evidence["request"];
    let attempt = request["attempt"]
        .as_u64()
        .ok_or("invalid replacement attempt")?;
    let mut old = [0; 32];
    hex::decode_to_slice(
        request["authority"].as_str().ok_or("invalid authority")?,
        &mut old,
    )?;
    let path = saved_path(dir, old, attempt);
    let code = recovery::read_code()?;
    let local = existing_identity(dir)?.public();
    let (mut directory, mut log, device) = Directory::open(dir, local)?;
    let account = directory.check_identity(local, &device)?.account;
    let roster = &directory.roster;
    let (salt, scope) = recovery::context(roster, account)?;
    let keys = code.derive(salt, scope)?;
    let current = roster.recovery(&account).ok_or("missing recovery backup")?;
    let check = |backup: &Recovery| -> Result<()> {
        if backup.signing != keys.signing.verifying_key().to_bytes()
            || backup.recipient != keys.recipient.public()
        {
            return Err("wrong replacement code".into());
        }
        for (&generation, ciphertext) in &backup.wraps {
            keys.unwrap(salt, scope, generation, ciphertext)?;
        }
        Ok(())
    };
    if current.signing == old {
        let prepared: Prepared = read(&path)?;
        if prepared.begin["request"] != *request
            || prepared.begin["signatures"] != evidence["begin"]
        {
            return Err("replacement does not match the saved request".into());
        }
        check(&prepared.backup)?;
        directory.roster = roster
            .replace_recovery(
                &prepared.frontier,
                local.as_bytes(),
                &prepared.backup,
                &keys.signing,
                &evidence,
            )
            .map_err(invalid)?;
        directory.publish(dir, &mut log)?;
    } else {
        roster
            .installed_replacement(&account, &evidence)
            .map_err(invalid)?;
        check(current)?;
        sync_dir(dir)?;
        log.checkpoint()?;
    }
    if path.try_exists()? {
        fs::remove_file(path)?;
        sync_dir(dir)?;
    }
    Ok(())
}

fn check_service(roster: &Roster, account: Id) -> Result<()> {
    let service = roster
        .recovery_enrollment(&account)
        .ok_or("no recovery service enrolled at signup")?
        .service;
    let pin = std::env::var_os("LALIA_RECOVERY_SERVICE").ok_or("missing recovery service pin")?;
    if enrollment::pin(&pin)? != service {
        return Err("wrong recovery service for this account".into());
    }
    Ok(())
}

// The saved status suggests the next attempt. Only the service can say
// whether another installation has already started or cancelled it.
fn next_attempt(dir: &Path, roster: &Roster, grant: &PostGrant) -> Result<(u64, Option<Value>)> {
    let Some(row) = alerts::current(dir, roster, grant.clone())? else {
        return Ok((1, None));
    };
    let attempt = row["attempt"].as_u64().ok_or("missing attempt")?;
    match row["phase"].as_str() {
        Some("cancelled") if attempt < (1 << 53) - 1 => Ok((attempt + 1, None)),
        Some("pending" | "finalized") if row["this_device"] == true => {
            Ok((attempt, Some(row["binding"].clone())))
        }
        _ => Err("review the latest replacement before proceeding".into()),
    }
}

pub(super) fn plan(dir: &Path) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, mut log, device) = Directory::open(dir, local)?;
    let grant = directory.check_identity(local, &device)?;
    let roster = &directory.roster;
    check_service(roster, grant.account)?;
    let prior = roster
        .recovery(&grant.account)
        .ok_or("missing recovery backup")?;
    let days = roster.replacement_days(local.as_bytes()).map_err(invalid)?;
    if days == 7 {
        root::load(dir, roster, grant.account)?;
    }
    let (attempt, binding) = next_attempt(dir, roster, &grant)?;
    let path = saved_path(dir, prior.signing, attempt);
    let prepared = path.try_exists()?;
    if prepared || binding.is_some() {
        let saved: Prepared = read(&path)?;
        let request = saved.request(roster, local, attempt)?;
        if binding.is_some_and(|id| id != hex::encode(request.binding())) {
            return Err("saved request differs from the signed notice".into());
        }
    }
    log.checkpoint()?;
    let result = json!({ "attempt": attempt, "days": days, "prepared": prepared });
    writeln!(io::stdout().lock(), "{result}")?;
    Ok(())
}

#[derive(Serialize)]
struct Package<'a> {
    network: String,
    account: String,
    membership: String,
    proof: ServiceProof<'a>,
    operation: Value,
}

pub(super) fn approve(
    dir: &Path,
    attempt: u64,
    pending: Option<&Path>,
    package: bool,
) -> Result<()> {
    let code = recovery::read_code()?;
    let local = existing_identity(dir)?.public();
    let (directory, mut log, device) = Directory::open(dir, local)?;
    let grant = directory.check_identity(local, &device)?;
    let account = grant.account;
    let roster = &directory.roster;
    if !roster.permits_recovery(&account) {
        return Err("no active, unambiguous recovery authority".into());
    }
    let mut proof = service_proof(roster)?;
    if package {
        check_service(roster, account)?;
    }
    let binding = if package && pending.is_none() {
        let (expected, binding) = next_attempt(dir, roster, &grant)?;
        if expected != attempt {
            return Err("check the replacement attempt again".into());
        }
        binding
    } else {
        None
    };
    let prior = roster.recovery(&account).ok_or("missing recovery backup")?;
    // A usable code must at least support resetting with no survivors.
    roster::AccountReset::check_wrap_budget(0, prior.wraps.len()).map_err(invalid)?;
    let (salt, scope) = recovery::context(roster, account)?;
    let keys = code.derive(salt, scope)?;
    let signing = keys.signing.verifying_key().to_bytes();
    let recipient = keys.recipient.public();
    if signing == prior.signing || recipient == prior.recipient {
        return Err("use a different new recovery code".into());
    }
    // Attempts are scoped to the old code. A later recovery may start at
    // one again without overwriting a still-verifiable prior request.
    let path = saved_path(dir, prior.signing, attempt);
    let (frontier, backup, saved) = if path.try_exists()? {
        let Prepared {
            frontier,
            backup,
            begin,
        } = read(&path)?;
        if backup.signing != signing || backup.recipient != recipient {
            return Err("a different code was prepared for this attempt".into());
        }
        for (&public, ciphertext) in &backup.wraps {
            keys.unwrap(salt, scope, public, ciphertext)?;
        }
        (frontier, backup, Some(begin))
    } else {
        if pending.is_some() || binding.is_some() {
            return Err("no saved request for this replacement".into());
        }
        let mut wraps = BTreeMap::new();
        for public in roster.history_generations(&account) {
            let key = rekey::load(dir, roster, &grant, public)?;
            wraps.insert(public, keys.wrap_checked(salt, scope, &key)?);
        }
        (
            roster.history_frontier(),
            Recovery {
                signing,
                recipient,
                wraps,
            },
            None,
        )
    };
    let request = roster
        .resume_replacement(&frontier, local.as_bytes(), &backup, attempt)
        .map_err(invalid)?;
    if binding.is_some_and(|id| id != hex::encode(request.binding())) {
        return Err("saved request differs from the signed notice".into());
    }
    if package {
        proof.frontier = Some(frontier.clone());
    }
    let root = request
        .requires_root()
        .then(|| root::load(dir, roster, account))
        .transpose()?;
    let approval = request
        .approve(&device, root.as_ref(), &keys.signing, None)
        .map_err(invalid)?;
    let begin = json!({
        "kind":"begin", "request":request.public_fields(), "signatures":approval.signatures(),
    });
    // Do not expose a signature until the exact randomized wraps and the
    // directory used to authorize them are durable. On retry the code must
    // open every slot and produce the identical approval.
    log.checkpoint()?;
    let operation = if let Some(original) = saved {
        if original != begin {
            return Err("saved replacement request does not match this profile".into());
        }
        sync_dir(dir)?;
        if let Some(path) = pending {
            let service = roster
                .recovery_enrollment(&account)
                .ok_or("no recovery service enrolled at signup")?
                .service;
            let mut evidence: Value = read(path)?;
            if package {
                let row = alerts::receive(dir, roster, grant.clone(), &evidence)?;
                if row["phase"] != "pending" || row["binding"] != hex::encode(request.binding()) {
                    return Err("expected this pending replacement".into());
                }
                evidence = evidence["evidence"].take();
            }
            let Evidence::Pending(notice) = request
                .verify_evidence(&service, &evidence)
                .map_err(invalid)?
            else {
                return Err("expected a pending replacement".into());
            };
            let approval = request
                .approve(
                    &device,
                    root.as_ref(),
                    &keys.signing,
                    Some((&service, &notice)),
                )
                .map_err(invalid)?;
            json!({"kind":"finalize", "request":request.public_fields(), "signatures":approval.signatures()})
        } else {
            begin
        }
    } else {
        let prepared = Prepared {
            frontier,
            backup,
            begin,
        };
        let bytes = serde_json::to_vec(&prepared)?;
        if u64::try_from(bytes.len())? > DIRECTORY_LIMIT {
            return Err("replacement request exceeds the directory limit".into());
        }
        publish(&path, stage(&path, &bytes)?)?;
        prepared.begin
    };
    if package {
        let body = Package {
            network: hex::encode(roster.pin().genesis),
            account: hex::encode(account),
            membership: hex::encode(grant.membership),
            proof,
            operation,
        };
        writeln!(io::stdout().lock(), "{}", serde_json::to_string(&body)?)?;
    } else {
        writeln!(io::stdout().lock(), "{operation}")?;
    }
    Ok(())
}

pub(super) enum Request<'a> {
    Status(&'a Path),
    Upload(&'a Path),
    Cancel(&'a Path),
}

impl Request<'_> {
    pub(super) fn write(self, roster: &Roster, account: Id, by: Canceller<'_>) -> Result<()> {
        let body = match self {
            Self::Status(path) => roster.replacement_status(account, &read(path)?, by),
            Self::Upload(path) => roster.replacement_upload(account, &read(path)?, by),
            Self::Cancel(path) => roster.cancel_replacement(&account, &read(path)?, by),
        }
        .map_err(invalid)?;
        writeln!(io::stdout().lock(), "{body}")?;
        Ok(())
    }
}

pub(super) fn device_request(dir: &Path, request: Request<'_>) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, mut log, signing) = Directory::open(dir, local)?;
    let account = directory.check_identity(local, &signing)?.account;
    let by = Canceller::Device {
        endpoint: *local.as_bytes(),
        signing: &signing,
    };
    log.checkpoint()?;
    request.write(&directory.roster, account, by)
}
