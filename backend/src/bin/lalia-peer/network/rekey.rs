//! Account history keys outlive the roster view in which they were issued.
//! The signed device cut also carries the recovery copy for each survivor.
use super::*;
use lalia::hpke::{self, Secret};
use lalia_core::roster::{Head, HistoryRekey};

pub(super) const KEYS: &str = "network.history-keys";

fn info(genesis: Id, parent: Id, account: Id, revoked: Id, public: Id, survivor: Id) -> Vec<u8> {
    [
        b"lalia/network/rekey\0".as_slice(),
        &genesis,
        &parent,
        &account,
        &revoked,
        &public,
        &survivor,
    ]
    .concat()
}

pub(super) fn reset_info(
    genesis: Id,
    parent: Id,
    account: Id,
    public: Id,
    survivor: Id,
) -> Vec<u8> {
    [
        b"lalia/network/reset-history\0".as_slice(),
        &genesis,
        &parent,
        &account,
        &public,
        &survivor,
    ]
    .concat()
}

pub(super) fn past_info(
    genesis: Id,
    parent: Id,
    account: Id,
    fresh: Id,
    prior: Id,
    survivor: Id,
) -> Vec<u8> {
    [
        b"lalia/network/reset-past-history\0".as_slice(),
        &genesis,
        &parent,
        &account,
        &fresh,
        &prior,
        &survivor,
    ]
    .concat()
}

pub(super) enum Authority<'a> {
    Root(&'a SigningKey),
    Sibling(&'a SigningKey, Id),
}

pub(super) fn revoke(
    dir: &Path,
    roster: &Roster,
    authority: Authority<'_>,
    account: Id,
    device: Id,
    heads: &[Head],
) -> Result<Roster> {
    let key = Secret::generate()?;
    let public = key.public();
    let parent = roster.tip();
    let genesis = roster.pin().genesis;
    let mut wraps = BTreeMap::new();
    for endpoint in roster.historical_endpoints(&account) {
        let Some(grant) = roster.active(&endpoint) else {
            continue;
        };
        if grant.account != account || grant.device == device {
            continue;
        }
        let recipient = roster
            .recipient_key(&grant.device)
            .ok_or("surviving device has no certified recipient")?;
        let label = info(genesis, parent, account, device, public, grant.device);
        wraps.insert(
            grant.device,
            hpke::wrap(&recipient, &label, key.as_bytes())?,
        );
    }
    let next = if let Some(recovery) = roster.recovery(&account) {
        let (salt, scope) = recovery::context(roster, account)?;
        let ciphertext = lalia::recovery::wrap(&recovery.recipient, salt, scope, &key)?;
        let rekey = HistoryRekey {
            parent,
            device,
            public,
            wraps,
        };
        match authority {
            Authority::Root(root) => {
                roster.revoke_with_recovery(root, account, rekey, heads, ciphertext)
            }
            Authority::Sibling(signer, grant) => {
                roster.remove_sign_in(signer, grant, rekey, heads, ciphertext)
            }
        }
    } else if let Authority::Root(root) = authority {
        roster.revoke_device(root, account, device, public, wraps, heads)
    } else {
        return Err("No verified recovery key for this account.".into());
    }
    .map_err(invalid)?;
    let change = next
        .history_rekeys(&account)
        .last()
        .ok_or("missing account rekey")?;
    if change.parent != parent
        || change.device != device
        || change.public != public
        || next.history_key(&account) != Some(public)
    {
        return Err("unexpected account rekey".into());
    }
    // A crash before network.json is published leaves only an unreferenced
    // secret. Never select a key by directory order or overwrite the first.
    install(dir, &key, false)?;
    Ok(next)
}

pub(super) fn history_file(public: Id, initial: bool) -> std::path::PathBuf {
    if initial {
        Path::new(HISTORY).to_owned()
    } else {
        Path::new(KEYS).join(hex::encode(public))
    }
}

// Call only after opening and verifying the entire certified sequence.
// A retry must also sync a successful rename whose directory sync failed.
pub(super) fn install_history(dir: &Path, keys: &[Secret]) -> io::Result<()> {
    for (index, key) in keys.iter().enumerate() {
        install(dir, key, index == 0)?;
    }
    if keys.len() > 1 {
        sync_dir(&dir.join(KEYS))?;
    }
    sync_dir(dir)
}

pub(in crate::network) fn install(dir: &Path, key: &Secret, initial: bool) -> io::Result<()> {
    let public = key.public();
    let file = history_file(public, initial);
    if !initial {
        let keys = dir.join(KEYS);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&keys) {
            Ok(()) => sync_dir(dir)?,
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && keys.symlink_metadata()?.is_dir() => {}
            Err(e) => return Err(e),
        }
    }
    let path = dir.join(&file);
    match path.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(invalid("invalid history key file"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
                    return Err(invalid("linked or nonprivate history key"));
                }
            }
            load_recipient(dir, &file, public)?;
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            publish(&path, stage(&path, key.as_bytes())?)
        }
        Err(e) => Err(e),
    }
}

// Only the verified roster determines the generation and its recovery
// parameters. A later pairing may have received the key via its approval
// instead, with no slot in this particular rekey.
pub(in crate::network) fn load(
    dir: &Path,
    roster: &Roster,
    grant: &PostGrant,
    public: Id,
) -> io::Result<Secret> {
    let account = grant.account;
    let device = grant.device;
    let current = roster.endpoint(&device).and_then(|id| roster.active(&id));
    if current.as_ref() != Some(grant) {
        return Err(invalid("inactive account history reader"));
    }
    let generations = roster.history_generations(&account);
    if !generations.contains(&public) {
        return Err(invalid("uncertified account history generation"));
    }
    let initial = generations.first() == Some(&public);
    match load_recipient(dir, history_file(public, initial), public) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        other => return other,
    }
    // The latest reset covers both branches of any earlier rotation fork,
    // even when a subsequent device cut has rotated the current key again.
    let genesis = roster.pin().genesis;
    let missing = || io::Error::new(io::ErrorKind::NotFound, "missing history generation");
    let (wrapped, label) = if let Some(reset) = roster.latest_history_reset(&account)
        && reset.recovery.wraps.contains_key(&public)
    {
        if public == reset.public {
            (
                reset.wraps.get(&device),
                reset_info(genesis, reset.parent, account, public, device),
            )
        } else {
            (
                reset.past.get(&(device, public)),
                past_info(genesis, reset.parent, account, reset.public, public, device),
            )
        }
    } else {
        let change = roster
            .history_rekeys(&account)
            .iter()
            .find(|r| r.public == public)
            .ok_or_else(missing)?;
        (
            change.wraps.get(&device),
            info(
                genesis,
                change.parent,
                account,
                change.device,
                public,
                device,
            ),
        )
    };
    let wrapped = wrapped.ok_or_else(missing)?;
    let recipient = roster
        .recipient_key(&device)
        .ok_or_else(|| invalid("no certified device recipient"))?;
    let recipient = load_recipient(dir, RECIPIENT, recipient)?;
    let key = Secret::from_bytes(*recipient.unwrap(&label, wrapped)?);
    if key.public() != public {
        return Err(invalid("uncertified account history key"));
    }
    install(dir, &key, initial)?;
    Ok(key)
}
