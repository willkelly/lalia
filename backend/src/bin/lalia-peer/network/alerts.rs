//! An alert is evidence, not authority. Keep the latest signed status for
//! each recovery key and recheck it against the local roster on every open.
use super::*;
use lalia_core::roster::replacement::Canceller;
use serde_json::{Value, json};
use std::path::PathBuf;

const SEEN: &str = "network.sign-in-seen";

// These are installation-local preferences, never evidence of membership
// or removal. Only keep digests for known grants in the current account.
#[derive(Default)]
pub(in crate::network) struct SignIns {
    pending: Vec<(roster::signin::Notice, Id)>,
    seen: Vec<Id>,
    removable: Option<bool>,
}

impl SignIns {
    pub(in crate::network) fn load(
        dir: &Path,
        roster: &Roster,
        local: EndpointId,
        key: &SigningKey,
    ) -> Self {
        let notices = roster.sibling_notices(local.as_bytes());
        if notices.is_empty() {
            return Self::default();
        }
        let path = dir.join(SEEN);
        let limit = roster.sign_in_notices(notices[0].revision).count() as u64 * 32;
        let read = || -> io::Result<BTreeSet<Id>> {
            let meta = path.symlink_metadata()?;
            if !meta.is_file() || meta.len() > limit || meta.len() % 32 != 0 {
                return Err(invalid("invalid sign-in preferences"));
            }
            let mut bytes = Vec::new();
            fs::File::open(path)?.take(limit).read_to_end(&mut bytes)?;
            Ok(bytes.as_chunks::<32>().0.iter().copied().collect())
        };
        let saved = read().unwrap_or_default();
        let mut result = Self::default();
        let mut hash = blake3::Hasher::new_keyed(key.as_bytes());
        hash.update(b"lalia/sign-in/recognized\0");
        hash.update(&roster.pin().genesis);
        for n in notices {
            let digest = *hash.clone().update(&n.grant).finalize().as_bytes();
            if saved.contains(&digest) {
                result.seen.push(digest);
            } else {
                result.pending.push((n, digest));
            }
        }
        result
    }

    pub(in crate::network) fn current(
        &mut self,
        roster: &Roster,
        local: EndpointId,
    ) -> Option<Value> {
        let (notice, _) = self.pending.last()?;
        let mut row = json!({"grant":hex::encode(notice.grant), "endpoint":hex::encode(notice.endpoint),
            "issued_ms":notice.issued_ms});
        if *self
            .removable
            .get_or_insert_with(|| roster.can_remove_sign_in(local.as_bytes(), notice.grant))
        {
            row["remove_at"] = hex::encode(roster.tip()).into();
        }
        Some(row)
    }

    fn reviewed(&self, grant: &Value) -> Result<(roster::signin::Notice, Id)> {
        let Some((notice, digest)) = self.pending.last() else {
            return Err("No sign-in notice.".into());
        };
        if *grant != hex::encode(notice.grant) {
            return Err("Review the current sign-in notice.".into());
        }
        Ok((*notice, *digest))
    }

    pub(in crate::network) fn recognize(&mut self, dir: &Path, grant: &Value) -> Result<()> {
        let (_, digest) = self.reviewed(grant)?;
        let mut seen = self.seen.clone();
        seen.push(digest);
        let path = dir.join(SEEN);
        stage(&path, seen.as_flattened())?.persist(&path)?;
        sync_dir(dir)?;
        self.seen = seen;
        self.pending.pop();
        self.removable = None;
        Ok(())
    }

    pub(in crate::network) fn remove(
        &self,
        dir: &Path,
        directory: &Directory,
        history: &History,
        key: &SigningKey,
        command: &Value,
    ) -> Result<Directory> {
        let (notice, _) = self.reviewed(&command["grant"])?;
        if self.removable != Some(true)
            || command["remove_at"] != hex::encode(directory.roster.tip())
        {
            return Err(crate::network::StaleDeviceReview.into());
        }
        directory.revoke(
            dir,
            history,
            rekey::Authority::Sibling(key, notice.grant),
            notice.revision,
            notice.device,
        )
    }
}

struct Inbox<'a> {
    roster: &'a Roster,
    grant: PostGrant,
    path: PathBuf,
}

impl<'a> Inbox<'a> {
    fn open(dir: &Path, roster: &'a Roster, grant: PostGrant) -> Option<Self> {
        roster.recovery_enrollment(&grant.account)?;
        let authority = roster.recovery(&grant.account)?.signing;
        Some(Self {
            roster,
            grant,
            path: dir.join(format!(
                "network.replacement-notice-{}",
                hex::encode(authority)
            )),
        })
    }

    fn verify(&self, status: &Value) -> Result<Value> {
        let mut row = self
            .roster
            .replacement_notice(&self.grant.account, status)
            .map_err(invalid)?;
        row["this_device"] = (row["known_initiator"] == true
            && row["device"] == hex::encode(self.grant.device))
        .into();
        Ok(row)
    }

    fn load(&self) -> Result<Option<(Value, Value)>> {
        if !self.path.try_exists()? {
            return Ok(None);
        }
        let status = read(&self.path)?;
        Ok(Some((self.verify(&status)?, status)))
    }

    fn record(&self, dir: &Path, status: &Value) -> Result<Value> {
        let row = self.verify(status)?;
        if let Some((prior, saved)) = self.load()? {
            if status == &saved {
                sync_dir(dir)?;
                return Ok(row);
            }
            // We may have missed entire attempts while offline. The same
            // attempt can only advance from its exact original pending proof.
            let advances = match row["attempt"].as_u64().cmp(&prior["attempt"].as_u64()) {
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => {
                    prior["phase"] == "pending"
                        && row["phase"] != "pending"
                        && status["evidence"]["pending"] == saved["latest"]
                }
                std::cmp::Ordering::Greater => {
                    (prior["phase"] == "pending" || prior["phase"] == "cancelled")
                        && row["started"].as_u64() >= prior["changed"].as_u64()
                }
            };
            if !advances {
                return Err("stale or conflicting replacement notice".into());
            }
        }
        stage(&self.path, &serde_json::to_vec(status)?)?.persist(&self.path)?;
        sync_dir(dir)?;
        Ok(row)
    }
}

pub(in crate::network) fn snapshot(
    dir: &Path,
    directory: &Directory,
    local: EndpointId,
) -> Option<Value> {
    let inbox = Inbox::open(dir, &directory.roster, directory.local_grant(local)?)?;
    match inbox.load() {
        Ok(saved) => saved.map(|(row, _)| row),
        Err(_) => Some(json!({"phase": "unavailable"})),
    }
}

pub(super) fn receive(
    dir: &Path,
    roster: &Roster,
    grant: PostGrant,
    status: &Value,
) -> Result<Value> {
    Inbox::open(dir, roster, grant)
        .ok_or("no enrolled recovery authority")?
        .record(dir, status)
}

pub(super) fn current(dir: &Path, roster: &Roster, grant: PostGrant) -> Result<Option<Value>> {
    let Some(inbox) = Inbox::open(dir, roster, grant) else {
        return Ok(None);
    };
    Ok(inbox.load()?.map(|(row, _)| row))
}

// Resume on the initiating installation after the wait, even if the
// browser tab or clipboard is gone. Never silently change the target.
pub(super) fn saved(dir: &Path, binding: &str) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, mut log, signing) = Directory::open(dir, local)?;
    let grant = directory.check_identity(local, &signing)?;
    let (row, status) = Inbox::open(dir, &directory.roster, grant)
        .ok_or("no enrolled recovery authority")?
        .load()?
        .ok_or("no saved notice")?;
    if row["binding"] != binding
        || row["this_device"] != true
        || !matches!(row["phase"].as_str(), Some("pending" | "finalized"))
    {
        return Err("review the current attempt on its initiating device".into());
    }
    log.checkpoint()?;
    writeln!(io::stdout().lock(), "{status}")?;
    Ok(())
}

pub(super) fn review(dir: &Path, file: Option<&Path>, record: bool) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, mut log, signing) = Directory::open(dir, local)?;
    let grant = directory.check_identity(local, &signing)?;
    let row = if let Some(path) = file {
        let inbox =
            Inbox::open(dir, &directory.roster, grant).ok_or("no enrolled recovery authority")?;
        let status = read(path)?;
        if record {
            inbox.record(dir, &status)?
        } else {
            inbox.verify(&status)?
        }
    } else {
        current(dir, &directory.roster, grant)?.unwrap_or(Value::Null)
    };
    log.checkpoint()?;
    writeln!(io::stdout().lock(), "{row}")?;
    Ok(())
}

pub(super) enum Stop {
    Device,
    Code,
    SendCodeProof,
}

pub(super) async fn stop(dir: &Path, binding: &str, action: Stop) -> Result<()> {
    let code = (!matches!(action, Stop::Device))
        .then(recovery::read_code)
        .transpose()?;
    let local = existing_identity(dir)?.public();
    let (directory, mut log, signing) = Directory::open(dir, local)?;
    let grant = directory.check_identity(local, &signing)?;
    let account = grant.account;
    let roster = &directory.roster;
    let inbox = Inbox::open(dir, roster, grant).ok_or("no enrolled recovery authority")?;
    let (row, status) = inbox.load()?.ok_or("no saved notice")?;
    if row["phase"] != "pending" || row["binding"] != binding {
        return Err("review the latest pending notice before cancelling".into());
    }
    let keys;
    let (by, send) = if let Some(code) = code {
        let (salt, scope) = recovery::context(roster, account)?;
        keys = code.derive(salt, scope)?;
        (
            Canceller::OldCode(&keys.signing),
            matches!(action, Stop::SendCodeProof).then_some(&keys.signing),
        )
    } else {
        (
            Canceller::Device {
                endpoint: *local.as_bytes(),
                signing: &signing,
            },
            None,
        )
    };
    let operation = roster
        .cancel_replacement(&account, &status["evidence"], by)
        .map_err(invalid)?;
    log.checkpoint()?;
    let result = if let Some(key) = send {
        let receipt = subscription::cancel(roster, account, key, operation, status).await?;
        // A preflight can reveal a newer signed attempt. Retain it for
        // review, but never sign for it or report the old stop as confirmed.
        let row = inbox.record(dir, &receipt)?;
        if row["phase"] != "cancelled" || row["binding"] != binding {
            return Err("cancellation was not confirmed".into());
        }
        row
    } else {
        operation
    };
    writeln!(io::stdout().lock(), "{result}")?;
    Ok(())
}
