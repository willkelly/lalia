use super::*;
use crate::network::paused;
use hegel::{TestCase, generators as gs};
use install::Barrier;
use lalia::{hpke::Secret, recovery::Code};
use lalia_core::{GENERAL_CHAT, SAFE_CHAT, roster::replacement::certification::certify_json};
use serde_json::{Value, json};
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    sync::Arc,
};

#[path = "delivery.rs"]
mod delivery;

#[test]
#[ignore = "requires synthetic LALIA_SIGN_IN, LALIA_RECOVERY_WASM, LALIA_PEER, Node and Dart"]
fn linux_app_worker_and_installer() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = &tmp.path().join("default").join("fresh");
    let result = std::process::Command::new("node")
        .args([
            "--test",
            "--test-name-pattern=Linux installer",
            "tests/recovery-sign-in.mjs",
        ])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../cloudflare"))
        .env("LALIA_NATIVE_TRIAL", dir)
        .status()?;
    assert!(result.success());
    // Only the test oracle knows the expected parent before discovery.
    let input = read::<Value>(Path::new(&std::env::var("LALIA_SIGN_IN")?))?["input"].take();
    let pin: Pin = serde_json::from_value(input["proof"]["pin"].clone())?;
    let directory: roster::Directory = serde_json::from_value(input["proof"]["directory"].clone())?;
    let parent = directory.verify(&pin, pin.genesis).map_err(invalid)?;
    let owner = SigningKey::from_bytes(&[21; 32]).verifying_key().to_bytes();
    let local = existing_identity(dir)?.public();
    let (directory, key) = Directory::load(dir, local)?;
    let local_grant = directory.check_local(local, &key)?;
    assert_eq!(local_grant.account, parent.active(&owner).unwrap().account);
    assert_eq!(directory.roster.active(&owner), parent.active(&owner));
    assert_eq!(
        directory.roster.sibling_notices(&owner)[0].device,
        local_grant.device
    );
    assert!(!dir.join(ROOT).exists() && !dir.join(HISTORY).exists());
    let mut fresh = paused::session(dir, Arc::new(directory))?;
    fresh.bootstrap_blocks()?;
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        fresh.apply(json!({"op":"submit","chat":chat,"id":chat,"text":"first post"}))?;
    }
    Ok(())
}

struct Trial {
    parent: Roster,
    scope: Scope,
    service: SecretKey,
    code: Zeroizing<String>,
    original: Id,
}

impl Trial {
    fn new() -> Result<Self> {
        let network = [1; 32];
        let root = SigningKey::from_bytes(&[2; 32]);
        let endpoint = SigningKey::from_bytes(&[3; 32]);
        let original = endpoint.verifying_key().to_bytes();
        let service = SecretKey::generate();
        let pin = *service.public().as_bytes();
        let history = Secret::generate()?;
        let account = Account::certify_recipients(
            network,
            &root,
            &[Device {
                incarnation: [4; 32],
                endpoint: &endpoint,
                signing_key: &SigningKey::from_bytes(&[5; 32]),
            }],
            None,
            &[Secret::generate()?.public()],
            history.public(),
        )
        .map_err(invalid)?;
        let link = [6; 32];
        let mut receipt = account
            .enrollment_request(network, &root, pin, [7; 32], link)
            .map_err(invalid)?;
        receipt.as_object_mut().unwrap().remove("nonce");
        let mut message = b"lalia/recovery/enrolled\0".to_vec();
        for key in ["network", "root", "revision", "service", "link"] {
            message.extend(hex::decode(receipt[key].as_str().unwrap())?);
        }
        receipt["signature"] = hex::encode(service.sign(&message).to_bytes()).into();
        let linked = account
            .with_enrollment(network, &root, pin, link, &receipt)
            .map_err(invalid)?;
        let code = Code::generate()?;
        let saved = code.encode();
        let account = recovery::pin(linked, network, &root, &history, code)?;
        let (pin, directory) =
            roster::Directory::genesis(network, [8; 32], &root, account).map_err(invalid)?;
        let parent = directory.verify(&pin, pin.genesis).map_err(invalid)?;
        let revision = parent.active(&original).unwrap().account;
        // A retired installation left two real recovery generations.
        let retired = DeviceRequest::new(
            pin,
            revision,
            &Device {
                incarnation: [9; 32],
                endpoint: &SigningKey::from_bytes(&[10; 32]),
                signing_key: &SigningKey::from_bytes(&[11; 32]),
            },
            Secret::generate()?.public(),
        )
        .map_err(invalid)?;
        let device = retired.verify(pin, revision).map_err(invalid)?;
        let paired = parent
            .pair_device(&root, revision, retired)
            .map_err(invalid)?;
        let prior = tempfile::tempdir()?;
        let parent = rekey::revoke(
            prior.path(),
            &paired,
            rekey::Authority::Root(&root),
            revision,
            device,
            &[],
        )?;
        let scope = Scope {
            pin,
            revision,
            service: *service.public().as_bytes(),
        };
        Ok(Self {
            parent,
            scope,
            service,
            code: saved,
            original,
        })
    }

    fn prepare(&self, dir: &Path) -> Result<Id> {
        self.scope
            .prepare(dir, "127.0.0.1:4567".parse()?, &self.parent)
    }

    fn certify(&self, operation: Value) -> Value {
        let input = json!({
            "service":hex::encode(self.scope.service), "saved":self.parent.history_frontier(),
            "proof":{"pin":self.scope.pin, "directory":self.parent.directory()}, "operation":operation,
        });
        certify_json(&serde_json::to_vec(&input).unwrap()).unwrap()["certified"].take()
    }

    fn receipt(&self, dir: &Path, attempt: Id) -> Result<Vec<u8>> {
        let resume = || self.scope.resume(dir, attempt, &self.parent);
        let request = resume()?.request()?.packet();
        let output = self.certify(json!({
            "kind":"sign_in", "phase":"issue", "request":request,
            "issued":1000, "expires":2000,
        }));
        let mut wire = hex::decode(output["prefix"].as_str().unwrap())?;
        let message = hex::decode(output["message"].as_str().unwrap())?;
        wire.extend(self.service.sign(&message).to_bytes());
        let saved = fs::read_to_string(dir.join(SIGN_IN))?;
        assert!(!saved.contains(self.code.as_str()));
        Ok(wire)
    }
}

#[test]
fn repeated_lookup_renews_only_an_unsigned_attempt() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = &tmp.path().join("fresh");
    let trial = Trial::new()?;
    let bind = "127.0.0.1:4567".parse()?;
    let begin = || trial.scope.begin(dir, bind, &trial.parent);
    let other = Trial::new()?;
    let first = begin()?.unwrap();
    let attempt = |v: &Value| -> Id {
        hex::decode(v["attempt"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap()
    };
    let old = trial.receipt(dir, attempt(&first))?;
    let before = paused::snapshot(dir)?;
    assert!(other.scope.begin(dir, bind, &other.parent).is_err());
    assert_eq!(paused::snapshot(dir)?, before);
    let new = begin()?.unwrap();
    assert_eq!(first["device"], new["device"]);
    assert_ne!(first["attempt"], new["attempt"]);
    assert!(
        trial
            .scope
            .resume(dir, attempt(&first), &trial.parent)
            .is_err()
    );
    let resume = || trial.scope.resume(dir, attempt(&new), &trial.parent);
    assert!(resume()?.authorize(&old, 1000).is_err());
    let receipt = trial.receipt(dir, attempt(&new))?;
    resume()?.authorize(&receipt, 1000)?;
    assert!(begin()?.is_none());
    assert!(!dir.join(SIGN_IN).exists());
    assert!(begin().is_err());
    let local = existing_identity(dir)?.public();
    let (directory, _) = Directory::load(dir, local)?;
    assert_eq!(directory.roster.sibling_notices(&trial.original).len(), 1);
    Ok(())
}

#[test]
fn only_a_private_uncommitted_stage_is_discarded_on_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = &temp.path().join("fresh");
    let trial = Trial::new()?;
    let attempt = trial.prepare(dir)?;
    let resume = || trial.scope.resume(dir, attempt, &trial.parent);
    // keep() leaves the same on-disk name and bytes as a killed writer.
    let interrupt = |path: &Path, bytes: &[u8]| -> Result<()> {
        let before = paused::snapshot(dir)?;
        let (file, partial) = stage_initial(path, bytes)?.keep()?;
        drop(file);
        assert!(partial.exists());
        assert!(trial.scope.resume(dir, [0; 32], &trial.parent).is_err());
        assert!(partial.exists());
        drop(resume()?);
        assert_eq!(paused::snapshot(dir)?, before);
        Ok(())
    };
    let intent = dir.join(SIGN_IN);
    let partial = dir.join(INITIAL_PARTIAL);
    symlink(&intent, &partial)?;
    assert!(resume().is_err());
    assert!(partial.is_symlink());
    fs::remove_file(&partial)?;
    fs::hard_link(&intent, &partial)?;
    assert!(resume().is_err());
    assert!(partial.exists());
    fs::remove_file(&partial)?;
    let unknown = stage(&intent, b"other")?;
    assert!(resume().is_err());
    assert!(unknown.path().exists());
    drop(unknown);

    let receipt = trial.receipt(dir, attempt)?;
    interrupt(&intent, b"partial authorization")?;
    resume()?.authorize(&receipt, 1000)?;
    let install_until = |stop| {
        resume()?.install(|step| {
            if step == stop {
                Err("interrupt".into())
            } else {
                Ok(())
            }
        })
    };
    interrupt(&dir.join("network.head"), b"partial head")?;
    assert_eq!(
        install_until(Barrier::Pinned).unwrap_err().to_string(),
        "interrupt"
    );
    interrupt(&dir.join(PROFILE), b"partial profile")?;
    resume()?.install(|_| Ok(()))?;
    let (_, log, _) = Directory::open(dir, existing_identity(dir)?.public())?;
    assert!(log.journal()?.initial_checkpoint()?);
    Ok(())
}

#[test]
fn offline_unlock_resumes_only_certified_keys_without_changing_the_writer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = &temp.path().join("fresh");
    let trial = Trial::new()?;
    let attempt = trial.prepare(dir)?;
    let receipt = trial.receipt(dir, attempt)?;
    let resume = || trial.scope.resume(dir, attempt, &trial.parent);
    resume()?.authorize(&receipt, 1000)?;
    resume()?.install(|_| Ok(()))?;
    let unlock = || recovery::unlock(dir, Code::parse(&trial.code)?);
    let before = paused::snapshot(dir)?;
    let lock = ProfileLock::acquire(dir)?;
    assert!(unlock().is_err());
    drop(lock);
    assert!(recovery::unlock(dir, Code::generate()?).is_err());
    assert_eq!(paused::snapshot(dir)?, before);

    // Interrupt after the initial key. Never redirect the second write,
    // replace a different secret, or report partial coverage as success.
    let outside = tempfile::tempdir()?;
    let keys = dir.join(rekey::KEYS);
    symlink(outside.path(), &keys)?;
    assert!(unlock().is_err());
    assert!(dir.join(HISTORY).is_file());
    assert!(fs::read_dir(outside.path())?.next().is_none());
    fs::remove_file(&keys)?;
    fs::create_dir(&keys)?;
    let generations = trial.parent.history_generations(&trial.scope.revision);
    assert_eq!(generations.len(), 2);
    let second = dir.join(rekey::history_file(generations[1], false));
    publish(&second, stage(&second, &[0; 32])?)?;
    assert!(unlock().is_err());
    assert_eq!(fs::read(&second)?, [0; 32]);
    fs::remove_file(&second)?;
    fs::remove_dir(&keys)?;
    unlock()?;
    assert_eq!(keys.metadata()?.permissions().mode() & 0o077, 0);
    unlock()?;
    let mut after = paused::snapshot(dir)?;
    after.remove(&dir.join(HISTORY)).unwrap();
    after.remove(&second).unwrap();
    assert_eq!(after, before);
    let local = existing_identity(dir)?.public();
    let (directory, _log, key) = Directory::open(dir, local)?;
    let grant = directory.check_local(local, &key)?;
    for public in generations {
        assert_eq!(
            rekey::load(dir, &directory.roster, &grant, public)?.public(),
            public
        );
    }
    Ok(())
}

#[test]
fn interrupted_sign_in_resumes_without_cloning_or_rewinding_a_writer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = &temp.path().join("fresh");
    let trial = Trial::new()?;
    let attempt = trial.prepare(dir)?;
    let local = existing_identity(dir)?.public();
    let resume = || trial.scope.resume(dir, attempt, &trial.parent);
    let receipt = trial.receipt(dir, attempt)?;
    let before = paused::snapshot(dir)?;
    for now in [2000, u64::MAX] {
        assert!(resume()?.authorize(&receipt, now).is_err());
    }
    assert!(resume()?.authorize(&[], 1000).is_err());
    assert_eq!(paused::snapshot(dir)?, before);
    resume()?.authorize(&receipt, 1000)?;
    assert!(!dir.join(HISTORY).exists());
    assert!(!dir.join(ROOT).exists());
    assert!(resume()?.authorize(&receipt, 1000).is_err());
    let marker = fs::read(dir.join(SIGN_IN))?;
    for stop in [Barrier::Pinned, Barrier::Published] {
        let result = resume()?.install(|step| {
            assert!(ProfileLock::acquire(dir).is_err());
            if step == stop {
                return Err("interrupt".into());
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().to_string(), "interrupt");
        assert_eq!(dir.join(PROFILE).exists(), stop == Barrier::Published);
        assert!(Directory::open(dir, local).is_err());
        assert_eq!(fs::read(dir.join(SIGN_IN))?, marker);
    }
    let before = paused::snapshot(dir)?;
    resume()?.install(|_| Ok(()))?;
    let mut expected = before;
    expected.remove(&dir.join(SIGN_IN));
    assert_eq!(paused::snapshot(dir)?, expected);
    assert!(!dir.join(ROOT).exists());
    let (directory, log, key) = Directory::open(dir, local)?;
    assert!(log.journal()?.initial_checkpoint()?);
    let grant = directory.check_local(local, &key)?;
    assert_eq!(
        directory.roster.active(&trial.original),
        trial.parent.active(&trial.original)
    );
    // Signing does not require a history key, even after a rotation.
    for public in directory.roster.history_generations(&grant.account) {
        assert!(rekey::load(dir, &directory.roster, &grant, public).is_err());
    }
    drop(log);
    let mut session = paused::session(dir, Arc::new(directory))?;
    session.bootstrap_blocks()?;
    assert!(session.direct.blocks_known());
    assert!(!session.direct.ready());
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        session.apply(json!({"op":"submit","chat":chat,"id":chat,"text":"first post"}))?;
    }
    drop(session);
    for file in ["network.stream", "network.general.stream"] {
        assert!(dir.join(file).metadata()?.len() > 32);
    }
    publish(&dir.join(SIGN_IN), stage(&dir.join(SIGN_IN), &marker)?)?;
    let before = paused::snapshot(dir)?;
    assert!(resume().is_err());
    assert_eq!(paused::snapshot(dir)?, before);
    fs::remove_file(dir.join(SIGN_IN))?;
    let (directory, _) = Directory::load(dir, local)?;
    let mut restarted = paused::session(dir, Arc::new(directory))?;
    restarted.bootstrap_blocks()?;
    assert!(!restarted.direct.ready());
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        restarted.apply(json!({"op":"submit","chat":chat,"id":"next","text":"second post"}))?;
    }
    Ok(())
}

#[hegel::test(test_cases = 12)]
fn incomplete_provisioning_never_adopts_or_replaces_orphaned_keys(tc: TestCase) {
    let trial = Trial::new().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let dir = &temp.path().join("fresh");
    let attempt = trial.prepare(dir).unwrap();
    let count = tc.draw(gs::integers::<usize>().max_value(FRESH_FILES.len()));
    let order = [
        "identity",
        DEVICE,
        "network.stream",
        "network.archive",
        "network.general.stream",
        RECIPIENT,
    ];
    for name in &order[count..] {
        fs::remove_file(dir.join(name)).unwrap();
    }
    if count != 0 && tc.draw(gs::booleans()) {
        fs::remove_file(dir.join(SIGN_IN)).unwrap();
    } else {
        fs::write(dir.join(SIGN_IN), b"null").unwrap();
    }
    let before = paused::snapshot(dir).unwrap();
    assert!(trial.scope.resume(dir, attempt, &trial.parent).is_err());
    assert!(trial.prepare(dir).is_err());
    assert_eq!(paused::snapshot(dir).unwrap(), before);
}

#[test]
fn unrelated_sign_ins_can_advance_during_each_installation_barrier() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let trial = Trial::new()?;
    let sibling = |name: &str| -> Result<Roster> {
        let dir = &temp.path().join(name);
        let attempt = trial.prepare(dir)?;
        let receipt = trial.receipt(dir, attempt)?;
        let pending = trial.scope.resume(dir, attempt, &trial.parent)?;
        Ok(pending
            .request()?
            .sign_device(&pending.signing, &receipt, 1000)
            .unwrap()
            .0)
    };
    let first = sibling("first")?;
    let second = sibling("second")?;
    let dir = &temp.path().join("fresh");
    let attempt = trial.prepare(dir)?;
    let receipt = trial.receipt(dir, attempt)?;
    assert!(trial.scope.resume(dir, attempt, &first).is_err());
    trial
        .scope
        .resume(dir, attempt, &trial.parent)?
        .authorize(&receipt, 1000)?;
    let intent = fs::read(dir.join(SIGN_IN))?;
    for (current, stop) in [
        (&trial.parent, Barrier::Pinned),
        (&first, Barrier::Published),
    ] {
        let result = trial.scope.resume(dir, attempt, current)?.install(|step| {
            if step == stop {
                return Err("interrupt".into());
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().to_string(), "interrupt");
        assert_eq!(fs::read(dir.join(SIGN_IN))?, intent);
    }
    let saved: Profile = read(&dir.join(PROFILE))?;
    let installed = saved
        .directory
        .verify_extending(&saved.pin, first.controls())
        .map_err(invalid)?;
    let expected = installed.merge(second.directory()).map_err(invalid)?;
    trial
        .scope
        .resume(dir, attempt, &second)?
        .install(|_| Ok(()))?;
    let local = existing_identity(dir)?.public();
    let (directory, log, key) = Directory::open(dir, local)?;
    directory.check_local(local, &key)?;
    assert_eq!(directory.roster.tip(), expected.tip());
    assert_eq!(
        directory
            .roster
            .sign_in_notices(trial.scope.revision)
            .count(),
        3
    );
    log.journal()?
        .import_prefix(*local.as_bytes(), expected.controls(), |_, _| Ok(()))?;
    drop(log);
    let select = || configure_fixture(dir, &["use-sqlite".into()]);
    let head = dir.join("network.head");
    let journal = dir.join("network.journal");
    let held = temp.path().join("held");
    for path in [&head, &journal] {
        fs::rename(path, &held)?;
        let before = paused::snapshot(dir)?;
        assert!(select().is_err());
        assert_eq!(paused::snapshot(dir)?, before);
        fs::rename(&held, path)?;
    }
    select()?;
    let (directory, _) = Directory::load(dir, local)?;
    assert!(directory.database_id.is_some());
    assert!(!head.exists() && !journal.exists());
    assert_eq!(directory.roster.tip(), expected.tip());
    let directory = Arc::new(directory);
    let open = || paused::session(dir, directory.clone());
    let recognize = |row: &Value| json!({"op":"recognize_sign_in", "grant":row["grant"]});
    let mut here = open()?;
    let latest = here.snapshot(None, None)?["network_sign_in"].take();
    assert_eq!(latest["issued_ms"], 1000);
    assert_ne!(latest["endpoint"], local.to_string());
    drop(here);
    let mut here = open()?;
    assert_eq!(here.snapshot(None, None)?["network_sign_in"], latest);
    here.apply(recognize(&latest))?;
    let next = here.snapshot(None, None)?["network_sign_in"].take();
    assert_ne!(latest["endpoint"], next["endpoint"]);
    assert!(here.apply(recognize(&latest)).is_err());
    drop(here);
    let mut here = open()?;
    assert_eq!(here.snapshot(None, None)?["network_sign_in"], next);
    here.apply(recognize(&next))?;
    drop(here);
    assert!(
        open()?
            .snapshot(None, None)?
            .get("network_sign_in")
            .is_none()
    );
    // Another installation's key cannot consume these acknowledgements.
    let mut copied =
        alerts::SignIns::load(dir, &expected, local, &SigningKey::from_bytes(&[77; 32]));
    assert_eq!(copied.current(&expected, local), Some(latest));
    let mut here = open()?;
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        here.apply(json!({"op":"submit","chat":chat,"id":chat,"text":"after sign-in","reply":null,"ts":null}))?;
    }
    drop(here);
    let rows = open()?.snapshot(None, None)?["rows"].take();
    assert_eq!(
        rows.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["text"] == "after sign-in")
            .count(),
        2
    );
    Ok(())
}

#[test]
fn system_home_links_work_but_the_profile_itself_cannot_be_a_link() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let real = temp.path().join("var-home");
    fs::create_dir(&real)?;
    symlink(&real, &home)?;
    let trial = Trial::new()?;
    let dir = home.join("fresh");
    let alias = home.join("other");
    symlink(&dir, &alias)?;
    assert!(trial.prepare(&alias).is_err());
    let attempt = trial.prepare(&dir)?;
    let receipt = trial.receipt(&dir, attempt)?;
    assert!(trial.scope.resume(&alias, attempt, &trial.parent).is_err());
    let pending = trial.scope.resume(&dir, attempt, &trial.parent)?;
    fs::remove_file(&home)?;
    pending.authorize(&receipt, 1000)?;
    trial
        .scope
        .resume(&real.join("fresh"), attempt, &trial.parent)?
        .install(|_| Ok(()))
}

#[test]
fn a_cut_or_lost_installation_floor_cannot_be_repaired_from_the_intent() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = &temp.path().join("fresh");
    let trial = Trial::new()?;
    let attempt = trial.prepare(dir)?;
    let resume = || trial.scope.resume(dir, attempt, &trial.parent);
    let receipt = trial.receipt(dir, attempt)?;
    resume()?.authorize(&receipt, 1000)?;
    let interrupted = resume()?.install(|step| {
        if step == Barrier::Published {
            return Err("interrupt".into());
        }
        Ok(())
    });
    assert_eq!(interrupted.unwrap_err().to_string(), "interrupt");
    let profile: Profile = read(&dir.join(PROFILE))?;
    let added = profile
        .directory
        .verify(&profile.pin, profile.pin.genesis)
        .map_err(invalid)?;
    let local = existing_identity(dir)?.public();
    let grant = added.active(local.as_bytes()).unwrap();
    let prior = tempfile::tempdir()?;
    let cut = rekey::revoke(
        prior.path(),
        &added,
        rekey::Authority::Root(&SigningKey::from_bytes(&[2; 32])),
        grant.account,
        grant.device,
        &[],
    )?;
    assert!(cut.active(local.as_bytes()).is_none());
    let before = paused::snapshot(dir)?;
    assert!(
        trial
            .scope
            .resume(dir, attempt, &cut)
            .and_then(|p| p.install(|_| unreachable!()))
            .is_err()
    );
    assert_eq!(paused::snapshot(dir)?, before);

    let refuse = || -> Result<()> {
        let before = paused::snapshot(dir)?;
        assert!(
            resume()
                .and_then(|p| p.install(|_| unreachable!()))
                .is_err()
        );
        assert_eq!(paused::snapshot(dir)?, before);
        Ok(())
    };
    for path in [dir.join("network.head"), dir.join("network.journal")] {
        let saved = temp.path().join("held");
        fs::rename(&path, &saved)?;
        refuse()?;
        fs::rename(saved, path)?;
    }
    let extra = dir.join(HISTORY);
    publish(&extra, stage(&extra, &[12; 32])?)?;
    refuse()?;
    fs::remove_file(extra)?;
    let path = dir.join(PROFILE);
    let revoked = Profile {
        local_history: None,
        database_id: None,
        copy_bytes: None,
        directory: cut.directory(),
        pin: profile.pin,
        names: profile.names,
        bind: profile.bind,
        routes: profile.routes,
        relay: profile.relay,
    };
    fs::write(path, serde_json::to_vec(&revoked)?)?;
    refuse()?;
    Ok(())
}

#[test]
fn a_pending_device_rejects_mixed_keys_storage_and_authority() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = &temp.path().join("fresh");
    let trial = Trial::new()?;
    let attempt = trial.prepare(dir)?;
    let resume = || trial.scope.resume(dir, attempt, &trial.parent);
    assert!(trial.prepare(dir).is_err());
    let locked = resume()?;
    assert!(resume().is_err());
    drop(locked);
    assert!(trial.scope.resume(dir, [0; 32], &trial.parent).is_err());
    for scope in [
        Scope {
            service: [1; 32],
            ..trial.scope
        },
        Scope {
            revision: [2; 32],
            ..trial.scope
        },
    ] {
        assert!(scope.resume(dir, attempt, &trial.parent).is_err());
    }
    for name in FRESH_FILES {
        let path = dir.join(name);
        let saved = temp.path().join(name);
        fs::rename(&path, &saved)?;
        assert!(resume().is_err());
        symlink(&saved, &path)?;
        assert!(resume().is_err());
        fs::remove_file(&path)?;
        fs::hard_link(&saved, &path)?;
        assert!(resume().is_err());
        fs::remove_file(&path)?;
        publish(&path, stage(&path, &[1; 32])?)?;
        assert!(resume().is_err());
        fs::rename(saved, path)?;
    }
    for extra in [ROOT, "profile.db", "network.journal", PROFILE, HISTORY] {
        let path = dir.join(extra);
        publish(&path, stage(&path, b"unrelated")?)?;
        assert!(resume().is_err());
        fs::remove_file(path)?;
    }
    let path = dir.join(SIGN_IN);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    assert!(resume().is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    resume()?.request()?;
    fs::File::options()
        .write(true)
        .open(path)?
        .set_len(DIRECTORY_LIMIT + 1)?;
    assert_eq!(
        resume().err().unwrap().to_string(),
        "network directory too large"
    );
    Ok(())
}
