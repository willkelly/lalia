//! Retired operator stores must remain intact, never become member profiles.
use super::*;
use local_history::{contents, refused};

#[test]
fn operator_evidence_alone_prevents_initialization() {
    let binary = current_peer();
    for name in [
        "holder.key",
        "holder.json",
        "holder.courier",
        "inventory",
        "objects",
    ] {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile {
            binary: &binary,
            dir: root.path().to_owned(),
        };
        let path = profile.dir.join(name);
        if matches!(name, "holder.key" | "holder.json") {
            fs::write(&path, b"retained").unwrap();
        } else {
            fs::create_dir(&path).unwrap();
            fs::write(path.join("copy"), b"retained").unwrap();
        }
        refused(
            &profile,
            &format!("Found {name} from a retired experimental build"),
        );
        let before = contents(&profile.dir);
        let out = profile
            .command()
            .args(["network", "disable-holder", &hex::encode([42; 32])])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Keep this directory"));
        assert_eq!(contents(&profile.dir), before);
        #[cfg(unix)]
        {
            fs::rename(&path, profile.dir.join("saved")).unwrap();
            std::os::unix::fs::symlink("missing", &path).unwrap();
            let out = profile.command().arg("setup").output().unwrap();
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains("retired experimental build"));
            assert!(path.is_symlink());
            assert!(!profile.dir.join("identity").exists());
        }
    }
}

#[test]
fn offline_opt_out_follows_selection_even_during_staging_or_damage() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [profile] = chain(root.path(), &binary, ["member"]);
    let contacts = profile.dir.join(lalia::network_log::LEGACY_CONTACTS);
    fs::create_dir(&contacts).unwrap();
    let key = hex::encode([42; 32]);
    let choice = contacts.join(&key);
    let marker = profile.dir.join("network.json");
    let legacy = fs::read(&marker).unwrap();
    let disable = ["disable-holder", &key];
    for kind in ["sqlite", "unknown"] {
        fs::write(
            &marker,
            json!({"local_history":kind,"database_id":vec![3;32]}).to_string(),
        )
        .unwrap();
        fs::write(&choice, b"choice").unwrap();
        let before = contents(&profile.dir);
        let out = profile
            .command()
            .arg("network")
            .args(disable)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Opt-out was not saved"));
        assert_eq!(contents(&profile.dir), before);
    }
    fs::write(&marker, legacy).unwrap();
    for name in ["profile.db", "profile.witness", "network.local"] {
        let other = profile.dir.join(name);
        fs::write(&other, b"staging").unwrap();
        fs::write(&choice, b"choice").unwrap();
        profile.network(&disable);
        assert!(!choice.exists());
        assert_eq!(fs::read(&other).unwrap(), b"staging");
        fs::remove_file(other).unwrap();
    }
    fs::remove_file(profile.dir.join("network.root")).unwrap();
    fs::write(&marker, b"{broken").unwrap();
    fs::write(&choice, b"choice").unwrap();
    profile.network(&disable);
    assert!(!choice.exists());
}

#[test]
#[ignore = "requires a pre-retirement peer with the old operator commands"]
fn upgrade_preserves_confirmed_custody_and_reader_pins_without_a_live_lane() {
    let old = PathBuf::from(env::var_os("LALIA_PRE_RETIREMENT_PEER").unwrap());
    let binary = current_peer();
    let root = tempfile::tempdir().unwrap();
    let [mut member] = chain(root.path(), &old, ["writer"]);
    let mut storage = Profile {
        binary: &old,
        dir: root.path().join("holder"),
    };
    let run = |p: &Profile, args: &[&str]| -> Value {
        let result = p.command().args(args).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice(&result.stdout).unwrap()
    };
    let public = root.path().join("directory");
    let public = public.to_str().unwrap();
    let card = root.path().join("card");
    let card = card.to_str().unwrap();
    let addr = peer_socket().local_addr().unwrap().to_string();
    fs::write(public, member.network(&["holder-directory"])).unwrap();
    let contact = run(&storage, &["holder", "create", public, &addr, "1048576"]);
    let key = contact["endpoint"].as_str().unwrap();
    fs::write(card, contact.to_string()).unwrap();
    let review = || run(&member, &["network", "review-holder", card]);
    member.network(&["grant-holder", review()["tip"].as_str().unwrap(), key]);
    fs::write(public, member.network(&["holder-directory"])).unwrap();
    let status = run(&storage, &["holder", "merge", public]);
    run(
        &storage,
        &["holder", "allow", status["members"][0].as_str().unwrap()],
    );
    let choice = review();
    let tip = choice["tip"].as_str().unwrap();
    member.network(&[
        "enable-holder",
        tip,
        card,
        choice["digest"].as_str().unwrap(),
    ]);
    thread::scope(|scope| {
        let mut cmd = storage.command();
        cmd.args(["holder", "serve"]);
        let server = Peer::spawn(scope, cmd);
        let ready: Value = serde_json::from_str(&server.updates.recv().unwrap()).unwrap();
        assert_eq!(ready["ready"], key);
        let mut peer = member.start(scope);
        peer.send(json!({"op":"submit","chat":"#general","id":"post","text":"synthetic"}));
        peer.until(|v| v["rows"][0]["blind_storage"] == "stored");
        peer.stop();
        drop(server);
    });
    member.binary = &binary;
    storage.binary = &binary;
    let inventory = member.dir.join("network.inventory");
    let pins = contents(&inventory);
    assert!(!pins.is_empty());
    let existing = contents(&storage.dir);
    refused(&storage, "retired experimental build");
    let before = contents(&member.dir);
    for args in [
        &["holder-directory"][..],
        &["review-holder", card],
        &["grant-holder", tip, key],
        &[
            "enable-holder",
            tip,
            card,
            choice["digest"].as_str().unwrap(),
        ],
    ] {
        let result = member.command().arg("network").args(args).output().unwrap();
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{args:?}"
        );
        assert_eq!(contents(&member.dir), before);
    }
    thread::scope(|scope| {
        let peer = member.start(scope);
        assert_eq!(peer.view["rows"][0]["text"], "synthetic");
        assert_eq!(peer.view["rows"][0]["status"], "queued");
        assert!(peer.view.get("blind_holders").is_none());
        assert!(peer.view["rows"][0].get("blind_storage").is_none());
        peer.stop();
    });
    member.network(&["disable-holder", key]);
    member.network(&["retire-holder", tip, key]);
    assert_eq!(contents(&inventory), pins);
    assert_eq!(contents(&storage.dir), existing);
}
