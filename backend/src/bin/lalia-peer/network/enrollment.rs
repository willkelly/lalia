//! Offline exchange with the Discord coordinator before account publication.
use super::*;
use std::ffi::OsStr;

pub(super) const PENDING: &str = "network.enrollment";
const RESULT: &str = "network.enrollment-result";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SignupDraft {
    pub bind: SocketAddr,
    pub pin: Option<Pin>,
    pub network: Id,
    pub account: Account,
    pub service: Id,
    pub nonce: Id,
    pub link: Id,
    pub history: Id,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Pending {
    Draft {
        draft: Box<SignupDraft>,
        fingerprint: Id,
    },
    Ready(Ready),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    signup: Publication,
    fingerprint: Id,
}

pub(super) fn pin(text: &OsStr) -> Result<Id> {
    let text = text.to_str().ok_or("expected service key")?;
    let mut key = [0; 32];
    hex::decode_to_slice(text, &mut key)?;
    if hex::encode(key) != text
        || curve25519_dalek::edwards::CompressedEdwardsY(key)
            .decompress_nist_full()
            .is_none()
    {
        return Err("expected a canonical Ed25519 service key in lowercase hex".into());
    }
    Ok(key)
}

impl SignupDraft {
    fn fingerprint(&self, dir: &Path) -> Result<Id> {
        fingerprint(
            dir,
            b"lalia/network/enrollment-local\0",
            &serde_json::to_vec(self)?,
            &[ROOT, HISTORY],
        )
    }

    fn request(&self, root: &SigningKey) -> Result<String> {
        let body = self
            .account
            .enrollment_request(self.network, root, self.service, self.nonce, self.link)
            .map_err(invalid)?;
        Ok(serde_json::to_string(&body)?)
    }
}

pub(super) fn prepare(dir: &Path, root: &SigningKey, draft: SignupDraft) -> Result<()> {
    let request = draft.request(root)?;
    let pending = Pending::Draft {
        fingerprint: draft.fingerprint(dir)?,
        draft: Box::new(draft),
    };
    let path = dir.join(PENDING);
    publish(&path, stage(&path, &serde_json::to_vec(&pending)?)?)?;
    writeln!(io::stdout().lock(), "{request}")?;
    Ok(())
}

fn load(dir: &Path) -> Result<(fs::File, Pending)> {
    // Lock across replacement of the draft and removal of the final marker.
    if !dir.join(PENDING).symlink_metadata()?.is_file() {
        return Err("expected a pending enrollment file".into());
    }
    #[cfg(unix)]
    let lock = fs::File::open(dir)?;
    #[cfg(not(unix))]
    let lock = fs::File::open(dir.join(PENDING))?;
    lock.try_lock()?;
    #[cfg(unix)]
    let pending: Pending = read(&dir.join(PENDING))?;
    #[cfg(not(unix))]
    let pending: Pending = read_json(&lock)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let local = FRESH_FILES
            .into_iter()
            .chain([ROOT, HISTORY, PENDING])
            .any(|f| name == f);
        let installed = matches!(&pending, Pending::Ready(ready)
            if name == ready.signup.parts().0 || name == RESULT);
        // An interrupted stage() can leave an unpublished NamedTempFile.
        // Never mistake one for an installation, or remove it on retry.
        let temporary = name.as_encoded_bytes().starts_with(b".tmp");
        if !entry.file_type()?.is_file() || !(local || installed || temporary) {
            return Err("unexpected files in the enrollment profile".into());
        }
    }
    if let Pending::Draft { draft, fingerprint } = &pending
        && draft.fingerprint(dir)? != *fingerprint
    {
        return Err("the pending enrollment or local keys have changed".into());
    }
    Ok((lock, pending))
}

pub(super) fn pending(dir: &Path, report_signed: bool) -> Result<()> {
    let (_lock, pending) = load(dir)?;
    let request = match pending {
        Pending::Draft { draft, .. } => draft.request(&load_key(dir, ROOT)?)?,
        Pending::Ready(_) if report_signed => "null".into(),
        Pending::Ready(_) => return Err("signup already signed; retry finish-enrollment".into()),
    };
    writeln!(io::stdout().lock(), "{request}")?;
    Ok(())
}

// A login can expire while the user is copying the request. Only the
// challenge changes; an earlier receipt for this draft remains valid.
pub(super) fn renew(dir: &Path, service: Id, challenge: &Path) -> Result<()> {
    let (_lock, Pending::Draft { mut draft, .. }) = load(dir)? else {
        return Err("signup already signed; retry finish-enrollment".into());
    };
    if service != draft.service {
        return Err("wrong recovery service for this signup".into());
    }
    draft.nonce = roster::Enrollment::challenge(service, &read(challenge)?).map_err(invalid)?;
    let request = draft.request(&load_key(dir, ROOT)?)?;
    let pending = Pending::Draft {
        fingerprint: draft.fingerprint(dir)?,
        draft,
    };
    let _new = replace_pending(dir, &pending)?;
    writeln!(io::stdout().lock(), "{request}")?;
    Ok(())
}

fn replace_pending(dir: &Path, value: &impl Serialize) -> Result<fs::File> {
    let path = dir.join(PENDING);
    let file = stage(&path, &serde_json::to_vec(value)?)?;
    #[cfg(not(unix))]
    file.as_file().try_lock()?;
    let new = file.persist(&path)?;
    sync_dir(dir)?;
    Ok(new)
}

fn sign(
    dir: &Path,
    draft: SignupDraft,
    service: Id,
    receipt: &serde_json::Value,
    code: lalia::recovery::Code,
) -> Result<Publication> {
    if draft.service != service {
        return Err("wrong recovery service for this signup".into());
    }
    let root = load_key(dir, ROOT)?;
    let account = draft
        .account
        .with_enrollment(draft.network, &root, service, draft.link, receipt)
        .map_err(|_| "invalid recovery enrollment receipt")?;
    let history = load_recipient(dir, HISTORY, draft.history)?;
    let account = recovery::pin(account, draft.network, &root, &history, code)?;
    publication(
        draft.bind,
        draft.pin,
        draft.network,
        account,
        &root,
        &existing_identity(dir)?,
    )
}

// On restart, never overwrite an unrelated installation or result.
fn install(path: &Path, bytes: &[u8]) -> Result<()> {
    if path.try_exists()? {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() != u64::try_from(bytes.len())? || fs::read(path)? != bytes
        {
            return Err("installed signup does not match this enrollment".into());
        }
    } else {
        publish(path, stage(path, bytes)?)?;
    }
    Ok(())
}

pub(super) fn finish(dir: &Path, service: Id, receipt: &Path) -> Result<()> {
    let code = recovery::read_code()?;
    let mut receipt: serde_json::Value = read(receipt)?;
    receipt.sort_all_objects();
    let (_lock, pending) = load(dir)?;
    // Bind retries to the same inputs and local secrets. Neither the code
    // nor the login nonce is part of the saved, signed publication.
    let reply = *blake3::hash(&serde_json::to_vec(&receipt)?).as_bytes();
    let binding = code
        .derive(service, reply)?
        .signing
        .verifying_key()
        .to_bytes();
    let check = |signup: &Publication| {
        fingerprint(
            dir,
            b"lalia/network/enrollment-final\0",
            &serde_json::to_vec(&(binding, signup))?,
            &[ROOT, HISTORY],
        )
    };
    // Both the HPKE wrap and the founder's genesis use fresh randomness.
    // Commit to their exact signed bytes before either can become visible.
    let path = dir.join(PENDING);
    let _ready_lock;
    let ready = match pending {
        Pending::Draft { draft, .. } => {
            let signup = sign(dir, *draft, service, &receipt, code)?;
            let ready = Ready {
                fingerprint: check(&signup)?,
                signup,
            };
            _ready_lock = replace_pending(dir, &ready)?;
            ready
        }
        Pending::Ready(ready) => {
            if check(&ready.signup)? != ready.fingerprint {
                return Err("signup, service receipt, recovery code or local keys changed".into());
            }
            ready
        }
    };
    let (name, document, output) = ready.signup.parts();
    let output = format!("{output}\n");
    if dir.join(RESULT).try_exists()? && !dir.join(name).try_exists()? {
        return Err("enrollment result without its installed signup".into());
    }
    install(&dir.join(name), document.as_bytes())?;
    install(&dir.join(RESULT), output.as_bytes())?;
    sync_dir(dir)?;
    let mut out = io::stdout().lock();
    out.write_all(output.as_bytes())
        .and_then(|_| out.flush())
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("signup installed; retry finish-enrollment to resend {RESULT}: {e}"),
            )
        })?;
    fs::remove_file(path)?;
    sync_dir(dir)?;
    Ok(())
}
