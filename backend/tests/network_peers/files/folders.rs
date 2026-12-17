//! A live General folder publishes a reviewed listing, not a path to reread.
use super::*;

fn folder(mut action: Value) -> Value {
    if action.get("chat").is_none() {
        action["chat"] = GENERAL.into();
    }
    json!({"op":"folder","action":action})
}

#[track_caller]
fn reject(peer: &mut Peer, action: Value) {
    use std::time::{Duration, Instant};

    let mut command = folder(action);
    peer.seq += 1;
    command["seq"] = peer.seq.into();
    writeln!(peer.child.stdin.as_mut().unwrap(), "{command}").unwrap();
    // Peer::until accepts only file and network-wide errors.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let line = peer
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        peer.view = serde_json::from_str(&line).unwrap();
        if !peer.view["seq"].is_null() {
            break;
        }
        assert!(peer.view["error"].is_null(), "{}", peer.view);
    }
    assert_eq!(peer.view["seq"], peer.seq);
    assert!(peer.view["error"].is_string(), "accepted {command}");
    assert!(peer.view["error_kind"].is_string(), "{}", peer.view);
}

fn id(value: &Value) -> String {
    let id = value.as_str().unwrap();
    assert_eq!(hex::decode(id).unwrap().len(), 32);
    id.to_owned()
}

#[track_caller]
fn private(peer: &Peer, names: &[&str]) {
    let snapshot = peer.view.to_string();
    for name in ["private-folder"].into_iter().chain(names.iter().copied()) {
        assert!(!snapshot.contains(name), "leaked {name}");
    }
}

fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_string()
}

fn choose(a: &mut Peer, path: &Path) {
    a.send(folder(json!({"op":"choose","path":path})));
    assert_eq!(a.view["folders"]["busy"], true);
    a.until(|s| s["folders"]["busy"] == false);
    assert!(a.view["seq"].is_null());
    assert!(a.view["folders"]["problem"].is_null());
    assert!(a.view["folders"]["review"].is_object());
    assert_eq!(a.view["folders"]["shares"], json!([]));
}

// Observe a later General post on the other process before checking privacy.
fn barrier(a: &mut Peer, b: &mut Peer) {
    a.send(json!({"op":"submit","chat":GENERAL,"id":"check","text":"Checking the link"}));
    b.until(|s| {
        assert!(s["folders"]["review"].is_null());
        s["rows"][0]["text"] == "Checking the link"
    });
}

fn share(view: &Value) -> &Value {
    &view["folders"]["shares"][0]
}

fn listed(b: &mut Peer, revision: &str) {
    b.until(|s| {
        let listing = share(s);
        listing["revision"] == revision
            && listing["status"] == "listed"
            && listing["online"] == true
    });
}

fn unlisted(peer: &Peer) {
    let folders = &peer.view["folders"];
    assert_eq!(folders["shares"], json!([]));
    assert!(folders["page"].is_null());
    assert!(folders["review"].is_null());
}

#[test]
fn only_the_original_channel_can_publish_a_review_to_the_network() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = super::super::chain(root.path(), &binary, ["alice", "bob"]);
    let dir = root.path().join("Rehearsal");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("score"), b"verse").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let [first, other] = ["one", "two"].map(|id| {
            a.send(json!({"op":"create_channel","id":id,"name":"Studio"}));
            a.view["created_channel"].as_str().unwrap().to_owned()
        });
        b.until(|s| {
            s["folders"]["connected"] == 1 && s["file_offer_chats"].as_array().unwrap().len() == 3
        });
        assert_eq!(a.view["folders"]["public_channels"], true);
        for chat in [
            SAFE,
            &format!("@{}", "0".repeat(64)),
            &format!("#native-{}", "0".repeat(64)),
        ] {
            reject(&mut a, json!({"op":"choose","chat":chat,"path":dir}));
        }
        a.send(folder(json!({"op":"choose","chat":first,"path":dir})));
        a.until(|s| s["folders"]["busy"] == false);
        assert_eq!(a.view["folders"]["review_chat"], first);
        let review = id(&a.view["folders"]["review"]["id"]);
        for chat in [GENERAL, &other] {
            reject(&mut a, json!({"op":"confirm","chat":chat,"id":review}));
        }
        barrier(&mut a, &mut b);
        private(&b, &["Rehearsal", "score"]);
        unlisted(&b);
        a.send(folder(json!({"op":"confirm","chat":first,"id":review})));
        assert!(a.view["folders"]["review_chat"].is_null());
        let revision = id(&share(&a.view)["revision"]);
        let sender = id(&a.view["local_endpoint"]);
        listed(&mut b, &revision);
        let entries = page(&mut b, &sender, &revision, 0);
        let mut action = browse(&sender, &revision, 0);
        action["chat"] = json!(other);
        b.send(folder(action));
        assert_eq!(b.view["folders"]["page"]["entries"], json!(entries));
        assert_eq!(b.view["folders"]["shares"].as_array().unwrap().len(), 1);
        a.send(folder(
            json!({"op":"stop","chat":other,"revision":revision}),
        ));
        b.until(|s| s["folders"]["shares"] == json!([]));
        unlisted(&b);
        a.stop();
        b.stop();
    });
}

#[test]
#[ignore = "requires LALIA_PRE_REACTION_PEER from before the folder grant"]
fn a_live_permission_upgrade_enables_both_subscription_directions() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let older = std::path::PathBuf::from(std::env::var_os("LALIA_PRE_REACTION_PEER").unwrap());
    let ([mut alice, mut bob, _], _, _) = network(root.path(), &older);
    alice.binary = &binary;
    bob.binary = &binary;
    let dir = root.path().join("Durable");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("data"), b"hello").unwrap();
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        assert!(b.view["folders"].is_null());
        reject(&mut b, json!({"op":"choose","path":dir}));
        alice.network(&["enable-folders"]);
        let mut a = alice.start(scope);
        a.until(|s| s["folders"]["connected"] == 1);
        b.until(|s| s["folders"]["connected"] == 1);
        choose(&mut b, &dir);
        let revision = publish(&mut b, &mut a);
        b.send(folder(json!({"op":"stop","revision":revision})));
        a.until(|s| s["folders"]["shares"] == json!([]));
        choose(&mut a, &dir);
        publish(&mut a, &mut b);
        a.stop();
        b.stop();
    });
}

#[track_caller]
fn publish(a: &mut Peer, b: &mut Peer) -> String {
    let review = a.view["folders"]["review"].clone();
    let sender = a.view["local_endpoint"].clone();
    a.send(folder(json!({"op":"confirm","id":id(&review["id"])})));
    assert!(a.view["folders"]["review"].is_null());
    let revision = id(&share(&a.view)["revision"]);
    listed(b, &revision);
    for peer in [a, b] {
        let listing = share(&peer.view);
        assert_eq!(listing["sender"], sender);
        assert_eq!(listing["status"], "listed");
        for field in ["name", "count", "bytes"] {
            assert_eq!(listing[field], review[field]);
        }
    }
    revision
}

fn browse(sender: &str, revision: &str, offset: usize) -> Value {
    json!({"op":"browse","sender":sender,"revision":revision,"offset":offset})
}

fn card<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == id)
        .unwrap()
}

fn page(b: &mut Peer, sender: &str, revision: &str, offset: usize) -> Vec<Value> {
    b.send(folder(browse(sender, revision, offset)));
    let page = &b.view["folders"]["page"];
    assert_eq!(page["sender"], sender);
    assert_eq!(page["revision"], revision);
    assert_eq!(page["offset"], offset);
    assert_eq!(page["total"], share(&b.view)["count"]);
    let entries = page["entries"].as_array().unwrap();
    for entry in entries {
        let f = card(&b.view, &id(&entry["id"]));
        assert_eq!(f["folder"], true);
        assert!(f["post_id"].is_null());
        assert_eq!(f["chat"], GENERAL);
        assert_eq!(f["sender"], sender);
        assert_eq!(
            f["filename"],
            entry["path"].as_str().unwrap().rsplit('/').next().unwrap()
        );
        assert_eq!(f["blob"]["size"], entry["size"]);
    }
    entries.clone()
}

fn download(sender: &str, id: &str) -> Value {
    json!({"op":"download","chat":GENERAL,"sender":sender,"id":id})
}

#[track_caller]
fn current_with_removed(b: &mut Peer, expected: &[(&str, bool)]) {
    b.until(|s| {
        let folders = &s["folders"];
        assert!(folders["problem"].is_null(), "{folders}");
        let follow = &folders["follows"][0];
        follow["status"] == "current"
            && follow["removed"].as_array().is_some_and(|removed| {
                removed.len() == expected.len()
                    && expected.iter().all(|(path, available)| {
                        removed.contains(&json!({"path":path,"available":available}))
                    })
            })
    });
}

#[test]
fn follow_only_a_subtree_across_restart_and_keep_local_edits() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("Photos");
    let dest = root.path().join("Received");
    fs::create_dir_all(dir.join("Selected/Day")).unwrap();
    fs::create_dir_all(dir.join("Selected too")).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(dir.join("Selected/Day/A"), b"first").unwrap();
    fs::write(dir.join("Selected too/B"), b"other").unwrap();
    fs::write(dir.join("banner"), b"notice").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].clone();
        choose(&mut a, &dir);
        let review = id(&a.view["folders"]["review"]["id"]);
        a.send(folder(
            json!({"op":"confirm","id":review,"auto_publish":true}),
        ));
        assert_eq!(a.view["folders"]["auto_publish"], true);
        let revision = id(&share(&a.view)["revision"]);
        listed(&mut b, &revision);
        assert_eq!(share(&b.view)["auto_publish"], true);
        b.send(folder(json!({"op":"destination","path":dest})));
        assert!(b.view["folders"]["free_bytes"].as_u64().unwrap() > 0);
        assert!(b.view["file_free_bytes"].as_u64().unwrap() > 0);
        b.send(folder(
            json!({"op":"browse","sender":sender,"revision":revision,"prefix":"","offset":0}),
        ));
        let page = &b.view["folders"]["page"];
        assert_eq!(page["total"], 3);
        assert_eq!(
            page["entries"][0],
            json!({"path":"Selected","size":5,"directory":true,"count":1})
        );
        assert_eq!(page["entries"][2]["path"], "banner");
        let follow = |prefix: &str| json!({"op":"follow","prefix":prefix,"sender":sender,"revision":revision});
        for invalid in [
            "Sel",
            "Selected/Day/A",
            "../Selected",
            "/Selected",
            "Selected/",
        ] {
            reject(&mut b, follow(invalid));
        }
        b.send(folder(follow("Selected")));
        current_with_removed(&mut b, &[]);
        let file = dest.join("Selected/Day/A");
        assert_eq!(fs::read(&file).unwrap(), b"first");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        b.stop();
        // Simulate an absent volume with an empty mount point at the
        // original path. Never turn it into a mass local deletion.
        let selected = dest.join("Selected");
        let detached = dest.join("detached");
        fs::rename(&selected, &detached).unwrap();
        fs::create_dir(&selected).unwrap();
        let mut b = bob.start(scope);
        b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
        assert_eq!(b.view["folders"]["follows"][0]["removed"], json!([]));
        assert!(
            b.view["folders"]["problem"]
                .as_str()
                .unwrap()
                .contains("original destination folder")
        );
        fs::remove_dir(&selected).unwrap();
        fs::rename(&detached, &selected).unwrap();
        let retry =
            |rev: &Value| json!({"op":"retry","sender":sender,"revision":rev,"prefix":"Selected"});
        b.send(folder(retry(&json!(revision))));
        current_with_removed(&mut b, &[]);
        assert_eq!(fs::read(&file).unwrap(), b"first");
        b.stop();
        let history = dest.join("Selected/.lalia-backups");
        std::os::unix::fs::symlink("/proc/self", &history).unwrap();
        fs::write(dir.join("Selected/Day/A"), b"updated").unwrap();
        a.until(|s| share(s)["revision"] != revision && !share(s).is_null());
        let mut b = bob.start(scope);
        b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
        assert_eq!(b.view["folders"]["can_retry"], true);
        assert!(
            b.view["folders"]["problem"]
                .as_str()
                .unwrap()
                .contains("same filesystem")
        );
        assert_eq!(fs::read(&file).unwrap(), b"first");
        fs::remove_file(&history).unwrap();
        std::os::unix::fs::symlink("missing", &history).unwrap();
        b.send(folder(retry(&share(&b.view)["revision"])));
        b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
        assert!(
            b.view["folders"]["problem"]
                .as_str()
                .unwrap()
                .contains("existing directories")
        );
        assert!(history.is_symlink() && !history.exists());
        assert_eq!(fs::read(&file).unwrap(), b"first");
        fs::remove_file(&history).unwrap();
        b.send(folder(retry(&share(&b.view)["revision"])));
        current_with_removed(&mut b, &[]);
        assert_eq!(b.view["folders"]["destination"], json!(dest));
        assert_eq!(fs::read(&file).unwrap(), b"updated");
        fs::write(&file, b"local edit").unwrap();
        fs::write(dir.join("Selected/Day/A"), b"new remote edit").unwrap();
        b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
        assert_eq!(fs::read(&file).unwrap(), b"local edit");
        let latest = share(&b.view)["revision"].clone();
        reject(
            &mut b,
            json!({"op":"check","sender":sender,"revision":latest,"prefix":"Selected"}),
        );
        reject(&mut b, retry(&json!(revision)));
        b.send(folder(retry(&latest)));
        b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
        let kept = dest.join("my edits");
        fs::rename(&file, &kept).unwrap();
        b.send(folder(retry(&latest)));
        current_with_removed(&mut b, &[("Day/A", true)]);
        assert!(!file.exists());
        reject(&mut b, retry(&latest));
        b.send(folder(json!({
            "op":"restore","sender":sender,"revision":latest,"prefix":"Selected","path":"Day/A"
        })));
        current_with_removed(&mut b, &[]);
        assert_eq!(fs::read(&file).unwrap(), b"new remote edit");
        a.stop();
        b.until(|s| s["folders"]["follows"][0]["status"] == "waiting");
        unlisted(&b);
        b.send(folder(
            json!({"op":"unfollow","sender":sender,"name":"Photos","prefix":"Selected"}),
        ));
        assert_eq!(b.view["folders"]["follows"], json!([]));
        b.stop();
        assert_eq!(fs::read(kept).unwrap(), b"local edit");
        assert_eq!(fs::read(file).unwrap(), b"new remote edit");
    });
}

#[test]
fn rebind_confirms_only_the_offered_destination_and_preserves_sync_choices() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("Photos");
    let source = dir.join("Selected");
    let dest = root.path().join("Received");
    let local = dest.join("Selected");
    let original = dest.join("original");
    fs::create_dir_all(source.join("Day")).unwrap();
    fs::create_dir_all(source.join("Night")).unwrap();
    fs::create_dir(&dest).unwrap();
    for name in ["A", "removed", "Day/B", "Night/C"] {
        fs::write(source.join(name), name).unwrap();
    }
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].clone();
        let action = |op: &str, revision: &str| json!({"op":op,"sender":sender,"revision":revision,"prefix":"Selected"});
        let rebind = |revision: &str, replacement: &str| {
            let mut command = action("rebind", revision);
            command["replacement"] = replacement.into();
            command
        };
        let candidate = |b: &mut Peer, empty: bool| {
            b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
            let follow = &b.view["folders"]["follows"][0];
            assert_eq!(follow["replacement_empty"], empty);
            id(&follow["replacement"])
        };
        let update = |a: &mut Peer, path: &str, contents: &str| {
            let before = id(&share(&a.view)["revision"]);
            let staged = root.path().join("staged");
            fs::write(&staged, contents).unwrap();
            fs::rename(staged, source.join(path)).unwrap();
            a.until(|s| !share(s).is_null() && share(s)["revision"] != before);
            id(&share(&a.view)["revision"])
        };
        choose(&mut a, &dir);
        let first = publish(&mut a, &mut b);
        a.send(folder(
            json!({"op":"auto_publish","revision":first,"enabled":true}),
        ));
        b.send(folder(json!({"op":"destination","path":dest})));
        b.send(folder(action("follow", &first)));
        current_with_removed(&mut b, &[]);
        fs::remove_file(local.join("removed")).unwrap();
        fs::remove_dir_all(local.join("Day")).unwrap();
        b.send(folder(action("check", &first)));
        let removed = [("removed", true), ("Day/B", true)];
        current_with_removed(&mut b, &removed);
        b.stop();

        fs::rename(&local, &original).unwrap();
        let replace = || {
            fs::create_dir_all(local.join("Day")).unwrap();
            fs::copy(original.join("A"), local.join("A")).unwrap();
        };
        replace();
        let latest = update(&mut a, "A", "updated");
        let mut b = bob.start(scope);
        listed(&mut b, &latest);
        let offered = candidate(&mut b, false);

        // The path and contents still match the prompt, but the directory does not.
        let unconfirmed = dest.join("unconfirmed");
        fs::rename(&local, &unconfirmed).unwrap();
        replace();
        reject(&mut b, rebind(&latest, &offered));
        assert_eq!(b.view["error_kind"], "stale_folder");
        assert!(b.view["folders"]["follows"][0]["replacement"].is_null());
        b.send(folder(action("retry", &latest)));
        let replacement = candidate(&mut b, false);
        assert_ne!(replacement, offered);
        reject(&mut b, action("rebind", &latest));
        reject(&mut b, rebind(&latest, &offered));
        reject(&mut b, rebind(&first, &replacement));
        for copy in [&unconfirmed, &local] {
            assert_eq!(fs::read(copy.join("A")).unwrap(), b"A");
            assert_eq!(fs::read_dir(copy).unwrap().count(), 2);
        }

        // Even a match for the old volume's digest is not ours to overwrite.
        b.send(folder(rebind(&latest, &replacement)));
        b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
        assert!(
            b.view["folders"]["problem"]
                .as_str()
                .unwrap()
                .contains("\u{2068}A\u{2069}")
        );
        assert!(b.view["folders"]["follows"][0]["replacement"].is_null());
        assert_eq!(fs::read(local.join("A")).unwrap(), b"A");
        fs::write(local.join("A"), b"mine").unwrap();
        b.send(folder(action("retry", &latest)));
        b.until(|s| s["folders"]["follows"][0]["status"] == "failed");
        assert_eq!(fs::read(local.join("A")).unwrap(), b"mine");
        let kept = dest.join("my edits");
        fs::rename(local.join("A"), &kept).unwrap();
        b.send(folder(action("retry", &latest)));
        current_with_removed(&mut b, &removed);
        assert_eq!(fs::read(local.join("A")).unwrap(), b"updated");
        assert_eq!(fs::read(local.join("Night/C")).unwrap(), b"Night/C");
        assert!(b.view["folders"]["follows"][0]["replacement"].is_null());
        reject(&mut b, rebind(&latest, &replacement));
        b.stop();

        // After restart even the original directory needs fresh consent.
        let confirmed = dest.join("confirmed");
        fs::rename(&local, &confirmed).unwrap();
        fs::rename(&original, &local).unwrap();
        let mut b = bob.start(scope);
        candidate(&mut b, false);
        assert_eq!(fs::read(local.join("A")).unwrap(), b"A");
        fs::rename(&local, &original).unwrap();
        fs::rename(&confirmed, &local).unwrap();
        b.send(folder(action("retry", &latest)));
        current_with_removed(&mut b, &removed);
        assert_eq!(fs::read_dir(local.join("Day")).unwrap().count(), 0);

        let mut one = action("restore", &latest);
        one["path"] = "Day/B".into();
        b.send(folder(one));
        let removed = [("removed", true)];
        current_with_removed(&mut b, &removed);
        assert_eq!(fs::read(local.join("Day/B")).unwrap(), b"Day/B");

        // An empty replacement needs all active files, not a mass deletion.
        fs::rename(&local, &confirmed).unwrap();
        fs::create_dir(&local).unwrap();
        b.send(folder(action("check", &latest)));
        let empty = candidate(&mut b, true);
        assert_eq!(fs::read_dir(&local).unwrap().count(), 0);
        // A changed empty-folder warning invalidates the confirmation too.
        fs::write(local.join("surprise"), b"new").unwrap();
        reject(&mut b, rebind(&latest, &empty));
        assert_eq!(fs::read(local.join("surprise")).unwrap(), b"new");
        fs::remove_file(local.join("surprise")).unwrap();
        fs::create_dir(local.join("lost+found")).unwrap();
        fs::create_dir(local.join(".lalia-backups")).unwrap();
        fs::write(local.join(".DS_Store"), b"metadata").unwrap();
        b.send(folder(action("retry", &latest)));
        let empty = candidate(&mut b, true);
        b.send(folder(rebind(&latest, &empty)));
        current_with_removed(&mut b, &removed);
        let check_copy = |b: &Peer| {
            assert_eq!(fs::read(local.join(".DS_Store")).unwrap(), b"metadata");
            assert_eq!(
                b.view["folders"]["follows"][0]["removed_folders"],
                json!(["Day"])
            );
            assert!(!local.join("removed").exists());
            assert_eq!(fs::read(local.join("Day/B")).unwrap(), b"Day/B");
            assert!(!local.join("Day/new").exists());
            assert_eq!(fs::read(local.join("A")).unwrap(), b"updated");
            assert_eq!(fs::read(local.join("Night/C")).unwrap(), b"Night/C");
        };
        check_copy(&b);
        b.stop();

        let next = update(&mut a, "Day/new", "skipped");
        let mut b = bob.start(scope);
        listed(&mut b, &next);
        current_with_removed(&mut b, &[("removed", true), ("Day/new", true)]);
        check_copy(&b);
        assert_eq!(fs::read(kept).unwrap(), b"mine");
        assert_eq!(fs::read(source.join("removed")).unwrap(), b"removed");
        b.stop();
        a.stop();
    });
}

#[test]
fn local_deletions_survive_reconnect_restart_and_new_versions_until_restored() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("Photos");
    let source = dir.join("Selected/Day");
    let dest = root.path().join("Received");
    let local = dest.join("Selected/Day");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    for name in ["A", "B", "C", "D", "keep"] {
        fs::write(source.join(name), name).unwrap();
    }
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].clone();
        let action = |op: &str, revision: &str| json!({"op":op,"sender":sender,"revision":revision,"prefix":"Selected"});
        let restore = |revision: &str, path: &str| {
            let mut command = action("restore", revision);
            command["path"] = path.into();
            command
        };
        choose(&mut a, &dir);
        let first = publish(&mut a, &mut b);
        b.send(folder(json!({"op":"destination","path":dest})));
        b.send(folder(action("follow", &first)));
        current_with_removed(&mut b, &[]);
        assert_eq!(b.view["folders"]["can_restore"], true);
        fs::write(local.join("notes"), b"mine").unwrap();
        for name in ["A", "B", "C", "D"] {
            fs::remove_file(local.join(name)).unwrap();
        }
        let skipped = |b: &mut Peer, a_available, d_available| {
            current_with_removed(
                b,
                &[
                    ("Day/A", a_available),
                    ("Day/B", true),
                    ("Day/C", true),
                    ("Day/D", d_available),
                ],
            );
            for name in ["A", "B", "C", "D"] {
                assert!(!local.join(name).exists(), "{name} returned");
            }
        };
        b.send(folder(action("check", &first)));
        skipped(&mut b, true, true);
        barrier(&mut b, &mut a);
        for name in ["A", "B", "C", "D"] {
            assert_eq!(fs::read(source.join(name)).unwrap(), name.as_bytes());
        }

        a.stop();
        b.until(|s| s["folders"]["follows"][0]["status"] == "waiting");
        reject(&mut b, action("check", &first));
        reject(&mut b, restore(&first, "Day/A"));
        let mut a = alice.start(scope);
        listed(&mut b, &first);
        skipped(&mut b, true, true);

        // Finish syncing each published revision before changing the source
        // again. The removed list alone cannot distinguish successive edits.
        a.send(folder(
            json!({"op":"auto_publish","revision":first,"enabled":true}),
        ));
        let sync_change = |a: &mut Peer, b: &mut Peer, a_available| {
            let before = id(&share(&b.view)["revision"]);
            a.until(|s| !share(s).is_null() && share(s)["revision"] != before);
            listed(b, &id(&share(&a.view)["revision"]));
            skipped(b, a_available, false);
        };
        fs::remove_file(source.join("D")).unwrap();
        sync_change(&mut a, &mut b, true);
        let replace = |contents: &str| {
            let staged = root.path().join("staged");
            fs::write(&staged, contents).unwrap();
            fs::rename(staged, source.join("A")).unwrap();
        };
        for contents in ["second version", "third version"] {
            replace(contents);
            sync_change(&mut a, &mut b, true);
        }

        // Restart while A is gone upstream, then publish it again.
        fs::remove_file(source.join("A")).unwrap();
        sync_change(&mut a, &mut b, false);
        b.stop();
        let mut b = bob.start(scope);
        skipped(&mut b, false, false);
        replace("new version");
        sync_change(&mut a, &mut b, true);
        let latest = id(&share(&b.view)["revision"]);
        reject(&mut b, action("check", &first));
        reject(&mut b, restore(&first, "Day/A"));
        for op in ["check", "restore"] {
            let mut wrong = action(op, &latest);
            wrong["prefix"] = "Selected/Day".into();
            reject(&mut b, wrong);
        }
        for path in ["Selected/Day/A", "../Day/A", "Day/keep", "Day/D"] {
            reject(&mut b, restore(&latest, path));
        }

        b.send(folder(restore(&latest, "Day/A")));
        current_with_removed(
            &mut b,
            &[("Day/B", true), ("Day/C", true), ("Day/D", false)],
        );
        assert_eq!(fs::read(local.join("A")).unwrap(), b"new version");
        assert!(!local.join("B").exists() && !local.join("C").exists());
        fs::write(local.join("B"), b"mine").unwrap();
        b.send(folder(action("restore", &latest)));
        b.until(|s| {
            let folders = &s["folders"];
            folders["follows"][0]["status"] == "current"
                && folders["problem"]
                    .as_str()
                    .is_some_and(|msg| msg.contains("local file is in the way"))
        });
        assert_eq!(fs::read(local.join("B")).unwrap(), b"mine");
        assert_eq!(fs::read(local.join("C")).unwrap(), b"C");
        fs::remove_file(local.join("B")).unwrap();
        b.send(folder(restore(&latest, "Day/B")));
        current_with_removed(&mut b, &[("Day/D", false)]);
        assert!(!local.join("D").exists());
        assert_eq!(fs::read(local.join("notes")).unwrap(), b"mine");
        assert!(!source.join("notes").exists());
        for name in ["A", "B", "C", "keep"] {
            assert_eq!(
                fs::read(local.join(name)).unwrap(),
                fs::read(source.join(name)).unwrap()
            );
        }
        fs::rename(&local, dest.join("kept")).unwrap();
        b.send(folder(action("check", &latest)));
        current_with_removed(
            &mut b,
            &[
                ("Day/A", true),
                ("Day/B", true),
                ("Day/C", true),
                ("Day/D", false),
                ("Day/keep", true),
            ],
        );
        assert!(!local.exists());
        b.send(folder(json!({
            "op":"unfollow","sender":sender,"name":"Photos","prefix":"Selected"
        })));
        b.send(folder(action("follow", &latest)));
        current_with_removed(&mut b, &[]);
        let fresh = Path::new(b.view["folders"]["follows"][0]["path"].as_str().unwrap());
        assert_ne!(fresh, dest.join("Selected"));
        assert_eq!(fs::read(fresh.join("Day/A")).unwrap(), b"new version");
        assert_eq!(fs::read(dest.join("kept/notes")).unwrap(), b"mine");
        assert!(!local.exists());
        b.stop();
        a.stop();
    });
}

#[test]
fn removed_subfolders_skip_new_files_across_restart_until_explicitly_restored() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("Photos");
    let source = dir.join("Selected");
    let dest = root.path().join("Received");
    let local = dest.join("Selected");
    fs::create_dir(&dest).unwrap();
    let put = |path: &str, contents: &str| {
        let staged = root.path().join("staged");
        fs::write(&staged, contents).unwrap();
        let target = source.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::rename(staged, target).unwrap();
    };
    put("Day/A", "original");
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].clone();
        let action = |op: &str, revision: &str| json!({"op":op,"sender":sender,"revision":revision,"prefix":"Selected"});
        let restore_folder = |revision: &str, path: &str| {
            let mut command = action("restore_folder", revision);
            command["path"] = path.into();
            command
        };
        let update = |a: &mut Peer, b: &mut Peer, path: &str, contents: &str| {
            let before = id(&share(&b.view)["revision"]);
            put(path, contents);
            a.until(|s| !share(s).is_null() && share(s)["revision"] != before);
            let revision = id(&share(&a.view)["revision"]);
            listed(b, &revision);
            b.until(|s| s["folders"]["follows"][0]["status"] == "current");
            revision
        };
        let removed_folders = |b: &Peer, expected: &[&str]| {
            assert_eq!(
                b.view["folders"]["follows"][0]["removed_folders"],
                json!(expected)
            );
        };
        choose(&mut a, &dir);
        let first = publish(&mut a, &mut b);
        a.send(folder(
            json!({"op":"auto_publish","revision":first,"enabled":true}),
        ));
        b.send(folder(json!({"op":"destination","path":dest})));
        b.send(folder(action("follow", &first)));
        current_with_removed(&mut b, &[]);
        assert_eq!(b.view["folders"]["can_restore_folder"], true);
        fs::rename(local.join("Day"), dest.join("kept")).unwrap();
        b.send(folder(action("check", &first)));
        current_with_removed(&mut b, &[("Day/A", true)]);
        removed_folders(&b, &["Day"]);

        update(&mut a, &mut b, "Day/B", "skipped");
        let second = update(&mut a, &mut b, "Daylight/C", "sibling");
        current_with_removed(&mut b, &[("Day/A", true), ("Day/B", true)]);
        assert!(!local.join("Day").exists());
        assert_eq!(fs::read(local.join("Daylight/C")).unwrap(), b"sibling");
        let mut one = action("restore", &second);
        one["path"] = "Day/A".into();
        b.send(folder(one));
        current_with_removed(&mut b, &[("Day/B", true)]);
        assert_eq!(fs::read(local.join("Day/A")).unwrap(), b"original");
        assert!(!local.join("Day/B").exists());
        b.stop();

        // Day exists again. Only A should resume syncing after restart.
        let mut b = bob.start(scope);
        current_with_removed(&mut b, &[("Day/B", true)]);
        removed_folders(&b, &["Day"]);
        update(&mut a, &mut b, "Day/A", "edited");
        assert_eq!(fs::read(local.join("Day/A")).unwrap(), b"edited");
        let third = update(&mut a, &mut b, "Day/Nested/D", "nested");
        current_with_removed(&mut b, &[("Day/B", true), ("Day/Nested/D", true)]);
        assert!(!local.join("Day/Nested").exists());
        b.send(folder(action("restore", &third)));
        current_with_removed(&mut b, &[]);
        assert_eq!(fs::read(local.join("Day/B")).unwrap(), b"skipped");
        assert_eq!(fs::read(local.join("Day/Nested/D")).unwrap(), b"nested");
        removed_folders(&b, &["Day"]);

        // Restore all was consent for files only. Now suppress Daylight too.
        fs::remove_dir_all(local.join("Daylight")).unwrap();
        b.send(folder(action("check", &third)));
        current_with_removed(&mut b, &[("Daylight/C", true)]);
        update(&mut a, &mut b, "Day/Nested/E", "available");
        let latest = update(&mut a, &mut b, "Day/F", "source");
        current_with_removed(
            &mut b,
            &[
                ("Day/Nested/E", true),
                ("Day/F", true),
                ("Daylight/C", true),
            ],
        );
        reject(&mut b, restore_folder(&third, "Day"));
        reject(&mut b, action("restore_folder", &latest));
        let mut wrong = restore_folder(&latest, "Day");
        wrong["prefix"] = "".into();
        reject(&mut b, wrong);
        for path in ["", "../Day", "Selected/Day", "Day/", "Day/Nested", "Day/F"] {
            reject(&mut b, restore_folder(&latest, path));
        }
        assert!(!local.join("Day/Nested/E").exists());
        assert!(!local.join("Day/F").exists());
        fs::write(local.join("Day/F"), b"mine").unwrap();
        b.send(folder(restore_folder(&latest, "Day")));
        b.until(|s| s["folders"]["follows"][0]["status"] == "current");
        removed_folders(&b, &["Daylight"]);
        assert_eq!(fs::read(local.join("Day/Nested/E")).unwrap(), b"available");
        assert_eq!(fs::read(local.join("Day/F")).unwrap(), b"mine");
        reject(&mut b, restore_folder(&latest, "Day"));

        update(&mut a, &mut b, "Day/future", "resumed");
        update(&mut a, &mut b, "Daylight/future", "suppressed");
        current_with_removed(
            &mut b,
            &[
                ("Day/F", true),
                ("Daylight/C", true),
                ("Daylight/future", true),
            ],
        );
        assert_eq!(fs::read(local.join("Day/future")).unwrap(), b"resumed");
        assert!(!local.join("Daylight").exists());
        assert_eq!(fs::read(local.join("Day/F")).unwrap(), b"mine");
        assert_eq!(fs::read(source.join("Day/F")).unwrap(), b"source");
        assert_eq!(fs::read(source.join("Daylight/C")).unwrap(), b"sibling");
        assert_eq!(fs::read(dest.join("kept/A")).unwrap(), b"original");
        // Emptying a directory, unlike deleting it, permits new children.
        fs::remove_file(local.join("Day/Nested/D")).unwrap();
        fs::remove_file(local.join("Day/Nested/E")).unwrap();
        assert_eq!(fs::read_dir(local.join("Day/Nested")).unwrap().count(), 0);
        let before = update(&mut a, &mut b, "Day/Nested/later", "arrived");
        assert_eq!(
            fs::read(local.join("Day/Nested/later")).unwrap(),
            b"arrived"
        );
        removed_folders(&b, &["Daylight"]);

        // Resuming a folder needs no currently available descendants.
        fs::rename(source.join("Daylight"), root.path().join("gone")).unwrap();
        a.until(|s| !share(s).is_null() && share(s)["revision"] != before);
        let revision = id(&share(&a.view)["revision"]);
        listed(&mut b, &revision);
        b.until(|s| s["folders"]["follows"][0]["status"] == "current");
        removed_folders(&b, &["Daylight"]);
        b.send(folder(restore_folder(&revision, "Daylight")));
        b.until(|s| s["folders"]["follows"][0]["status"] == "current");
        removed_folders(&b, &[]);
        assert!(!local.join("Daylight").exists());
        update(&mut a, &mut b, "Daylight/next", "new");
        assert_eq!(fs::read(local.join("Daylight/next")).unwrap(), b"new");
        assert!(!local.join("Daylight/C").exists());
        b.stop();
        a.stop();
    });
}

#[test]
fn withdrawal_invalidates_downloads_on_every_member_before_review() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, carol], pin, c) = network(root.path(), &binary);
    join(&alice, &carol, &pin, c);
    // All three pairs exchange local routes, without needing public relays.
    let owner: Value =
        serde_json::from_slice(&fs::read(alice.dir.join("network.json")).unwrap()).unwrap();
    for peer in [&bob, &carol] {
        let path = peer.dir.join("network.json");
        let mut profile: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (endpoint, addr) in owner["routes"].as_object().unwrap() {
            if *addr != profile["bind"] {
                profile["routes"][endpoint] = addr.clone();
            }
        }
        fs::write(path, serde_json::to_vec(&profile).unwrap()).unwrap();
    }
    let dir = root.path().join("Book");
    fs::create_dir_all(dir.join("Part")).unwrap();
    fs::write(dir.join("Part/file"), b"approved bytes").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["folders"]["connected"] == 2);
        }
        let sender = a.view["local_endpoint"].clone();
        choose(&mut a, &dir);
        let revision = publish(&mut a, &mut b);
        listed(&mut c, &revision);
        let save = folder(
            json!({"op":"download","sender":sender,"revision":revision,"prefix":"Part/file","file":true}),
        );
        let receive = |p: &mut Peer| {
            p.send(save.clone());
            p.until(|s| s["folders"]["save"].is_null());
            assert!(
                p.view["folders"]["problem"].is_null(),
                "{}",
                p.view["folders"]
            );
            assert_eq!(
                fs::read(p.view["folders"]["saved"].as_str().unwrap()).unwrap(),
                b"approved bytes"
            );
        };
        for (p, name) in [(&mut b, "second"), (&mut c, "third")] {
            let dest = root.path().join(name);
            fs::create_dir(&dest).unwrap();
            p.send(folder(json!({"op":"destination","path":dest})));
            assert_eq!(p.view["folders"]["reshare"], true);
        }
        receive(&mut b);
        receive(&mut c);
        let stale = id(&page(&mut c, sender.as_str().unwrap(), &revision, 0)[0]["id"]);
        fs::remove_file(dir.join("Part/file")).unwrap();
        a.until(|s| s["folders"]["review"]["removed"] == 1);
        for peer in [&mut b, &mut c] {
            peer.until(|s| share(s)["count"] == 0);
            reject(peer, save["action"].clone());
            file(peer, download(sender.as_str().unwrap(), &stale)).unwrap_err();
        }
        a.send(folder(json!({"op":"stop","revision":revision})));
        c.until(|s| s["folders"]["shares"] == json!([]));
        reject(&mut c, save["action"].clone());
        assert_eq!(
            fs::read(root.path().join("third/file")).unwrap(),
            b"approved bytes"
        );
        a.stop();
        b.stop();
        c.stop();
    });
}

fn save(b: &mut Peer, sender: &str, id: &str, path: &Path, bytes: &[u8]) {
    file(b, download(sender, id)).unwrap();
    b.until(|s| {
        let f = card(s, id);
        assert_ne!(f["download"], "failed", "{f}");
        f["download"] == "cached"
    });
    file(
        b,
        json!({"op":"export","chat":GENERAL,"sender":sender,"id":id,"path":path}),
    )
    .unwrap();
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn only_approved_relative_paths_travel_and_bytes_need_a_download() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("private-folder/Atlas");
    fs::create_dir_all(dir.join("trips/2026")).unwrap();
    let nested = "trips/2026/café.txt";
    let bytes = b"Meet at the station";
    fs::write(dir.join(nested), bytes).unwrap();
    fs::write(dir.join(".omitted"), b"hidden").unwrap();
    // Put the nested file on the next review and browse page.
    let mut paths = Vec::new();
    for i in 0..25 {
        let name = format!("map-{i:03}.txt");
        fs::write(dir.join(&name), [i]).unwrap();
        paths.push(name);
    }
    paths.push(nested.into());

    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].as_str().unwrap().to_owned();
        b.connected(&[(&sender, None)]);
        choose(&mut a, &dir);
        let r = &a.view["folders"]["review"];
        assert_eq!(r["name"], "Atlas");
        assert_eq!(r["count"], paths.len());
        assert_eq!(r["bytes"], 25 + bytes.len());
        assert_eq!(r["skipped"], 1);
        assert_eq!(r["added"], paths.len());
        let review = id(&r["id"]);
        for (index, chunk) in paths.chunks(25).enumerate() {
            let offset = index * 25;
            if offset != 0 {
                a.send(folder(json!({"op":"review","id":review,"offset":offset})));
            }
            let r = &a.view["folders"]["review"];
            assert_eq!(r["id"], review);
            assert_eq!(r["offset"], offset);
            assert_eq!(r["total"], paths.len());
            let entries = r["entries"].as_array().unwrap();
            assert_eq!(entries.len(), chunk.len());
            for (entry, name) in entries.iter().zip(chunk) {
                assert_eq!(entry["path"], *name);
                assert_eq!(entry["change"], "added");
            }
            private(&a, &[".omitted"]);
        }
        barrier(&mut a, &mut b);
        unlisted(&b);
        assert_eq!(b.view["files"], json!([]));
        private(
            &b,
            &[
                "Atlas",
                "map-000.txt",
                "trips",
                "café.txt",
                &review,
                &digest(bytes),
            ],
        );

        let revision = publish(&mut a, &mut b);
        reject(&mut b, json!({"op":"stop","revision":revision}));
        for (index, chunk) in paths.chunks(25).enumerate() {
            let entries = page(&mut b, &sender, &revision, index * 25);
            assert_eq!(entries.len(), chunk.len());
            for (entry, name) in entries.iter().zip(chunk) {
                assert_eq!(entry["path"], *name);
                assert_eq!(entry["size"], if name == nested { bytes.len() } else { 1 });
                assert_eq!(card(&b.view, &id(&entry["id"]))["download"], "offered");
            }
            private(&b, &[".omitted", &digest(b"hidden")]);
        }
        assert_eq!(
            fs::read_dir(bob.dir.join("network.blobs")).unwrap().count(),
            0
        );
        let entry = &b.view["folders"]["page"]["entries"][0];
        assert_eq!(entry["digest"], digest(bytes));
        let target = id(&entry["id"]);
        let wrong = b.view["local_endpoint"].as_str().unwrap().to_owned();
        file(&mut b, download(&wrong, &target)).unwrap_err();
        let copy = root.path().join("copy.txt");
        save(&mut b, &sender, &target, &copy, bytes);

        a.send(folder(json!({"op":"stop","revision":revision})));
        unlisted(&a);
        b.until(|s| s["folders"]["shares"] == json!([]));
        unlisted(&b);
        reject(&mut b, browse(&sender, &revision, 0));
        assert_eq!(fs::read(copy).unwrap(), bytes);
        b.stop();
        a.stop();
    });
}

#[test]
fn save_a_complete_tree_only_if_every_file_is_available_and_the_name_is_free() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("private-folder/Album");
    fs::create_dir_all(dir.join("nested")).unwrap();
    let data = vec![0x39; 1_200_001];
    fs::write(dir.join("README"), b"hello").unwrap();
    fs::write(dir.join("nested/frame"), &data).unwrap();
    fs::write(dir.join("nested/empty"), []).unwrap();
    fs::write(dir.join(".ignored"), b"private").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].clone();
        choose(&mut a, &dir);
        let revision = publish(&mut a, &mut b);
        let dest = root.path().join("Saved album");
        let download = |path: &Path| {
            folder(json!({"op":"save","sender":sender,"revision":revision,"path":path}))
        };
        b.send(download(&dest));
        let saving = &b.view["folders"]["save"];
        assert_eq!(saving["sender"], sender);
        assert_eq!(saving["count"], 3);
        b.until(|s| s["folders"]["save"].is_null());
        assert_eq!(
            b.view["folders"]["saved"],
            json!(dest),
            "{}",
            b.view["folders"]
        );
        assert_eq!(fs::read(dest.join("README")).unwrap(), b"hello");
        assert_eq!(fs::read(dest.join("nested/frame")).unwrap(), data);
        assert_eq!(fs::read(dest.join("nested/empty")).unwrap(), b"");
        assert!(!dest.join(".ignored").exists());
        assert_eq!(
            fs::read_dir(bob.dir.join("network.blobs")).unwrap().count(),
            0
        );
        fs::write(dest.join("README"), b"keep my copy").unwrap();
        b.send(download(&dest));
        b.until(|s| s["folders"]["save"].is_null());
        assert!(
            b.view["folders"]["problem"]
                .as_str()
                .unwrap()
                .contains("exists")
        );
        assert_eq!(fs::read(dest.join("README")).unwrap(), b"keep my copy");

        fs::remove_file(dir.join("nested/frame")).unwrap();
        a.until(|s| s["folders"]["review"]["removed"] == 1);
        let partial = root.path().join("Incomplete");
        b.until(|s| share(s)["count"] == 2);
        reject(&mut b, download(&partial)["action"].clone());
        assert!(b.view["folders"]["saved"].is_null());
        assert!(!partial.exists());
        b.stop();
        a.stop();
    });
}

#[test]
fn live_edits_need_a_new_review_and_cannot_replace_an_offered_file() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("private-folder/Songs");
    fs::create_dir_all(dir.join("set")).unwrap();
    let old = b"first take";
    let new = b"final take";
    fs::write(dir.join("set/track"), old).unwrap();
    fs::write(dir.join("gone"), b"cut").unwrap();
    fs::write(dir.join("keep"), b"stay").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].as_str().unwrap().to_owned();
        choose(&mut a, &dir);
        let first = publish(&mut a, &mut b);
        let before = page(&mut b, &sender, &first, 0);
        let entry = |entries: &[Value], name: &str| {
            id(&entries.iter().find(|e| e["path"] == name).unwrap()["id"])
        };
        let track = entry(&before, "set/track");
        let gone = entry(&before, "gone");
        reject(&mut a, json!({"op":"choose","path":dir}));

        // Let each scan finish before mutating its inputs again. Each diff
        // is against the approved revision, not the preceding private review.
        let diff_is = |added: usize, removed: usize| {
            move |s: &Value| {
                let r = &s["folders"]["review"];
                s["folders"]["busy"] == false
                    && r["added"] == added
                    && r["changed"] == 1
                    && r["removed"] == removed
            }
        };
        // Overwrite in place without even a temporary change of length.
        fs::File::options()
            .write(true)
            .open(dir.join("set/track"))
            .unwrap()
            .write_all(new)
            .unwrap();
        a.until(diff_is(0, 0));
        let superseded = id(&a.view["folders"]["review"]["id"]);
        let staged = root.path().join("staged");
        fs::write(&staged, b"bonus").unwrap();
        fs::rename(&staged, dir.join("set/bonus.txt")).unwrap();
        a.until(diff_is(1, 0));
        fs::remove_file(dir.join("gone")).unwrap();
        a.until(diff_is(1, 1));
        reject(&mut a, json!({"op":"confirm","id":superseded}));
        let r = &a.view["folders"]["review"];
        assert_eq!(r["count"], 3);
        assert_eq!(r["bytes"], new.len() + 9);
        assert_eq!(r["total"], 4);
        let diff = r["entries"].as_array().unwrap();
        for (path, change, size) in [
            ("set/track", "changed", new.len()),
            ("set/bonus.txt", "added", 5),
            ("keep", "unchanged", 4),
            ("gone", "removed", 3),
        ] {
            assert!(
                diff.iter()
                    .any(|e| e["path"] == path && e["change"] == change && e["size"] == size),
                "{r}"
            );
        }
        private(&a, &[]);
        barrier(&mut a, &mut b);
        b.until(|s| share(s)["count"] == 1);
        assert_eq!(share(&b.view)["auto_publish"], false);
        let narrowed = id(&share(&b.view)["revision"]);
        assert_ne!(narrowed, first);
        let remaining = page(&mut b, &sender, &narrowed, 0);
        assert_eq!(remaining[0]["path"], "keep");
        save(
            &mut b,
            &sender,
            &id(&remaining[0]["id"]),
            &root.path().join("keep"),
            b"stay",
        );
        private(
            &b,
            &[
                "bonus.txt",
                &id(&a.view["folders"]["review"]["id"]),
                &digest(new),
            ],
        );

        // Cancelling a review cannot restore an edited or removed entry.
        a.send(folder(json!({"op":"cancel"})));
        reject(&mut b, browse(&sender, &first, 0));
        file(&mut b, download(&sender, &track)).unwrap_err();
        file(&mut b, download(&sender, &gone)).unwrap_err();
        assert_eq!(page(&mut b, &sender, &narrowed, 0), remaining);
        private(&b, &["bonus.txt", &digest(new)]);

        a.send(folder(json!({"op":"rescan"})));
        a.until(diff_is(1, 1));
        let second = publish(&mut a, &mut b);
        assert_ne!(first, second);
        reject(&mut a, json!({"op":"stop","revision":first}));
        reject(&mut b, browse(&sender, &first, 0));
        file(&mut b, download(&sender, &gone)).unwrap_err();
        let after = page(&mut b, &sender, &second, 0);
        assert_eq!(after.len(), 3);
        assert!(after.iter().all(|e| e["path"] != "gone"));
        assert!(after.iter().any(|e| e["path"] == "set/bonus.txt"));
        assert!(
            after
                .iter()
                .any(|e| e["path"] == "set/track" && e["digest"] == digest(new))
        );
        let next = entry(&after, "set/track");
        assert_ne!(track, next);
        save(&mut b, &sender, &next, &root.path().join("after"), new);
        b.stop();
        a.stop();
    });
}

#[test]
fn a_full_link_can_relay_chat_but_not_a_folder_and_removal_ends_access() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, carol], pin, port) = network(root.path(), &binary);
    join(&bob, &carol, &pin, port);
    let dir = root.path().join("private-folder/Sketches");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plan.txt"), b"pencil").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let sender = c.view["local_endpoint"].as_str().unwrap().to_owned();
        a.until(|s| s["network_member_count"] == 3);
        choose(&mut c, &dir);
        let revision = publish(&mut c, &mut b);
        let offered = id(&page(&mut b, &sender, &revision, 0)[0]["id"]);
        barrier(&mut c, &mut a);
        assert!(a.view["routes"].get(&sender).is_none());
        unlisted(&a);
        private(&a, &["Sketches", "plan.txt", &digest(b"pencil")]);
        reject(&mut a, browse(&sender, &revision, 0));
        file(&mut a, download(&sender, &offered)).unwrap_err();

        a.stop();
        alice.network(&["remove", &sender]);
        let a = alice.start(scope);
        b.until(|s| s["network_member_count"] == 2);
        unlisted(&b);
        reject(&mut b, browse(&sender, &revision, 0));
        file(&mut b, download(&sender, &offered)).unwrap_err();
        c.check_removed();
        c.stop();
        b.stop();
        a.stop();
    });
}

#[test]
fn only_the_owner_remembers_a_share_and_rescans_it_until_stopped_offline() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([alice, bob, _], _, _) = network(root.path(), &binary);
    let dir = root.path().join("private-folder/Notes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("one.txt"), b"one").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let sender = a.view["local_endpoint"].as_str().unwrap().to_owned();
        choose(&mut a, &dir);
        let first = publish(&mut a, &mut b);
        let offered = id(&page(&mut b, &sender, &first, 0)[0]["id"]);
        a.stop();
        b.until(|s| s["online"] == false);
        unlisted(&b);
        assert_eq!(b.view["rows"], json!([]));
        reject(&mut b, browse(&sender, &first, 0));
        file(&mut b, download(&sender, &offered)).unwrap_err();
        b.stop();
        let mut b = bob.start(scope);
        unlisted(&b);
        private(&b, &["one.txt", &digest(b"one")]);

        fs::write(dir.join("offline.txt"), b"draft").unwrap();
        let mut a = alice.start(scope);
        let edited = |s: &Value| {
            let r = &s["folders"]["review"];
            s["folders"]["busy"] == false && r["added"] == 1 && r["count"] == 2
        };
        a.until(edited);
        let r = &a.view["folders"]["review"];
        assert!(
            r["entries"].as_array().unwrap().iter().any(|e| {
                e["path"] == "offline.txt" && e["size"] == 5 && e["change"] == "added"
            })
        );
        let cancelled = id(&r["id"]);
        listed(&mut b, &first);
        let entries = page(&mut b, &sender, &first, 0);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["path"], "one.txt");
        private(&b, &["offline.txt", &digest(b"draft")]);
        a.send(folder(json!({"op":"cancel"})));
        assert!(a.view["folders"]["review"].is_null());
        reject(&mut a, json!({"op":"confirm","id":cancelled}));
        assert_eq!(share(&a.view)["revision"], first);
        a.send(folder(json!({"op":"rescan"})));
        assert_eq!(a.view["folders"]["busy"], true);
        a.until(edited);
        b.stop();
        a.until(|s| s["online"] == false);
        a.send(folder(json!({"op":"stop","revision":first})));
        unlisted(&a);
        a.stop();

        fs::write(dir.join("later.txt"), b"later").unwrap();
        let mut a = alice.start(scope);
        unlisted(&a);
        assert_eq!(a.view["rows"], json!([]));
        let mut b = bob.start(scope);
        barrier(&mut a, &mut b);
        unlisted(&a);
        unlisted(&b);
        private(
            &b,
            &["one.txt", "offline.txt", "later.txt", &digest(b"draft")],
        );
        reject(&mut b, browse(&sender, &first, 0));
        file(&mut b, download(&sender, &offered)).unwrap_err();
        assert_eq!(a.view["folders"]["busy"], false);
        a.stop();
        b.stop();
    });
}
