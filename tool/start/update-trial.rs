//! The window's side of the update trial, without a display. This runs in
//! versions/N alongside the actual release library built with the same keys.

use lalia_api::api::updates::{UpdateView, open_updates};
use lalia_api::api::{
    Join, NetworkAskDto, SessionOpenDto, ask_network, close_session, open_local_session,
    open_signed_in_session, prepare_sign_in, start_log, voice,
};
use lalia_node::{DeviceId, MemberId, NetworkId, SignedEnvelope, decode_cbor};
use lalia_proto::service::{Access, Answer, Input, Login, Service, general};
use lalia_release::{Built, Versions};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{env, fs};

fn sign_in() -> SessionOpenDto {
    let key = Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
    let signer = DeviceId::from_bytes(key.public_key().as_ref().try_into().unwrap());
    let network = NetworkId::from_bytes([7; 32]);
    let member = MemberId::from_bytes([1; 32]);
    let mut service = Service::new(network, signer, None).unwrap();
    let dir = String::from("profile");
    let request = prepare_sign_in(
        dir.clone(),
        "Trial".into(),
        hex::encode(member.as_bytes()),
        hex::encode(network.as_bytes()),
        hex::encode(signer.as_bytes()),
    )
    .unwrap()
    .unwrap();
    let login = Login {
        member,
        access: Access::Founder,
    };
    let Answer::Sign(next) = service
        .step(Input::Join(login, decode_cbor(&request).unwrap()))
        .unwrap()
    else {
        panic!("expected the first roster");
    };
    let signature = key.sign(&next.message()).as_ref().try_into().unwrap();
    service.signed(next, signature).unwrap();
    let roster = service.newest().unwrap().as_bytes().to_vec();
    fs::write("roster", &roster).unwrap();
    let join = Join {
        network_id_hex: hex::encode(network.as_bytes()),
        service_signer_hex: hex::encode(signer.as_bytes()),
        default_chat_id_hex: hex::encode(general(network).as_bytes()),
        roster_cbor: roster,
    };
    let app = open_signed_in_session(dir, join, None, true).unwrap();
    // The loopback server accepts only the same read as the ordinary app.
    let read = ask_network(app.session_id, NetworkAskDto::Read, String::new(), vec![])
        .unwrap()
        .request
        .unwrap();
    service
        .step(Input::Read(SignedEnvelope::from_bytes(&read).unwrap()))
        .unwrap();
    fs::write("read", read).unwrap();
    app
}

const CHANGED: &str = "The release key was changed. This version is not started.";

/// "We lost both keys": version 5 is signed by a key that 4 does not have. Section 5 of
/// doc/design/release-key.md, with a second window that changes its mind in between.
fn lost(app: &SessionOpenDto, versions: &Versions) {
    let open = || open_updates(app.session_id, env::var("TRIAL_SERVICE").unwrap()).unwrap();
    let (updates, other) = (open(), open());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let view = |u: &lalia_api::api::updates::Updates| -> UpdateView {
        runtime.block_on(u.next(0)).unwrap()
    };
    updates.look();
    let first = view(&updates);
    assert_eq!(first.answer, "The newest version cannot be checked.");
    assert!(first.offered.is_none() && first.keys.own.is_none() && !first.looking);
    assert_eq!(first.keys.built.len(), 1);

    let line = fs::read_to_string("../new.pub").unwrap();
    let old = fs::read_to_string("../key.pub").unwrap();
    let why = |line: &str| updates.choose_key(Some(line.into()), None).unwrap_err();
    assert_eq!(why("hello"), "This is not a release key.");
    assert_eq!(why(&old), "This key came with Lalia already.");
    assert!(!versions.folder().join("release-choice.txt").exists());

    let choose =
        |u: &lalia_api::api::updates::Updates| u.choose_key(Some(line.clone()), None).unwrap();
    assert!(choose(&updates));
    assert!(!choose(&updates), "the same again is no change");
    updates.look();
    let offered = view(&updates);
    assert_eq!(offered.offered.as_deref(), Some("0.0.5-trial"));
    assert_eq!(offered.keys.own, Some(updates.read_key(line.clone()).unwrap()));
    updates.load();
    assert_eq!(view(&updates).ready.as_deref(), Some("0.0.5-trial"));

    // The other window goes back, and this one learns it at "Restart now".
    other.look();
    let loaded = view(&other).ready;
    assert_eq!(loaded.as_deref(), Some("0.0.5-trial"), "one folder for both");
    assert!(other.choose_key(None, None).unwrap());
    assert!(!versions.is_ready(5));
    assert!(!updates.restart());
    let refused = view(&updates);
    assert_eq!(refused.restart_problem.as_deref(), Some(CHANGED));
    assert!(refused.ready.is_none() && refused.offered.is_none() && refused.keys.own.is_none());
    assert_eq!(refused.answer, "The newest version cannot be checked.");

    // A file that nobody can read stops everything until somebody chooses again.
    let file = versions.folder().join("release-choice.txt");
    fs::write(&file, "lalia release choice\nlater word\n").unwrap();
    updates.look();
    assert!(view(&updates).keys.damaged && view(&updates).answer.is_empty());
    updates.answer(fs::read("release.txt").unwrap());
    updates.no_release(false);
    assert!(view(&updates).answer.is_empty());

    assert!(choose(&other));
    other.look();
    assert!(view(&other).offered.is_some());
    // "Load" finds the other key, loads nothing, and asks.
    updates.answer(fs::read("release.txt").unwrap());
    assert!(other.choose_key(None, None).unwrap());
    updates.load();
    assert!(!versions.is_ready(5) && view(&updates).offered.is_none());

    // The maker of that key has a folder of its own. The service says nothing that counts then,
    // and the folder is asked whenever the app asks the service.
    let from = |address: String| updates.choose_key(Some(line.clone()), Some(address)).unwrap();
    assert!(from(folder("nobody")));
    updates.looking(true);
    updates.looking(false);
    updates.answer(fs::read("release.txt").unwrap());
    updates.no_release(true);
    let alone = view(&updates);
    assert_eq!(alone.answer, "The address did not answer.");
    assert!(alone.offered.is_none() && !alone.looking && !alone.removed);
    assert!(from(format!(" {}/ ", folder("fork"))));
    updates.looking(true);
    updates.looking(false);
    let fork = view(&updates);
    assert_eq!(fork.offered.as_deref(), Some("0.0.5-trial"));
    assert_eq!(fork.keys.address, Some(folder("fork")));
    updates.load();

    // While this window waits for the answer to "Close?", the file breaks, and then the other
    // window goes back. Neither leaves version 5 to the next start.
    let mark = versions.folder().join("5.chosen");
    let refused = || {
        let again = "Close this window and open Lalia again.";
        assert_eq!(updates.closed(true).unwrap_err(), format!("{CHANGED} {again}"));
        let after = view(&updates);
        assert_eq!(after.restart_problem.as_deref(), Some(CHANGED));
        assert!(after.ready.is_none() && !after.closing && !mark.exists());
    };
    assert!(updates.restart());
    fs::write(&file, "lalia release choice\nlater word\n").unwrap();
    refused();
    assert!(from(folder("fork")));
    assert!(updates.restart());
    // It had gone back before, and has not looked since. So this is no change to it.
    assert!(!other.choose_key(None, None).unwrap());
    refused();
    assert!(!versions.is_ready(5));

    assert!(from(folder("fork")));
    updates.look();
    updates.load();
    assert!(choose(&other));
    assert!(updates.restart());
    // Only the address is another one now. The same key signed this version, so it starts.
    assert!(other.choose_key(Some(line.clone()), Some(folder("fork"))).unwrap());
    updates.closed(true).unwrap();
}

fn folder(name: &str) -> String {
    format!("{}/{name}", env::var("TRIAL_SERVICE").unwrap())
}

/// A later start of version 5, which has opened and carries the key itself.
fn again() {
    let app = open_local_session("profile".into(), true).unwrap();
    let updates = open_updates(app.session_id, env::var("TRIAL_SERVICE").unwrap()).unwrap();
    let keys = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(updates.next(0))
        .unwrap()
        .keys;
    assert!(keys.own.is_none() && !keys.damaged && keys.built.len() == 2);
    assert_eq!(keys.address, Some(folder("fork")));
    close_session(app.session_id).unwrap();
}

fn main() {
    let versions = Versions::of(&env::current_exe().unwrap()).unwrap();
    let n = Built::this().unwrap().number;
    assert_eq!(versions.number(), n);
    println!("start {n}");
    if env::var_os("TRIAL_AGAIN").is_some() {
        return again();
    }
    if n == 5 || env::var_os("LALIA_FAILED").is_some() {
        if n == 5 {
            assert!(versions.folder().join("4/start.sh").is_file());
            assert_eq!(env::var("LALIA_OLDER").unwrap(), "1");
        } else {
            assert_eq!(env::var("LALIA_FAILED").unwrap(), "5:1");
        }
        return;
    }
    assert_eq!(n, 4);
    start_log("app.log".into()).unwrap();
    let app = sign_in();
    let id = app.session_id;
    if env::var_os("TRIAL_LOST").is_some() {
        lost(&app, &versions);
        return close_session(id).unwrap();
    }
    let updates = open_updates(id, env::var("TRIAL_SERVICE").unwrap()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let view = |last| runtime.block_on(updates.next(last)).unwrap();
    let signed = fs::read("release.txt").unwrap();
    updates.looking(true);
    assert!(view(0).looking);
    updates.no_release(false);
    updates.looking(false);
    assert_eq!(view(0).answer, "The sign-in service did not answer.");
    assert!(view(0).last_answer_ms.is_none());
    updates.no_release(true);
    let last = view(0).last_answer_ms.unwrap();
    assert_eq!(view(0).answer, "There is no news about versions right now.");
    updates.no_release(false);
    assert_eq!(view(0).last_answer_ms, Some(last));
    let mut wrong = signed.clone();
    wrong[0] ^= 1;
    updates.answer(wrong);
    assert!(view(0).offered.is_none());
    updates.load();
    updates.answer(signed.clone());
    assert!(view(0).offered.is_some());
    let failed = versions.folder().join("5.failed");
    fs::write(&failed, "").unwrap();
    updates.answer(signed.clone());
    assert_eq!(view(0).failed, Some(5));
    assert!(view(0).offered.is_none());
    fs::remove_file(failed).unwrap();
    let other = open_updates(id, env::var("TRIAL_SERVICE").unwrap()).unwrap();
    other.answer(signed.clone());
    updates.answer(signed.clone());
    assert_eq!(view(0).offered.as_deref(), Some("0.0.5-trial"));
    voice::do_join_voice(id, app.default_chat_id_hex).unwrap();
    let mut frame = view(0);
    while !frame.busy {
        frame = view(frame.number);
    }
    updates.load();
    assert!(!view(0).loading);
    voice::do_leave_voice(id).unwrap();
    while frame.busy {
        frame = view(frame.number);
    }
    assert!(frame.ready.is_none());
    for reason in [
        "No connection",
        "The download stopped",
        "The download was damaged",
    ] {
        updates.load();
        let frame = view(0);
        assert!(
            frame.problem.as_deref().unwrap().starts_with(reason),
            "expected {reason}, got {:?}",
            frame.problem
        );
        assert!(!versions.folder().join("5.part").exists());
        assert!(!versions.is_ready(5));
    }
    for call in [false, true] {
        std::thread::scope(|scope| {
            let mut frame = view(0);
            let download = scope.spawn(|| updates.load());
            while frame.received == 0 {
                frame = view(frame.number);
                assert!(frame.loading, "{:?}", frame.problem);
            }
            if call {
                updates.busy(true);
            } else {
                updates.cancel();
            }
            download.join().unwrap();
            let stopped = view(0);
            assert_eq!(stopped.busy, call);
            assert!(!stopped.loading && stopped.problem.is_none());
            assert!(!versions.folder().join("5.part").exists());
            assert!(!versions.is_ready(5));
            updates.busy(false);
        });
    }
    updates.load();
    let frame = view(0);
    assert_eq!(
        frame.ready.as_deref(),
        Some("0.0.5-trial"),
        "{:?}",
        frame.problem
    );
    assert!(versions.is_ready(5));
    assert!(updates.restart());
    updates.busy(true);
    assert!(!updates.restart());
    updates.busy(false);
    assert!(!view(0).closing);
    updates.closed(true).unwrap();
    assert!(!versions.folder().join("5.chosen").exists());
    assert!(updates.restart());
    updates.closed(false).unwrap();
    assert!(!versions.folder().join("5.chosen").exists());
    // An unwritable choice must be reported and leave the ready copy usable.
    let chosen = versions.folder().join("5.chosen");
    fs::create_dir(&chosen).unwrap();
    assert!(!updates.restart());
    let blocked = view(0);
    assert!(!blocked.closing && blocked.restart_problem.is_some() && blocked.ready.is_some());
    assert!(blocked.problem.is_none());
    fs::remove_dir(&chosen).unwrap();
    assert!(updates.restart());
    assert!(!chosen.exists() && view(0).restart_problem.is_none());
    fs::create_dir(&chosen).unwrap();
    assert!(
        updates
            .closed(true)
            .unwrap_err()
            .starts_with("Lalia could not restart.")
    );
    fs::remove_dir(chosen).unwrap();
    // A fresh read without a valid release withdraws the offer. No file
    // was requested, so do not claim the download was damaged.
    other.load();
    let withdrawn = runtime.block_on(other.next(0)).unwrap();
    assert!(!withdrawn.loading && withdrawn.offered.is_none() && withdrawn.problem.is_none());
    assert_eq!(withdrawn.answer, "The newest version cannot be checked.");
    other.answer(signed.clone());
    // A second window with an outstanding offer learns of removal on Load.
    // A later good answer cannot revive that offer.
    other.load();
    other.answer(signed);
    let removed = runtime.block_on(other.next(0)).unwrap();
    assert!(removed.removed && removed.offered.is_none() && removed.problem.is_none());
    drop(other);
    let reopened = open_updates(id, env::var("TRIAL_SERVICE").unwrap()).unwrap();
    assert_eq!(
        runtime.block_on(reopened.next(0)).unwrap().ready.as_deref(),
        Some("0.0.5-trial")
    );
    drop(reopened);
    updates.removed();
    assert_eq!(view(0).ready.as_deref(), Some("0.0.5-trial"));
    assert!(updates.restart());
    close_session(id).unwrap();
    updates.closed(true).unwrap();
}
