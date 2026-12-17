use std::{fs, io::ErrorKind, sync::Arc};

use hegel::{TestCase, generators as gs};
use lalia::{
    Peer,
    blob::{Blob, BlobId, BlobStore},
    blob_transport::{BLOCK, Staged},
    files::{Coordinator, Effects, Error, Key, Local, Message, Policy, Reference, Transfer},
};
use lalia_core::files::{Access, Refusal, Retention};
use serde_json::json;

struct Profile {
    dir: tempfile::TempDir,
    store: Arc<BlobStore>,
}

impl Profile {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(BlobStore::open(dir.path().join("blobs")).unwrap());
        Self { dir, store }
    }

    fn open(&self, hide_dev: bool) -> Coordinator {
        let peer = Peer::new("b".into(), "a".into())
            .with_chats(
                lalia::directory()
                    .filter(|c| !hide_dev || c.id != "#dev")
                    .collect(),
            )
            .unwrap();
        Coordinator::open(
            self.dir.path(),
            peer,
            "b",
            "a",
            self.store.clone(),
            Policy {
                max_bytes: 8 * BLOCK,
                recorder: true,
                trust_recorder: false,
            },
        )
        .unwrap()
    }

    fn incoming(&self) -> std::path::PathBuf {
        fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "in"))
            .unwrap()
    }

    fn stage(&self) -> std::path::PathBuf {
        fs::read_dir(self.dir.path().join("blobs"))
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".lalia-stage-")
            })
            .unwrap()
            .path()
    }
}

fn offer(c: &mut Coordinator, id: &str, size: u64) -> Reference {
    let data = if size == 0 { &[][..] } else { id.as_bytes() };
    let file = Reference {
        chat: if id == "first" { "#dev" } else { "#design" }.into(),
        id: id.into(),
        size,
        hash: BlobId::from_bytes(*blake3::hash(data).as_bytes()),
    };
    let reply = announce(c, &file, Access::Open);
    assert!(
        reply.transfers.is_empty() && reply.send.is_empty(),
        "{reply:?}"
    );
    file
}

fn approve(c: &mut Coordinator, file: &Reference, lease: u64, fits: bool) -> Effects {
    let reply = c.receive(
        "a",
        Message::Approve {
            file: file.clone(),
            lease,
        },
    );
    assert_eq!(reply.error, None);
    let [
        Message::Retention {
            retention,
            reason,
            lease: received,
            ..
        },
    ] = reply.send.as_slice()
    else {
        panic!("missing receipt: {reply:?}");
    };
    assert_eq!(*received, lease);
    if fits {
        assert!(matches!(retention, Retention::Saving(_)));
    } else {
        assert_eq!(
            (*retention, *reason),
            (Retention::Refused, Some(Refusal::Policy))
        );
        assert!(reply.transfers.is_empty());
    }
    reply
}

fn announce(c: &mut Coordinator, file: &Reference, access: Access) -> Effects {
    let reply = c.receive(
        "a",
        Message::Offer {
            file: file.clone(),
            filename: "movie".into(),
            access,
        },
    );
    assert_eq!(reply.error, None);
    reply
}

fn fetch(effects: &Effects) -> (&Key, u64, Blob) {
    let [
        Transfer::Fetch {
            key, attempt, blob, ..
        },
    ] = &effects.transfers[..]
    else {
        panic!("{effects:?}")
    };
    (key, *attempt, *blob)
}

#[hegel::test]
fn closure_releases_once_after_the_last_writer_and_preserves_unrelated_payloads(tc: TestCase) {
    let size = tc.draw(gs::integers::<u64>().min_value(1).max_value(100));
    let online = tc.draw(gs::booleans());
    let access = if tc.draw(gs::booleans()) {
        Access::Revoked
    } else {
        Access::Expired
    };
    let profile = Profile::new();
    let orphan = profile.store.import(&b"orphan"[..], 6).unwrap();
    let mut c = profile.open(false);
    c.recover_recorder(size + orphan.size).unwrap();
    if online {
        c.connected();
    }
    let file = offer(&mut c, "first", size);
    let start = approve(&mut c, &file, 0, true);
    let other = offer(&mut c, "other", size);
    let stopped = announce(&mut c, &file, access);
    if online {
        let (key, attempt, blob) = fetch(&start);
        assert!(matches!(
            &stopped.transfers[..],
            [Transfer::Stop { discard: true, .. }]
        ));
        approve(&mut c, &other, 0, false);
        c.stage_closed(key, attempt + 1).unwrap();
        assert!(c.measured(key, attempt, blob).transfers.is_empty());
        approve(&mut c, &other, 1, false);
        c.stage_closed(key, attempt).unwrap();
        c.stage_closed(key, attempt).unwrap();
    } else {
        assert!(start.transfers.is_empty() && stopped.transfers.is_empty());
    }
    assert!(announce(&mut c, &file, access).transfers.is_empty());
    approve(&mut c, &other, 2, true);
    let more = offer(&mut c, "more", 1);
    approve(&mut c, &more, 0, false);
    profile.store.verify(orphan).unwrap();
}

#[hegel::test]
fn failure_refunds_only_the_missing_bytes_even_without_a_progress_callback(tc: TestCase) {
    let size = tc.draw(gs::integers::<u64>().min_value(2).max_value(100));
    let disk = tc.draw(gs::integers::<u64>().min_value(1).max_value(size - 1));
    let denied = tc.draw(gs::booleans());
    let profile = Profile::new();
    let mut c = profile.open(false);
    c.recover_recorder(size).unwrap();
    c.connected();
    let file = offer(&mut c, "first", size);
    let start = approve(&mut c, &file, 0, true);
    let (key, attempt, blob) = fetch(&start);
    let stage = Staged::resume(profile.store.clone(), blob, size, key, 0).unwrap();
    let path = profile.stage();
    fs::write(&path, vec![0; usize::try_from(disk).unwrap()]).unwrap();
    let end = if denied {
        c.failed(key, attempt, ErrorKind::PermissionDenied)
    } else {
        c.stage_failed(key, attempt)
    };
    assert_eq!(end.error, None);
    let expected = if denied {
        Retention::Refused
    } else {
        Retention::Expired
    };
    assert!(matches!(&end.send[..], [Message::Retention{retention, ..}] if *retention == expected));
    assert_eq!(c.stage_closed(key, attempt), Err(Error::Storage));
    assert_eq!(c.recorder_quota().unwrap()["unsettled"], 1);
    let other = offer(&mut c, "other", size - disk);
    approve(&mut c, &other, 0, false);
    drop(stage);
    if tc.draw(gs::booleans()) {
        c.disconnected();
        assert_eq!(c.connected().error, None);
    } else {
        c.stage_closed(key, attempt).unwrap();
    }
    let quota = c.recorder_quota().unwrap();
    assert_eq!(quota["unsettled"], 0);
    assert_eq!(quota["charged"], disk);
    assert_eq!(quota["remaining"], size - disk);
    c.stage_closed(key, attempt).unwrap();
    if tc.draw(gs::booleans()) {
        drop(c);
        c = profile.open(false);
        assert!(c.recover_recorder(size).unwrap().is_empty());
        assert!(c.connected().transfers.is_empty());
    }
    approve(&mut c, &other, 1, true);
    let more = offer(&mut c, "more", 1);
    approve(&mut c, &more, 0, false);
    assert_eq!(path.metadata().unwrap().len(), disk);
    offer(&mut c, "first", size);
    approve(&mut c, &file, 1, false);
    let discard = announce(&mut c, &file, Access::Revoked);
    assert!(matches!(
        discard.transfers.as_slice(),
        [Transfer::Stop { discard: true, .. }]
    ));
    profile.store.discard_stage(key, blob).unwrap();
    c.stage_closed(key, attempt).unwrap();
    let exact = offer(&mut c, "exact", disk);
    approve(&mut c, &exact, 0, true);
    approve(&mut c, &more, 1, false);
}

#[test]
fn stale_closure_cannot_release_an_offline_renewal_or_a_retryable_route() {
    let profile = Profile::new();
    let mut c = profile.open(false);
    c.recover_recorder(5).unwrap();
    c.connected();
    let first = offer(&mut c, "first", 5);
    let start = approve(&mut c, &first, 0, true);
    let [Transfer::Fetch { key, attempt, .. }] = &start.transfers[..] else {
        panic!()
    };
    c.failed(key, *attempt, ErrorKind::PermissionDenied);
    c.disconnected();
    offer(&mut c, "first", 5);
    assert!(approve(&mut c, &first, 1, true).transfers.is_empty());
    let other = offer(&mut c, "other", 1);
    c.stage_closed(key, *attempt).unwrap();
    approve(&mut c, &other, 0, false);
    let [Transfer::Fetch { attempt: next, .. }] = &c.connected().transfers[..] else {
        panic!()
    };
    assert!(*next > *attempt);
    c.stage_closed(key, *attempt).unwrap();
    assert!(c.stage_failed(key, *attempt).send.is_empty());
    assert!(
        c.failed(key, *next, ErrorKind::ConnectionReset)
            .send
            .is_empty()
    );
    c.stage_closed(key, *next).unwrap();
    approve(&mut c, &other, 1, false);
    assert_eq!(c.connected().transfers.len(), 1);
}

#[test]
fn bad_measurement_waits_for_discard_but_a_missing_install_has_no_stage_left() {
    for published in [false, true] {
        let profile = Profile::new();
        let mut c = profile.open(false);
        c.recover_recorder(5).unwrap();
        c.connected();
        let first = offer(&mut c, "first", 5);
        let other = offer(&mut c, "other", 5);
        let start = approve(&mut c, &first, 0, true);
        let (key, attempt, blob) = fetch(&start);
        let expired = if published {
            c.measured(key, attempt, blob);
            let job = c.published(key, attempt).checks.pop().unwrap();
            c.checked(job.run())
        } else {
            let lost = c.measured(key, attempt, Blob { size: 4, ..blob });
            assert!(matches!(
                lost.transfers.as_slice(),
                [Transfer::Stop { discard: true, .. }]
            ));
            approve(&mut c, &other, 0, false);
            c.stage_closed(key, attempt).unwrap();
            lost
        };
        assert!(matches!(
            &expired.send[..],
            [Message::Retention {
                retention: Retention::Expired,
                ..
            }]
        ));
        approve(&mut c, &other, 1, true);
        drop(c);
        let mut c = profile.open(false);
        assert!(c.recover_recorder(5).unwrap().is_empty());
        assert!(
            matches!(&c.connected().transfers[..], [Transfer::Fetch { key, .. }] if key.2 == "other")
        );
    }
}

#[hegel::test]
fn offline_approvals_replays_and_transient_denials_share_one_reservation(tc: TestCase) {
    let size = tc.draw(gs::integers::<u64>().min_value(1).max_value(100));
    let extra = tc.draw(gs::integers::<u64>().max_value(100));
    let second = tc.draw(gs::integers::<u64>().min_value(1).max_value(101));
    let profile = Profile::new();
    let mut c = profile.open(false);
    c.recover_recorder(size + extra).unwrap();
    let file = offer(&mut c, "first", size);
    for _ in 0..2 {
        assert!(approve(&mut c, &file, 0, true).transfers.is_empty());
    }
    if tc.draw(gs::booleans()) {
        drop(c);
        c = profile.open(false);
        c.recover_recorder(size + extra).unwrap();
    }
    let connected = c.connected();
    let [Transfer::Fetch { key, attempt, .. }] = connected.transfers.as_slice() else {
        panic!("{connected:?}")
    };
    c.failed(key, *attempt, ErrorKind::PermissionDenied);
    offer(&mut c, "first", size);
    assert_eq!(approve(&mut c, &file, 1, true).transfers.len(), 1);
    let another = offer(&mut c, "../second", second);
    approve(&mut c, &another, 0, second <= extra);
}

#[test]
fn a_failed_approval_commit_neither_spends_capacity_nor_starts_a_reader() {
    let profile = Profile::new();
    let mut c = profile.open(false);
    c.recover_recorder(5).unwrap();
    c.connected();
    let first = offer(&mut c, "first", 5);
    let other = offer(&mut c, "other", 5);
    let book = profile.incoming();
    let previous = book.with_extension("previous");
    fs::rename(&book, &previous).unwrap();
    fs::create_dir(&book).unwrap();
    let failure = c.receive(
        "a",
        Message::Approve {
            file: first.clone(),
            lease: 0,
        },
    );
    assert_eq!(failure.error, Some(Error::Storage));
    assert!(failure.transfers.is_empty() && failure.send.is_empty());
    fs::remove_dir(&book).unwrap();
    fs::rename(previous, book).unwrap();
    assert_eq!(approve(&mut c, &other, 0, true).transfers.len(), 1);
    approve(&mut c, &first, 0, false);
}

#[test]
fn a_live_prefix_reserves_its_suffix_and_an_archived_one_costs_only_its_disk_length() {
    let profile = Profile::new();
    let mut c = profile.open(false);
    c.recover_recorder(2 * BLOCK).unwrap();
    c.connected();
    let file = offer(&mut c, "first", 2 * BLOCK);
    let start = approve(&mut c, &file, 0, true);
    let [
        Transfer::Fetch {
            key, attempt, blob, ..
        },
    ] = start.transfers.as_slice()
    else {
        panic!("{start:?}")
    };
    drop(Staged::resume(profile.store.clone(), *blob, blob.size, key, 0).unwrap());
    let path = profile.stage();
    fs::write(&path, vec![0; usize::try_from(BLOCK).unwrap()]).unwrap();
    assert_eq!(c.progress(key, *attempt, BLOCK).error, None);
    drop(c);
    assert_eq!(
        profile.open(false).recover_recorder(2 * BLOCK - 1),
        Err(Error::TooLarge)
    );
    let mut c = profile.open(false);
    c.recover_recorder(2 * BLOCK).unwrap();
    assert!(matches!(
        &c.connected().transfers[..],
        [Transfer::Fetch { offset: BLOCK, .. }]
    ));
    drop(c);
    let mut hidden = profile.open(true);
    assert!(hidden.recover_recorder(2 * BLOCK).unwrap().is_empty());
    assert!(hidden.connected().transfers.is_empty());
    let other = offer(&mut hidden, "other", BLOCK);
    approve(&mut hidden, &other, 0, true);
    let over = offer(&mut hidden, "too-much", 1);
    approve(&mut hidden, &over, 0, false);
    assert_eq!(path.metadata().unwrap().len(), BLOCK);
}

#[test]
fn installed_before_metadata_commit_is_not_charged_twice_or_available_to_another_offer() {
    let profile = Profile::new();
    let mut c = profile.open(false);
    c.recover_recorder(5).unwrap();
    c.connected();
    let file = offer(&mut c, "first", 5);
    let start = approve(&mut c, &file, 0, true);
    let [Transfer::Fetch { key, attempt, .. }] = start.transfers.as_slice() else {
        panic!("{start:?}")
    };
    let installed = Blob {
        id: file.hash,
        size: 5,
    };
    assert_eq!(c.measured(key, *attempt, installed).error, None);
    profile
        .store
        .import_verified(&b"first"[..], installed, 5)
        .unwrap();
    drop(c);
    let mut c = profile.open(false);
    let recovery = c.recover_recorder(5).unwrap();
    let [
        Transfer::Fetch {
            key,
            attempt,
            offset: 5,
            ..
        },
    ] = &recovery[..]
    else {
        panic!()
    };
    let other = offer(&mut c, "other", 1);
    approve(&mut c, &other, 0, false);
    announce(&mut c, &file, Access::Revoked);
    profile.store.discard_stage(key, installed).unwrap();
    c.stage_closed(key, *attempt).unwrap();
    approve(&mut c, &other, 1, false);
    profile.store.verify(installed).unwrap();
}

#[test]
fn publication_overtaken_by_closure_or_disk_failure_counts_the_rename_once() {
    for revoked in [true, false] {
        let profile = Profile::new();
        let mut c = profile.open(false);
        c.recover_recorder(10).unwrap();
        c.connected();
        let first = offer(&mut c, "first", 5);
        let second = Reference {
            id: "duplicate".into(),
            ..first.clone()
        };
        announce(&mut c, &second, Access::Open);
        let a = approve(&mut c, &first, 0, true);
        let b = approve(&mut c, &second, 0, true);
        let (key, attempt, blob) = fetch(&a);
        let (other, next, _) = fetch(&b);
        let over = offer(&mut c, "over", 1);
        approve(&mut c, &over, 0, false);
        assert_eq!(c.measured(key, attempt, blob).transfers.len(), 1);
        assert_eq!(c.measured(other, next, blob).transfers.len(), 1);
        profile
            .store
            .import_verified(&b"first"[..], blob, 5)
            .unwrap();
        if revoked {
            announce(&mut c, &first, Access::Revoked);
            assert!(c.published(key, attempt).checks.is_empty());
        } else {
            assert_eq!(c.failed(key, attempt, ErrorKind::Other).error, None);
            // A renewal before settlement is blocked by publication,
            // even though this lease could reuse the entire reservation.
            approve(&mut c, &first, 1, false);
            let reasons = c.recorder_policy_refusals().unwrap();
            assert_eq!(reasons["publishing"], 1);
            assert_eq!(reasons["capacity"], 1);
        }
        c.stage_closed(key, attempt).unwrap();
        approve(&mut c, &over, 1, false);
        let job = c.published(other, next).checks.pop().unwrap();
        assert_eq!(c.checked(job.run()).error, None);
        announce(&mut c, &second, Access::Expired);
        let exact = offer(&mut c, "exact", 5);
        approve(&mut c, &exact, 0, true);
        approve(&mut c, &over, 2, false);
        if !revoked {
            // Retry an unconfirmed rename locally at exact capacity.
            assert!(matches!(
                &approve(&mut c, &first, 2, true).transfers[..],
                [Transfer::Fetch { offset: 5, .. }]
            ));
            assert_eq!(c.recorder_policy_refusals().unwrap()["publishing"], 0);
            announce(&mut c, &first, Access::Expired);
        }
        profile.store.verify(blob).unwrap();
        drop(c);
        assert_eq!(
            profile.open(false).recover_recorder(9),
            Err(Error::TooLarge)
        );
        assert!(profile.open(false).recover_recorder(10).unwrap().is_empty());
    }
}

// An interactive recipient may already have downloaded the file before
// switching the profile to a service and receiving the first approval.
fn cached(profile: &Profile) -> Reference {
    let mut c = profile.open(false);
    c.connected();
    let file = offer(&mut c, "first", 5);
    let start = c
        .line(br##"{"op":"file","action":{"op":"download","chat":"#dev","id":"first"}}"##)
        .unwrap();
    let [Transfer::Fetch { key, attempt, .. }] = start.transfers.as_slice() else {
        panic!("{start:?}")
    };
    let blob = profile.store.import(&b"first"[..], 5).unwrap();
    assert_eq!(c.measured(key, *attempt, blob).error, None);
    let job = c.published(key, *attempt).checks.pop().unwrap();
    assert_eq!(c.checked(job.run()).error, None);
    file
}

fn approve_cached(c: &mut Coordinator, file: Reference) {
    let reply = c.receive("a", Message::Approve { file, lease: 0 });
    assert_eq!(reply.error, None);
    assert!(reply.send.is_empty() && reply.transfers.is_empty());
    assert_eq!(c.view()[0]["retention"], "saving");
}

#[test]
fn cached_approval_can_restart_at_exact_capacity_before_verification() {
    let profile = Profile::new();
    let file = cached(&profile);
    let mut c = profile.open(false);
    c.recover_recorder(5).unwrap();
    let stale = c.check_caches().pop().unwrap();
    approve_cached(&mut c, file);
    drop(c);

    let mut c = profile.open(false);
    assert!(c.recover_recorder(5).unwrap().is_empty());
    let [job] = &c.check_caches()[..] else {
        panic!()
    };
    assert!(c.connected().send.is_empty());
    assert!(c.checked(stale.run()).send.is_empty());
    assert!(matches!(
        c.checked(job.clone().run()).send.as_slice(),
        [Message::Retention {
            retention: Retention::Retained,
            ..
        }]
    ));
    let other = offer(&mut c, "other", 1);
    approve(&mut c, &other, 0, false);
}

#[test]
fn a_bad_cache_needs_a_separate_reservation_or_a_durable_policy_refusal() {
    for limit in [9, 10] {
        let profile = Profile::new();
        let file = cached(&profile);
        fs::write(
            profile.dir.path().join("blobs").join(file.hash.to_string()),
            b"wrong",
        )
        .unwrap();
        let mut c = profile.open(false);
        c.recover_recorder(limit).unwrap();
        let job = c.connected().checks.pop().unwrap();
        approve_cached(&mut c, file.clone());
        let result = c.checked(job.run());
        assert_eq!(result.error, None);
        if limit == 10 {
            assert!(matches!(
                result.transfers.as_slice(),
                [Transfer::Fetch { offset: 0, .. }]
            ));
            let other = offer(&mut c, "other", 1);
            approve(&mut c, &other, 0, false);
        } else {
            assert!(result.transfers.is_empty());
            assert!(matches!(
                result.send.as_slice(),
                [Message::Retention {
                    retention: Retention::Refused,
                    reason: Some(Refusal::Policy),
                    ..
                }]
            ));
            drop(c);
            let mut c = profile.open(false);
            c.recover_recorder(limit).unwrap();
            assert!(c.connected().transfers.is_empty());
            assert_eq!(c.view()[0]["download"], "failed");
            approve(&mut c, &file, 0, false);
            assert_eq!(c.recorder_policy_refusals().unwrap()["capacity"], 1);
            announce(&mut c, &file, Access::Revoked);
            assert_eq!(c.recorder_policy_refusals().unwrap()["capacity"], 0);
        }
    }
}

#[test]
fn failed_install_check_does_not_demand_another_copy_on_restart() {
    for service in [false, true] {
        let profile = Profile::new();
        let mut c = profile.open(false);
        if service {
            c.recover_recorder(5).unwrap();
        }
        c.connected();
        let file = offer(&mut c, "first", 5);
        let start = approve(&mut c, &file, 0, true);
        let [Transfer::Fetch { key, attempt, .. }] = start.transfers.as_slice() else {
            panic!("{start:?}")
        };
        let blob = profile.store.import(&b"first"[..], 5).unwrap();
        assert_eq!(c.measured(key, *attempt, blob).error, None);
        let interrupted = c.published(key, *attempt).checks.pop().unwrap();
        let result = c.checked(interrupted.failed());
        assert_eq!(result.error, Some(Error::Storage));
        assert!(result.send.is_empty() && result.transfers.is_empty());
        assert_eq!(c.view()[0]["retention"], "saving");
        c.disconnected();
        let mut retry = c.connected();
        assert!(retry.transfers.is_empty());
        let job = retry.checks.pop().unwrap();
        // The check observes a missing file. Another install of the same
        // digest finishes before the failed result reaches the coordinator.
        fs::remove_file(profile.dir.path().join("blobs").join(file.hash.to_string())).unwrap();
        let lost = job.run();
        profile
            .store
            .import_verified(&b"first"[..], blob, 5)
            .unwrap();
        let expired = c.checked(lost);
        assert_eq!(expired.error, Some(Error::Unavailable));
        assert_eq!(c.view()[0]["failure"], "disk");
        drop(c);

        let mut c = profile.open(false);
        assert!(c.recover_recorder(5).unwrap().is_empty());
        let replay = c.connected();
        assert!(replay.transfers.is_empty());
        if service {
            assert_eq!(replay.send, expired.send);
        } else {
            // Switching an existing interactive profile ends its stranded lease.
            assert!(expired.send.is_empty());
        }
        assert!(matches!(
            replay.send.as_slice(),
            [Message::Retention {
                retention: Retention::Expired,
                ..
            }]
        ));
        drop(c);
        let mut c = profile.open(false);
        assert!(c.recover_recorder(10).unwrap().is_empty());
        assert_eq!(c.connected().send, replay.send);
        assert_eq!(approve(&mut c, &file, 1, true).transfers.len(), 1);
    }
}

#[test]
fn loss_of_an_empty_file_does_not_reactivate_an_expired_lease_on_restart() {
    let profile = Profile::new();
    let mut c = profile.open(false);
    c.recover_recorder(1).unwrap();
    let file = offer(&mut c, "first", 0);
    let start = approve(&mut c, &file, 0, true);
    let [Transfer::Fetch { key, attempt, .. }] = start.transfers.as_slice() else {
        panic!("{start:?}")
    };
    let blob = profile.store.import(&b""[..], 0).unwrap();
    assert_eq!(c.measured(key, *attempt, blob).error, None);
    let job = c.published(key, *attempt).checks.pop().unwrap();
    assert_eq!(c.checked(job.run()).error, None);
    assert_eq!(c.view()[0]["retention"], "retained");
    fs::remove_file(profile.dir.path().join("blobs").join(file.hash.to_string())).unwrap();
    let check = c.connected().checks.pop().unwrap();
    let expired = c.checked(check.run());
    assert_eq!(c.view()[0]["retention"], "expired");
    drop(c);
    let mut c = profile.open(false);
    assert!(c.recover_recorder(1).unwrap().is_empty());
    let replay = c.connected();
    assert_eq!(replay.send, expired.send);
    assert!(replay.transfers.is_empty());
    assert_eq!(approve(&mut c, &file, 1, true).transfers.len(), 1);
}

#[test]
fn an_earlier_local_job_cannot_publish_into_the_recorder() {
    let profile = Profile::new();
    let mut c = profile.open(false);
    let path = profile.dir.path().join("source");
    fs::write(&path, b"first").unwrap();
    let input = json!({"op":"file","seq":7,"action":{
        "op":"offer","chat":"#dev","id":"f","path":path
    }})
    .to_string();
    let Some(Local::Work(job)) = c.begin(input.as_bytes()) else {
        panic!()
    };
    let prepared = job.run().unwrap();
    c.recover_recorder(1).unwrap();
    let reply = c.complete(Some(7), Ok(prepared));
    assert_eq!((reply.seq, reply.error), (Some(7), Some(Error::NotTrusted)));
    assert!(reply.send.is_empty() && c.authorized("a").is_empty());
    assert_eq!(
        c.line(input.as_bytes()).unwrap().error,
        Some(Error::NotTrusted)
    );
    assert_eq!(
        fs::read_dir(profile.dir.path().join("blobs"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn empty_offers_and_archived_tombstones_consume_the_senders_metadata_limit() {
    let profile = Profile::new();
    let mut c = profile.open(false);
    let first = offer(&mut c, "first", 0);
    assert_eq!(
        c.receive(
            "a",
            Message::Offer {
                file: first,
                filename: "movie".into(),
                access: Access::Revoked
            }
        )
        .error,
        None
    );
    drop(c);

    // Seed a nearly full book without syncing a thousand separate commits.
    let path = profile.incoming();
    let bytes = fs::read(&path).unwrap();
    let [template]: [serde_json::Value; 1] = serde_json::from_slice(&bytes[32..]).unwrap();
    let mut rows = Vec::new();
    for i in 0..1023 {
        let mut row = template.clone();
        row["share"]["id"] = json!(i.to_string());
        rows.push(row);
    }
    let saved = serde_json::to_vec(&rows).unwrap();
    fs::write(
        path,
        [blake3::hash(&saved).as_bytes().as_slice(), &saved].concat(),
    )
    .unwrap();

    let mut c = profile.open(true);
    c.recover_recorder(1).unwrap();
    let last = offer(&mut c, "last", 0);
    let send = |c: &mut Coordinator, file, access| {
        c.receive(
            "a",
            Message::Offer {
                file,
                filename: "movie".into(),
                access,
            },
        )
    };
    assert_eq!(send(&mut c, last.clone(), Access::Expired).error, None);
    drop(c);
    let mut c = profile.open(true);
    c.recover_recorder(1).unwrap();
    assert_eq!(send(&mut c, last.clone(), Access::Open).error, None);
    assert_eq!(c.view()[0]["access"], "expired");
    for access in [Access::Open, Access::Revoked, Access::Expired] {
        let extra = Reference {
            id: "extra".into(),
            ..last.clone()
        };
        assert_eq!(send(&mut c, extra, access).error, Some(Error::TooLarge));
    }
    assert_eq!(c.view().as_array().unwrap().len(), 1);
    drop(c);
    // An interactive profile can already be over the service limit.
    offer(&mut profile.open(true), "extra", 0);
    assert_eq!(profile.open(true).recover_recorder(1), Err(Error::TooLarge));
}
