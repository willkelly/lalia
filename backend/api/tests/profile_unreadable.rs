//! A profile that the system does not let us open is not damaged, and it is not the fault of
//! this version. The app knows that only from the reason of the system, so it must come through
//! (`codeOf` in `app/lib/core/version_mark.dart`).
#![cfg(unix)]
use std::fs::{Permissions, metadata, set_permissions};
use std::os::unix::fs::PermissionsExt;

use lalia_api::api::*;

#[test]
fn a_start_without_the_rights_gives_the_reason_of_the_system() {
    for (name, rights) in [
        ("identity.cbor", 0o000),
        ("lalia.sqlite3", 0o000),
        ("lalia.sqlite3", 0o400),
        ("lalia.sqlite3.writer", 0o400),
        ("", 0o500),
        ("", 0o000),
    ] {
        let what = format!("{name} {rights:o}");
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("p");
        let place = profile.to_str().unwrap().to_owned();
        let made = create_profile(place.clone(), "one".into(), true).unwrap();
        close_session(made.session_id).unwrap();

        let path = profile.join(name);
        let before = metadata(&path).unwrap().permissions();
        set_permissions(&path, Permissions::from_mode(rights)).unwrap();
        let refused = open_local_session(place.clone(), true);
        set_permissions(&path, before).unwrap();
        let Err(reason) = refused else {
            panic!("{what} opens");
        };
        let reason = reason.to_string();
        assert!(
            [
                "(os error 13)",
                "readonly database",
                "unable to open database file"
            ]
            .iter()
            .any(|known| reason.contains(known)),
            "{what}: {reason}"
        );
        let again = open_local_session(place, true);
        let left: Vec<_> = std::fs::read_dir(&profile)
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| (entry.file_name(), entry.metadata().unwrap().permissions()))
            .collect();
        let again = again.unwrap_or_else(|why| panic!("{what}: then {why}, with {left:?}"));
        close_session(again.session_id).unwrap();
    }
}

/// The app takes another folder then, and leaves this one alone. A reason that
/// has nothing to do with the folder must come through instead.
#[test]
fn a_sign_in_passes_by_a_folder_that_is_foreign_or_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let profile = dir.path().join(name);
        let place = profile.to_str().unwrap().to_owned();
        let made = create_profile(place, name.into(), true).unwrap();
        close_session(made.session_id).unwrap();
        profile
    };
    let sign_in = |profile: &std::path::Path| {
        let hex = || hex::encode([1; 32]);
        let place = profile.to_str().unwrap().to_owned();
        prepare_sign_in(place, "ada".into(), hex(), hex(), hex())
    };
    let database = |profile: &std::path::Path| profile.join("lalia.sqlite3");
    let other = make("other");
    assert_eq!(sign_in(&other), Ok(None), "of another person");

    for (name, bytes) in [
        ("no database", vec![7; 8192]),
        ("another store", std::fs::read(database(&other)).unwrap()),
    ] {
        let profile = make(name);
        std::fs::write(database(&profile), &bytes).unwrap();
        assert_eq!(sign_in(&profile), Ok(None), "{name}");
        assert_eq!(std::fs::read(database(&profile)).unwrap(), bytes, "{name}");
        let reason = open_local_session(profile.to_str().unwrap().into(), true);
        let reason = reason.err().unwrap().to_string();
        assert!(!reason.contains("disk is full"), "{name}: {reason}");
    }

    let profile = make("identity");
    std::fs::write(profile.join("identity.cbor"), [255]).unwrap();
    assert_eq!(sign_in(&profile), Ok(None), "damaged identity");
    std::fs::remove_file(profile.join("identity.cbor")).unwrap();
    assert_eq!(sign_in(&profile), Ok(None), "no identity");

    for name in ["identity.cbor", "lalia.sqlite3"] {
        let profile = make(&format!("rights {name}"));
        set_permissions(profile.join(name), Permissions::from_mode(0o000)).unwrap();
        assert_eq!(sign_in(&profile), Ok(None), "no rights for {name}");
    }
}
