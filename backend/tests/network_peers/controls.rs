//! A future founder signs a control neither of today's readers understands.
use super::{Profile, chain, current_peer};
use lalia_core::{
    GENERAL_CHAT,
    roster::{Directory, Pin, Roster},
    signed::SigningKey,
};
use serde_json::{Value, json};
use std::{fs, thread};

#[path = "controls/account.rs"]
mod account;
#[path = "controls/founder.rs"]
pub(super) mod founder;

fn read(profile: &Profile) -> (Value, Roster) {
    let bytes = fs::read(profile.dir.join("network.json")).unwrap();
    let saved: Value = serde_json::from_slice(&bytes).unwrap();
    let pin: Pin = serde_json::from_value(saved["pin"].clone()).unwrap();
    let directory: Directory = serde_json::from_value(saved["directory"].clone()).unwrap();
    (saved, directory.verify(&pin, pin.genesis).unwrap())
}

// Simulate a future client delivering a signed control to its direct
// contact while the rest of the network is offline.
fn account_control(owner: &Profile, contact: &Profile) {
    let (_, roster) = read(owner);
    let root = fs::read(owner.dir.join("network.root")).unwrap();
    let key = SigningKey::from_bytes(root.as_slice().try_into().unwrap());
    let identity = fs::read(owner.dir.join("identity")).unwrap();
    let endpoint = iroh::SecretKey::from_bytes(identity.as_slice().try_into().unwrap()).public();
    let issuer = roster.active(endpoint.as_bytes()).unwrap().account;
    let proof = account::change(&roster, issuer, &key);
    let (mut saved, previous) = read(contact);
    let updated = previous.append(&proof).unwrap();
    assert!(updated.account_requires_update(&issuer));
    assert!(!updated.requires_update());
    assert!(updated.history_key(&issuer).is_none());
    saved["directory"] = json!(updated.directory());
    fs::write(
        contact.dir.join("network.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
}

#[test]
fn an_unknown_account_change_excludes_only_that_account_from_new_messages() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["alice", "bob", "carol"]);
    let post = |id| json!({"op":"submit","chat":GENERAL_CHAT,"id":id,"text":id});
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let b = bob.start(scope);
        let mut c = carol.start(scope);
        c.send(post("before"));
        a.until(|s| s["rows"][0]["text"] == "before");
        c.stop();
        b.stop();
        a.stop();
        account_control(&carol, &bob);
        let mut b = bob.start(scope);
        let mut a = alice.start(scope);
        for peer in [&mut b, &mut a] {
            peer.until(|s| {
                s["network_warning"]
                    .as_str()
                    .is_some_and(|w| w.contains("carol"))
            });
            assert!(peer.view["network_read_only"].is_null());
            assert_eq!(peer.view["rows"][0]["text"], "before");
            assert_eq!(peer.view["network_member_count"], 2);
        }
        a.send(post("after"));
        b.until(|s| s["rows"][1]["text"] == "after");
        b.send(post("reply"));
        a.until(|s| s["rows"][2]["text"] == "reply");
        let mut c = carol.start(scope);
        c.until(|s| {
            s["network_read_only"]
                .as_str()
                .is_some_and(|w| w.contains("Update Lalia"))
        });
        assert_eq!(c.view["rows"].as_array().unwrap().len(), 1);
        c.stop();
        b.stop();
        a.stop();
        let c = carol.start(scope);
        assert!(
            c.view["network_read_only"]
                .as_str()
                .unwrap()
                .contains("Update Lalia")
        );
        assert_eq!(c.view["rows"].as_array().unwrap().len(), 1);
        c.stop();
    });
}

pub(super) fn publish(founder: &Profile, critical: bool) -> Vec<u8> {
    publish_at(founder, critical, founder::future_level())
}

fn publish_at(founder: &Profile, critical: bool, level: u64) -> Vec<u8> {
    let (mut saved, roster) = read(founder);
    let (id, change) = founder::at_level(&founder.dir, &roster, critical, level);
    saved["directory"]["changes"]
        .as_array_mut()
        .unwrap()
        .push(change);
    fs::write(
        founder.dir.join("network.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
    read(founder).1.control(&id).unwrap()
}

#[test]
fn holder_grant_survives_reopen() {
    reopen_with_holder(None);
}

#[test]
#[ignore = "requires LALIA_LEVEL_2_PEER pointing to a level-2 binary"]
fn holder_grant_pauses_level_two_readers() {
    reopen_with_holder(Some(
        std::env::var_os("LALIA_LEVEL_2_PEER").expect("supply LALIA_LEVEL_2_PEER"),
    ));
}

fn reopen_with_holder(previous: Option<std::ffi::OsString>) {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice] = chain(root.path(), &binary, ["alice"]);
    let (mut saved, base) = read(&alice);
    let founder = fs::read(alice.dir.join("network.root")).unwrap();
    let holder = SigningKey::from_bytes(&[55; 32]).verifying_key().to_bytes();
    let granted = base
        .grant_holder(
            &SigningKey::from_bytes(&founder.try_into().unwrap()),
            holder,
        )
        .unwrap();
    saved["directory"] = serde_json::to_value(granted.directory()).unwrap();
    fs::write(
        alice.dir.join("network.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
    thread::scope(|scope| {
        if let Some(previous) = previous {
            let mut command = std::process::Command::new(previous);
            command.arg(&alice.dir).env("LALIA_RELAY", "direct");
            let old = alice.start_with(scope, command);
            assert!(
                old.view["network_read_only"]
                    .as_str()
                    .unwrap()
                    .contains("Update Lalia")
            );
            assert_eq!(old.view["network_receive_only"], true);
            old.stop();
        }
        let mut peer = alice.start(scope);
        assert!(peer.view["network_read_only"].is_null());
        assert!(
            peer.view["network_members"]
                .get(hex::encode(holder))
                .is_none()
        );
        peer.send(json!({"op":"submit","chat":GENERAL_CHAT,"id":"post","text":"for members"}));
        peer.stop();
        assert!(read(&alice).1.permits_holder(&holder));
    });
    alice.network(&[
        "retire-holder",
        &hex::encode(granted.tip()),
        &hex::encode(holder),
    ]);
    assert!(!read(&alice).1.permits_holder(&holder));
}

#[test]
fn current_level_unknown_founder_rule_warns_without_stopping_chat() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["alice", "bob", "carol"]);
    publish_at(
        &alice,
        true,
        u64::from(lalia_core::roster::FOUNDER_CONTROL_LEVEL),
    );
    let (_, roster) = read(&alice);
    let (_, record) = roster.ignored_founder_control().unwrap();
    let code = hex::encode(&record[..6]);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let b = bob.start(scope);
        let mut c = carol.start(scope);
        c.until(|s| {
            s["network_warning"]
                .as_str()
                .is_some_and(|w| w.contains(&code))
        });
        assert!(
            c.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("alice")
        );
        assert!(c.view["network_read_only"].is_null());
        c.send(json!({"op":"submit","chat":GENERAL_CHAT,"id":"1","text":"still here"}));
        a.until(|s| s["rows"][0]["text"] == "still here");
        a.stop();
        b.stop();
        c.stop();
        let c = carol.start(scope);
        assert!(c.view["network_warning"].as_str().unwrap().contains(&code));
        assert!(c.view["network_read_only"].is_null());
        c.stop();
    });
}

#[test]
fn unknown_addition_survives_relay_restart_and_a_subsequent_critical_change() {
    relay_and_update(|_| {});
}

#[cfg(target_os = "linux")]
#[test]
fn sqlite_relays_safe_during_an_update_and_retains_the_hold() {
    relay_and_update(|p| p.select_sqlite());
}

fn relay_and_update(select: impl Fn(&Profile<'_>)) {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] =
        super::chain_with(root.path(), &binary, ["alice", "bob", "carol"], select);
    let additive = publish(&alice, false);
    let post = |id| json!({"op":"submit","chat":GENERAL_CHAT,"id":id,"text":id});
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        a.send(post("before"));
        let b = bob.start(scope);
        let mut c = carol.start(scope);
        c.until(|s| s["rows"][0]["text"] == "before");
        c.send(post("reply"));
        a.until(|s| s["rows"][1]["text"] == "reply");
        a.stop();
        b.stop();
        c.stop();

        let has = |profile: &Profile, proof: &[u8]| {
            let roster = read(profile).1;
            assert!(
                roster
                    .controls()
                    .iter()
                    .any(|id| roster.control(id).as_deref() == Some(proof))
            );
        };
        has(&carol, &additive);
        let mut c = carol.start(scope);
        assert_eq!(c.view["rows"][0]["text"], "before");
        let mut b = bob.start(scope);
        let critical = publish(&alice, true);
        let mut a = alice.start(scope);
        for peer in [&mut a, &mut b, &mut c] {
            peer.until(|s| s["network_read_only"].is_string());
            assert_eq!(peer.view["network_receive_only"], true);
            assert!(
                peer.view["network_read_only"]
                    .as_str()
                    .unwrap()
                    .contains("Update Lalia")
            );
            assert_eq!(peer.view["file_offer_chats"], json!([]));
            assert_eq!(peer.view["docs"][0]["editable"], false);
            assert_eq!(peer.view["rows"].as_array().unwrap().len(), 2);
            assert_eq!(peer.view["network_safe_send"], true);
            peer.reject_post(GENERAL_CHAT);
            assert_eq!(peer.view["rows"].as_array().unwrap().len(), 2);
        }
        a.send(json!({"op":"submit","chat":super::SAFE,"id":"help","text":"how do I update?"}));
        c.until(|s| {
            s["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["text"] == "how do I update?")
        });
        a.stop();
        b.stop();
        c.stop();
        has(&carol, &additive);
        has(&carol, &critical);
        let c = carol.start(scope);
        assert!(c.view["network_read_only"].is_string());
        assert_eq!(c.view["rows"].as_array().unwrap().len(), 3);
        c.stop();
        let result = alice
            .command()
            .args(["network", "pair-offer"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("Update Lalia"));
    });
}
