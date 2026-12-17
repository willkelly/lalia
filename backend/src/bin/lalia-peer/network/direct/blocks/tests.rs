use super::*;
use crate::network::paused::session;
use properties::{profiles, stable};

fn private(history: &History) -> impl Iterator<Item = &[u8]> {
    history
        .extensions
        .iter()
        .filter_map(|bytes| bytes.strip_prefix(&[PRIVATE]))
}

#[test]
fn a_crash_before_the_first_append_preserves_original_signup_evidence() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, _) = profiles(root.path())?;
    let dir = root.path().join("reader");
    let head = dir.join(chain::HEAD);
    let open = || session(&dir, directory.clone());
    let mut peer = open()?;
    // Force the shared append to fail after the initial anchor is durable.
    peer.history.log.suspend();
    assert!(peer.block_writer().begin_blocks().is_err());
    let abandoned = fs::read(&head)?;
    assert_eq!(private(&peer.history).count(), 0);
    drop(peer);

    let mut peer = open()?;
    peer.block_writer().begin_blocks()?;
    let anchor = seal::Key::direct_head(&peer.key);
    let first = anchor.open_direct(directory.genesis(), &fs::read(&head)?)?;
    assert_eq!(private(&peer.history).count(), 1);
    drop(peer);
    // A different first ciphertext, even a valid barrier for the same
    // installation, cannot be substituted under the abandoned witness.
    fs::write(&head, abandoned)?;
    assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
    let pending = [b"first-frame\0".as_slice(), &first].concat();
    let sealed = anchor.seal_direct(directory.genesis(), &pending)?;
    fs::write(&head, &sealed)?;
    let mut peer = open()?;
    assert_eq!(
        anchor.open_direct(directory.genesis(), &fs::read(&head)?)?,
        first
    );
    peer.bootstrap_blocks()?;
    assert_eq!(peer.snapshot(None, None)?["block_coverage"], "baseline");
    drop(peer);
    assert!(open()?.direct.blocks_known());
    fs::write(&head, sealed)?;
    assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
    Ok(())
}

#[test]
fn a_replacement_journal_cannot_bootstrap_from_a_retained_signup_key() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, _) = profiles(root.path())?;
    let dir = root.path().join("reader");
    let open = || session(&dir, directory.clone());
    let peer = open()?;
    let anchor = seal::Key::direct_head(&peer.key);
    drop(peer);
    fs::write(
        dir.join(chain::HEAD),
        anchor.seal_direct(directory.genesis(), &[0; 32])?,
    )?;
    for _ in 0..2 {
        let mut peer = open()?;
        peer.bootstrap_blocks()?;
        assert_eq!(peer.snapshot(None, None)?["block_coverage"], "partial");
        assert!(!peer.direct.ready());
    }
    Ok(())
}

#[test]
fn checking_precedes_writability_and_authority_checks() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, _) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let open = || session(&dir, directory.clone());
    for barrier in [false, true] {
        if barrier {
            open()?.bootstrap_blocks()?;
        }
        for suspended in [false, true] {
            let mut peer = open()?;
            if suspended {
                peer.history.log.suspend();
            } else {
                peer.key = SigningKey::from_bytes(&[83; 32]);
            }
            let before = peer.history.extensions.len();
            peer.bootstrap_blocks()?;
            assert!(!peer.direct.ready());
            assert_eq!(peer.history.extensions.len(), before);
        }
    }
    Ok(())
}

#[test]
fn a_review_only_resolves_the_current_frontier_after_a_durable_decision() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, _) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let target = stable(&session(&root.path().join("reader"), directory.clone())?);
    let open = || session(&dir, directory.clone());
    let mut peer = open()?;
    peer.bootstrap_blocks()?;
    let resume = json!({"op":"continue_dm_recovery","review":peer.block_review()});
    peer.apply(resume.clone())?;
    assert!(peer.apply(resume).is_err());
    assert!(peer.direct.ready());
    assert!(peer.direct.restricted().contains(&target));
    assert!(peer.direct.blocked.is_empty());
    let unblock = |s: &Session<'_>| json!({"op":"set_dm_block","blocked":false,"account":hex::encode(target),"review":s.block_review()});
    let stale = unblock(&peer);
    let block = json!({"op":"set_dm_block","blocked":true,"account":hex::encode(target)});
    peer.apply(block.clone())?;
    assert!(peer.apply(stale).is_err());
    assert!(peer.direct.blocked.contains(&target));
    peer.history.compact()?;
    drop(peer);
    let mut peer = open()?;
    peer.bootstrap_blocks()?;
    assert!(peer.direct.gates.fenced(&target));
    peer.apply(unblock(&peer))?;
    assert!(!peer.direct.restricted().contains(&target));
    peer.history.compact()?;
    drop(peer);
    let mut peer = open()?;
    peer.bootstrap_blocks()?;
    assert!(peer.direct.ready());
    assert!(!peer.direct.restricted().contains(&target));
    assert_eq!(peer.snapshot(None, None)?["block_recovery"], "partial");
    let ledger = peer.direct.ledger.as_ref().unwrap();
    assert!(ledger.fences.contains(&[93; 32]));
    assert!(!ledger.fences.contains(&target));
    #[cfg(target_os = "linux")]
    migration::compare(&peer, |db| {
        let restored = migration::stage_and_audit(db, &peer)?;
        let ledger = restored.ledger.unwrap();
        assert!(ledger.fences.contains(&[93; 32]));
        assert!(!ledger.fences.contains(&target));
        Ok(())
    })?;
    peer.apply(block)?;
    assert!(peer.direct.restricted().contains(&target));
    Ok(())
}

#[test]
fn an_opaque_inner_operation_cannot_hide_a_signed_block_effect() -> Result<()> {
    for critical in [false, true] {
        let root = tempfile::tempdir()?;
        let (directory, _) = profiles(root.path())?;
        let dir = root.path().join("reader");
        let peer = stable(&session(&root.path().join("writer"), directory.clone())?);
        let mut reader = session(&dir, directory.clone())?;
        reader.block_writer().begin_blocks()?;
        let ledger = reader.direct.ledger.as_mut().unwrap();
        let Step::Decision(block) = ledger
            .graph
            .sign(
                &directory.roster,
                reader.local.as_bytes(),
                &reader.key,
                peer,
                true,
                [5; 16],
            )
            .map_err(invalid)?
        else {
            panic!("empty graph")
        };
        let change = ledger.graph.prepare(block).map_err(invalid)?.unwrap();
        let future = json!({
            "critical":critical, "requires":["account-blocks","future"],
            "record":{"future":{}}, "block_effect":Effect::changed(&change),
        });
        reader
            .direct
            .chain
            .append(&mut reader.history, &serde_json::to_vec(&future)?)?;
        let packet = reader.history.extensions.last().unwrap().clone();
        reader.history.compact()?;
        drop(reader);
        let reader = session(&dir, directory)?;
        let ledger = reader.direct.ledger.as_ref().unwrap();
        assert_eq!(reader.history.extensions.last(), Some(&packet));
        assert!(ledger.graph.blocked(&peer));
        assert!(!ledger.unbounded);
        assert_eq!(reader.direct.pause, critical.then_some(Pause::Unsupported));
        assert_eq!(reader.direct.skipped, !critical);
        assert!(reader.direct.blocked.contains(&peer));
        #[cfg(target_os = "linux")]
        migration::compare(&reader, |db| {
            let result = migration::stage_and_audit(db, &reader);
            if critical {
                assert!(result.is_err());
            } else {
                assert!(result?.blocked.contains(&peer));
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn paused_inspection_preserves_blocks_even_when_the_suffix_unblocks() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, _) = profiles(root.path())?;
    let dir = root.path().join("reader");
    let peer = stable(&session(&root.path().join("writer"), directory.clone())?);
    let mut reader = session(&dir, directory.clone())?;
    let edit = |blocked| json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":blocked});
    reader.apply(edit(true))?;
    let future = json!({
        "critical":true, "requires":["account-blocks","future"],
        "record":{"future":{}}, "block_effect":reader.direct.ledger.as_ref().unwrap().unchanged(),
    });
    reader
        .direct
        .chain
        .append(&mut reader.history, &serde_json::to_vec(&future)?)?;
    reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":false,"review":reader.block_review()}))?;
    drop(reader);
    let mut paused = session(&dir, directory)?;
    assert_eq!(paused.direct.pause, Some(Pause::Unsupported));
    assert!(!paused.direct.ledger.as_ref().unwrap().graph.blocked(&peer));
    assert_eq!(
        paused.snapshot(None, None)?["blocked_accounts"],
        json!([hex::encode(peer)])
    );
    assert!(paused.apply(edit(false)).is_err());
    Ok(())
}

#[test]
fn opaque_operation_bounds_recovery_only_with_an_independent_effect() -> Result<()> {
    for include in [true, false] {
        let root = tempfile::tempdir()?;
        let (directory, _) = profiles(root.path())?;
        let dir = root.path().join("reader");
        let open = || session(&dir, directory.clone());
        let peer = stable(&session(&root.path().join("writer"), directory.clone())?);
        let mut reader = open()?;
        reader.block_writer().begin_blocks()?;
        let head = dir.join(chain::HEAD);
        let old_head = fs::read(&head)?;
        let mut future = json!({
            "critical":true, "requires":["account-blocks","future"],
            "record":{"future":{"opaque":true}},
        });
        let ledger = reader.direct.ledger.as_ref().unwrap();
        if include {
            future["block_effect"] = json!(ledger.unchanged());
        }
        reader
            .direct
            .chain
            .append(&mut reader.history, &serde_json::to_vec(&future)?)?;
        let prior = fs::read(&head)?;
        reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":true}))?;
        let root_after = reader.direct.ledger.as_ref().unwrap().graph.root();
        let exact = fs::read(&head)?;
        drop(reader);
        // Both a matching tip and a single verified successor are valid
        // for inspection. Neither may publish a repaired head or clean up.
        let partial = dir.join("network.direct-head.partial");
        fs::write(&partial, b"unpublished")?;
        for sealed in [&exact, &prior] {
            fs::write(&head, sealed)?;
            let mut paused = open()?;
            assert_eq!(paused.direct.pause, Some(Pause::Unsupported));
            assert!(!paused.direct.blocks_known());
            assert!(paused.direct.blocked.contains(&peer));
            let evidence = paused.direct.ledger.as_ref().unwrap();
            assert_eq!(evidence.unbounded, !include);
            assert_eq!(evidence.graph.blocked(&peer), include);
            assert_eq!(evidence.graph.root() == root_after, include);
            let view = paused.snapshot(None, None)?;
            assert_eq!(view["blocked_accounts"], json!([hex::encode(peer)]));
            assert!(view["direct_messages"].is_null());
            assert_eq!(fs::read(&head)?, *sealed);
            assert_eq!(fs::read(&partial)?, b"unpublished");
        }
        fs::write(&head, &old_head)?;
        assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
        assert_eq!(fs::read(&head)?, old_head);
        fs::write(&head, &exact)?;
        let mut paused = open()?;
        paused.history.append_extension(vec![PRIVATE, 0])?;
        drop(paused);
        assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
        assert_eq!(fs::read(&head)?, exact);
    }
    Ok(())
}

#[test]
fn interrupted_upgrade_keeps_legacy_blocks_and_resumes_once_per_target() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, _) = profiles(root.path())?;
    let dir = root.path().join("reader");
    let open = || session(&dir, directory.clone());
    let peer = stable(&session(&root.path().join("writer"), directory.clone())?);
    let mut reader = open()?;
    for (peer, blocked) in [
        (peer, true),
        ([8; 32], true),
        ([9; 32], true),
        ([9; 32], false),
    ] {
        let payload = journal::encode(&Record::Block { peer, blocked })?;
        reader.direct.chain.append(&mut reader.history, &payload)?;
    }
    let legacy = reader.history.extensions.clone();
    drop(reader);
    let mut reader = open()?;
    let expected = BTreeSet::from([peer, [8; 32]]);
    assert_eq!(reader.direct.blocked, expected);
    reader.block_writer().begin_blocks()?;
    drop(reader);
    let mut reader = open()?;
    assert_eq!(reader.direct.blocked, expected);
    assert_eq!(reader.direct.ledger.as_ref().unwrap().pending, expected);
    reader.block_writer().sign_block(peer, true)?;
    let ledger = reader.direct.ledger.as_ref().unwrap();
    let original = *ledger.graph.heads(&peer).next().unwrap();
    drop(reader);
    let mut reader = open()?;
    assert_eq!(reader.direct.blocked, expected);
    let ledger = reader.direct.ledger.as_ref().unwrap();
    assert_eq!(ledger.pending, BTreeSet::from([[8; 32]]));
    assert!(ledger.graph.blocked(&peer));
    #[cfg(target_os = "linux")]
    migration::compare(&reader, |db| {
        let restored = migration::stage_and_audit(db, &reader)?;
        assert_eq!(restored.blocked, expected);
        assert_eq!(restored.ledger.unwrap().pending, ledger.pending);
        Ok(())
    })?;
    reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":false,"review":reader.block_review()}))?;
    reader.apply(json!({"op":"submit","chat":format!("@{}",hex::encode(peer)),"id":"first","text":"allowed"}))?;
    reader.history.compact()?;
    drop(reader);
    let reader = open()?;
    assert!(reader.direct.blocks_known());
    assert_eq!(reader.direct.blocked, BTreeSet::from([[8; 32]]));
    let ledger = reader.direct.ledger.as_ref().unwrap();
    assert!(ledger.pending.is_empty());
    assert_eq!(ledger.graph.heads(&[9; 32]).count(), 0);
    assert!(ledger.graph.blocked(&[8; 32]));
    let unblock = ledger
        .graph
        .get(ledger.graph.heads(&peer).next().unwrap())
        .unwrap();
    assert_eq!(unblock.parents(), &[original]);
    assert!(!unblock.blocked());
    assert!(reader.history.extensions.starts_with(&legacy));
    let mut chain = chain::Chain::new(&dir, directory.genesis(), &reader.key);
    let frames = private(&reader.history)
        .map(|packet| {
            let bytes = chain.open(packet)?;
            Ok(serde_json::from_slice::<Value>(&bytes)?)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let upgraded = &frames[4..];
    assert_eq!(upgraded.len(), 5);
    for frame in upgraded {
        assert_eq!(frame["critical"], true);
        assert_eq!(frame["requires"], json!(["account-blocks"]));
        assert!(frame["block_effect"].is_object());
    }
    assert_eq!(
        upgraded[0]["record"]["account_blocks"]["owner"],
        json!(stable(&reader))
    );
    assert_eq!(
        upgraded[4]["block_effect"]["unchanged"],
        json!(ledger.graph.root())
    );
    Ok(())
}

#[test]
fn authenticated_but_inconsistent_block_transitions_never_authorize_an_unblock() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, _) = profiles(root.path())?;
    let dir = root.path().join("reader");
    let peer = stable(&session(&root.path().join("writer"), directory.clone())?);
    let mut reader = session(&dir, directory.clone())?;
    for blocked in [true, false] {
        reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":blocked,"review":reader.block_review()}))?;
    }
    let mut chain = chain::Chain::new(&dir, directory.genesis(), &reader.key);
    let clear = private(&reader.history)
        .map(|packet| chain.open(packet))
        .collect::<io::Result<Vec<_>>>()?;
    let original: Value = serde_json::from_slice(&clear[2])?;
    for field in [
        "before", "after", "target", "revision", "device", "wire", "id",
    ] {
        let mut altered = original.clone();
        if field == "id" {
            altered["record"]["account_block"]["id"] = json!(vec![0u8; 32]);
        } else if field == "wire" {
            altered["block_effect"]["changed"]["wire"] = "00".into();
        } else {
            altered["block_effect"]["changed"][field] = json!(vec![0u8; 32]);
        }
        let mut ledger = Ledger::new(
            directory.genesis(),
            stable(&reader),
            &BTreeSet::new(),
            false,
        );
        let mut apply = |value: &Value| {
            let effect = Effect::deserialize(&value["block_effect"]).unwrap();
            let id =
                serde_json::from_value(value["record"]["account_block"]["id"].clone()).unwrap();
            ledger.replay(&directory.roster, reader.local, effect, Some(id))
        };
        assert_eq!(
            apply(&serde_json::from_slice(&clear[1])?),
            Ok(Some((peer, true)))
        );
        assert_eq!(apply(&altered), Err(Pause::Damaged), "{field}");
        assert!(ledger.graph.blocked(&peer));
    }
    let legacy = journal::encode(&Record::Block {
        peer,
        blocked: false,
    })?;
    reader.direct.chain.append(&mut reader.history, &legacy)?;
    drop(reader);
    assert_eq!(session(&dir, directory)?.direct.pause, Some(Pause::Damaged));
    Ok(())
}
