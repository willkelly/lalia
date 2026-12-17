use super::*;
use crate::network::paused::session;
use lalia_core::roster::direct::blocks::sibling::Coverage;
use properties::{profiles, stable};

fn decide(
    graph: &mut Blocks,
    roster: &Roster,
    source: EndpointId,
    target: Id,
    blocked: bool,
    n: u8,
) {
    let Step::Decision(statement) = graph
        .sign(
            roster,
            source.as_bytes(),
            &SigningKey::from_bytes(&[42; 32]),
            target,
            blocked,
            [n; 16],
        )
        .unwrap()
    else {
        panic!("small frontier")
    };
    assert!(graph.record(statement).unwrap());
}

fn offer(reader: &Session<'_>, source: EndpointId, graph: &Blocks) -> Adoption {
    offer_with(reader, source, graph, Coverage::Partial)
}

fn offer_with(
    reader: &Session<'_>,
    source: EndpointId,
    graph: &Blocks,
    coverage: Coverage,
) -> Adoption {
    let roster = &reader.directory.roster;
    let local = &reader.direct.ledger.as_ref().unwrap().graph;
    let view = graph
        .freeze(
            roster,
            *source.as_bytes(),
            *reader.local.as_bytes(),
            &SigningKey::from_bytes(&[42; 32]),
            [7; 32],
            coverage,
        )
        .unwrap();
    let mut pass = local
        .verify_view(
            roster,
            *source.as_bytes(),
            *reader.local.as_bytes(),
            [7; 32],
            view.wire(),
        )
        .unwrap()
        .candidate();
    for offset in (0..view.count()).step_by(PAGE) {
        for (i, &id) in view.page(roster, graph, offset).unwrap().iter().enumerate() {
            let signed = graph.get(&id).unwrap();
            let (revision, device) = signed.signer();
            let statement = local.get(&id).cloned().unwrap_or_else(|| {
                local
                    .restore(roster, revision, device, signed.wire())
                    .unwrap()
            });
            pass = pass.push(roster, offset + i, id, statement).unwrap();
        }
    }
    pass.finish(roster).unwrap()
}

fn receive(
    reader: &mut Session<'_>,
    source: EndpointId,
    full: bool,
    adoption: Adoption,
) -> Result<(BlockResult, bool)> {
    reader.adopt_blocks(source, full, adoption)
}

#[test]
fn committed_sibling_view_survives_compaction_and_never_releases_intermediate_custody() -> Result<()>
{
    committed_sibling_view(false)
}

#[cfg(target_os = "linux")]
#[test]
fn sqlite_import_survives_compaction_under_the_profile_checkpoint_alone() -> Result<()> {
    committed_sibling_view(true)
}

fn committed_sibling_view(sqlite: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, source) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let unrelated = session(&root.path().join("reader"), directory.clone())?.local;
    let directory = if sqlite {
        directory.save_names(&dir, &directory.names)?;
        configure_fixture(&dir, &["use-sqlite".into()])?;
        Arc::new(Directory::load(&dir, existing_identity(&dir)?.public())?.0)
    } else {
        directory
    };
    let target = directory
        .roster
        .stable_account(&directory.local_grant(unrelated).unwrap().account)
        .unwrap();
    let open = || session(&dir, directory.clone());
    let mut reader = open()?;
    reader.apply(json!({"op":"set_dm_block","account":hex::encode(target),"blocked":true}))?;
    let mut graph = Blocks::new(directory.genesis(), stable(&reader));
    let local = &reader.direct.ledger.as_ref().unwrap().graph;
    graph
        .record(
            local
                .get(local.heads(&target).next().unwrap())
                .unwrap()
                .clone(),
        )
        .unwrap();
    decide(&mut graph, &directory.roster, source, target, false, 1);
    decide(&mut graph, &directory.roster, source, target, true, 2);
    let charge = json!({"event":vec![8;32],"peer":target,"bytes":1});
    let record = Record::Custody(serde_json::from_value(charge.clone())?);
    reader.direct.save(&mut reader.history, &record)?;
    reader
        .direct
        .restore_custody(serde_json::from_value(charge)?)
        .unwrap();
    let unchanged = reader.history.extensions.len();
    for (endpoint, full) in [(source, false), (unrelated, true)] {
        let pass = offer(&reader, source, &graph);
        assert_eq!(
            receive(&mut reader, endpoint, full, pass)?,
            (BlockResult::Unavailable, false)
        );
        assert_eq!(reader.history.extensions.len(), unchanged);
    }
    for changed in [true, false] {
        let pass = offer(&reader, source, &graph);
        let receipt = BlockResult::Committed(pass.view().id());
        assert_eq!(
            receive(&mut reader, source, true, pass)?,
            (receipt, changed)
        );
        assert_eq!(reader.history.extensions.len(), unchanged + 5);
        assert!(reader.direct.blocked.contains(&target));
        assert!(reader.direct.threads[&target].pickup.wake.is_none());
    }
    let packets = reader.history.extensions.clone();
    reader.history.compact()?;
    drop(reader);
    let mut reader = open()?;
    assert!(reader.direct.blocks_known());
    assert_eq!(
        reader.direct.ledger.as_ref().unwrap().graph.root(),
        graph.root()
    );
    assert_eq!(reader.history.extensions, packets);
    assert_eq!(dir.join(chain::HEAD).exists(), !sqlite);
    #[cfg(target_os = "linux")]
    if !sqlite {
        migration::compare(&reader, |db| {
            let restored = migration::stage_and_audit(db, &reader)?;
            assert!(restored.blocked.contains(&target));
            assert_eq!(restored.threads[&target].inbox.custody([8; 32]), Some(1));
            assert_eq!(restored.ledger.unwrap().graph.root(), graph.root());
            Ok(())
        })?;
    }
    decide(&mut graph, &directory.roster, source, target, false, 3);
    let pass = offer(&reader, source, &graph);
    assert!(receive(&mut reader, source, true, pass)?.1);
    assert!(reader.direct.threads[&target].pickup.wake.is_some());
    drop(reader);
    let reader = open()?;
    assert!(reader.direct.blocks_known());
    assert!(!reader.direct.blocked.contains(&target));
    if sqlite {
        assert!(!dir.join(chain::HEAD).exists());
        drop(reader);
        let partial = dir.join("network.direct-head.partial");
        fs::write(&partial, b"unexpected")?;
        assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
        assert_eq!(fs::read(partial)?, b"unexpected");
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    migration::compare(&reader, |db| {
        let restored = migration::stage_and_audit(db, &reader)?;
        assert_eq!(restored.threads[&target].inbox.custody([8; 32]), None);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn contributors_must_cover_the_cohort_at_promotion_not_at_import_or_replay() -> Result<()> {
    for promote_before_pairing in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut directory, source) = profiles(root.path())?;
        let dir = root.path().join("writer");
        let target = stable(&session(&root.path().join("reader"), directory.clone())?);
        let mut peer = session(&dir, directory.clone())?;
        let bytes = journal::encode(&Record::Block {
            peer: target,
            blocked: true,
        })?;
        peer.direct.chain.append(&mut peer.history, &bytes)?;
        drop(peer);
        let mut peer = session(&dir, directory.clone())?;
        peer.bootstrap_blocks()?;
        let graph = Blocks::new(directory.genesis(), stable(&peer));
        let pass = offer_with(&peer, source, &graph, Coverage::Legacy);
        assert!(receive(&mut peer, source, true, pass)?.1);
        if promote_before_pairing {
            peer.bootstrap_blocks()?;
            assert_eq!(peer.snapshot(None, None)?["block_coverage"], "baseline");
        }
        drop(peer);
        properties::pair_another(&mut directory, source)?;
        let mut peer = session(&dir, directory)?;
        peer.bootstrap_blocks()?;
        let view = peer.snapshot(None, None)?;
        assert_eq!(
            view["block_coverage"],
            if promote_before_pairing {
                "baseline"
            } else {
                "legacy"
            }
        );
        assert_eq!(view["blocked_accounts"], json!([hex::encode(target)]));
        assert!(peer.direct.ready());
        #[cfg(target_os = "linux")]
        {
            peer.history.log.writer()?.checkpoint()?;
            migration::compare(&peer, |db| {
                let restored = migration::stage_and_audit(db, &peer)?;
                assert_eq!(restored.ledger.unwrap().baseline, promote_before_pairing);
                Ok(())
            })?;
        }
    }
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn a_late_sibling_unblock_does_not_clear_a_retained_recovery_fence() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (mut directory, source) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let founder = root.path().join("reader");
    let target = stable(&session(&founder, directory.clone())?);
    let mut reader = session(&dir, directory.clone())?;
    reader.bootstrap_blocks()?;
    reader.apply(json!({"op":"continue_dm_recovery","review":reader.block_review()}))?;
    drop(reader);
    // A new member is fenced even without prior contact. Removing that
    // member before review cannot put them in the group approved for lift.
    let key = session(&founder, directory.clone())?.key;
    let revision = properties::invite_third(&mut directory, &key)?;
    let absent = directory.roster.stable_account(&revision).unwrap();
    let mut reader = session(&dir, directory.clone())?;
    reader.bootstrap_blocks()?;
    assert!(reader.direct.gates.fenced(&absent));
    drop(reader);
    let key = SigningKey::from_bytes(&fs::read(founder.join("network.root"))?.try_into().unwrap());
    Arc::make_mut(&mut directory).roster = directory
        .roster
        .remove(&key, revision, &[])
        .map_err(invalid)?;
    let open = || session(&dir, directory.clone());
    let mut reader = open()?;
    reader.bootstrap_blocks()?;
    let mut graph = Blocks::new(directory.genesis(), stable(&reader));
    decide(&mut graph, &directory.roster, source, target, true, 1);
    let pass = offer_with(&reader, source, &graph, Coverage::Baseline);
    let view = pass.view().id();
    let proof = recovery::Returned {
        source: *source.as_bytes(),
        challenge: [7; 32],
        view,
        wire: pass.view().wire().to_vec().into(),
    };
    assert_eq!(
        receive(&mut reader, source, true, pass)?,
        (BlockResult::Committed(view), true)
    );
    // Model death after the reviewed apply commits, before any live
    // effects. Reopen has to verify both the proof and historical cohort.
    let apply = serde_json::from_value(json!({
        "frontier": directory.roster.history_frontier(),
        "review": reader.block_review(),
        "proof": proof,
    }))?;
    reader
        .direct
        .save(&mut reader.history, &Record::BlockApply(apply))?;
    drop(reader);
    let mut reader = open()?;
    assert!(reader.direct.blocks_known() && reader.direct.gates.fenced(&target));
    assert!(reader.direct.gates.fenced(&absent));
    decide(&mut graph, &directory.roster, source, target, false, 2);
    let pass = offer_with(&reader, source, &graph, Coverage::Baseline);
    assert!(receive(&mut reader, source, true, pass)?.1);
    drop(reader);
    let mut reader = open()?;
    reader.bootstrap_blocks()?;
    assert!(!reader.direct.blocked.contains(&target));
    let send = json!({"op":"submit","chat":format!("@{}",hex::encode(target)),"id":"later","text":"synthetic"});
    assert!(reader.apply(send.clone()).is_err());
    migration::compare(&reader, |db| {
        let restored = migration::stage_and_audit(db, &reader)?;
        assert!(!restored.blocked.contains(&target));
        assert!(restored.restricted().contains(&target));
        assert!(!restored.ledger.unwrap().fences.contains(&[77; 32]));
        Ok(())
    })?;
    reader.apply(json!({"op":"set_dm_block","account":hex::encode(target),"blocked":false,"review":reader.block_review()}))?;
    reader.apply(send)?;
    migration::compare(&reader, |db| {
        let restored = migration::stage_and_audit(db, &reader)?;
        assert_eq!(restored.restricted(), &BTreeSet::from([absent]));
        Ok(())
    })
}

#[test]
fn failed_shared_head_publication_never_acknowledges_or_admits_the_import() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, source) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let mut reader = session(&dir, directory.clone())?;
    reader.block_writer().begin_blocks()?;
    let mut graph = Blocks::new(directory.genesis(), stable(&reader));
    decide(&mut graph, &directory.roster, source, [9; 32], true, 1);
    let pass = offer(&reader, source, &graph);
    let head = dir.join("network.head");
    let private = dir.join(chain::HEAD);
    let old = fs::read(&head)?;
    fs::remove_file(&head)?;
    fs::create_dir(&head)?;
    assert!(receive(&mut reader, source, true, pass).is_err());
    assert_eq!(reader.history.log.failure(), Some(STORAGE));
    assert!(reader.direct.blocked.is_empty());
    assert!(fs::metadata(&private)?.len() > 60);
    drop(reader);
    fs::remove_dir(&head)?;
    fs::write(head, old)?;
    let reader = session(&dir, directory)?;
    assert!(reader.direct.blocks_known());
    assert!(reader.direct.blocked.is_empty());
    assert_eq!(fs::metadata(private)?.len(), 60);
    Ok(())
}

#[test]
fn pending_witness_rejects_every_interior_prefix_wrong_view_and_extra_successor() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, source) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let open = || session(&dir, directory.clone());
    let mut reader = open()?;
    reader.block_writer().begin_blocks()?;
    let head = dir.join("network.head");
    let private = dir.join(chain::HEAD);
    let anchor = seal::Key::direct_head(&reader.key);
    let tip = || anchor.open_direct(directory.genesis(), &fs::read(&private)?);
    let before = tip()?;
    let old_head = fs::read(&head)?;
    let old_private = fs::read(&private)?;
    let start = reader.history.extensions.len();
    let mut graph = Blocks::new(directory.genesis(), stable(&reader));
    decide(&mut graph, &directory.roster, source, [8; 32], true, 1);
    decide(&mut graph, &directory.roster, source, [9; 32], true, 2);
    let pass = offer(&reader, source, &graph);
    let view = pass.view().id();
    assert_eq!(
        receive(&mut reader, source, true, pass)?,
        (BlockResult::Committed(view), true)
    );
    let after = tip()?;
    let witness = |id: Id| {
        anchor.seal_direct(
            directory.genesis(),
            &[b"block-import\0".as_slice(), &before, &after, &id].concat(),
        )
    };
    let pending = witness(view)?;
    let packets = reader.history.extensions[start..].to_vec();
    assert_eq!(packets.len(), 4);
    #[cfg(target_os = "linux")]
    {
        migration::compare(&reader, |db| {
            let restored = migration::stage_and_audit(db, &reader)?;
            assert_eq!(restored.blocked, reader.direct.blocked);
            assert_eq!(restored.ledger.unwrap().graph.root(), graph.root());
            Ok(())
        })?;
        fs::write(&private, &pending)?;
        migration::compare(&reader, |db| {
            assert!(migration::stage_and_audit(db, &reader).is_err());
            Ok(())
        })?;
        assert_eq!(fs::read(&private)?, pending);
    }
    drop(reader);
    fs::write(&private, witness([0; 32])?)?;
    assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
    fs::write(&private, &pending)?;
    let mut reader = open()?;
    assert!(reader.direct.blocks_known());
    assert_eq!(reader.direct.blocked, BTreeSet::from([[8; 32], [9; 32]]));
    assert_eq!(tip()?, after);
    reader.block_writer().sign_block([9; 32], false)?;
    drop(reader);
    fs::write(&private, &pending)?;
    assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
    for prefix in 1..packets.len() {
        fs::write(&head, &old_head)?;
        fs::write(&private, &old_private)?;
        let mut reader = open()?;
        reader
            .history
            .log
            .writer()?
            .append_batch(&packets[..prefix])?;
        drop(reader);
        fs::write(&private, &pending)?;
        assert_eq!(open()?.direct.pause, Some(Pause::Damaged));
        assert_eq!(fs::read(&private)?, pending);
    }
    Ok(())
}
