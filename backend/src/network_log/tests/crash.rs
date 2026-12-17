use super::*;
use hegel::{TestCase, generators as gs};

#[derive(Clone)]
struct Model {
    ids: Vec<[u8; 32]>,
    wires: Vec<Vec<u8>>,
    controls: Vec<u64>,
}

impl Model {
    fn check(&self, path: &Path) {
        let mut ids = self.ids.clone();
        ids[1..].reverse();
        let mut log = Log::open(path, LOCAL, &ids).unwrap();
        assert_eq!(packets(&mut log).unwrap(), self.wires);
        let mut controls = self.controls.iter().copied().zip(&self.ids[1..]).peekable();
        let mut packets = self.wires.iter();
        let mut expected = 0;
        let count = log
            .import_prefix(LOCAL, &self.ids, |ordinal, frame| {
                assert_eq!(ordinal, expected);
                expected += 1;
                if let Some((_, id)) = controls.next_if(|(n, _)| *n == ordinal) {
                    assert_eq!(frame, Frame::Control(id));
                } else {
                    assert_eq!(frame, Frame::Packet(packets.next().unwrap()));
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(count, expected);
        assert!(controls.next().is_none() && packets.next().is_none());
        drop(log);
        // A superset can open successfully even if the last write lost
        // some IDs. Prove that every individual ID is required on disk.
        for index in 1..ids.len() {
            let missing = ids.remove(index);
            assert!(Log::open(path, LOCAL, &ids).is_err());
            ids.insert(index, missing);
        }
        assert!(Log::open(path, [0; 32], &ids).is_err());
        ids[0] = [0; 32];
        assert!(Log::open(path, LOCAL, &ids).is_err());
    }
}

// A successful operation leaves just one journal. Use its actual bytes, not
// a second implementation of the framing, checksum or head selection rules.
fn journal(path: &Path) -> &'static str {
    if path.join(ALTERNATE).exists() {
        ALTERNATE
    } else {
        JOURNAL
    }
}

#[hegel::test]
fn every_publication_recovers_exactly_one_history(tc: TestCase) {
    let dir = tempdir().unwrap();
    let path = dir.path();
    let mut model = Model {
        ids: vec![IDS[0]],
        wires: vec![],
        controls: vec![],
    };
    let mut log = Log::open(path, LOCAL, &model.ids).unwrap();
    log.checkpoint().unwrap();
    let op = gs::sampled_from(&["append", "checkpoint", "adopt", "replace"]);
    let trace = tc.draw(gs::vecs(op).min_size(4).max_size(12));
    for (index, action) in trace.into_iter().enumerate() {
        let crash = tempdir().unwrap();
        let copy = crash.path();
        fs::copy(path.join(HEAD), copy.join(HEAD)).unwrap();
        let old = journal(path);
        if path.join(old).exists() {
            fs::copy(path.join(old), copy.join(old)).unwrap();
        }

        let mut next = model.clone();
        match action {
            "append" => {
                let wire = tc.draw(gs::binary().min_size(1).max_size(128));
                log.append(&wire).unwrap();
                next.wires.push(wire);
            }
            "replace" => {
                next.wires.retain(|_| tc.draw(gs::booleans()));
                log.replace(&next.wires).unwrap();
                // Compaction puts all controls first. These IDs are
                // generated in increasing order.
                next.controls = (0..next.controls.len() as u64).collect();
            }
            "checkpoint" | "adopt" => {
                next.controls
                    .push((next.controls.len() + next.wires.len()) as u64);
                next.ids.push([u8::try_from(index + 10).unwrap(); 32]);
                if action == "checkpoint" {
                    drop(log);
                    log = Log::open(path, LOCAL, &next.ids).unwrap();
                    log.checkpoint().unwrap();
                } else {
                    log.adopt(&next.ids).unwrap();
                }
                assert!(log.adopt(&model.ids).is_err());
            }
            _ => unreachable!(),
        }
        assert_eq!(packets(&mut log).unwrap(), next.wires);

        // Stop during the journal write, after it but before publication,
        // and after publication but before deleting the old journal.
        let new = journal(path);
        let bytes = fs::read(path.join(new)).unwrap();
        let target = copy.join(new);
        let start = if target.exists() {
            usize::try_from(target.metadata().unwrap().len()).unwrap()
        } else {
            0
        };
        let cut = tc.draw(
            gs::integers::<usize>()
                .min_value(start)
                .max_value(bytes.len()),
        );
        fs::write(&target, &bytes[..cut]).unwrap();
        model.check(copy);
        fs::write(&target, &bytes).unwrap();
        model.check(copy);
        fs::copy(path.join(HEAD), copy.join(HEAD)).unwrap();
        next.check(copy);
        if tc.draw(gs::booleans()) {
            drop(log);
            log = Log::open(path, LOCAL, &next.ids).unwrap();
        }
        model = next;
    }
}

#[test]
fn crash_between_batch_records_replays_only_the_old_history() -> io::Result<()> {
    struct Wire<'a> {
        bytes: &'a [u8],
        snapshot: Option<(&'a Path, &'a Path)>,
    }

    impl AsRef<[u8]> for Wire<'_> {
        fn as_ref(&self) -> &[u8] {
            // The write pass supersedes any snapshot from length validation.
            // Capture the live head too: a loop over append would already
            // have published the first record when it requests the second.
            if let Some((src, dst)) = self.snapshot {
                for name in [HEAD, journal(src)] {
                    fs::copy(src.join(name), dst.join(name)).unwrap();
                }
            }
            self.bytes
        }
    }

    let dir = tempdir()?;
    let crash = tempdir()?;
    let open = |path: &Path| Log::open(path, LOCAL, &IDS);
    let mut log = open(dir.path())?;
    log.append(b"old")?;
    log.append_batch(&[
        Wire {
            bytes: b"one",
            snapshot: None,
        },
        Wire {
            bytes: b"two",
            snapshot: Some((dir.path(), crash.path())),
        },
    ])?;
    drop(log);
    assert_eq!(packets(&mut open(dir.path())?)?, [b"old", b"one", b"two"]);

    let mut recovered = open(crash.path())?;
    assert_eq!(packets(&mut recovered)?, [b"old"]);
    // Prove the snapshot included exactly one complete uncommitted frame
    // by writing the same record again from the recovered prefix.
    let path = crash.path().join(journal(crash.path()));
    let midway = fs::read(&path)?;
    recovered.append(b"one")?;
    assert_eq!(fs::read(path)?, midway);
    Ok(())
}

#[test]
fn damaged_middle_packet_never_falls_back_to_an_older_journal() -> io::Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    let open = || Log::open(path, LOCAL, &IDS[..1]);
    let mut log = open()?;
    log.append(b"expired")?;
    let expired = fs::read(path.join(JOURNAL))?;
    log.replace([[1; 64], [2; 64], [3; 64]])?;
    let active = path.join(ALTERNATE);
    let mut bytes = fs::read(&active)?;
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&active, bytes)?;
    fs::write(path.join(JOURNAL), expired)?;
    assert!(packets(&mut log).is_err());
    drop(log);
    assert!(open().is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn directory_sync_must_precede_publication_and_follow_rename() -> io::Result<()> {
    use std::os::fd::OwnedFd;

    // Retain the exclusive lock, but make the actual directory sync call
    // fail: a pipe has no durable backing store.
    fn fail_sync(log: &mut Log) -> io::Result<File> {
        let (_, writer) = io::pipe()?;
        let pipe = File::from(OwnedFd::from(writer));
        Ok(std::mem::replace(&mut log.lock, pipe))
    }

    let dir = tempdir()?;
    let path = dir.path();
    let head = path.join(HEAD);
    let mut log = Log::open(path, LOCAL, &IDS[..1])?;
    log.checkpoint()?;
    let empty = fs::read(&head)?;
    let lock = fail_sync(&mut log)?;
    assert!(log.append(b"first").is_err());
    assert_eq!(fs::read(&head)?, empty);
    log.lock = lock;
    log.append(b"old")?;
    let committed = fs::read(&head)?;
    let lock = fail_sync(&mut log)?;
    assert!(log.replace([b"new"]).is_err());
    assert_eq!(fs::read(&head)?, committed);
    log.lock = lock;
    log.checkpoint()?;

    // With an existing journal, the directory sync follows the rename.
    // Even though the new head is visible, no ACK is safe until reopen.
    let lock = fail_sync(&mut log)?;
    assert!(log.adopt(&IDS).is_err());
    assert_ne!(fs::read(&head)?, committed);
    log.lock = lock;
    assert!(log.checkpoint().is_err());
    assert!(log.append(b"again").is_err());
    assert!(log.adopt(&IDS).is_err());
    assert!(log.replace([b"new"]).is_err());
    drop(log);
    assert!(Log::open(path, LOCAL, &IDS[..1]).is_err());
    assert_eq!(packets(&mut Log::open(path, LOCAL, &IDS)?)?, [b"old"]);

    // Repair must make the archive durable before touching either slot.
    let current = fs::read(&head)?;
    let mut damaged = fs::read(path.join(JOURNAL))?;
    damaged[8] ^= 1;
    fs::write(path.join(JOURNAL), &damaged)?;
    fs::write(path.join(ALTERNATE), b"abandoned")?;
    let mut salvage = Log::salvage(path, LOCAL, &IDS)?;
    let lock = fail_sync(salvage.log()?)?;
    assert!(salvage.repair([], 0).is_err());
    assert_eq!(fs::read(&head)?, current);
    assert_eq!(fs::read(path.join(JOURNAL))?, damaged);
    assert_eq!(fs::read(path.join(ALTERNATE))?, b"abandoned");
    salvage.log()?.lock = lock;
    assert!(packets(&mut salvage.repair([], 0)?)?.is_empty());
    Ok(())
}
