//! Rotate a stopped profile through the public CLI, including the windows
//! between publishing the private intent, signed directory, head and key.
use super::*;
use recovery::hidden;

const ROOT: &str = "network.root";
const PENDING: &str = "network.root.pending";

#[test]
fn friends_lists_only_directory_fields_and_opens_the_reviewed_profile() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, _, member], _) = network(root.path(), &binary);
    #[cfg(target_os = "linux")]
    owner.select_sqlite();
    let saved = |profile: &Profile| -> Value {
        serde_json::from_slice(&profile.network(&["friends"])).unwrap()
    };
    let here = endpoint(&owner).to_string();
    let there = endpoint(&member).to_string();
    let initial = saved(&owner);
    let network = initial["network_id"].as_str().unwrap();
    let account = initial["network_members"][&here].as_str().unwrap();
    let target = initial["network_members"][&there].as_str().unwrap();
    let args = ["open", network, &here, account];
    for i in 1..4 {
        let mut wrong = args;
        wrong[i] = target;
        reject(&owner, &wrong);
    }
    reject(&member, &args);
    thread::scope(|scope| {
        let mut command = owner.command();
        command
            .env("LALIA_RELAY", "direct")
            .arg("network")
            .args(args);
        let mut peer = owner.start_with(scope, command);
        reject(&owner, &["friends"]);
        assert_eq!(peer.view["network_members"], initial["network_members"]);
        submit(&mut peer, GENERAL, "one", "Not directory data");
        peer.send(json!({"op":"set_dm_block","account":target,"blocked":true}));
        let expected = json!({
            "network_id":peer.view["network_id"],
            "local_endpoint":here,
            "network_members":peer.view["network_members"],
            "network_names":peer.view["network_names"],
            "direct_messages":true,
            "blocked_accounts":[target],
        });
        peer.stop();
        assert_eq!(saved(&owner), expected);
    });
    let other = saved(&member);
    assert_eq!(other["network_names"][&here]["self_name"], "Avery");
    assert_eq!(other["blocked_accounts"], json!([]));
    fs::write(owner.dir.join("network.direct-head"), b"damaged").unwrap();
    let damaged = saved(&owner);
    assert_eq!(damaged["network_members"], initial["network_members"]);
    assert!(damaged.get("direct_messages").is_none());
    assert!(damaged.get("blocked_accounts").is_none());
}

#[test]
fn live_name_changes_reach_paired_devices_and_respect_private_labels() {
    use crate::ordinary::refused_offline;
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, paired, member], port) = network(root.path(), &binary);
    pair(&owner, &paired, port);
    let [id, other] = [&owner, &paired].map(|p| endpoint(p).to_string());
    member.network(&["label", &id, "Ｃhoir"]);
    let initial = roster(&owner);
    let writer = grant(&initial, &owner);
    let rename = json!({"op":"set_self_name","name":"Jose\u{301} Lee"});
    thread::scope(|scope| {
        let mut b = paired.start(scope);
        assert!(b.view.get("can_set_self_name").is_none());
        assert!(refused_offline(&mut b, rename.clone()).contains("account root"));
        b.stop();
        let mut a = owner.start(scope);
        assert_eq!(a.view["can_set_self_name"], true);
        for invalid in [
            json!({"op":"set_self_name","name":"A  B"}),
            json!({"op":"set_self_name","name":"Sam","account":other}),
        ] {
            assert!(!refused_offline(&mut a, invalid).is_empty());
        }
        assert_eq!(roster(&owner).tip(), initial.tip());
        let mut posts = vec![submit(&mut a, GENERAL, "one", "Before")];
        let mut b = paired.start(scope);
        let mut c = member.start(scope);
        delivered(&mut b, &posts);
        delivered(&mut c, &posts);
        let members = a.view["network_members"].clone();
        a.send(rename);
        assert_eq!(a.view["self_name_set"], "Jose\u{301} Lee");
        assert_eq!(a.view["network_members"], members);
        let renamed = roster(&owner);
        assert_eq!(renamed.tip(), initial.tip());
        assert_eq!(renamed.history_frontier(), initial.history_frontier());
        assert_eq!(grant(&renamed, &owner), writer);
        a.send(json!({"op":"set_self_name","name":"José Lee"}));
        assert_eq!(roster(&owner).tip(), renamed.tip());
        for endpoint in [&id, &other] {
            assert_eq!(a.view["network_names"][endpoint]["self_name"], "José Lee");
            assert_eq!(
                a.view["network_names"][endpoint]["collision_key"],
                "josé lee"
            );
            b.until(|s| s["network_names"][endpoint]["self_name"] == "José Lee");
        }
        posts.push(submit(&mut a, GENERAL, "two", "After"));
        assert!(a.view.get("self_name_set").is_none());
        delivered(&mut b, &posts);
        delivered(&mut c, &posts);
        for endpoint in [&id, &other] {
            let label = &c.view["network_names"][endpoint];
            assert_eq!(label["local_label"], "Ｃhoir");
            assert_eq!(label["collision_key"], "choir");
            assert!(label.get("self_name").is_none());
        }
        delivered(&mut a, &posts);
        a.stop();
        b.stop();
        c.stop();
        member.network(&["unlabel", &id]);
        let unmasked = member.start(scope);
        assert_eq!(unmasked.view["network_names"][&id]["self_name"], "José Lee");
        unmasked.stop();
        let reopened = owner.start(scope);
        assert_eq!(reopened.view["network_names"][&id]["self_name"], "José Lee");
        history(&reopened, &posts);
        reopened.stop();
    });
}

#[test]
fn repeated_renames_keep_one_signed_value_and_leave_the_journal_alone() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, _, _], _) = network(root.path(), &binary);
    let id = endpoint(&owner).to_string();
    let path = owner.dir.join("network.json");
    let snapshot = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    let initial = snapshot();
    let journal = || {
        ["network.head", "network.journal", "network.journal-b"]
            .map(|file| fs::read(owner.dir.join(file)).ok())
    };
    thread::scope(|scope| {
        for round in 0..2 {
            let mut a = owner.start(scope);
            if round > 0 {
                assert_eq!(a.view["network_names"][&id]["self_name"], "South");
            }
            let before = journal();
            for name in ["North", "South"].into_iter().cycle().take(32) {
                a.send(json!({"op":"set_self_name", "name":name}));
                assert_eq!(a.view["network_names"][&id]["self_name"], name);
            }
            assert_eq!(journal(), before);
            let saved = snapshot();
            assert_eq!(saved["directory"], initial["directory"]);
            assert_eq!(saved["names"].as_array().unwrap().len(), 1);
            let view = roster(&owner);
            let wire = hex::decode(saved["names"][0][1].as_str().unwrap()).unwrap();
            let name = view
                .verify_account_name(grant(&view, &owner).account, &wire)
                .unwrap();
            assert_eq!(name.counter(), 32 * (round + 1));
            assert_eq!(name.name(), "South");
            a.send(json!({"op":"set_self_name","name":"South"}));
            assert_eq!(snapshot(), saved);
            a.stop();
        }
    });
    assert!(
        String::from_utf8(owner.network(&["members"]))
            .unwrap()
            .contains("calls themselves \"South\"")
    );
    let mut damaged = snapshot();
    damaged["names"][0][1] = "00".into();
    fs::write(&path, serde_json::to_vec(&damaged).unwrap()).unwrap();
    reject(&owner, &["rotate-root"]);
    assert_eq!(snapshot(), damaged);
}

#[track_caller]
fn rotate(profile: &Profile) {
    let result = profile
        .command()
        .args(["network", "rotate-root"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(result.stdout.is_empty() && result.stderr.is_empty());
    assert!(!profile.dir.join(PENDING).try_exists().unwrap());
}

#[test]
fn rotation_preserves_names_history_and_founder_authority() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, paired, member], port) = network(root.path(), &binary);
    let initial = roster(&owner);
    let writer = grant(&initial, &owner);
    let account = writer.account;
    let stable = hex::encode(initial.stable_account(&account).unwrap());
    let old = secret(&owner, ROOT);
    let id = endpoint(&owner).to_string();
    member.network(&["label", &id, "Choir"]);
    thread::scope(|scope| {
        let mut a = owner.start(scope);
        reject(&owner, &["rotate-root"]);
        a.send(json!({"op":"set_self_name","name":"New host"}));
        a.send(json!({"op":"set_self_name","name":"Workshop host"}));
        let mut posts = vec![
            submit(&mut a, GENERAL, "1", "Before rotation"),
            submit(&mut a, SAFE, "2", "Also before"),
        ];
        a.stop();
        rotate(&owner);
        let next = secret(&owner, ROOT);
        assert!(old != next);
        let rotated = roster(&owner);
        assert_eq!(rotated.pin(), initial.pin());
        assert_eq!(grant(&rotated, &owner), writer);
        assert_eq!(
            rotated.history_generations(&account),
            initial.history_generations(&account)
        );
        let public = SigningKey::from_bytes(&next).verifying_key().to_bytes();
        assert_eq!(rotated.account_root(&account), Some(public));
        let directory = fs::read(owner.dir.join("network.json")).unwrap();
        let saved: Value = serde_json::from_slice(&directory).unwrap();
        let bytes = hex::decode(saved["names"][0][1].as_str().unwrap()).unwrap();
        let carried = rotated.verify_account_name(account, &bytes).unwrap();
        assert_eq!(carried.counter(), 1);
        assert_eq!(carried.name(), "Workshop host");
        assert!(initial.verify_account_name(account, &bytes).is_err());
        hidden(&directory, &old);
        hidden(&directory, &next);

        pair(&owner, &paired, port);
        reject(&paired, &["rotate-root"]);
        let other = endpoint(&paired).to_string();
        let mut a = owner.start(scope);
        let mut b = member.start(scope);
        delivered(&mut b, &posts);
        delivered(&mut a, &posts);
        b.until(|s| s["network_names"][&other].is_object());
        for endpoint in [&id, &other] {
            let name = &a.view["network_names"][endpoint];
            assert_eq!(name["self_name"], "Workshop host");
            assert_eq!(name["account"], stable);
            let label = &b.view["network_names"][endpoint];
            assert_eq!(label["local_label"], "Choir");
            assert_eq!(label["account"], stable);
        }
        posts.push(submit(&mut a, GENERAL, "3", "After rotation"));
        delivered(&mut b, &posts);
        delivered(&mut a, &posts);
        a.stop();
        b.stop();
        assert_eq!(roster(&member).account_root(&account), Some(public));

        owner.network(&["revoke-device", &other]);
        let target = endpoint(&member).to_string();
        owner.network(&["trust", &target]);
        owner.network(&["withdraw-trust", &target]);
        owner.network(&["enable-files"]);
        let view = roster(&owner);
        assert!(view.general_files());
        assert!(view.active(endpoint(&paired).as_bytes()).is_none());
        assert_eq!(view.history_generations(&account).len(), 2);
        let a = owner.start(scope);
        history(&a, &posts);
        a.stop();
    });
}

#[test]
fn interrupted_rotation_pins_exactly_one_change_before_installing_the_root() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, _, _], _) = network(root.path(), &binary);
    let before = roster(&owner);
    let account = grant(&before, &owner).account;
    let old = secret(&owner, ROOT);
    let profile = owner.dir.join("network.json");
    let original = fs::read(&profile).unwrap();
    let pending = owner.dir.join(PENDING);
    let saved = root.path().join("saved");

    // An unexpected directory in the inactive journal slot prevents
    // checkpoint cleanup after the profile rename but before pinning.
    let blocker = owner.dir.join("network.journal-b");
    fs::create_dir(&blocker).unwrap();
    let failed = owner
        .command()
        .args(["network", "rotate-root"])
        .output()
        .unwrap();
    assert!(!failed.status.success() && failed.stdout.is_empty());
    let published = roster(&owner);
    let public = published.account_root(&account).unwrap();
    assert_ne!(before.account_root(&account), Some(public));
    assert!(secret(&owner, ROOT) == old);
    fs::copy(&pending, &saved).unwrap();
    reject(&owner, &["pair-offer"]);
    reject(&owner, &["enable-files"]);

    // Simulate stopping one rename earlier, with just the private intent.
    // A damaged intent cannot authorize another key, even with a valid root.
    fs::write(&profile, &original).unwrap();
    let mut damaged = fs::read(&pending).unwrap();
    damaged[0] ^= 1;
    fs::write(&pending, damaged).unwrap();
    reject(&owner, &["rotate-root"]);
    assert_eq!(fs::read(&profile).unwrap(), original);
    fs::copy(&saved, &pending).unwrap();
    reject(&owner, &["rotate-root"]);
    assert_eq!(roster(&owner).tip(), published.tip());
    assert!(secret(&owner, ROOT) == old);

    fs::remove_dir(blocker).unwrap();
    rotate(&owner);
    let next = secret(&owner, ROOT);
    hidden(&failed.stderr, &old);
    hidden(&failed.stderr, &next);
    assert_eq!(
        SigningKey::from_bytes(&next).verifying_key().to_bytes(),
        public
    );
    assert_eq!(roster(&owner).tip(), published.tip());
    // Prove the retry pinned the published control, not just the secret.
    let committed = fs::read(&profile).unwrap();
    fs::write(&profile, &original).unwrap();
    reject(&owner, &["members"]);
    fs::write(&profile, &committed).unwrap();

    // The head can also be durable while the root rename is outstanding.
    fs::copy(&saved, &pending).unwrap();
    fs::write(owner.dir.join(ROOT), old).unwrap();
    rotate(&owner);
    assert!(secret(&owner, ROOT) == next);
    assert_eq!(roster(&owner).tip(), published.tip());

    // A crash after installing the new key but before deleting the intent
    // only needs cleanup. A later rotation must never reuse that intent.
    fs::copy(&saved, &pending).unwrap();
    rotate(&owner);
    assert_eq!(roster(&owner).tip(), published.tip());
    fs::write(owner.dir.join(ROOT), old).unwrap();
    for op in ["rotate-root", "pair-offer", "enable-files"] {
        reject(&owner, &[op]);
    }
    assert_eq!(fs::read(&profile).unwrap(), committed);
    fs::write(owner.dir.join(ROOT), next).unwrap();
    rotate(&owner);
    let latest = roster(&owner);
    assert_ne!(latest.account_root(&account), Some(public));
    fs::copy(saved, pending).unwrap();
    reject(&owner, &["rotate-root"]);
    assert_eq!(roster(&owner).tip(), latest.tip());
}
