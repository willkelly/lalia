//! Rotate under the profile lock. Only the verified roster can authorize
//! installing a staged root; other operations never try spare keys.
use super::*;

const PENDING: &str = "network.root.pending";

fn installed(dir: &Path, current: Id) -> Result<SigningKey> {
    let root = load_key(dir, ROOT).map_err(|_| "use the device holding the account root")?;
    if root.verifying_key().to_bytes() != current {
        return Err("wrong account root".into());
    }
    Ok(root)
}

pub(super) fn load(dir: &Path, roster: &Roster, account: Id) -> Result<SigningKey> {
    if dir.join(PENDING).try_exists()? {
        return Err("finish the interrupted rotation with network rotate-root".into());
    }
    installed(
        dir,
        roster
            .account_root(&account)
            .ok_or("no active account root")?,
    )
}

// Before publication, distinguish our own staged key from a damaged seed
// or a file left over from a different profile or earlier rotation.
fn intent(genesis: Id, account: Id, previous: Id, next: Id) -> Vec<u8> {
    [
        b"lalia/network/local-root-rotation\0".as_slice(),
        &genesis,
        &account,
        &previous,
        &next,
    ]
    .concat()
}

fn pending(path: &Path) -> Result<Option<(Zeroizing<Id>, Signature)>> {
    let meta = match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if !meta.is_file() || meta.len() != 96 {
        return Err("invalid pending account root".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err("pending account root is not private".into());
        }
    }
    let mut file = fs::File::open(path)?;
    let mut seed = Zeroizing::new([0; 32]);
    let mut signature = [0; 64];
    file.read_exact(&mut *seed)?;
    file.read_exact(&mut signature)?;
    Ok(Some((seed, Signature::try_from(signature.as_slice())?)))
}

pub(super) fn rotate(dir: &Path) -> Result<()> {
    let identity = existing_identity(dir)?;
    let local = identity.public();
    let (mut directory, mut log, device) = Directory::open(dir, local)?;
    let account = directory.check_local(local, &device)?.account;
    let current = directory
        .roster
        .account_root(&account)
        .ok_or("no active account root")?;
    let path = dir.join(PENDING);
    let (seed, signature) = match pending(&path)? {
        Some((key, signature)) => (key, Some(signature)),
        None => (Zeroizing::new(rand::random()), None),
    };
    let next = SigningKey::from_bytes(&seed);
    let public = next.verifying_key().to_bytes();
    if signature.is_some() && current == public {
        // The directory rename may have succeeded without pinning the
        // control. Finish that write, even if the root was also installed.
        sync_dir(dir)?;
        log.checkpoint()?;
    } else {
        let previous = installed(dir, current)?;
        let statement = intent(directory.genesis(), account, current, public);
        if let Some(signature) = &signature {
            local.verify(&statement, signature)?;
            sync_dir(dir)?;
        }
        let rotated = directory
            .roster
            .rotate_root(account, &previous, &next)
            .map_err(invalid)?;
        if rotated.account_root(&account) != Some(public) {
            return Err("rotation did not establish the new account root".into());
        }
        if let Some(name) = directory.public_name(&account) {
            directory.names = directory
                .names
                .carry(&rotated, account, &next, name)
                .map_err(invalid)?;
        }
        directory.roster = rotated;
        if signature.is_none() {
            let mut bytes = Zeroizing::new([0; 96]);
            bytes[..32].copy_from_slice(&seed[..]);
            bytes[32..].copy_from_slice(&identity.sign(&statement).to_bytes());
            publish(&path, stage(&path, &bytes[..])?)?;
        }
        directory.publish(dir, &mut log)?;
    }

    // Keep the retry record until the replacement itself is durable.
    let root = dir.join(ROOT);
    stage(&root, &seed[..])?.persist(&root)?;
    sync_dir(dir)?;
    fs::remove_file(path)?;
    sync_dir(dir)?;
    Ok(())
}
