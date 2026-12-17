use std::{fs, io::ErrorKind, sync::Arc};

use hegel::{TestCase, generators as gs};
use lalia::{
    Ack, Input, Peer,
    blob::{Blob, BlobStore},
    blob_transport::Staged,
    driver::Driver,
    files::{Coordinator, Effects, Error, Key, Message, Policy, Transfer},
};
use lalia_core::files::{Error as Core, Retention};
use serde_json::{Value, json};
use tempfile::TempDir;

const POLICY: Policy = Policy {
    max_bytes: 1024,
    recorder: true,
    trust_recorder: true,
};
const DATA: &[u8] = b"some file bytes";

struct Profile {
    dir: TempDir,
    store: Arc<BlobStore>,
}

impl Profile {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path().join("blobs")).unwrap());
        Self { dir, store }
    }

    fn open(&self, local: &str, remote: &str, policy: Policy) -> Result<Coordinator, Error> {
        Coordinator::open(
            self.dir.path(),
            Peer::new(local.into(), remote.into()),
            local,
            remote,
            self.store.clone(),
            policy,
        )
    }

    fn sender(&self) -> Coordinator {
        self.open("a", "b", POLICY).unwrap()
    }

    fn recipient(&self) -> Coordinator {
        self.open("b", "a", POLICY).unwrap()
    }

    fn block_incoming_writes(&self) -> impl FnOnce() {
        let path = fs::read_dir(self.dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|ext| ext == "in"))
            .unwrap();
        let previous = path.with_extension("previous");
        fs::rename(&path, &previous).unwrap();
        fs::create_dir(&path).unwrap();
        move || {
            fs::remove_dir(&path).unwrap();
            fs::rename(previous, path).unwrap();
        }
    }

    fn offer(&self, sender: &mut Coordinator) -> Message {
        let path = self.dir.path().join("case.zip");
        fs::write(&path, DATA).unwrap();
        let mut result = line(
            sender,
            json!({"op":"offer","id":"1","chat":"#dev","path":path}),
        );
        assert_eq!(result.error, None);
        result.send.remove(0)
    }
}

fn line(c: &mut Coordinator, action: Value) -> Effects {
    let input = json!({"op":"file","action":action,"seq":5});
    let result = c.line(&serde_json::to_vec(&input).unwrap()).unwrap();
    assert_eq!(result.seq, Some(5));
    result
}

fn cmd(c: &mut Coordinator, op: &str) -> Effects {
    line(c, json!({"op":op,"chat":"#dev","id":"1"}))
}

fn fetch(result: Effects) -> (Key, u64, Blob, u64) {
    assert_eq!(result.error, None);
    let [
        Transfer::Fetch {
            key,
            attempt,
            blob,
            offset,
        },
    ] = &result.transfers[..]
    else {
        panic!("expected one fetch: {result:?}");
    };
    (key.clone(), *attempt, *blob, *offset)
}

fn retained(effects: &Effects) -> bool {
    effects.send.iter().any(|m| {
        matches!(
            m,
            Message::Retention {
                retention: Retention::Retained,
                ..
            }
        )
    })
}

fn checked(receiver: &mut Coordinator, mut effects: Effects) -> Effects {
    assert_eq!(effects.error, None);
    assert!(!retained(&effects));
    assert_eq!(effects.checks.len(), 1, "{effects:?}");
    receiver.checked(effects.checks.pop().unwrap().run())
}

fn publish(receiver: &mut Coordinator, key: &Key, attempt: u64) -> Effects {
    let pending = receiver.published(key, attempt);
    assert!(pending.send.is_empty());
    checked(receiver, pending)
}

#[test]
fn review_is_bound_to_bytes_and_audience_and_late_completion_never_reopens_access() {
    use lalia::files::{Local, Review};
    let a = Profile::new();
    let mut sender = a.sender();
    let path = a.dir.path().join("case.zip");
    let expected = a.store.import(DATA, POLICY.max_bytes).unwrap();
    let prepare = |c: &Coordinator, recipient: &str| {
        c.prepare_offer(
            Some(7),
            "#dev".into(),
            "1".into(),
            path.clone(),
            Some(Review {
                recipient: recipient.into(),
                expected,
                open: |p| fs::File::open(p),
            }),
        )
    };
    let Local::Reply(wrong) = prepare(&sender, "eve") else {
        panic!()
    };
    assert_eq!(wrong.error, Some(Error::WrongPeer));
    fs::write(&path, vec![0; DATA.len()]).unwrap();
    let Local::Work(changed) = prepare(&sender, "b") else {
        panic!()
    };
    let refused = sender.complete(changed.seq, changed.run());
    assert_eq!(refused.error, Some(Error::FileChanged));
    assert!(refused.send.is_empty() && sender.authorized("b").is_empty());
    a.offer(&mut sender);
    let Local::Work(repeat) = prepare(&sender, "b") else {
        panic!()
    };
    let done = repeat.run();
    cmd(&mut sender, "revoke");
    let after = sender.complete(Some(7), done);
    assert_eq!(after.error, None);
    assert_eq!(sender.view()[0]["access"], "revoked");
    assert!(sender.authorized("b").is_empty());
}

#[test]
fn local_paths_and_privileged_callbacks_never_cross_the_wire() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    let offer = a.offer(&mut sender);
    let encoded = serde_json::to_string(&offer).unwrap();
    assert!(!encoded.contains(a.dir.path().to_str().unwrap()));
    assert!(serde_json::from_str::<Message>(&encoded).is_ok());
    for field in ["path", "sender", "by", "recorder", "future"] {
        let mut frame = json!(offer);
        frame[field] = json!("a");
        assert!(serde_json::from_value::<Message>(frame).is_err());
        let mut frame = json!(offer);
        frame["file"][field] = json!({"opaque": 1});
        assert!(serde_json::from_value::<Message>(frame).is_err());
    }
    assert_eq!(
        receiver.receive("eve", offer.clone()).error,
        Some(Error::WrongPeer)
    );
    assert!(receiver.view().as_array().unwrap().is_empty());
    assert!(sender.authorized("eve").is_empty());
    assert_eq!(sender.authorized("b").len(), 1);
    assert!(receiver.line(br#"{"op":"snapshot"}"#).is_none());
    for op in ["published", "retention", "progress", "received"] {
        assert_eq!(cmd(&mut receiver, op).error, Some(Error::InvalidCommand));
    }
    assert!(receiver.receive("a", offer).transfers.is_empty());
    assert!(receiver.authorized("a").is_empty());
    assert_eq!(receiver.view()[0]["download"], "offered");
    let wrong = line(
        &mut receiver,
        json!({"op":"download","chat":"#dev","id":"1","sender":"b"}),
    );
    assert_eq!(wrong.error, Some(Error::WrongPeer));
    assert_eq!(receiver.view()[0]["download"], "offered");
    assert_eq!(
        line(
            &mut receiver,
            json!({"op":"download","chat":"#dev","id":"1","sender":"a"})
        )
        .error,
        None
    );
    let revoke = cmd(&mut sender, "revoke").send.remove(0);
    assert!(sender.authorized("b").is_empty());
    receiver.receive("a", revoke);
    assert_eq!(receiver.view()[0]["access"], "revoked");
}

#[test]
fn immutable_ids_and_role_specific_trust_survive_restart() {
    let a = Profile::new();
    let mut sender = a.sender();
    let original = a.offer(&mut sender);
    let Message::Offer { file, .. } = original else {
        unreachable!()
    };
    let claim = Message::Retention {
        file,
        lease: 0,
        retention: Retention::Retained,
        reason: None,
    };
    assert_eq!(sender.receive("b", claim.clone()).error, None);
    assert_eq!(sender.view()[0]["retention"], "unrequested");
    assert_eq!(
        sender.receive("eve", claim.clone()).error,
        Some(Error::WrongPeer)
    );
    let path = a.dir.path().join("case.zip");
    fs::write(&path, b"changed").unwrap();
    let conflict = line(
        &mut sender,
        json!({"op":"offer","id":"1","chat":"#dev","path":path}),
    );
    assert_eq!(conflict.error, Some(Error::Core(Core::ConflictingOffer)));
    assert!(conflict.send.is_empty());
    let allowed = sender.authorized("b");
    assert!(a.open("a", "b", POLICY).is_err());
    drop(sender);
    let mut sender = a
        .open(
            "a",
            "b",
            Policy {
                trust_recorder: false,
                ..POLICY
            },
        )
        .unwrap();
    assert_eq!(sender.authorized("b"), allowed);
    assert_eq!(cmd(&mut sender, "approve").error, Some(Error::NotTrusted));
    assert_eq!(sender.receive("b", claim).error, Some(Error::NotTrusted));
    drop(sender);
    let mut sender = a.sender();
    assert_eq!(sender.view()[0]["retention"], "unrequested");
    assert_eq!(cmd(&mut sender, "approve").error, None);
    assert_eq!(sender.view()[0]["retention"], "retained");
    drop(sender);
    let mut restricted = a
        .open(
            "a",
            "b",
            Policy {
                trust_recorder: false,
                ..POLICY
            },
        )
        .unwrap();
    assert_eq!(restricted.view(), json!([]));
    assert!(restricted.authorized("b").is_empty() && restricted.connected().send.is_empty());
    drop(restricted);
    assert_eq!(a.sender().view()[0]["retention"], "retained");
    let path = fs::read_dir(a.dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "out"))
        .unwrap();
    fs::write(path, b"[]").unwrap();
    assert!(matches!(
        a.open("a", "b", POLICY),
        Err(Error::Core(Core::InvalidSnapshot))
    ));
}

#[test]
fn no_retention_before_both_verified_install_and_metadata_commit() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval.clone()));
    let progress = receiver.progress(&key, attempt, 8);
    assert!(!retained(&progress));
    sender.receive("b", progress.send[0].clone());
    assert_eq!(sender.view()[0]["retention"], "saving");
    assert_eq!(sender.view()[0]["saved_bytes"], 8);
    assert!(matches!(
        receiver.measured(&key, attempt, blob).transfers[..],
        [Transfer::Publish { .. }]
    ));
    let premature = publish(&mut receiver, &key, attempt);
    assert_eq!(premature.error, Some(Error::Unavailable));
    assert!(premature.send.is_empty());
    assert_eq!(receiver.view()[0]["failure"], "disk");
    assert_eq!(
        receiver.view()[0]["controls"],
        json!(["download", "cancel"])
    );
    let (_, retry, _, offset) = fetch(cmd(&mut receiver, "download"));
    assert_eq!(offset, 0);
    assert!(retry > attempt);
    receiver.measured(&key, retry, blob);
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    let restore = b.block_incoming_writes();
    let failed = publish(&mut receiver, &key, retry);
    assert_eq!(failed.error, Some(Error::Storage));
    assert!(failed.send.is_empty());
    assert_eq!(receiver.view()[0]["download"], "failed");
    assert_eq!(receiver.view()[0]["retryable"], true);
    assert!(failed.transfers.is_empty());
    restore();
    let retry = cmd(&mut receiver, "download");
    assert!(cmd(&mut receiver, "download").checks.is_empty());
    let saved = checked(&mut receiver, retry);
    assert!(retained(&saved));
    assert_eq!(receiver.view()[0]["download"], "cached");
    drop(receiver);
    let mut receiver = b.recipient();
    let reconnect = receiver.connected();
    assert!(retained(&checked(&mut receiver, reconnect)));
    let duplicate = receiver.receive("a", approval.clone());
    assert!(retained(&checked(&mut receiver, duplicate)));
    sender.receive("b", saved.send[0].clone());
    drop(sender);
    assert_eq!(a.sender().view()[0]["retention"], "retained");
    fs::remove_file(b.dir.path().join("blobs").join(blob.id.to_string())).unwrap();
    let duplicate = receiver.receive("a", approval);
    let expired = checked(&mut receiver, duplicate);
    assert_eq!(expired.error, None);
    assert!(!retained(&expired));
    let mut sender = a.sender();
    sender.receive("b", expired.send[0].clone());
    sender.receive("b", saved.send[0].clone());
    assert_eq!(sender.view()[0]["retention"], "expired");
    assert_eq!(receiver.view()[0]["failure"], "disk");
    assert_eq!(receiver.view()[0]["bytes"], 0);
    assert_eq!(receiver.view()[0]["retryable"], true);
    assert_eq!(receiver.connected().send, expired.send);
    assert_eq!(sender.view()[0]["can_approve"], true);
    let renewal = cmd(&mut sender, "approve").send.pop().unwrap();
    assert_eq!(json!(renewal)["lease"], 1);
    fetch(receiver.receive("a", renewal));
    sender.receive("b", saved.send[0].clone());
    assert_eq!(sender.view()[0]["retention"], "saving");
}

#[test]
fn interrupted_publication_verification_is_retryable_without_refetching() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval));
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    receiver.measured(&key, attempt, blob);
    let job = receiver.published(&key, attempt).checks.pop().unwrap();
    assert!(job.urgent());
    assert_eq!(receiver.view()[0]["checking"], true);
    let failed = receiver.checked(job.failed());
    assert_eq!(failed.error, Some(Error::Storage));
    assert!(failed.send.is_empty());
    assert_eq!(receiver.view()[0]["checking"], false);
    assert_eq!(receiver.view()[0]["retryable"], true);
    assert_eq!(receiver.view()[0]["last_check"], "unverifiable");
    receiver.disconnected();
    let retry = receiver.connected();
    assert!(retry.transfers.is_empty());
    assert!(retained(&checked(&mut receiver, retry)));
    assert_eq!(receiver.view()[0]["last_check"], "verified");
}

#[hegel::test]
fn replay_never_certifies_an_interrupted_or_superseded_check(tc: TestCase) {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval.clone()));
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    receiver.measured(&key, attempt, blob);
    assert!(retained(&publish(&mut receiver, &key, attempt)));
    let mut job = receiver.connected().checks.pop().unwrap();
    let mut stale = Vec::new();
    for event in tc.draw(gs::permutations(&[
        "verify",
        "reconnect",
        "approve",
        "interrupt",
        "interrupt",
    ])) {
        let mut effects = match event {
            "verify" => cmd(&mut receiver, "verify"),
            "reconnect" => receiver.connected(),
            "approve" => receiver.receive("a", approval.clone()),
            _ => {
                stale.push(job.clone().run());
                let lost = receiver.checked(job.failed());
                assert_eq!(lost.error, Some(Error::Storage));
                assert!(lost.send.is_empty());
                let card = &receiver.view()[0];
                assert_eq!(card["retention"], "retained");
                assert_eq!(card["controls"], json!(["open", "export", "verify"]));
                let mut next = receiver.connected();
                job = next.checks.pop().unwrap();
                next
            }
        };
        if let Some(promoted) = effects.checks.pop() {
            assert_eq!(event, "verify");
            stale.push(job.run());
            job = promoted;
        }
        assert!(effects.checks.is_empty() && effects.send.is_empty());
        assert_eq!(receiver.view()[0]["checking"], true);
    }
    for result in stale {
        assert!(receiver.checked(result).send.is_empty());
    }
    assert!(retained(&receiver.checked(job.run())));
    assert_eq!(receiver.view()[0]["checking"], false);
}

#[cfg(unix)]
#[test]
fn explicit_verification_supersedes_a_stamped_replay_and_expires_damaged_bytes() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval));
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    receiver.measured(&key, attempt, blob);
    assert!(retained(&publish(&mut receiver, &key, attempt)));
    let replay = receiver.connected().checks.pop().unwrap().run();
    let check = cmd(&mut receiver, "verify").checks.pop().unwrap();
    assert!(check.urgent());
    assert!(receiver.checked(replay).send.is_empty());
    assert_eq!(receiver.view()[0]["checking"], true);
    fs::write(
        b.dir.path().join("blobs").join(blob.id.to_string()),
        [0; DATA.len()],
    )
    .unwrap();
    let lost = receiver.checked(check.run());
    assert!(!retained(&lost));
    assert_eq!(receiver.view()[0]["last_check"], "lost");
    assert_eq!(receiver.view()[0]["retention"], "expired");
}

#[test]
fn deferred_publication_rechecks_the_install_even_on_the_same_attempt() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval.clone()));
    receiver.measured(&key, attempt, blob);
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    let job = receiver.published(&key, attempt).checks.pop().unwrap();
    assert_eq!(receiver.view()[0]["download"], "publishing");
    assert!(receiver.published(&key, attempt).checks.is_empty());
    assert!(!retained(&receiver.receive("a", approval)));
    let late = job.clone().run();
    let restore = b.block_incoming_writes();
    assert_eq!(receiver.checked(job.run()).error, Some(Error::Storage));
    assert_eq!(receiver.view()[0]["last_check"], Value::Null);
    restore();

    let retry = cmd(&mut receiver, "download");
    fs::write(
        b.dir.path().join("blobs").join(blob.id.to_string()),
        vec![0; DATA.len()],
    )
    .unwrap();
    assert!(receiver.checked(late).send.is_empty());
    let failed = checked(&mut receiver, retry);
    assert_eq!(failed.error, Some(Error::Unavailable));
    assert!(failed.send.is_empty());
    assert_eq!(receiver.view()[0]["failure"], "integrity");
    assert_eq!(receiver.view()[0]["retention"], "saving");
    assert_eq!(fetch(cmd(&mut receiver, "download")).3, 0);
}

#[test]
fn a_cancelled_install_cannot_complete_or_displace_the_next_check() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval));
    receiver.measured(&key, attempt, blob);
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    let late = receiver
        .published(&key, attempt)
        .checks
        .pop()
        .unwrap()
        .run();
    sender.receive("b", cmd(&mut receiver, "cancel").send.remove(0));
    // A recorder's cancellation cannot be undone by the sender. A later
    // private download may succeed, but neither result certifies retention.
    let renewal = cmd(&mut sender, "approve");
    assert!(renewal.send.is_empty());
    assert_eq!(renewal.error.unwrap().to_string(), "closed");
    let (_, next, _, _) = fetch(cmd(&mut receiver, "download"));
    assert!(next > attempt);
    receiver.measured(&key, next, blob);
    let current = receiver.published(&key, next);
    assert!(receiver.checked(late).send.is_empty());
    assert_eq!(receiver.view()[0]["download"], "publishing");
    let receipt = checked(&mut receiver, current);
    assert!(receipt.send.is_empty());
    assert_eq!(receiver.view()[0]["download"], "cached");
    assert_eq!(receiver.view()[0]["refusal"], "cancelled");
}

#[test]
fn reconnect_and_approval_share_startup_checks_but_not_results_between_offers() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    for id in ["1", "2"] {
        let path = a.dir.path().join(id);
        fs::write(&path, id).unwrap();
        let action = |op| json!({"op":op,"chat":"#dev","id":id});
        let mut offer = action("offer");
        offer["path"] = json!(path);
        receiver.receive("a", line(&mut sender, offer).send.remove(0));
        let approval = line(&mut sender, action("approve")).send.pop().unwrap();
        let (key, attempt, blob, _) = fetch(receiver.receive("a", approval));
        receiver.measured(&key, attempt, blob);
        b.store
            .import_verified(id.as_bytes(), blob, POLICY.max_bytes)
            .unwrap();
        assert!(retained(&publish(&mut receiver, &key, attempt)));
    }
    drop(receiver);
    let bad = b.store.import(&b"1"[..], 1).unwrap();
    fs::write(b.dir.path().join("blobs").join(bad.id.to_string()), b"x").unwrap();
    let mut receiver = b.recipient();
    let mut jobs = receiver.check_caches();
    assert_eq!(jobs.len(), 2);
    let replay = receiver.connected();
    assert!(replay.checks.is_empty() && replay.send.is_empty());
    for message in sender.connected().send {
        let reply = receiver.receive("a", message);
        assert!(reply.checks.is_empty() && !retained(&reply));
    }
    let good = receiver.checked(jobs.pop().unwrap().run());
    assert!(retained(&good));
    assert_eq!(json!(good.send[0])["file"]["id"], "2");
    let loss = receiver.checked(jobs.pop().unwrap().run());
    assert!(matches!(
        loss.send[..],
        [Message::Retention {
            retention: Retention::Expired,
            ..
        }]
    ));
    assert_eq!(receiver.view()[0]["failure"], "integrity");
    assert_eq!(receiver.view()[1]["download"], "cached");
    let replay = receiver.connected();
    let revoke = line(&mut sender, json!({"op":"revoke","chat":"#dev","id":"2"}));
    receiver.receive("a", revoke.send[0].clone());
    assert!(checked(&mut receiver, replay).send.is_empty());
    assert_eq!(receiver.view()[1]["retention"], "revoked");
}

#[test]
fn a_bad_preexisting_cache_is_replaced_only_for_a_current_request() {
    for op in ["download", "approve", "cancel"] {
        let (a, b) = (Profile::new(), Profile::new());
        let (mut sender, mut receiver) = (a.sender(), b.recipient());
        receiver.connected();
        receiver.receive("a", a.offer(&mut sender));
        let (key, attempt, blob, _) = fetch(cmd(&mut receiver, "download"));
        receiver.measured(&key, attempt, blob);
        b.store
            .import_verified(DATA, blob, POLICY.max_bytes)
            .unwrap();
        publish(&mut receiver, &key, attempt);
        let check = if op == "approve" {
            let approval = cmd(&mut sender, "approve").send.pop().unwrap();
            receiver.receive("a", approval)
        } else {
            cmd(&mut receiver, "download")
        };
        if op == "cancel" {
            cmd(&mut receiver, "cancel");
        }
        fs::remove_file(b.dir.path().join("blobs").join(blob.id.to_string())).unwrap();
        let result = checked(&mut receiver, check);
        assert!(!retained(&result));
        if op == "cancel" {
            assert!(result.transfers.is_empty());
        } else {
            let (_, next, _, offset) = fetch(result);
            assert!(next > attempt);
            assert_eq!(offset, 0);
        }
    }
}

#[hegel::test]
fn lost_caches_do_not_block_replay_or_reopen_closed_shares(tc: TestCase) {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    let other = b.dir.path().join("other");
    fs::write(&other, b"independent bytes").unwrap();
    let outgoing = line(
        &mut receiver,
        json!({"op":"offer","id":"2","chat":"#dev","path":other}),
    )
    .send
    .remove(0);
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approved = tc.draw(gs::booleans());
    let start = if approved {
        receiver.receive("a", cmd(&mut sender, "approve").send.pop().unwrap())
    } else {
        cmd(&mut receiver, "download")
    };
    let (key, attempt, blob, _) = fetch(start);
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    receiver.measured(&key, attempt, blob);
    assert_eq!(retained(&publish(&mut receiver, &key, attempt)), approved);
    let end = tc.draw(gs::sampled_from(&["open", "revoke", "expire"]));
    if end != "open" {
        receiver.receive("a", cmd(&mut sender, end).send.remove(0));
    }
    receiver.disconnected();
    let path = b.dir.path().join("blobs").join(blob.id.to_string());
    let failure = if tc.draw(gs::booleans()) {
        fs::remove_file(path).unwrap();
        "disk"
    } else {
        fs::write(path, vec![0; DATA.len()]).unwrap();
        "integrity"
    };
    if tc.draw(gs::booleans()) {
        drop(receiver);
        receiver = b.recipient();
    }
    let mut replay = receiver.connected();
    assert_eq!(replay.error, None);
    assert!(replay.send.contains(&outgoing));
    assert!(!retained(&replay));
    assert!(replay.transfers.is_empty());
    let mut sent = std::mem::take(&mut replay.send);
    let loss = checked(&mut receiver, replay);
    assert!(!retained(&loss));
    sent.extend(loss.send);
    drop(receiver);
    let mut receiver = b.recipient();
    assert_eq!(receiver.connected().send, sent);
    let row = &receiver.view()[1];
    assert_eq!(row["bytes"], 0);
    assert!(row["saved_bytes"].is_null());
    assert_eq!(row["retryable"], end == "open");
    if end == "open" {
        assert_eq!(row["failure"], failure);
        assert_eq!(row["download"], "failed");
        assert_eq!(
            row["retention"],
            if approved { "expired" } else { "unrequested" }
        );
        let (_, retry, _, offset) = fetch(cmd(&mut receiver, "download"));
        assert!(retry > attempt);
        assert_eq!(offset, 0);
        b.store
            .import_verified(DATA, blob, POLICY.max_bytes)
            .unwrap();
        receiver.measured(&key, retry, blob);
        assert!(!retained(&publish(&mut receiver, &key, retry)));
        assert_eq!(receiver.view()[1]["download"], "cached");
    } else {
        assert_eq!(row["download"], "closed");
        assert!(cmd(&mut receiver, "download").transfers.is_empty());
    }
}

#[test]
fn export_requires_publication_and_preserves_an_existing_destination() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let (key, attempt, blob, _) = fetch(cmd(&mut receiver, "download"));
    let path = b.dir.path().join("save");
    let export = json!({"op":"export","chat":"#dev","id":"1","path":path});
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    receiver.measured(&key, attempt, blob);
    assert_eq!(
        line(&mut receiver, export.clone()).error,
        Some(Error::Unavailable)
    );
    assert!(!path.exists());
    publish(&mut receiver, &key, attempt);
    fs::write(&path, "unrelated").unwrap();
    assert_eq!(
        line(&mut receiver, export).error,
        Some(Error::DestinationExists)
    );
    assert_eq!(fs::read(path).unwrap(), b"unrelated");
}

#[test]
fn a_cache_hit_is_not_consent_or_recorder_policy() {
    let (a, b) = (Profile::new(), Profile::new());
    let mut sender = a.sender();
    let mut receiver = b
        .open(
            "b",
            "a",
            Policy {
                recorder: false,
                ..POLICY
            },
        )
        .unwrap();
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let (key, attempt, blob, _) = fetch(cmd(&mut receiver, "download"));
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    receiver.measured(&key, attempt, blob);
    assert!(publish(&mut receiver, &key, attempt).send.is_empty());
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let result = receiver.receive("a", approval);
    assert!(matches!(
        result.send[..],
        [Message::Retention {
            retention: Retention::Refused,
            ..
        }]
    ));
    assert!(result.transfers.is_empty());
    assert_eq!(receiver.view()[0]["refusal"], "policy");
    sender.receive("b", result.send[0].clone());
    assert_eq!(sender.view()[0]["refusal"], "policy");
    assert_eq!(sender.view()[0]["can_approve"], true);
    drop(receiver);
    let mut receiver = b.recipient();
    let renewal = cmd(&mut sender, "approve").send.pop().unwrap();
    let confirmed = receiver.receive("a", renewal);
    assert!(confirmed.transfers.is_empty());
    let confirmed = checked(&mut receiver, confirmed);
    assert!(retained(&confirmed));
    sender.receive("b", confirmed.send[0].clone());
    assert_eq!(sender.view()[0]["retention"], "retained");
}

#[test]
fn disabling_recording_withdraws_the_lease_before_recovery() {
    for installed in [false, true] {
        let (a, b) = (Profile::new(), Profile::new());
        let (mut sender, mut receiver) = (a.sender(), b.recipient());
        receiver.connected();
        receiver.receive("a", a.offer(&mut sender));
        let approval = cmd(&mut sender, "approve").send.pop().unwrap();
        let (key, attempt, blob, _) = fetch(receiver.receive("a", approval.clone()));
        let old = if installed {
            b.store
                .import_verified(DATA, blob, POLICY.max_bytes)
                .unwrap();
            receiver.measured(&key, attempt, blob);
            publish(&mut receiver, &key, attempt)
        } else {
            receiver.progress(&key, attempt, 8)
        };
        sender.receive("b", old.send[0].clone());
        drop(receiver);
        let mut disabled = b
            .open(
                "b",
                "a",
                Policy {
                    recorder: false,
                    ..POLICY
                },
            )
            .unwrap();
        assert!(disabled.pending_stages().is_empty());
        assert!(disabled.recover_stages().unwrap().is_empty());
        let withdrawal = disabled.connected();
        assert!(withdrawal.transfers.is_empty());
        let status = if installed { "revoked" } else { "refused" };
        assert_eq!(disabled.view()[0]["retention"], status);
        if !installed {
            assert_eq!(disabled.view()[0]["refusal"], "policy");
        }
        assert_eq!(
            disabled.view()[0]["controls"],
            if installed {
                json!(["open", "export"])
            } else {
                json!(["download"])
            }
        );
        assert_eq!(
            disabled.receive("a", approval.clone()).send,
            withdrawal.send
        );
        sender.receive("b", withdrawal.send[0].clone());
        sender.receive("b", old.send[0].clone());
        assert_eq!(sender.view()[0]["retention"], status);
        assert_eq!(sender.view()[0]["access"], "open");
        assert_eq!(
            sender.view()[0]["controls"],
            json!(["open", "approve", "revoke", "expire"])
        );
        drop(disabled);
        let mut receiver = b.recipient();
        let replay = receiver.connected();
        assert_eq!(replay.send, withdrawal.send);
        assert!(receiver.receive("a", approval).transfers.is_empty());
        let renewal = cmd(&mut sender, "approve").send.pop().unwrap();
        let renewed = receiver.receive("a", renewal);
        if installed {
            assert!(renewed.checks.is_empty() && !retained(&renewed));
            assert!(retained(&checked(&mut receiver, replay)));
        } else {
            assert_eq!(fetch(renewed).3, 0);
        }
    }
}

#[test]
fn local_read_failure_withdraws_only_the_matching_cached_attempt() {
    use lalia::files::Local;
    for op in ["open", "export"] {
        let (a, b) = (Profile::new(), Profile::new());
        let (mut sender, mut receiver) = (a.sender(), b.recipient());
        receiver.connected();
        receiver.receive("a", a.offer(&mut sender));
        let approval = cmd(&mut sender, "approve").send.pop().unwrap();
        let (key, attempt, blob, _) = fetch(receiver.receive("a", approval));
        b.store
            .import_verified(DATA, blob, POLICY.max_bytes)
            .unwrap();
        receiver.measured(&key, attempt, blob);
        let retained_copy = publish(&mut receiver, &key, attempt);
        sender.receive("b", retained_copy.send[0].clone());
        let mut action = json!({"op":op,"id":"1","chat":"#dev","sender":"a"});
        if op == "export" {
            action["path"] = json!(b.dir.path().join("missing").join("save"));
            assert_eq!(
                line(&mut receiver, action.clone()).error,
                Some(Error::InvalidPath)
            );
            assert_eq!(receiver.view()[0]["retention"], "retained");
            action["path"] = json!(b.dir.path().join("save"));
        }
        let input = serde_json::to_vec(&json!({"op":"file","seq":6,"action":action})).unwrap();
        let Local::Work(job) = receiver.begin(&input).unwrap() else {
            panic!()
        };
        fs::remove_file(b.dir.path().join("blobs").join(blob.id.to_string())).unwrap();
        let late = job.run();
        let lost = line(&mut receiver, action);
        assert_eq!(lost.error, Some(Error::Unavailable));
        assert_eq!(receiver.view()[0]["last_check"], "lost");
        assert!(lost.file_path.is_none() && lost.file_stamp.is_none());
        assert_eq!(
            receiver.view()[0]["controls"],
            json!(["download", "cancel"])
        );
        sender.receive("b", lost.send[0].clone());
        assert_eq!(sender.view()[0]["retention"], "expired");
        let renewal = cmd(&mut sender, "approve").send.pop().unwrap();
        let (_, next, _, _) = fetch(receiver.receive("a", renewal));
        b.store
            .import_verified(DATA, blob, POLICY.max_bytes)
            .unwrap();
        receiver.measured(&key, next, blob);
        assert!(retained(&publish(&mut receiver, &key, next)));
        let stale = receiver.complete(Some(6), late);
        assert_eq!(receiver.view()[0]["last_check"], "verified");
        assert_eq!(stale.error, Some(Error::Unavailable));
        assert_eq!(stale.seq, Some(6));
        assert!(stale.send.is_empty());
        assert_eq!(receiver.view()[0]["retention"], "retained");
    }
}

#[test]
fn only_a_matching_authenticated_open_advertisement_enables_retry() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    let offer = a.offer(&mut sender);
    receiver.connected();
    receiver.receive("a", offer.clone());
    let (key, attempt, _, _) = fetch(cmd(&mut receiver, "download"));
    receiver.progress(&key, attempt, 8);
    receiver.failed(&key, attempt, ErrorKind::PermissionDenied);
    assert_eq!(
        receiver.receive("eve", offer.clone()).error,
        Some(Error::WrongPeer)
    );
    let mut wrong = json!(offer);
    wrong["filename"] = json!("other");
    assert_eq!(
        receiver
            .receive("a", serde_json::from_value(wrong).unwrap())
            .error,
        Some(Error::Core(Core::ConflictingOffer))
    );
    assert_eq!(receiver.view()[0]["retryable"], false);
    assert_eq!(receiver.view()[0]["controls"], json!(["cancel"]));
    assert!(cmd(&mut receiver, "download").transfers.is_empty());
    assert!(receiver.receive("a", offer.clone()).transfers.is_empty());
    assert_eq!(receiver.view()[0]["retryable"], true);
    assert_eq!(
        receiver.view()[0]["controls"],
        json!(["download", "cancel"])
    );
    drop(receiver);
    let mut receiver = b.recipient();
    assert!(receiver.reconcile(&key, 8).transfers.is_empty());
    assert!(receiver.connected().transfers.is_empty());
    let (_, next, _, offset) = fetch(cmd(&mut receiver, "download"));
    assert!(next > attempt);
    assert_eq!(offset, 8);
    receiver.failed(&key, next, ErrorKind::PermissionDenied);
    receiver.receive("a", cmd(&mut sender, "revoke").send.remove(0));
    receiver.receive("a", offer);
    assert!(cmd(&mut receiver, "download").transfers.is_empty());
    assert_eq!(receiver.view()[0]["access"], "revoked");
}

#[test]
fn early_revocation_cannot_block_an_explicit_first_approval() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    let offer = a.offer(&mut sender);
    receiver.connected();
    receiver.receive("a", offer.clone());
    let mut early =
        json!({"op":"retention","file":json!(offer)["file"],"retention":"Revoked","future":null});
    assert!(serde_json::from_value::<Message>(early.clone()).is_err());
    early.as_object_mut().unwrap().remove("future");
    let revoked = serde_json::from_value::<Message>(early).unwrap();
    assert_eq!(sender.receive("b", revoked.clone()).error, None);
    assert_eq!(sender.view()[0]["retention"], "unrequested");
    drop(sender);
    let mut sender = a.sender();
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    fetch(receiver.receive("a", approval));
    sender.receive("b", revoked);
    assert_eq!(sender.view()[0]["retention"], "saving");
}

#[hegel::test]
fn only_explicit_renewal_can_restart_a_source_denied_save(tc: TestCase) {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    let offer = a.offer(&mut sender);
    receiver.receive("a", offer.clone());
    let mut stale = Vec::new();
    let mut old_approvals = Vec::new();
    for lease in 0..2 {
        let approval = cmd(&mut sender, "approve").send.pop().unwrap();
        let encoded = json!(approval);
        assert_eq!(encoded.get("lease").is_none(), lease == 0);
        let result = receiver.receive("a", serde_json::from_value(encoded).unwrap());
        stale.extend(result.send.clone());
        let (key, attempt, _, offset) = fetch(result);
        let mut progress = receiver.progress(&key, attempt, offset + 1);
        assert_eq!(sender.receive("b", progress.send[0].clone()).error, None);
        stale.append(&mut progress.send);
        let refused = receiver.failed(&key, attempt, ErrorKind::PermissionDenied);
        assert_eq!(receiver.view()[0]["refusal"], "source_denied");
        old_approvals.push(approval);
        // Reconnect before the sender learns of the refusal.
        drop(receiver);
        receiver = b.recipient();
        for (key, _, n) in receiver.pending_stages() {
            assert!(receiver.reconcile(&key, n).transfers.is_empty());
        }
        assert!(receiver.connected().transfers.is_empty());
        for frame in sender.connected().send {
            let result = receiver.receive("a", frame);
            assert!(result.transfers.is_empty());
            assert_eq!(receiver.view()[0]["refusal"], "source_denied");
        }
        let receipt = refused.send[0].clone();
        assert_eq!(json!(receipt).get("lease").is_none(), lease == 0);
        sender.receive("b", receipt.clone());
        stale.push(receipt);
        drop(sender);
        sender = a.sender();
        assert_eq!(sender.view()[0]["can_approve"], true);
    }
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    assert_eq!(json!(approval)["lease"], 2);
    assert_eq!(sender.view()[0]["can_approve"], false);
    for receipt in tc.draw(gs::permutations(&stale)) {
        assert_eq!(sender.receive("b", receipt).error, None);
        assert_eq!(sender.view()[0]["saved_bytes"], 0);
    }
    old_approvals.extend([offer, approval.clone(), approval.clone()]);
    let mut started = None;
    for frame in tc.draw(gs::permutations(&old_approvals)) {
        let first = started.is_none() && frame == approval;
        let result = receiver.receive("a", frame);
        if first {
            started = Some(fetch(result));
        } else {
            assert!(result.transfers.is_empty());
        }
    }
    let (key, attempt, blob, _) = started.unwrap();
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    receiver.measured(&key, attempt, blob);
    let receipt = publish(&mut receiver, &key, attempt).send.remove(0);
    assert_eq!(json!(receipt)["lease"], 2);
    sender.receive("b", receipt);
    assert_eq!(sender.view()[0]["retention"], "retained");
}

#[hegel::test]
fn sender_cannot_override_a_recorders_local_cancel(tc: TestCase) {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    let offer = a.offer(&mut sender);
    receiver.receive("a", offer.clone());
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, _, _) = fetch(receiver.receive("a", approval.clone()));
    receiver.progress(&key, attempt, 1);
    let suspended = tc.draw(gs::booleans());
    if suspended {
        receiver.disconnected();
    }
    let cancelled = cmd(&mut receiver, "cancel");
    assert!(matches!(
        cancelled.transfers[..],
        [Transfer::Stop { discard: true, .. }]
    ));
    let notice = if suspended {
        let replay = receiver.connected();
        assert!(replay.transfers.is_empty());
        replay
    } else {
        cancelled
    };
    sender.receive("b", notice.send[0].clone());
    assert_eq!(sender.view()[0]["can_approve"], false);
    assert_eq!(
        cmd(&mut sender, "approve").error,
        Some(Error::Core(Core::Closed))
    );
    drop(receiver);
    let mut receiver = b.recipient();
    receiver.connected();
    let mut renewed = approval.clone();
    if let Message::Approve { lease, .. } = &mut renewed {
        *lease = tc.draw(gs::integers::<u64>().min_value(1));
    }
    for frame in tc.draw(gs::permutations(&[offer, approval, renewed])) {
        let reply = receiver.receive("a", frame);
        assert!(reply.transfers.is_empty());
        assert_eq!(receiver.view()[0]["refusal"], "cancelled");
    }
    // A manual local download remains possible without accepting a lease.
    fetch(cmd(&mut receiver, "download"));
    assert_eq!(receiver.view()[0]["retention"], "refused");
}

#[test]
fn resume_live_staging_and_reconcile_a_missing_file_after_restart() {
    let (a, b) = (Profile::new(), Profile::new());
    let mut receiver = b.recipient();
    receiver.receive("a", a.offer(&mut a.sender()));
    assert!(cmd(&mut receiver, "download").transfers.is_empty());
    let (key, attempt, blob, _) = fetch(receiver.connected());
    receiver.progress(&key, attempt, 8);
    let unblock = b.block_incoming_writes();
    assert!(matches!(
        receiver.disconnected().transfers[..],
        [Transfer::Stop { discard: false, .. }]
    ));
    unblock();
    let (_, second, _, offset) = fetch(receiver.connected());
    assert_eq!(offset, 8);
    assert!(second > attempt);
    drop(receiver);
    let mut receiver = b.recipient();
    assert_eq!(receiver.pending_stages(), [(key.clone(), blob, 8)]);
    assert_eq!(
        receiver.connected().error,
        Some(Error::Core(Core::InvalidStage))
    );
    assert_eq!(receiver.reconcile(&key, 0).error, None);
    assert!(receiver.pending_stages().is_empty());
    let (_, third, _, offset) = fetch(receiver.connected());
    assert_eq!(offset, 0);
    assert!(third > second);
    assert!(receiver.measured(&key, second, blob).transfers.is_empty());
    receiver.failed(&key, third, ErrorKind::PermissionDenied);
    assert!(receiver.connected().transfers.is_empty());
    assert_eq!(receiver.view()[0]["waiting_for"], "source_denied");
    assert_eq!(receiver.view()[0]["retryable"], false);
    assert!(cmd(&mut receiver, "download").transfers.is_empty());
}

#[test]
fn archived_stages_survive_cleanup_without_becoming_active() {
    let (a, b) = (Profile::new(), Profile::new());
    let mut receiver = b.recipient();
    receiver.connected();
    receiver.receive("a", a.offer(&mut a.sender()));
    let (key, attempt, blob, _) = fetch(cmd(&mut receiver, "download"));
    let stage = |key| Staged::resume(b.store.clone(), blob, POLICY.max_bytes, key, 0).unwrap();
    drop(stage(&key));
    let path = fs::read_dir(b.dir.path().join("blobs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&path, DATA).unwrap();
    receiver.measured(&key, attempt, blob);
    drop(receiver);
    drop(stage(&("#dev".into(), "a".into(), "orphan".into())));
    let peer = Peer::new("b".into(), "a".into())
        .with_chats(lalia::directory().filter(|c| c.id != "#dev").collect())
        .unwrap();
    let mut hidden =
        Coordinator::open(b.dir.path(), peer, "b", "a", b.store.clone(), POLICY).unwrap();
    assert!(hidden.recover_stages().unwrap().is_empty());
    assert_eq!(hidden.view(), json!([]));
    assert!(hidden.connected().send.is_empty());
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    drop(hidden);
    let mut receiver = b.recipient();
    assert!(matches!(
        &receiver.recover_stages().unwrap()[..],
        [Transfer::Fetch { key: recovered, offset, .. }] if recovered == &key && *offset == blob.size
    ));
}

#[test]
fn a_locked_checkpoint_fails_only_its_download_and_can_retry_from_zero() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval));
    receiver.progress(&key, attempt, 8);
    drop(receiver);
    let locked = Staged::resume(b.store.clone(), blob, POLICY.max_bytes, &key, 0).unwrap();
    let mut receiver = b.recipient();
    assert!(receiver.recover_stages().unwrap().is_empty());
    assert!(receiver.pending_stages().is_empty());
    let replay = receiver.connected();
    assert_eq!(replay.error, None);
    assert!(matches!(
        replay.send[..],
        [Message::Retention {
            retention: Retention::Saving(0),
            ..
        }]
    ));
    assert!(replay.transfers.is_empty());
    assert_eq!(receiver.view()[0]["failure"], "disk");
    assert_eq!(receiver.view()[0]["retryable"], true);
    drop(locked);
    let (_, retry, _, offset) = fetch(cmd(&mut receiver, "download"));
    assert_eq!(offset, 0);
    assert!(retry > attempt);
}

#[test]
fn live_stage_loss_never_denies_the_sender_or_reuses_a_missing_prefix() {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval));
    receiver.progress(&key, attempt, 8);
    let failed = receiver.stage_failed(&key, attempt);
    assert_eq!(failed.error, None);
    assert!(!retained(&failed));
    let row = &receiver.view()[0];
    assert_eq!(row["failure"], "disk");
    assert_eq!(row["source_status"], "allowed");
    assert_eq!(row["saved_bytes"], 0);
    assert_eq!(row["controls"], json!(["download", "cancel"]));
    let (_, next, _, offset) = fetch(cmd(&mut receiver, "download"));
    assert_eq!(offset, 0);
    receiver.stage_failed(&key, attempt);
    assert_eq!(receiver.view()[0]["download"], "fetching");
    receiver.measured(&key, next, blob);
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    assert!(retained(&publish(&mut receiver, &key, next)));
    receiver.stage_failed(&key, next);
    assert_eq!(receiver.view()[0]["download"], "cached");
}

#[test]
fn full_stages_remeasure_offline_on_restart_and_disk_retry() {
    let (a, b) = (Profile::new(), Profile::new());
    let mut receiver = b.recipient();
    receiver.connected();
    receiver.receive("a", a.offer(&mut a.sender()));
    let (key, attempt, blob, _) = fetch(cmd(&mut receiver, "download"));
    receiver.progress(&key, attempt, 8);
    receiver.failed(&key, attempt, ErrorKind::ConnectionReset);
    assert_eq!(receiver.view()[0]["retryable"], true);
    assert_eq!(receiver.view()[0]["waiting_for"], "source_failed");
    let (_, second, _, offset) = fetch(cmd(&mut receiver, "download"));
    assert_eq!(offset, 8);
    receiver.measured(&key, second, blob);
    drop(receiver);
    let mut receiver = b.recipient();
    assert_eq!(receiver.pending_stages(), [(key.clone(), blob, blob.size)]);
    let (_, third, _, offset) = fetch(receiver.reconcile(&key, blob.size));
    assert_eq!(offset, blob.size);
    assert_eq!(receiver.view()[0]["sender_online"], false);
    assert!(receiver.disconnected().transfers.is_empty());
    assert!(matches!(
        receiver.measured(&key, third, blob).transfers[..],
        [Transfer::Publish { .. }]
    ));
    receiver.failed(&key, third, ErrorKind::StorageFull);
    assert_eq!(receiver.view()[0]["download"], "failed");
    assert_eq!(receiver.view()[0]["failure"], "disk");
    assert_eq!(receiver.view()[0]["retryable"], true);
    let (_, fourth, _, offset) = fetch(cmd(&mut receiver, "download"));
    assert_eq!(offset, blob.size);
    assert!(receiver.published(&key, third).transfers.is_empty());
    receiver.measured(&key, fourth, blob);
    b.store
        .import_verified(DATA, blob, POLICY.max_bytes)
        .unwrap();
    assert_eq!(publish(&mut receiver, &key, fourth).error, None);
    assert_eq!(receiver.view()[0]["download"], "cached");
}

#[hegel::test]
fn reoffer_identical_bytes_in_one_chat_keeps_one_post_per_offer(tc: TestCase) {
    let a = Profile::new();
    let mut files = a.sender();
    let mut chat = Driver::paired(
        &a.dir.path().join("chat"),
        Peer::new("a".into(), "b".into()),
    )
    .unwrap();
    a.offer(&mut files);
    chat.post_attachments(files.attachments(), 10).unwrap();
    let fresh = tc.draw(gs::booleans());
    let id = if fresh { "2" } else { "1" };
    let path = a.dir.path().join("case.zip");
    let offer = json!({"op":"offer","id":id,"chat":"#dev","path":path});
    assert_eq!(line(&mut files, offer).error, None);
    chat.post_attachments(files.attachments(), 20).unwrap();
    let mut view = chat.snapshot(None, None);
    view["files"] = json!(files.view());
    chat.link_attachments(&mut view);
    assert!(view["file_error"].is_null());
    assert_eq!(
        view["rows"].as_array().unwrap().len(),
        1 + usize::from(fresh)
    );
    assert_eq!(view["files"][0]["ts"], 10);
    if fresh {
        assert_eq!(view["files"][1]["ts"], 20);
        assert_eq!(view["files"][0]["blob"], view["files"][1]["blob"]);
        assert_ne!(view["files"][0]["post_id"], view["files"][1]["post_id"]);
    }
}

#[hegel::test]
fn attachment_repair_is_idempotent_across_crashes_replay_and_closure(tc: TestCase) {
    let a = Profile::new();
    let open = || {
        Driver::paired(
            &a.dir.path().join("chat"),
            Peer::new("a".into(), "b".into()),
        )
        .unwrap()
    };
    let mut files = a.sender();
    a.offer(&mut files);
    // Start in the crash gap: a durable offer but no corresponding post.
    let mut chat = open();
    let mut first = None;
    let mut events = tc.draw(gs::permutations(&[
        "repair", "revoke", "restart", "repair", "restart",
    ]));
    events.push("repair");
    for (i, event) in events.into_iter().enumerate() {
        match event {
            "restart" => {
                drop(chat);
                drop(files);
                chat = open();
                files = a.sender();
            }
            "revoke" => assert_eq!(cmd(&mut files, "revoke").error, None),
            _ => {
                let now = i64::try_from(i).unwrap();
                first.get_or_insert(now);
                assert!(
                    chat.post_attachments(files.attachments(), now)
                        .unwrap()
                        .is_empty()
                );
            }
        }
        let view = chat.snapshot(None, None);
        assert_eq!(
            view["rows"].as_array().unwrap().len(),
            usize::from(first.is_some())
        );
        if let Some(ts) = first {
            assert_eq!(view["rows"][0]["file"], json!({"sender":"a","id":"1"}));
            assert_eq!(view["rows"][0]["ts"], ts);
        }
    }
    let [send] = chat.apply(Input::Connected).unwrap().try_into().unwrap();
    let b = Profile::new();
    let mut other = Driver::paired(
        &b.dir.path().join("chat"),
        Peer::new("b".into(), "a".into()),
    )
    .unwrap();
    other.apply(Input::Connected).unwrap();
    // Both endpoints can use the very same file ID in the same chat.
    other
        .post_attachments([("#dev", "1", "local.zip")].into_iter(), 90)
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            other.receive_frame(send.frame.clone()).unwrap(),
            Ack::ACCEPTED
        );
    }
    let (page, _) = other.line(br#"{"op":"snapshot","limit":1}"#);
    assert_eq!(page["rows"][0]["file"], json!({"sender":"a","id":"1"}));
    assert_eq!(page["extra"][0]["file"], json!({"sender":"b","id":"1"}));
    assert_eq!(page["windows"]["#dev"]["total"], 2);
}

#[test]
fn legacy_post_collision_does_not_block_other_attachments() {
    let dir = tempfile::tempdir().unwrap();
    let mut chat =
        Driver::paired(&dir.path().join("chat"), Peer::new("a".into(), "b".into())).unwrap();
    let id = format!("file-{}", blake3::hash(b"old"));
    // Simulate an old client that did not reserve the attachment namespace.
    chat.apply(
        serde_json::from_value(json!({
            "op":"submit","chat":"#dev","id":id,"text":"unrelated"
        }))
        .unwrap(),
    )
    .unwrap();
    let offers = [("#dev", "old", "old.zip"), ("#dev", "new", "new.zip")];
    chat.apply(Input::Connected).unwrap();
    assert_eq!(
        chat.post_attachments(offers.into_iter(), 123)
            .unwrap()
            .len(),
        2
    );
    assert!(
        chat.post_attachments(offers.into_iter(), 124)
            .unwrap()
            .is_empty()
    );
    let mut view = chat.snapshot(None, None);
    view["files"] = json!([
        {"chat":"#dev","sender":"a","id":"old","outgoing":true},
        {"chat":"#dev","sender":"a","id":"new","outgoing":true}
    ]);
    chat.link_attachments(&mut view);
    assert_eq!(view["rows"][0]["text"], "unrelated");
    assert!(view["rows"][0].get("file").is_none());
    assert_ne!(view["files"][0]["post_id"], id);
    assert_eq!(view["files"][0]["post_id"], view["rows"][1]["id"]);
    assert_eq!(view["files"][0]["ts"], 123);
    assert!(view["file_error"].is_null());
    assert_eq!(view["files"][1]["post_id"], view["rows"][2]["id"]);
    assert_eq!(view["files"][1]["ts"], 123);
}

#[hegel::test]
fn reordered_control_frames_cannot_expand_authority(tc: TestCase) {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    let offer = a.offer(&mut sender);
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let closed = cmd(&mut sender, "expire").send.remove(0);
    let mut wrong = approval.clone();
    if let Message::Approve { file, .. } = &mut wrong {
        file.size += 1;
    }
    receiver.connected();
    let mut seen = false;
    let mut expired = false;
    let mut approved = false;
    for (peer, message) in tc.draw(gs::permutations(&[
        ("a", offer.clone()),
        ("eve", approval.clone()),
        ("a", approval.clone()),
        ("a", wrong),
        ("a", offer.clone()),
        ("a", closed.clone()),
        ("a", approval.clone()),
    ])) {
        let result = receiver.receive(peer, message.clone());
        if peer == "a" {
            seen |= message == offer || message == closed;
            expired |= message == closed;
            approved |= seen && !expired && message == approval;
        }
        assert!(!retained(&result));
        assert_eq!(receiver.view().as_array().unwrap().len(), usize::from(seen));
        if seen {
            assert_eq!(receiver.view()[0]["access"] == "expired", expired);
            assert_eq!(
                receiver.view()[0]["download"] == "fetching",
                approved && !expired
            );
        }
    }
    drop(receiver);
    assert_eq!(b.recipient().view()[0]["access"], "expired");
}

#[hegel::test]
fn late_transfer_events_cannot_confirm_an_uninstalled_or_cancelled_copy(tc: TestCase) {
    let (a, b) = (Profile::new(), Profile::new());
    let (mut sender, mut receiver) = (a.sender(), b.recipient());
    receiver.connected();
    receiver.receive("a", a.offer(&mut sender));
    let approval = cmd(&mut sender, "approve").send.pop().unwrap();
    let (key, attempt, blob, _) = fetch(receiver.receive("a", approval.clone()));
    let mut installed = false;
    let mut measured = false;
    let mut cancelled = false;
    let mut saved = false;
    let mut lost = false;
    for event in tc.draw(gs::permutations(&[
        "measure", "publish", "install", "cancel", "approve", "stale", "publish",
    ])) {
        let effects = match event {
            "measure" => {
                measured = !cancelled && !lost;
                receiver.measured(&key, attempt, blob)
            }
            "publish" => {
                saved |= measured && installed && !cancelled;
                lost |= measured && !installed;
                measured &= !lost;
                receiver.published(&key, attempt)
            }
            "install" => {
                b.store
                    .import_verified(DATA, blob, POLICY.max_bytes)
                    .unwrap();
                installed = true;
                continue;
            }
            "cancel" => {
                cancelled = true;
                cmd(&mut receiver, "cancel")
            }
            "approve" => receiver.receive("a", approval.clone()),
            "stale" => receiver.published(&key, attempt - 1),
            _ => unreachable!(),
        };
        let effects = if effects.checks.is_empty() {
            effects
        } else {
            checked(&mut receiver, effects)
        };
        assert!(!retained(&effects) || saved);
        assert_eq!(receiver.view()[0]["retention"] == "retained", saved);
        assert_eq!(receiver.view()[0]["download"] == "cached", saved);
    }
}
