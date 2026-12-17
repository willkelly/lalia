use crate::{
    Peer,
    blob::{Blob, BlobId, BlobStore},
    blob_transport::Staged,
    files::{Coordinator, Effects, Error, Key, Message, Policy, Reference, Transfer},
};
use hegel::{TestCase, generators as gs};
use lalia_core::files::{Access, Event, PolicyRefusal, Refusal, Report, Retention};
use std::{collections::HashMap, io::ErrorKind, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Idle(u64),
    Writing,
    Publishing,
    Stopping(u64),
    Discarding,
    Done,
}

struct Save {
    file: Reference,
    attempt: u64,
    lease: u64,
    capacity_refused: bool,
    stage: Stage,
}

fn check_refusals(c: &Coordinator, saves: &[Save]) {
    let refused = saves.iter().filter(|s| s.capacity_refused).count();
    assert_eq!(
        c.recorder_policy_refusals().unwrap(),
        serde_json::json!({"capacity":refused,"publishing":0,"disabled":0,"unspecified":0})
    );
}

// Fork an approval before it reserves space or starts a writer. The peer must receive
// the very same bytes, irrespective of the operator's local reason.
fn check_policy_receipts(c: &Coordinator, key: &Key) {
    let encoded = |report| {
        let mut change = c.incoming.change().unwrap();
        change
            .step(
                key,
                Event::Approve {
                    by: &c.remote,
                    recorder: &c.local,
                    lease: 0,
                },
            )
            .unwrap();
        change.record(key, report).unwrap();
        change.send_receipt(key).unwrap();
        assert_eq!(change.effects.send.len(), 1);
        serde_json::to_vec(&change.effects.send[0]).unwrap()
    };
    let expected = encoded(Report::RefusedFor(Refusal::Policy));
    for reason in [
        PolicyRefusal::Capacity,
        PolicyRefusal::Disabled,
        PolicyRefusal::Publishing,
    ] {
        assert_eq!(encoded(Report::LocalPolicy(reason)), expected);
    }
}

// Count distinct installed names plus the maximum extent of each private
// file. No balance, debit or refund history is carried between steps.
fn usage(installed: &HashMap<BlobId, u64>, saves: &[Save]) -> u64 {
    installed.values().sum::<u64>()
        + saves
            .iter()
            .map(|s| match s.stage {
                Stage::Idle(n) => n,
                Stage::Writing | Stage::Publishing | Stage::Stopping(_) | Stage::Discarding => {
                    s.file.size
                }
                Stage::Done => 0,
            })
            .sum::<u64>()
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Approve,
    Deny,
    Disk,
    Retry,
    Revoke,
    Close,
    Measure,
    Publish,
    FailAfterRename,
    ExpireAfterRename,
}

impl Save {
    fn key(&self) -> Key {
        (self.file.chat.clone(), "a".into(), self.file.id.clone())
    }

    fn blob(&self) -> Blob {
        Blob {
            id: self.file.hash,
            size: self.file.size,
        }
    }

    fn fetch(&mut self) -> Transfer {
        self.attempt += 1;
        let offset = if self.stage == Stage::Publishing {
            self.file.size
        } else {
            self.stage = Stage::Writing;
            0
        };
        Transfer::Fetch {
            key: self.key(),
            attempt: self.attempt,
            blob: self.blob(),
            offset,
        }
    }

    fn measure(&mut self, c: &mut Coordinator) {
        let measured = c.measured(&self.key(), self.attempt, self.blob());
        assert!(matches!(
            &measured.transfers[..],
            [Transfer::Publish { .. }]
        ));
        self.stage = Stage::Publishing;
    }

    fn announce(&self, c: &mut Coordinator, access: Access) -> Effects {
        let effects = c.receive(
            "a",
            Message::Offer {
                file: self.file.clone(),
                filename: "movie".into(),
                access,
            },
        );
        assert_eq!(effects.error, None);
        effects
    }

    fn approve(&mut self, c: &mut Coordinator, available: u64) {
        let needed = match self.stage {
            Stage::Idle(prefix) => self.file.size - prefix,
            // The old worker hasn't acknowledged closure. A renewal can
            // inherit its entire reservation, even at exact capacity.
            Stage::Stopping(_) => 0,
            _ => unreachable!(),
        };
        self.announce(c, Access::Open);
        if self.lease == 0 {
            check_policy_receipts(c, &self.key());
        }
        let reply = c.receive(
            "a",
            Message::Approve {
                file: self.file.clone(),
                lease: self.lease,
            },
        );
        self.lease += 1;
        assert_eq!(reply.error, None);
        self.capacity_refused = needed > available;
        if needed <= available {
            let old = self.attempt;
            assert_eq!(reply.transfers, [self.fetch()]);
            // Once a writer has started, a policy refusal would leave
            // live work without a saving lease. Reject that transition.
            for reason in [
                PolicyRefusal::Capacity,
                PolicyRefusal::Disabled,
                PolicyRefusal::Publishing,
            ] {
                let mut change = c.incoming.change().unwrap();
                assert_eq!(
                    change.record(&self.key(), Report::LocalPolicy(reason)),
                    Err(Error::NotTrusted)
                );
            }
            c.stage_closed(&self.key(), old).unwrap();
        } else {
            assert!(reply.transfers.is_empty());
            assert!(matches!(
                &reply.send[..],
                [Message::Retention {
                    retention: Retention::Refused,
                    reason: Some(Refusal::Policy),
                    ..
                }]
            ));
        }
    }
}

fn restart(
    tc: &TestCase,
    open: impl Fn() -> Coordinator,
    installed: &HashMap<BlobId, u64>,
    saves: &mut [Save],
    limit: Option<u64>,
) -> Coordinator {
    for s in saves.iter_mut() {
        s.stage = match s.stage {
            Stage::Stopping(bytes) => Stage::Idle(bytes),
            Stage::Discarding => Stage::Done,
            stage => stage,
        };
    }
    let recount = usage(installed, saves);
    let capacity = limit.unwrap_or(recount);
    tc.note(&format!("restart: {recount}/{capacity}"));
    assert_eq!(open().recover_recorder(recount - 1), Err(Error::TooLarge));
    let mut c = open();
    // A full stage is remeasured locally even before connecting.
    let local = c.recover_recorder(capacity).unwrap();
    check_refusals(&c, saves);
    let mut expected = 0;
    for s in saves.iter_mut().filter(|s| s.stage == Stage::Publishing) {
        assert!(local.contains(&s.fetch()));
        s.measure(&mut c);
        expected += 1;
    }
    assert_eq!(local.len(), expected);
    let resumed = c.connected();
    assert_eq!(resumed.error, None);
    let mut expected = 0;
    for s in saves {
        if s.stage == Stage::Writing {
            assert!(resumed.transfers.contains(&s.fetch()));
            expected += 1;
        }
    }
    assert_eq!(resumed.transfers.len(), expected);
    assert_eq!(
        c.incoming.budget.as_ref().unwrap().remaining,
        capacity - recount
    );
    c
}

#[hegel::test]
fn interleaved_saves_agree_with_a_fresh_recount(tc: TestCase) {
    use Stage::*;
    use Step::*;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(BlobStore::open(dir.path().join("blobs")).unwrap());
    let open = || {
        Coordinator::open(
            dir.path(),
            Peer::new("b".into(), "a".into())
                .with_chats(crate::directory().collect())
                .unwrap(),
            "b",
            "a",
            store.clone(),
            Policy {
                max_bytes: 100,
                recorder: true,
                trust_recorder: false,
            },
        )
        .unwrap()
    };
    let orphan = store.import(&b"orphan"[..], 6).unwrap();
    let mut installed = HashMap::from([(orphan.id, orphan.size)]);
    let size = tc.draw(gs::integers::<u64>().min_value(2).max_value(50));
    let other = tc.draw(gs::integers::<u64>().min_value(1).max_value(size));
    let limit = orphan.size + 2 * size;
    let mut c = open();
    c.recover_recorder(limit).unwrap();
    assert_eq!(c.connected().error, None);
    let mut saves = [("one", size), ("two", size), ("other", other)].map(|(id, size)| {
        let file = Reference {
            chat: "#dev".into(),
            id: id.into(),
            size,
            hash: BlobId::from_bytes(
                *blake3::hash(&vec![0; usize::try_from(size).unwrap()]).as_bytes(),
            ),
        };
        Save {
            file,
            attempt: 0,
            lease: 0,
            capacity_refused: false,
            stage: Idle(0),
        }
    });

    // Start two independent writers of one digest and a refused contender.
    // Cut the schedule once mid-flight and once at the end, including cuts
    // between a stop request and its acknowledgment.
    let steps = tc.draw(gs::integers::<usize>().min_value(8).max_value(24));
    let cut = tc.draw(gs::integers::<usize>().min_value(3).max_value(steps - 1));
    for n in 0..steps {
        if n == cut {
            drop(c);
            c = restart(&tc, open, &installed, &mut saves, Some(limit));
        }

        let available = limit - usage(&installed, &saves);
        let mut choices = Vec::new();
        for (i, s) in saves.iter().enumerate() {
            let actions: &[Step] = match s.stage {
                Idle(_) => &[Approve],
                Writing => &[Deny, Disk, Retry, Revoke, Measure],
                Publishing => &[Revoke, Publish, FailAfterRename, ExpireAfterRename],
                Stopping(_) => &[Close, Approve],
                Discarding => &[Close],
                Done => &[],
            };
            choices.extend(actions.iter().map(|&step| (i, step)));
        }
        if choices.is_empty() {
            break;
        }
        let (i, step) = if n < saves.len() {
            (n, Approve)
        } else {
            tc.draw(gs::sampled_from(choices))
        };
        let s = &mut saves[i];
        let key = s.key();
        let blob = s.blob();
        let attempt = s.attempt;
        tc.note(&format!(
            "{} {:?} {step:?}, {available} free",
            s.file.id, s.stage
        ));
        match step {
            Approve => s.approve(&mut c, available),
            Deny | Disk => {
                // The writer extended the stage without a progress callback.
                let bytes = tc.draw(gs::integers::<u64>().max_value(blob.size));
                let stage = store.resume_stage(&key, blob).unwrap();
                stage.file.as_file().set_len(bytes).unwrap();
                let end = if matches!(step, Deny) {
                    c.failed(&key, attempt, ErrorKind::PermissionDenied)
                } else {
                    c.stage_failed(&key, attempt)
                };
                assert_eq!(end.error, None);
                assert_eq!(c.stage_closed(&key, attempt), Err(Error::Storage));
                s.stage = Stopping(bytes);
            }
            Retry => {
                assert_eq!(
                    c.failed(&key, attempt, ErrorKind::ConnectionReset).error,
                    None
                );
                c.stage_closed(&key, attempt).unwrap();
                assert_eq!(c.connected().transfers, [s.fetch()]);
                c.stage_closed(&key, attempt).unwrap();
            }
            Revoke => {
                let stop = s.announce(&mut c, Access::Revoked);
                assert!(matches!(
                    &stop.transfers[..],
                    [Transfer::Stop { discard: true, .. }]
                ));
                s.stage = Discarding;
            }
            Close => {
                s.stage = match s.stage {
                    Stopping(bytes) => Idle(bytes),
                    Discarding => {
                        store.discard_stage(&key, blob).unwrap();
                        Done
                    }
                    _ => unreachable!(),
                };
                c.stage_closed(&key, attempt).unwrap();
                c.stage_closed(&key, attempt).unwrap();
            }
            Measure => {
                let writer = store.resume_stage(&key, blob).unwrap();
                writer.file.as_file().set_len(blob.size).unwrap();
                s.measure(&mut c);
            }
            Publish | FailAfterRename | ExpireAfterRename => {
                let stage =
                    Staged::resume(store.clone(), blob, blob.size, &key, blob.size).unwrap();
                stage.publish().unwrap();
                installed.insert(blob.id, blob.size);
                match step {
                    Publish => {
                        let check = c.published(&key, attempt).checks.pop().unwrap();
                        assert_eq!(c.checked(check.run()).error, None);
                    }
                    FailAfterRename => {
                        assert_eq!(c.failed(&key, attempt, ErrorKind::Other).error, None)
                    }
                    ExpireAfterRename => {
                        s.announce(&mut c, Access::Expired);
                        assert!(c.published(&key, attempt).checks.is_empty());
                    }
                    _ => unreachable!(),
                }
                c.stage_closed(&key, attempt).unwrap();
                s.stage = Done;
            }
        }
        let used = usage(&installed, &saves);
        check_refusals(&c, &saves);
        assert_eq!(c.incoming.budget.as_ref().unwrap().remaining, limit - used);
    }
    drop(c);
    restart(&tc, open, &installed, &mut saves, None);
}
