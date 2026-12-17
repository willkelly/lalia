//! Old grants can be retired and local opt-ins removed. Never read a
//! contact as authority for a new connection or a courier deposit.
use super::*;
use lalia::network_log::LEGACY_CONTACTS;

pub(super) fn endpoint(value: &OsString) -> Result<Id> {
    let mut key = [0; 32];
    hex::decode_to_slice(value.to_str().ok_or(governance::USAGE)?, &mut key)?;
    if hex::encode(key).as_str() != value {
        return Err("use the complete lowercase holder fingerprint".into());
    }
    Ok(key)
}

pub(super) fn disable(dir: &Path, key: &OsString) -> Result<()> {
    let _lock = ProfileLock::acquire(dir)?;
    lalia::network_log::require_member_or_pair(dir)?;
    // Only the selector can transfer authority over these choices. A
    // candidate is not selected. A "segments" marker leaves the choice
    // in the legacy file, even though that store can no longer open.
    // Neither a damaged roster nor a missing founder may prevent removal.
    #[derive(Deserialize)]
    struct Selection {
        local_history: Option<String>,
    }
    let marker = dir.join(PROFILE);
    let selected = match marker.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_file() || meta.len() > PROFILE_LIMIT => None,
        Ok(_) => {
            let file = fs::File::open(marker)?;
            match serde_json::from_reader::<_, Selection>(io::BufReader::new(file)) {
                Ok(selection) => Some(selection),
                Err(e) if e.is_io() => return Err(e.into()),
                Err(_) => None,
            }
        }
    };
    if selected
        .as_ref()
        .and_then(|s| s.local_history.as_deref())
        .is_some_and(|s| s != "segments")
    {
        return Err(
            "The selected store requires a newer opt-out writer. Opt-out was not saved.".into(),
        );
    }
    if selected.is_none() || lalia::network_log::require_legacy(dir).is_err() {
        eprintln!(
            "Storage warning: removing the legacy choice only. Check the profile before restarting."
        );
    }
    let name = hex::encode(endpoint(key)?);
    let contacts = dir.join(LEGACY_CONTACTS);
    match contacts.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_dir() => return Err("Invalid storage contact directory.".into()),
        Ok(_) => {}
    }
    if let Err(e) = fs::remove_file(contacts.join(name))
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    Ok(sync_dir(&contacts)?)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn offline_opt_out_invalidates_an_unselected_candidate() -> Result<()> {
    use lalia::network_log::{
        Log,
        database::{Candidate, Scope},
    };
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("member");
    configure_fixture(&path, &["create".into(), "127.0.0.1:4141".into()])?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let local = existing_identity(&path)?.public();
    let (directory, device) = Directory::load(&path, local)?;
    let roster = &directory.roster;
    let local = *local.as_bytes();
    let scope = Scope::member(roster, local, &device)?;
    let archive = super::super::seal::Key::fresh()?;
    let fingerprint = hex::encode([74; 32]);
    fs::create_dir(path.join(LEGACY_CONTACTS))?;
    let choice = path.join(LEGACY_CONTACTS).join(&fingerprint);
    stage(&choice, b"opaque legacy choice")?.persist(&choice)?;
    let staging = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let lock = || ProfileLock::acquire(staging.path());
    let id = Candidate::create(lock()?, &scope)?;
    let mut db = Candidate::open(lock()?, &scope, id)?;
    let mut log = Log::open(&path, local, roster.controls())?;
    log.checkpoint()?;
    db.stage_controls(roster)?;
    db.stage_general(&log, roster, &archive)?;
    db.close()?;
    drop(log);
    disable(&path, &fingerprint.into())?;
    assert!(!choice.try_exists()?);
    let log = Log::open(&path, local, roster.controls())?;
    let mut db = Candidate::open(lock()?, &scope, id)?;
    assert!(db.stage_general(&log, roster, &archive).is_err());
    assert!(db.audit_general(&log, roster, &archive).is_err());
    db.close()?;
    Ok(())
}
