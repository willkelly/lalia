//! Fresh writer installation. One lock per transition, no lock across
//! the browser exchange. Only public signed evidence crosses into setup.
use super::*;
use lalia::publication::{INITIAL_PARTIAL, stage_initial};
use roster::{
    DeviceRequest,
    signin::{Addition, Failure, Request},
};
use std::{os::unix::fs::MetadataExt, path::PathBuf};

#[path = "sign_in/install.rs"]
mod install;
#[cfg(test)]
#[path = "sign_in/tests.rs"]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    network_pin: Pin,
    account: String,
    confirmed_directory: roster::Directory,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
enum Step {
    Prepare(SocketAddr),
    Finish { attempt: String, receipt: String },
}

// The app supplies the pinned key separately from the raw HTTPS response.
// Never take scope from the intent, receipt or a peer's address.
pub(super) fn configure(dir: &Path, service: Id, step: &Path, location: &Path) -> Result<()> {
    let location: Location = read(location)?;
    let pin = location.network_pin;
    let current = location
        .confirmed_directory
        .verify(&pin, pin.genesis)
        .map_err(invalid)?;
    let mut revision = [0; 32];
    hex::decode_to_slice(location.account, &mut revision)?;
    let scope = Scope {
        pin,
        revision,
        service,
    };
    match read(step)? {
        Step::Prepare(bind) => {
            if let Some(packet) = scope.begin(dir, bind, &current)? {
                writeln!(io::stdout().lock(), "{packet}")?;
            }
        }
        Step::Finish { attempt, receipt } => {
            let mut id = [0; 32];
            hex::decode_to_slice(attempt, &mut id)?;
            let resume = || scope.resume(dir, id, &current);
            resume()?.authorize(&hex::decode(receipt)?, crate::network::now().try_into()?)?;
            resume()?.install(|_| Ok(()))?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    pin: Pin,
    revision: Id,
    service: Id,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    scope: Scope,
    parent: roster::Directory,
    bind: SocketAddr,
    attempt: Id,
    phase: Phase,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Phase {
    Prepared {
        incarnation: Id,
        recipient: Id,
    },
    Authorized {
        device: DeviceRequest,
        addition: Addition,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    intent: Intent,
    fingerprint: Id,
}

struct Pending<'a> {
    dir: PathBuf,
    current: &'a Roster,
    lock: ProfileLock,
    intent: Intent,
    parent: Roster,
    signing: SigningKey,
    device: DeviceRequest,
}

fn private(path: &Path, directory: bool) -> Result<()> {
    let meta = path.symlink_metadata()?;
    let expected = if directory {
        meta.is_dir()
    } else {
        meta.is_file() && meta.nlink() == 1
    };
    if !expected || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err("expected private sign-in storage".into());
    }
    Ok(())
}

fn destination(dir: &Path) -> Result<PathBuf> {
    let name = dir.file_name().ok_or("missing sign-in destination")?;
    let path = crate::parent_dir(dir).canonicalize()?.join(name);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
        _ => return Err("invalid sign-in destination".into()),
    }
    Ok(path)
}

impl Scope {
    fn begin(
        self,
        dir: &Path,
        bind: SocketAddr,
        current: &Roster,
    ) -> Result<Option<serde_json::Value>> {
        self.check(current)?;
        if dir.join(SIGN_IN).try_exists()? {
            let mut pending = self.open(dir, None, current)?;
            if matches!(pending.intent.phase, Phase::Authorized { .. }) {
                pending.install(|_| Ok(()))?;
                return Ok(None);
            }
            // A lost reply may have spent the previous attempt. No addition
            // has been signed, so only this phase can start a new request.
            let attempt = rand::random();
            let packet = Request::new(
                current,
                self.revision,
                self.service,
                &pending.device,
                attempt,
            )
            .map_err(invalid)?
            .packet();
            pending.intent.attempt = attempt;
            pending.intent.parent = current.directory().clone();
            pending.intent.save(&pending.dir)?;
            return Ok(Some(packet));
        }
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(crate::parent_dir(dir))?;
        let attempt = self.prepare(dir, bind, current)?;
        let pending = self.resume(dir, attempt, current)?;
        Ok(Some(pending.request()?.packet()))
    }

    fn check(self, view: &Roster) -> Result<()> {
        if view.pin() != self.pin
            || view.requires_update()
            || view.recovery(&self.revision).is_none()
            || view.history_key(&self.revision).is_none()
            || view
                .recovery_enrollment(&self.revision)
                .is_none_or(|e| e.service != self.service)
        {
            return Err("sign-in authority has changed".into());
        }
        Ok(())
    }

    fn prepare(self, dir: &Path, bind: SocketAddr, parent: &Roster) -> Result<Id> {
        self.check(parent)?;
        if !lalia::invitation::concrete(bind) {
            return Err("expected concrete local address".into());
        }
        let dir = &destination(dir)?;
        let _lock = empty_profile(dir)?;
        private(dir, true)?;
        sync_dir(crate::parent_dir(dir))?;
        // Even a crash during provisioning must fence ordinary paired
        // setup. This sentinel is not resumable without a complete intent.
        let path = dir.join(SIGN_IN);
        publish(&path, stage_initial(&path, b"null")?)?;
        let (_, _, recipient) = create_device_files(dir)?;
        let attempt = rand::random();
        Intent {
            scope: self,
            parent: parent.directory().clone(),
            bind,
            attempt,
            phase: Phase::Prepared {
                incarnation: rand::random(),
                recipient,
            },
        }
        .save(dir)?;
        Ok(attempt)
    }

    fn resume<'a>(self, dir: &Path, attempt: Id, current: &'a Roster) -> Result<Pending<'a>> {
        self.open(dir, Some(attempt), current)
    }

    fn open<'a>(self, dir: &Path, attempt: Option<Id>, current: &'a Roster) -> Result<Pending<'a>> {
        self.check(current)?;
        let resolved = destination(dir)?;
        let dir = resolved.as_path();
        let lock = ProfileLock::acquire(dir)?;
        private(dir, true)?;
        let path = dir.join(SIGN_IN);
        private(&path, false)?;
        let saved: Saved = read(&path)?;
        let intent = saved.intent;
        if intent.scope != self || attempt.is_some_and(|id| intent.attempt != id) {
            return Err("wrong sign-in attempt or authority".into());
        }
        let parent = intent
            .parent
            .verify(&self.pin, self.pin.genesis)
            .map_err(invalid)?;
        self.check(&parent)?;
        if matches!(intent.phase, Phase::Prepared { .. })
            && current.tip() != parent.tip()
            && (attempt.is_some() || !parent.controls().iter().all(|id| current.has_control(id)))
        {
            return Err("sign-in authority has changed".into());
        }
        let partial = intent.check_files(dir)?;
        if saved.fingerprint != intent.fingerprint(dir)? {
            return Err("sign-in intent or local keys changed".into());
        }
        let signing = load_key(dir, DEVICE)?;
        let public = signing.verifying_key().to_bytes();
        if fs::read(dir.join("network.stream"))? != public
            || fs::read(dir.join("network.general.stream"))? != public
        {
            return Err("wrong sign-in keys or writer positions".into());
        }
        sync_dir(dir)?;
        let identity = existing_identity(dir)?;
        let device = match &intent.phase {
            Phase::Prepared {
                incarnation,
                recipient,
            } => {
                let endpoint = SigningKey::from_bytes(&Zeroizing::new(identity.to_bytes()));
                DeviceRequest::new(
                    self.pin,
                    self.revision,
                    &Device {
                        incarnation: *incarnation,
                        endpoint: &endpoint,
                        signing_key: &signing,
                    },
                    *recipient,
                )
                .map_err(invalid)?
            }
            Phase::Authorized { device, .. } => device.clone(),
        };
        if *identity.public().as_bytes() != device.endpoint() || public != device.signing_key() {
            return Err("wrong sign-in device".into());
        }
        load_recipient(dir, RECIPIENT, device.recipient())?;
        Request::new(
            &parent,
            self.revision,
            self.service,
            &device,
            intent.attempt,
        )
        .map_err(invalid)?;
        // Never promote uncommitted bytes. Only the exact, private
        // staging file from this locked installation is disposable.
        if let Some(path) = partial {
            fs::remove_file(&path)?;
            sync_dir(crate::parent_dir(&path))?;
        }
        Ok(Pending {
            dir: resolved,
            current,
            lock,
            intent,
            parent,
            signing,
            device,
        })
    }
}

impl Intent {
    fn fingerprint(&self, dir: &Path) -> Result<Id> {
        fingerprint(
            dir,
            b"lalia/network/sign-in-local\0",
            &serde_json::to_vec(self)?,
            &[],
        )
    }

    fn save(self, dir: &Path) -> Result<()> {
        let saved = Saved {
            fingerprint: self.fingerprint(dir)?,
            intent: self,
        };
        let bytes = serde_json::to_vec(&saved)?;
        if u64::try_from(bytes.len())? > DIRECTORY_LIMIT {
            return Err("sign-in intent too large".into());
        }
        let path = dir.join(SIGN_IN);
        stage_initial(&path, &bytes)?.persist(&path)?;
        sync_dir(dir)?;
        Ok(())
    }

    fn check_files(&self, dir: &Path) -> Result<Option<PathBuf>> {
        let installing = matches!(self.phase, Phase::Authorized { .. });
        let mut partial = None;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().ok_or("invalid sign-in file name")?;
            match name {
                INITIAL_PARTIAL => {
                    private(&entry.path(), false)?;
                    if entry.metadata()?.len() > DIRECTORY_LIMIT {
                        return Err("unexpected sign-in staging file".into());
                    }
                    partial = Some(entry.path());
                    continue;
                }
                SIGN_IN => (),
                name if FRESH_FILES.contains(&name) => (),
                PROFILE | "network.head" | "network.journal" if installing => (),
                _ => return Err("unexpected sign-in profile entry".into()),
            }
            private(&entry.path(), false)?;
        }
        Ok(partial)
    }
}

impl Pending<'_> {
    fn request(&self) -> Result<Request<'_>> {
        let i = &self.intent;
        Ok(Request::new(
            &self.parent,
            i.scope.revision,
            i.scope.service,
            &self.device,
            i.attempt,
        )
        .map_err(invalid)?)
    }

    fn authorize(mut self, receipt: &[u8], now: u64) -> Result<()> {
        if !matches!(self.intent.phase, Phase::Prepared { .. }) {
            return Err("sign-in already authorized".into());
        }
        let (_, addition) = self
            .request()?
            .sign_device(&self.signing, receipt, now)
            .map_err(|error| match error {
                Failure::ClockBehind => "Check this device's clock",
                Failure::Expired => "Sign-in expired",
                Failure::Proof(_) => "Invalid sign-in proof",
            })?;
        self.intent.phase = Phase::Authorized {
            device: self.device,
            addition,
        };
        self.intent.save(&self.dir)
    }
}
