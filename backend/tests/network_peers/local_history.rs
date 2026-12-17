//! Exercise the downgrade barrier with each reader's own valid profile.
use super::*;
use std::collections::BTreeMap;

pub(super) fn contents(dir: &Path) -> BTreeMap<PathBuf, Option<blake3::Hash>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(contents(&path));
            files.insert(path, None);
        } else {
            let hash = blake3::hash(&fs::read(&path).unwrap());
            files.insert(path, Some(hash));
        }
    }
    files
}

pub(super) fn refused(profile: &Profile, reason: &str) {
    let before = contents(&profile.dir);
    for args in [&[][..], &["setup"], &["network", "connection"]] {
        let result = profile.command().args(args).output().unwrap();
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{args:?}"
        );
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains(reason), "{args:?}: {error}");
        assert_eq!(contents(&profile.dir), before);
    }
}

fn refuse_create(member: &Profile) {
    let before = contents(&member.dir);
    let (input, mut code) = io::pipe().unwrap();
    writeln!(code, "{}", Code::generate().unwrap().encode().as_str()).unwrap();
    drop(code);
    let result = member
        .command()
        .args(["network", "create", "127.0.0.1:4111"])
        .stdin(input)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("empty network profile"));
    assert_eq!(contents(&member.dir), before);
}

#[cfg(target_os = "linux")]
fn barrier(binary: &Path) {
    use lalia::network_log::{
        ProfileLock,
        database::{Candidate, Scope},
    };
    use lalia_core::signed::SigningKey;
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let [member] = chain(root.path(), binary, ["writer"]);
    let staging = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root.path())
        .unwrap();
    let roster = pairing::roster(&member);
    let device = SigningKey::from_bytes(&pairing::secret(&member, "network.device"));
    let endpoint = iroh::SecretKey::from_bytes(&pairing::secret(&member, "identity")).public();
    let scope = Scope::member(&roster, *endpoint.as_bytes(), &device).unwrap();
    let id = Candidate::create(ProfileLock::acquire(staging.path()).unwrap(), &scope).unwrap();
    thread::scope(|scope| {
        let mut writer = member.start(scope);
        for text in ["first", "middle", "last"] {
            writer.send(json!({"op":"submit","chat":SAFE,"id":text,"text":text}));
        }
        writer.stop();
        let reader = member.start(scope);
        assert_eq!(reader.view["rows"][2]["text"], "last");
        reader.stop();
    });
    let file = member.dir.join("network.json");
    let legacy = fs::read(&file).unwrap();
    let mut marked: Value = serde_json::from_slice(&legacy).unwrap();
    marked["local_history"] = json!("sqlite");
    marked["database_id"] = json!(id);
    let marked = serde_json::to_vec(&marked).unwrap();
    let journal = member.dir.join("network.journal");
    let mut damaged = fs::read(&journal).unwrap();
    let pos = damaged.windows(6).position(|w| w == b"middle").unwrap();
    damaged[pos] ^= 1;

    // Crash after publishing the marker, then with a partial new store.
    // Older readers may report either unknown field first.
    fs::write(&file, &marked).unwrap();
    refused(&member, "unknown field");
    let db = member.dir.join("profile.db");
    fs::write(&db, b"incomplete").unwrap();
    fs::write(&journal, &damaged).unwrap();
    refused(&member, "unknown field");

    // Without the barrier this reader really would attempt salvage.
    fs::remove_file(db).unwrap();
    fs::write(&file, legacy).unwrap();
    thread::scope(|scope| {
        let repaired = member.start(scope);
        assert_eq!(repaired.view["rows"][1]["gap"], "missing");
        assert_eq!(repaired.view["rows"][2]["text"], "last");
        repaired.stop();
    });
    fs::write(&file, marked).unwrap();
    for entry in fs::read_dir(staging.path()).unwrap() {
        let entry = entry.unwrap();
        fs::rename(entry.path(), member.dir.join(entry.file_name())).unwrap();
    }
    refused(&member, "unknown field");
    for name in ["network.head", "network.journal", "network.journal-b"] {
        let path = member.dir.join(name);
        if path.exists() {
            fs::remove_file(path).unwrap();
        }
    }
    refused(&member, "unknown field");
    refuse_create(&member);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires historical pre-reaction, level-2 and pre-segment peers"]
fn historical_writers_refuse_sqlite_profiles() {
    for name in [
        "LALIA_PRE_REACTION_PEER",
        "LALIA_LEVEL_2_PEER",
        "LALIA_PRE_SEGMENT_PEER",
    ] {
        barrier(&PathBuf::from(env::var_os(name).expect(name)));
    }
}

#[test]
fn local_evidence_without_a_profile_cannot_be_initialized_as_a_pair() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let member = Profile {
        binary: &binary,
        dir: root.path().to_owned(),
    };
    fs::create_dir(member.dir.join("network.local")).unwrap();
    refused(&member, "retired experimental build");
    fs::remove_dir(member.dir.join("network.local")).unwrap();
    fs::write(member.dir.join("profile.db-wal"), b"interrupted").unwrap();
    refused(&member, "SQLite local history");
}

#[cfg(target_os = "linux")]
#[test]
fn an_unpublished_generation_blocks_legacy_use_and_resumes_by_id() {
    use lalia::network_log::{
        ProfileLock,
        database::{Live, Scope},
    };
    use lalia_core::signed::SigningKey;
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [member] = chain(root.path(), &binary, ["fresh"]);
    let roster = pairing::roster(&member);
    let device = SigningKey::from_bytes(&pairing::secret(&member, "network.device"));
    let endpoint = iroh::SecretKey::from_bytes(&pairing::secret(&member, "identity")).public();
    let scope = Scope::member(&roster, *endpoint.as_bytes(), &device).unwrap();
    let id = Live::prepare(&ProfileLock::acquire(&member.dir).unwrap(), &scope, &roster).unwrap();
    refused(&member, "network use-sqlite");
    let stage = member
        .dir
        .join(format!("profile.install-{}", hex::encode(id)));
    let other = member
        .dir
        .join(format!("profile.install-{}", hex::encode([1; 32])));
    fs::create_dir(&other).unwrap();
    refused(&member, "Ambiguous SQLite staging");
    fs::remove_dir(&other).unwrap();
    fs::rename(&stage, &other).unwrap();
    let before = contents(&member.dir);
    assert!(
        !member
            .command()
            .args(["network", "use-sqlite"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(contents(&member.dir), before);
    fs::rename(other, &stage).unwrap();
    member.select_sqlite();
    assert!(!stage.exists());
    let profile: Value =
        serde_json::from_slice(&fs::read(member.dir.join("network.json")).unwrap()).unwrap();
    assert_eq!(profile["database_id"], json!(id));
}

#[cfg(target_os = "linux")]
#[test]
fn selection_never_reinitializes_used_or_ambiguous_storage() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [legacy] = chain(root.path(), &binary, ["member"]);
    thread::scope(|scope| {
        let mut peer = legacy.start(scope);
        peer.send(json!({"op":"submit","chat":SAFE,"id":"one","text":"already signed"}));
        peer.stop();
    });
    let before = contents(&legacy.dir);
    let attempt = legacy
        .command()
        .args(["network", "use-sqlite"])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    assert!(String::from_utf8_lossy(&attempt.stderr).contains("requires migration"));
    assert_eq!(contents(&legacy.dir), before);

    let [fresh] = chain(root.path(), &binary, ["fresh"]);
    let file = fresh.dir.join("network.note-copy");
    fs::write(&file, b"save").unwrap();
    let before = contents(&fresh.dir);
    let attempt = fresh
        .command()
        .args(["network", "use-sqlite"])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    assert_eq!(contents(&fresh.dir), before);
    fs::remove_file(file).unwrap();
    fresh.select_sqlite();
    for name in [
        "network.note-copy",
        "network.note-copy.partial",
        &format!("network.note-copy.{}", "a".repeat(64)),
    ] {
        let file = fresh.dir.join(name);
        fs::write(&file, b"save").unwrap();
        refused(&fresh, "conflicting local note storage");
        fs::remove_file(file).unwrap();
    }
    let marker = fresh.dir.join("network.json");
    let saved: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    fresh.select_sqlite();
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&marker).unwrap()).unwrap(),
        saved
    );
    for field in ["local_history", "database_id"] {
        let mut edited = saved.clone();
        edited.as_object_mut().unwrap().remove(field);
        fs::write(&marker, serde_json::to_vec(&edited).unwrap()).unwrap();
        refused(&fresh, "invalid or unsupported network history selection");
        edited[field] = Value::Null;
        fs::write(&marker, serde_json::to_vec(&edited).unwrap()).unwrap();
        refused(&fresh, "invalid type");
    }
    fs::write(&marker, serde_json::to_vec(&saved).unwrap()).unwrap();
    fs::write(fresh.dir.join("network.journal"), b"competing").unwrap();
    refused(&fresh, "inconsistent profile database");
}

#[cfg(target_os = "linux")]
#[test]
fn sharing_limits_are_local_and_survive_profile_changes_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [member] = chain(root.path(), &binary, ["member"]);
    member.select_sqlite();
    thread::scope(|scope| {
        let mut peer = member.start(scope);
        assert_eq!(peer.view["history_sharing_bytes"], 100_000_000);
        assert_eq!(peer.view["history_sharing_used"], 0);
        peer.send(json!({"op":"set_history_sharing","bytes":1_000_000_000}));
        peer.send(json!({"op":"set_self_name","name":"Changed"}));
        peer.stop();
        let mut peer = member.start(scope);
        assert_eq!(peer.view["history_sharing_bytes"], 1_000_000_000);
        peer.send(json!({"op":"set_history_sharing","bytes":0}));
        peer.stop();
        let unexpected = member.dir.join("network.copies/unknown");
        fs::write(&unexpected, b"preserve").unwrap();
        let mut peer = member.start(scope);
        assert_eq!(peer.view["history_sharing_bytes"], 0);
        assert!(
            peer.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("History sharing paused")
        );
        assert!(peer.view.get("history_sharing_used").is_none());
        assert!(peer.view.get("history_sharing_review").is_none());
        peer.send(json!({"op":"submit","chat":SAFE,"id":"safe","text":"still here","ts":null,"reply":null}));
        peer.send(json!({"op":"submit","chat":"#general","id":"general","text":"general works"}));
        peer.stop();
        assert_eq!(fs::read(&unexpected).unwrap(), b"preserve");
        fs::remove_file(unexpected).unwrap();
        let peer = member.start(scope);
        assert_eq!(peer.view["history_sharing_used"], 0);
        for text in ["still here", "general works"] {
            assert!(
                peer.view["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["text"] == text)
            );
        }
        peer.stop();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn selected_profiles_send_reopen_and_refuse_an_older_membership() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let original = root.path().join("before-invite");
    let [a, b] = chain_with(root.path(), &binary, ["Alice", "Bob"], |p| {
        p.select_sqlite();
        if p.dir.ends_with("Alice") {
            fs::copy(p.dir.join("network.json"), &original).unwrap();
        }
    });
    let texts = ["synthetic safe text", "synthetic general text"];
    let received = |s: &Value| {
        texts.iter().all(|text| {
            s["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["text"] == *text)
        })
    };
    thread::scope(|scope| {
        let mut writer = a.start(scope);
        let mut reader = b.start(scope);
        for (chat, text) in [SAFE, "#general"].into_iter().zip(texts) {
            writer.send(json!({"op":"submit","chat":chat,"id":chat,"text":text}));
        }
        reader.until(received);
        // Acknowledged rows must survive even without a clean close.
        drop(reader);
        writer.stop();
        for p in [&b, &a] {
            let peer = p.start(scope);
            assert!(received(&peer.view));
            peer.stop();
            for name in [
                "network.journal",
                "network.journal-b",
                "network.head",
                "network.direct-head",
                "network.direct-head.partial",
                "profile.db-wal",
            ] {
                assert!(!p.dir.join(name).exists());
            }
            let db = fs::read(p.dir.join("profile.db")).unwrap();
            assert!(!db.starts_with(b"SQLite format 3"));
            for text in texts {
                assert!(!db.windows(text.len()).any(|w| w == text.as_bytes()));
            }
        }
    });
    let file = a.dir.join("network.json");
    let current = fs::read(&file).unwrap();
    fs::copy(original, &file).unwrap();
    assert!(
        !a.command()
            .args(["network", "devices"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(&file, current).unwrap();
    a.network(&["devices"]);
    fs::remove_file(a.dir.join("profile.witness")).unwrap();
    refused(&a, "No such file");
}
