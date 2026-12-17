use super::super::paused::session;
use super::properties::{profiles, stable};
use super::*;
use hegel::{TestCase, generators as gs};

#[test]
fn restored_writer_retries_exact_bytes_without_extending_a_rolled_back_run() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let a = tmp.path().join("writer");
    let b = tmp.path().join("reader");
    let open = || session(&a, directory.clone());
    let mut writer = open()?;
    let mut reader = session(&b, directory.clone())?;
    let peer = stable(&reader);
    let chat = format!("@{}", hex::encode(peer));
    let submit = |writer: &mut Session<'_>, id: &str| -> Result<Vec<u8>> {
        writer.apply(json!({"op":"submit","chat":chat,"id":id,"text":id}))?;
        let event = writer.direct.outgoing.last(&peer).unwrap();
        Ok(writer.direct.entries[event]
            .post
            .local_wire()
            .unwrap()
            .to_vec())
    };
    let first = submit(&mut writer, "first")?;
    let head = fs::read(a.join("network.head"))?;
    let private = fs::read(a.join(chain::HEAD))?;
    let second = submit(&mut writer, "second")?;
    let third = submit(&mut writer, "third")?;
    drop(writer);
    // A coherent old selection with the same signing key. The uncommitted
    // journal suffix is invisible to the restored writer.
    fs::write(a.join("network.head"), head)?;
    fs::write(a.join(chain::HEAD), private)?;
    let mut writer = open()?;
    writer.apply(json!({"op":"retry","chat":chat,"id":"first"}))?;
    let (tx, mut rx) = oneshot::channel();
    writer.sync_direct(reader.local, true, Direct::Next(0, tx))?;
    assert_eq!(&*rx.try_recv()?.unwrap().wire, first);
    let fresh = submit(&mut writer, "restored")?;
    let send = |reader: &mut Session<'_>, wire: &[u8]| -> Result<bool> {
        let (tx, mut rx) = oneshot::channel();
        let changed = reader.sync_direct(
            writer.local,
            true,
            Direct::Receive(wire.to_vec().into(), tx),
        )?;
        assert_eq!(
            rx.try_recv()?.unwrap(),
            DirectAck::Accepted { via_courier: false }
        );
        Ok(changed)
    };
    assert!(send(&mut reader, &third)?);
    assert_eq!(
        reader.snapshot(None, None)?["rows"][0]["direct_gap"],
        json!({"missing":2})
    );
    assert!(send(&mut reader, &first)?);
    assert!(!send(&mut reader, &first)?);
    assert!(send(&mut reader, &fresh)?);
    drop(reader);
    let mut reader = session(&b, directory.clone())?;
    let view = reader.snapshot(None, None)?;
    let rows = view["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        if row["text"] == "third" {
            assert_eq!(row["direct_gap"], json!({"missing":1}));
        } else {
            assert!(row.get("direct_gap").is_none());
        }
    }
    assert!(send(&mut reader, &second)?);
    let view = reader.snapshot(None, None)?;
    let rows = view["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r.get("direct_gap").is_none()));
    Ok(())
}

#[test]
fn largest_direct_text_fits_the_sealed_shared_journal() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let mut reader = session(&dir, directory.clone())?;
    let peer = stable(&session(&tmp.path().join("writer"), directory.clone())?);
    let chat = format!("@{}", hex::encode(peer));
    let text = "🗨".repeat(MAX_TEXT / 4);
    assert_eq!(text.len(), MAX_TEXT);
    reader.apply(json!({"op":"submit","chat":chat,"id":"x".repeat(256),"text":text}))?;
    assert!(
        reader
            .apply(json!({"op":"submit","chat":chat,"id":"excess","text":format!("{text}x")}))
            .is_err()
    );
    drop(reader);
    let mut reader = session(&dir, directory)?;
    assert!(reader.direct.blocks_known());
    assert_eq!(reader.snapshot(None, None)?["rows"][0]["text"], text);
    Ok(())
}

#[test]
fn uncertain_local_post_ends_the_run_before_any_further_send() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("writer");
    let open = || session(&dir, directory.clone());
    let peer = stable(&session(&tmp.path().join("reader"), directory.clone())?);
    let chat = format!("@{}", hex::encode(peer));
    let send = |id| json!({"op":"submit","chat":chat,"id":id,"text":id});
    let mut writer = open()?;
    writer.apply(send("one"))?;
    let staging = dir.join("network.direct-head.partial");
    fs::create_dir(&staging)?;
    assert!(writer.apply(send("uncertain")).is_err());
    fs::remove_dir(&staging)?;
    assert!(writer.apply(send("too soon")).is_err());
    assert_eq!(writer.direct.entries.len(), 1);
    drop(writer);

    let mut writer = open()?;
    let thread = &writer.direct.threads[&peer];
    assert_eq!(thread.clients.len(), 2);
    let prior = &writer.direct.entries[&thread.clients["uncertain"]].post;
    let continued = prior.position.unwrap().next(prior.event);
    writer.apply(send("fresh"))?;
    let last = writer.direct.outgoing.last(&peer).unwrap();
    let fresh = writer.direct.entries[last].post.position;
    assert!(fresh.is_some());
    assert_ne!(fresh, continued);
    assert!(
        writer.snapshot(None, None)?["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("direct_gap").is_none())
    );
    Ok(())
}

#[test]
fn a_private_head_failure_suspends_writes_until_reopen() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let peer = stable(&session(&tmp.path().join("writer"), directory.clone())?);
    let open = || session(&dir, directory.clone());
    let mut reader = open()?;
    let block =
        |blocked| json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":blocked});
    reader.apply(block(true))?;
    reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":false,"review":reader.block_review()}))?;
    // The outer append succeeds, but staging the private tip fails.
    let staging = dir.join("network.direct-head.partial");
    fs::create_dir(&staging)?;
    assert!(reader.apply(block(true)).is_err());
    assert_eq!(reader.history.log.failure(), Some(STORAGE));
    assert!(!reader.direct.blocked.contains(&peer));
    fs::remove_dir(&staging)?;
    assert!(reader.apply(block(false)).is_err());
    drop(reader);
    let reader = open()?;
    assert!(reader.direct.blocks_known());
    assert!(reader.direct.blocked.contains(&peer));
    Ok(())
}

#[test]
fn a_genesis_only_trial_record_never_opens_unanchored() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let mut reader = session(&dir, directory.clone())?;
    let data = journal::encode(&Record::Block {
        peer: [7; 32],
        blocked: false,
    })?;
    let old = seal::Key::direct(&reader.key).seal_direct(directory.genesis(), &data)?;
    let frame = [&[PRIVATE], old.as_slice()].concat();
    reader.history.append_extension(frame.clone())?;
    drop(reader);
    let reader = session(&dir, directory)?;
    assert_eq!(reader.direct.pause, Some(Pause::Damaged));
    assert!(!dir.join(chain::HEAD).exists());
    assert!(reader.history.extensions.contains(&frame));
    Ok(())
}

// Make crash images from the actual encrypted appends. An atomic rename
// not yet directory-synced may leave either name after a power loss.
#[hegel::test(test_cases = 32, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn private_commit_boundaries_preserve_the_shared_log_prefix(tc: TestCase) {
    let root = tempfile::tempdir().unwrap();
    let (directory, _) = profiles(root.path()).unwrap();
    let a = root.path().join("writer");
    let b = root.path().join("reader");
    let writer = session(&a, directory.clone()).unwrap();
    let open = || session(&b, directory.clone()).unwrap();
    let mut reader = open();
    let peer = stable(&writer);
    let local = stable(&reader);
    let head = b.join("network.head");
    let private = b.join(chain::HEAD);
    let block =
        |blocked| json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":blocked});
    reader.apply(block(true)).unwrap();
    reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":false,"review":reader.block_review()})).unwrap();
    let mut committed = BTreeSet::new();
    // Start after a missing statement. Each durable prefix must keep the
    // same single marker, even when recovering one frame ahead of the tip.
    let mut position = Position::first([5; 16]).next([6; 32]);
    for n in 1..=4 {
        let old_head = fs::read(&head).unwrap();
        let journal = b.join(if old_head[40] == b'B' {
            "network.journal-b"
        } else {
            "network.journal"
        });
        let before = fs::metadata(&journal).unwrap().len();
        let old_private = fs::read(&private).unwrap();
        let wire = directory
            .roster
            .sign_direct_draft(
                writer.local.as_bytes(),
                &writer.key,
                local,
                Draft {
                    client: &n.to_string(),
                    text: "crash",
                    created: n,
                    position,
                },
            )
            .unwrap();
        let receive = |reader: &mut Session<'_>| {
            let (tx, mut rx) = oneshot::channel();
            let changed = reader
                .sync_direct(writer.local, true, Direct::Receive(wire.clone().into(), tx))
                .unwrap();
            assert_eq!(
                rx.try_recv().unwrap().unwrap(),
                DirectAck::Accepted { via_courier: false }
            );
            changed
        };
        assert!(receive(&mut reader));
        let event = directory
            .roster
            .receive_direct(reader.local.as_bytes(), writer.local.as_bytes(), &wire)
            .unwrap()
            .event;
        position = position.unwrap().next(event);
        drop(reader);
        let after = fs::metadata(&journal).unwrap().len();
        let new_private = fs::read(&private).unwrap();
        let crash = tc.draw(gs::integers::<u8>().max_value(4));
        if crash <= 1 {
            // Before the public head switch: incomplete or synced append.
            fs::write(&head, old_head).unwrap();
            if crash == 0 {
                let cut = tc.draw(gs::integers::<u64>().min_value(before).max_value(after));
                fs::OpenOptions::new()
                    .write(true)
                    .open(&journal)
                    .unwrap()
                    .set_len(cut)
                    .unwrap();
            }
        } else {
            committed.insert(event);
        }
        if crash <= 3 {
            fs::write(&private, &old_private).unwrap();
            if crash == 3 {
                let cut = tc.draw(gs::integers::<usize>().max_value(new_private.len()));
                fs::write(b.join("network.direct-head.partial"), &new_private[..cut]).unwrap();
            }
        }
        reader = open();
        assert!(reader.direct.blocks_known());
        let view = reader.snapshot(None, None).unwrap();
        let markers: Vec<_> = view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row.get("direct_gap"))
            .collect();
        if committed.is_empty() {
            assert!(markers.is_empty());
        } else {
            assert_eq!(markers, [&json!({"missing":1})]);
        }
        assert_eq!(
            reader
                .direct
                .entries
                .keys()
                .copied()
                .collect::<BTreeSet<_>>(),
            committed
        );
        assert!(!b.join("network.direct-head.partial").exists());
        let recovered = fs::read(&private).unwrap();
        if crash <= 1 {
            assert_eq!(recovered, old_private);
        } else {
            assert_ne!(recovered, old_private);
        }
        // A sender cannot tell a lost reply from a lost append.
        assert_eq!(receive(&mut reader), committed.insert(event));
        assert!(!receive(&mut reader));
    }
}

#[test]
fn an_intact_public_log_cannot_mask_private_history_loss() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let peer = stable(&session(&tmp.path().join("writer"), directory.clone())?);
    let open = || session(&dir, directory.clone());
    let mut reader = open()?;
    for blocked in [true, false, true] {
        reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":blocked,"review":reader.block_review()}))?;
    }
    let extensions = reader.history.extensions.clone();
    let positions: Vec<_> = extensions
        .iter()
        .enumerate()
        .filter_map(|(n, record)| (record[0] == PRIVATE).then_some(n))
        .collect();
    let [_, a, b, c] = positions[..] else {
        panic!("expected the upgrade barrier and three private decisions")
    };
    let head = dir.join(chain::HEAD);
    let saved = fs::read(&head)?;
    for change in 0..6 {
        reader.history.extensions.clone_from(&extensions);
        match change {
            0 => {
                reader.history.extensions.remove(c);
            }
            1 => {
                reader.history.extensions.remove(b);
            }
            2 => reader.history.extensions.swap(a, b),
            3 => reader.history.extensions.push(extensions[c].clone()),
            4 => fs::remove_file(&head)?,
            _ => fs::write(&head, &saved[..saved.len() - 1])?,
        }
        reader.history.compact()?;
        drop(reader);
        reader = open()?;
        let snapshot = reader.snapshot(None, None)?;
        assert_eq!(snapshot["direct_state"], "damaged", "change {change}");
        assert!(snapshot["direct_messages"].is_null());
        #[cfg(target_os = "linux")]
        assert!(!reader.voice_eligible());
        if change < 4 {
            assert_eq!(fs::read(&head)?, saved);
        } else {
            fs::write(&head, &saved)?;
        }
    }
    reader.history.extensions = extensions;
    reader.history.compact()?;
    drop(reader);
    let reader = open()?;
    assert!(reader.direct.blocks_known());
    assert!(reader.direct.blocked.contains(&peer));
    Ok(())
}
