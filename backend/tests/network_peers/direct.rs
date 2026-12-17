use super::*;
use ordinary::refused_offline;

fn target(view: &Value, name: &str) -> String {
    let hint = view["network_names"]
        .as_object()
        .unwrap()
        .values()
        .find(|hint| hint["self_name"] == name)
        .unwrap();
    format!("@{}", hint["account"].as_str().unwrap())
}

fn submit(chat: &str, text: &str) -> Value {
    json!({"op":"submit","chat":chat,"id":"first","reply":null,"text":text})
}

#[test]
fn partial_recovery_waits_for_explicit_review_of_a_returning_device() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [old, new, third] = pairing::paired(root.path(), &binary);
    let roster = pairing::roster(&old);
    let target = hex::encode(
        roster
            .stable_account(&pairing::grant(&roster, &third).account)
            .unwrap(),
    );
    let apply = |s: &Value| json!({"op":"apply_dm_baseline","review":s["block_review"],"view":s["block_return"]["view"]});
    thread::scope(|scope| {
        let mut b = new.start(scope);
        b.send(json!({"op":"continue_dm_recovery","review":b.view["block_review"]}));
        assert_eq!(b.view["block_recovery"], "partial");
        assert_eq!(b.view["blocked_after_reset"], json!([target]));
        refused_offline(&mut b, submit(&format!("@{target}"), "not yet"));
        let mut a = old.start(scope);
        b.until(|s| s["block_return"]["unblock"] == json!([target]));
        assert_eq!(b.view["block_return"]["keep"], json!([]));
        assert_eq!(b.view["blocked_accounts"], json!([target]));
        let stale = apply(&b.view);
        a.until(|s| s["block_sync"] == "mirrored");
        assert_eq!(a.view["blocked_accounts"], json!([]));
        a.stop();
        b.until(|s| s["online"] == false && s.get("block_return").is_none());
        b.stop();
        let mut b = new.start(scope);
        assert_eq!(b.view["blocked_after_reset"], json!([target]));
        refused_offline(&mut b, stale);
        let a = old.start(scope);
        b.until(|s| s["block_return"]["unblock"] == json!([target]));
        b.send(apply(&b.view));
        assert_eq!(b.view["block_coverage"], "baseline");
        assert_eq!(b.view["blocked_accounts"], json!([]));
        assert!(b.view.get("block_recovery").is_none());
        b.stop();
        a.stop();
        let mut b = new.start(scope);
        assert_eq!(b.view["block_coverage"], "baseline");
        assert_eq!(b.view["blocked_accounts"], json!([]));
        b.send(submit(&format!("@{target}"), "reviewed"));
        b.stop();
    });
}

#[test]
fn sibling_blocks_merge_offline_edits_and_only_the_owner_receives_policy() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [old, new, third] = pairing::paired(root.path(), &binary);
    let roster = pairing::roster(&old);
    let target = hex::encode(
        roster
            .stable_account(&pairing::grant(&roster, &third).account)
            .unwrap(),
    );
    let edit = |blocked| json!({"op":"set_dm_block","account":target,"blocked":blocked});
    let blocked = |s: &Value| s["blocked_accounts"] == json!([target]);
    let clear = |s: &Value| s["blocked_accounts"] == json!([]);
    let mirrored = |s: &Value| s["block_sync"] == "mirrored";
    thread::scope(|scope| {
        // Approval happened before the first online session. The old
        // device had to establish the sole-signup proof offline.
        let mut b = new.start(scope);
        assert_eq!(b.view["block_coverage"], "partial");
        assert_eq!(b.view["direct_state"], "checking_blocks");
        assert!(b.view.get("direct_messages").is_none());
        refused_offline(&mut b, submit(&format!("@{target}"), "wait for the list"));
        refused_offline(&mut b, edit(false));
        b.send(submit(SAFE, "public while checking"));
        b.stop();
        let mut a = old.start(scope);
        assert_eq!(a.view["block_coverage"], "baseline");
        a.send(edit(true));
        assert_eq!(a.view["block_sync"], "pending");
        let mut b = new.start(scope);
        a.until(mirrored);
        b.until(|s| blocked(s) && mirrored(s));
        assert_eq!(b.view["block_coverage"], "baseline");
        assert_eq!(b.view["direct_messages"], true);
        assert!(b.view.get("direct_state").is_none());
        let mut c = third.start(scope);
        c.until(|s| s["online"] == true);
        assert!(clear(&c.view));
        assert!(c.view.get("block_sync").is_none());
        let mut unblock = edit(false);
        unblock["review"] = b.view["block_review"].clone();
        b.send(unblock);
        a.until(|s| clear(s) && mirrored(s));
        b.until(mirrored);
        c.stop();
        b.stop();
        a.until(|s| s["online"] == false);
        a.send(edit(true));
        a.stop();

        // The second installation hasn't seen that block. Its own
        // block/unblock pair cannot supersede the first device's edit.
        let mut b = new.start(scope);
        assert!(clear(&b.view));
        b.send(edit(true));
        let mut unblock = edit(false);
        unblock["review"] = b.view["block_review"].clone();
        b.send(unblock);
        let mut a = old.start(scope);
        a.until(|s| blocked(s) && mirrored(s));
        b.until(|s| blocked(s) && mirrored(s));
        b.stop();
        a.stop();
        for profile in [&old, &new] {
            let peer = profile.start(scope);
            assert!(blocked(&peer.view));
            assert_eq!(peer.view["block_coverage"], "baseline");
            assert_eq!(peer.view["block_sync"], "pending");
            peer.stop();
        }
        let peer = third.start(scope);
        assert!(clear(&peer.view));
        assert!(peer.view.get("block_sync").is_none());
        peer.stop();
    });
}

#[test]
fn offline_deposit_survives_restart_but_only_the_recipient_can_confirm() {
    deposit("network.journal", |_| {}, Delivery::Text);
}

#[cfg(target_os = "linux")]
#[test]
fn sqlite_restarts_with_separate_courier_custody_and_recipient_ack() {
    deposit("profile.db", |p| p.select_sqlite(), Delivery::Text);
}

#[cfg(target_os = "linux")]
#[test]
fn a_first_dm_from_a_member_who_joined_while_the_recipient_was_offline() {
    deposit("profile.db", |p| p.select_sqlite(), Delivery::NewSender);
}

#[cfg(target_os = "linux")]
#[test]
fn a_private_file_arrives_by_courier_but_only_downloads_from_a_participant() {
    deposit("profile.db", |p| p.select_sqlite(), Delivery::File);
}

enum Delivery {
    Text,
    NewSender,
    File,
}

fn deposit(store: &str, select: impl Fn(&Profile<'_>), delivery: Delivery) {
    use super::files::file;
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let attachment = matches!(delivery, Delivery::File);
    let [alice, carol, bob] = match delivery {
        Delivery::NewSender => {
            // Carol invites Alice after Bob's last directory update.
            let [bob, carol, alice] =
                chain_with(root.path(), &binary, ["Bob", "Carol", "Alice"], select);
            [alice, carol, bob]
        }
        _ => chain_with(root.path(), &binary, ["Alice", "Carol", "Bob"], select),
    };
    thread::scope(|scope| {
        let mut c = carol.start(scope);
        let to_b = target(&c.view, "Bob");
        c.send(json!({"op":"set_courier","bytes":65536}));
        let mut a = alice.start(scope);
        a.until(|s| {
            s["network_names"]
                .as_object()
                .unwrap()
                .values()
                .any(|hint| hint["self_name"] == "Bob")
        });
        let text = if attachment {
            "private-rehearsal.png"
        } else {
            "a sealed offline fixture for Bob"
        };
        let bytes = b"synthetic private attachment contents";
        if attachment {
            let path = root.path().join(text);
            fs::write(&path, bytes).unwrap();
            assert_eq!(a.view["direct_files"], true);
            file(
                &mut a,
                json!({"op":"offer","chat":to_b,"id":"first","path":path}),
            )
            .unwrap();
            fs::remove_file(path).unwrap();
            assert_eq!(a.view["files"][0]["chat"], to_b);
            assert_eq!(a.view["files"][0]["download"], "cached");
        } else {
            a.send(submit(&to_b, text));
        }
        assert_eq!(a.view["couriers_disclosed"], false);
        a.send(json!({"op":"use_couriers","enabled":true,"disclosed":true}));
        a.until(|s| s["rows"][0]["courier"]["count"] == 1);
        assert_eq!(a.view["rows"][0]["status"], "queued");
        let event = a.view["rows"][0]["event_id"].clone();
        let sender = a.view["local_endpoint"].clone();
        let digest = a.view["files"][0]["blob"]["id"].clone();
        let to_a = target(&c.view, "Alice");
        let action = |op| json!({"op":op,"chat":to_a,"id":event,"sender":sender});
        c.until(|s| s["courier_used"].as_u64().unwrap() > 0);
        assert!(!c.view.to_string().contains(text));
        a.stop();
        c.stop();
        let spool = carol.dir.join("network.courier");
        let paths = fs::read_dir(&spool)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(paths.len(), 1);
        for path in [paths[0].path(), carol.dir.join(store)] {
            let bytes = fs::read(path).unwrap();
            for secret in [
                text.as_bytes(),
                hex::encode(text).as_bytes(),
                &hex::decode(event.as_str().unwrap()).unwrap(),
            ] {
                assert!(!bytes.windows(secret.len()).any(|w| w == secret));
            }
        }
        if matches!(delivery, Delivery::NewSender) {
            let mut b = bob.start(scope);
            assert_eq!(b.view["network_member_count"], 2);
            assert!(
                b.view["network_members"]
                    .get(sender.as_str().unwrap())
                    .is_none()
            );
            assert!(b.view["rows"].as_array().unwrap().is_empty());
            refused_offline(&mut b, submit(&to_a, "not a known member yet"));
            b.stop();
        }
        let mut c = carol.start(scope);
        assert!(c.view["courier_used"].as_u64().unwrap() > 0);
        let mut b = bob.start(scope);
        b.until(|s| s["rows"][0]["event_id"] == event);
        assert_eq!(
            b.view["network_members"][sender.as_str().unwrap()],
            to_a[1..]
        );
        assert_eq!(b.view["rows"][0]["chat"], to_a);
        assert_eq!(b.view["rows"][0]["author"], sender);
        assert_eq!(b.view["rows"][0]["text"], text);
        assert_eq!(b.view["rows"][0]["via_courier"], true);
        let downloads = bob.dir.join("network.downloads");
        let mut before_block = None;
        if attachment {
            assert_eq!(b.view["files"][0]["chat"], to_a);
            assert_eq!(b.view["files"][0]["blob"]["id"], digest);
            assert_eq!(b.view["files"][0]["download"], "offered");
            assert_eq!(b.view["rows"][0]["file"]["id"], event);
            let mut wrong = action("download");
            wrong["chat"] = "#general".into();
            file(&mut b, wrong).unwrap_err();
            let mut wrong = action("download");
            wrong["sender"] = c.view["local_endpoint"].clone();
            file(&mut b, wrong).unwrap_err();
            file(&mut b, action("stream")).unwrap_err();
            file(&mut b, action("download")).unwrap();
            // The only connected member is the courier. No attempt to
            // fetch or relay through that member, even on a full link.
            assert_eq!(b.view["files"][0]["download"], "waiting");
            before_block = Some(fs::read(&downloads).unwrap());
            b.send(json!({"op":"set_dm_block","account":&to_a[1..],"blocked":true}));
            assert_eq!(b.view["files"], json!([]));
            assert_eq!(fs::read(&downloads).unwrap(), b"[]");
            file(&mut b, action("cancel")).unwrap();
            b.send(json!({"op":"set_dm_block","account":&to_a[1..],"blocked":false,"review":b.view["block_review"]}));
            assert_eq!(b.view["files"][0]["download"], "offered");
            assert_eq!(c.view["files"], json!([]));
            for secret in [&digest, &event] {
                assert!(!c.view.to_string().contains(secret.as_str().unwrap()));
            }
        }
        c.until(|s| s["courier_used"] == 0);
        assert_eq!(fs::read_dir(&spool).unwrap().count(), 0);
        assert!(!c.view.to_string().contains(text));
        c.stop();
        b.stop();
        if let Some(stale) = before_block {
            // A stale index left behind by interrupted cleanup cannot
            // restart the pre-block request after the reviewed unblock.
            fs::write(&downloads, stale).unwrap();
            let mut b = bob.start(scope);
            assert_eq!(b.view["files"][0]["download"], "offered");
            assert_eq!(fs::read(&downloads).unwrap(), b"[]");
            file(&mut b, action("download")).unwrap();
            b.stop();
        }
        // The fixture began as an explicit A—C—B contact chain. Exchange
        // the two loopback addresses only after the courier has exited.
        let profile = |p: &Profile<'_>| -> Value {
            serde_json::from_slice(&fs::read(p.dir.join("network.json")).unwrap()).unwrap()
        };
        let a = alice.start(scope);
        if attachment {
            assert_eq!(a.view["files"][0]["download"], "cached");
            for profile in [&alice, &bob] {
                let entries: Value = serde_json::from_slice(
                    &fs::read(profile.dir.join("network.downloads")).unwrap(),
                )
                .unwrap();
                assert_ne!(
                    entries[0][0],
                    json!(hex::decode(event.as_str().unwrap()).unwrap())
                );
            }
        }
        assert_eq!(a.view["rows"][0]["status"], "queued");
        assert_eq!(a.view["rows"][0]["courier"]["count"], 1);
        let aid = a.view["local_endpoint"].as_str().unwrap().to_string();
        a.stop();
        let b = bob.start(scope);
        let bid = b.view["local_endpoint"].as_str().unwrap().to_string();
        b.stop();
        for (local, remote, id) in [(&alice, &bob, bid), (&bob, &alice, aid)] {
            let mut data = profile(local);
            data["routes"][&id] = profile(remote)["bind"].clone();
            fs::write(
                local.dir.join("network.json"),
                serde_json::to_vec(&data).unwrap(),
            )
            .unwrap();
        }
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        a.until(|s| s["rows"][0]["status"] == "sent");
        assert_eq!(a.view["rows"][0]["via_courier"], true);
        assert!(a.view["rows"][0]["courier"].is_null());
        if attachment {
            b.until(|s| s["files"][0]["download"] == "cached");
            file(&mut b, action("preview")).unwrap();
            assert_eq!(b.view["file_preview"], hex::encode(bytes));
        }
        a.stop();
        b.stop();
        let mut b = bob.start(scope);
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 1);
        assert_eq!(b.view["rows"][0]["event_id"], event);
        if attachment {
            let destination = root.path().join("saved");
            let mut export = action("export");
            export["path"] = json!(destination);
            file(&mut b, export).unwrap();
            assert_eq!(fs::read(destination).unwrap(), bytes);
            assert!(b.view.get("file_preview").is_none());
            b.send(json!({"op":"set_dm_block","account":&to_a[1..],"blocked":true}));
            assert_eq!(b.view["files"], json!([]));
            assert!(b.view["rows"][0].get("file").is_none());
            for op in ["preview", "open", "download"] {
                file(&mut b, action(op)).unwrap_err();
            }
        }
        b.stop();
    });
}

#[test]
fn removal_before_pickup_purges_the_held_copy() {
    remove_before_pickup(|_| {});
}

#[cfg(target_os = "linux")]
#[test]
fn sqlite_removal_purges_held_copies_and_stops_delivery() {
    remove_before_pickup(|p| p.select_sqlite());
}

fn remove_before_pickup(select: impl Fn(&Profile<'_>)) {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, carol, bob] = chain_with(root.path(), &binary, ["Alice", "Carol", "Bob"], select);
    thread::scope(|scope| {
        let b = bob.start(scope);
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        b.stop();
        let mut c = carol.start(scope);
        c.send(json!({"op":"set_courier","bytes":65536}));
        let mut a = alice.start(scope);
        a.until(|s| s["network_names"][&bid]["self_name"] == "Bob");
        a.send(json!({"op":"use_couriers","enabled":true,"disclosed":true}));
        a.send(submit(&target(&a.view, "Bob"), "removed before pickup"));
        a.until(|s| s["rows"][0]["courier"]["count"] == 1);
        c.until(|s| s["courier_used"].as_u64().unwrap() > 0);
        a.stop();
        alice.network(&["remove", &bid]);
        let a = alice.start(scope);
        assert_eq!(a.view["rows"][0]["undeliverable"], true);
        assert!(a.view["rows"][0]["courier"].is_null());
        c.until(|s| s["courier_used"] == 0);
        a.stop();
        c.stop();
        assert_eq!(
            fs::read_dir(carol.dir.join("network.courier"))
                .unwrap()
                .count(),
            0
        );
        let c = carol.start(scope);
        let mut b = bob.start(scope);
        b.check_removed();
        assert!(b.view["rows"].as_array().unwrap().is_empty());
        b.stop();
        c.stop();
    });
}

#[test]
fn direct_text_is_durable_private_and_replay_safe() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["Alice", "Bob", "Carol"]);
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        assert_eq!(b.view["direct_messages"], true);
        assert_eq!(b.view["chats"].as_array().unwrap().len(), 2);
        let to_a = target(&b.view, "Alice");
        let to_b = target(&b.view, "Bob");
        let to_c = target(&b.view, "Carol");
        let text = "the unlisted private meeting room";
        let post = submit(&to_a, text);
        for bad in [
            &to_b,
            &to_a.to_uppercase(),
            &format!("@{}", "0".repeat(64)),
            "@Alice",
            "@",
        ] {
            refused_offline(&mut b, submit(bad, text));
        }
        for (field, value) in [
            ("reply", json!("other")),
            ("requires", json!(["file"])),
            ("text", json!("a".repeat(16385))),
            ("op", json!("react")),
        ] {
            let mut bad = post.clone();
            bad[field] = value;
            refused_offline(&mut b, bad);
        }
        b.send(post.clone());
        refused_offline(&mut b, post);
        b.send(json!({"op":"retry","chat":to_a,"id":"first"}));
        assert_eq!(
            b.view["chats"][2],
            json!({"id":to_a,"name":"@Alice","kind":"dm","encrypted":true})
        );
        let event = b.view["rows"][0]["event_id"].clone();
        assert_eq!(event.as_str().unwrap().len(), 64);
        assert_eq!(b.view["rows"][0]["status"], "queued");
        b.stop();
        let mut b = bob.start(scope);
        let mut a = alice.start(scope);
        let mut c = carol.start(scope);
        a.until(|s| s["rows"][0]["event_id"] == event);
        b.until(|s| s["rows"][0]["status"] == "sent");
        assert_eq!(a.view["rows"][0]["chat"], to_b);
        assert_eq!(a.view["rows"][0]["author"], b.view["local_endpoint"]);
        assert_eq!(a.view["rows"][0]["text"], text);
        assert_eq!(a.view["rows"][0]["status"], "received");
        assert!(a.view["rows"][0]["already_displayed"].is_null());
        a.send(json!({"op":"displayed","chat":to_b,"event_id":event}));
        assert_eq!(a.view["rows"][0]["already_displayed"], true);
        // Bob's other authenticated full link carries a public message,
        // but Carol gets neither a private thread nor any private row.
        b.send(submit("#general", "public marker"));
        c.until(|s| s["rows"][0]["text"] == "public marker");
        assert_eq!(c.view["chats"].as_array().unwrap().len(), 2);
        assert_eq!(c.view["rows"].as_array().unwrap().len(), 1);
        c.stop();
        a.stop();
        b.stop();
        for profile in [&alice, &bob, &carol] {
            let journal = fs::read(profile.dir.join("network.journal")).unwrap();
            for secret in [
                text.as_bytes(),
                hex::encode(text).as_bytes(),
                &hex::decode(event.as_str().unwrap()).unwrap(),
            ] {
                assert!(!journal.windows(secret.len()).any(|w| w == secret));
            }
        }
        let mut b = bob.start(scope);
        let row = b.view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["event_id"] == event)
            .unwrap();
        assert_eq!(row["status"], "sent");
        b.send(submit(&to_c, "same client id, different DM"));
        let mut a = alice.start(scope);
        a.until(|s| {
            s["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["event_id"] == event && r["already_displayed"] == true)
        });
        a.send(submit(&to_b, "private answer"));
        b.until(|s| {
            s["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["text"] == "private answer" && r["chat"] == to_a)
        });
        a.stop();
        b.stop();
    });
}

#[test]
fn replay_after_lost_ack_and_removal_preserves_only_local_history() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(root.path(), &binary, ["Alice", "Bob"]);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let to_b = target(&a.view, "Bob");
        a.send(submit(&to_b, "before removal"));
        // Model the writer's complete pre-ACK state, including its
        // independent private tip. A partial copy must instead pause DMs.
        let pending = ["network.journal", "network.head", "network.direct-head"]
            .map(|name| (name, fs::read(alice.dir.join(name)).unwrap()));
        let b = bob.start(scope);
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        a.until(|s| s["rows"][0]["status"] == "sent");
        a.stop();
        for (name, bytes) in pending {
            fs::write(alice.dir.join(name), bytes).unwrap();
        }
        let mut a = alice.start(scope);
        a.until(|s| s["rows"][0]["status"] == "sent");
        a.stop();
        b.stop();
        alice.network(&["remove", &bid]);
        let mut a = alice.start(scope);
        assert_eq!(a.view["rows"][0]["text"], "before removal");
        refused_offline(
            &mut a,
            json!({"op":"submit","chat":to_b,"id":"second","text":"after removal"}),
        );
        refused_offline(&mut a, json!({"op":"retry","chat":to_b,"id":"first"}));
        let mut b = bob.start(scope);
        b.check_removed();
        assert_eq!(b.view["direct_messages"], true);
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 1);
        assert_eq!(b.view["rows"][0]["text"], "before removal");
        a.stop();
        b.stop();
    });
}

#[test]
fn blocked_author_parks_only_the_private_lane_until_unblocked() {
    block_and_reopen(|_| {});
}

#[cfg(target_os = "linux")]
#[test]
fn sqlite_retains_blocks_across_restart_without_stopping_safe() {
    block_and_reopen(|p| p.select_sqlite());
}

fn block_and_reopen(select: impl Fn(&Profile<'_>)) {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain_with(root.path(), &binary, ["Alice", "Bob"], select);
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        let to_a = target(&b.view, "Alice");
        let to_b = target(&b.view, "Bob");
        let block =
            |blocked: bool| json!({"op":"set_dm_block","account":&to_a[1..],"blocked":blocked});
        b.send(block(true));
        b.stop();
        let mut b = bob.start(scope);
        assert_eq!(b.view["blocked_accounts"], json!([&to_a[1..]]));
        refused_offline(&mut b, submit(&to_a, "blocked"));
        let mut a = alice.start(scope);
        a.send(submit(&to_b, "waiting"));
        a.send(submit(SAFE, "not a DM"));
        b.until(|s| s["rows"][0]["text"] == "not a DM");
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 1);
        let mut unblock = block(false);
        unblock["review"] = b.view["block_review"].clone();
        b.send(unblock);
        assert_eq!(b.view["blocked_accounts"], json!([]));
        b.until(|s| s["rows"][1]["text"] == "waiting");
        a.until(|s| s["rows"][1]["status"] == "sent");
        b.stop();
        a.stop();
    });
}
