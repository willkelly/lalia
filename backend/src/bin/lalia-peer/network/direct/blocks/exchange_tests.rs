use super::*;
use crate::network::paused;
use properties::{pair_another, profiles, stable};

async fn connect_sibling(
    peer: &mut Session<'_>,
    local: &iroh::Endpoint,
    source: EndpointId,
    seed: u8,
) -> Result<(iroh::Endpoint, iroh::endpoint::Connection)> {
    let remote = Relay::default()
        .builder(None, None)?
        .secret_key(iroh::SecretKey::from_bytes(&[seed; 32]))
        .alpns(network_routes::alpns())
        .bind()
        .await?;
    assert_eq!(remote.id(), source);
    let (out, incoming) = tokio::join!(local.connect(remote.addr(), transport::ALPN), async {
        remote.accept().await.unwrap().await.unwrap()
    });
    peer.links
        .insert(source, Live::new(out?, oneshot::channel().0));
    Ok((remote, incoming))
}

#[tokio::test]
async fn a_returning_source_stops_partial_recovery_even_after_review() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, source) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let mut peer = paused::session(&dir, directory)?;
    peer.bootstrap_blocks()?;
    let confirm = json!({"op":"continue_dm_recovery","review":peer.block_review()});
    let status = |peer: &mut Session<'_>| -> Result<Value> {
        Ok(peer.snapshot(None, None)?["block_sources"].clone())
    };
    let expected = |label| json!({(hex::encode(source.as_bytes())): label});
    assert_eq!(status(&mut peer)?, expected("unavailable"));
    let local = paused::endpoint(&dir).await?;
    let _remote = connect_sibling(&mut peer, &local, source, 22).await?;
    // A silent full link can carry other traffic indefinitely.
    assert_eq!(status(&mut peer)?, expected("unavailable"));
    let (tx, rx) = oneshot::channel();
    peer.exchange_blocks(source, true, Operation::Write(None, tx))?;
    assert!(matches!(rx.await?, Some(Request::Probe)));
    assert_eq!(status(&mut peer)?, expected("unavailable"));
    let (tx, _rx) = oneshot::channel();
    assert!(peer.exchange_blocks(
        source,
        true,
        Operation::Write(Some(Response::Unsupported), tx)
    )?);
    assert_eq!(status(&mut peer)?, expected("unsupported"));
    let (tx, _rx) = oneshot::channel();
    assert!(peer.exchange_blocks(source, true, Operation::Read(Request::Probe, tx))?);
    assert_eq!(status(&mut peer)?, expected("checking"));
    assert!(peer.apply(confirm.clone()).is_err());
    assert!(peer.exchange_blocks(source, true, Operation::Abandon)?);
    assert_eq!(status(&mut peer)?, expected("unavailable"));
    let (tx, _rx) = oneshot::channel();
    assert!(peer.exchange_blocks(source, true, Operation::Read(Request::Probe, tx))?);
    let (tx, _rx) = oneshot::channel();
    assert!(peer.exchange_blocks(source, true, Operation::Read(Request::Limit, tx))?);
    assert_eq!(status(&mut peer)?, expected("incomplete"));
    let endpoint = hex::encode(source.as_bytes());
    let stop = |peer: &mut Session<'_>| -> Result<Value> {
        let snapshot = peer.snapshot(None, None)?;
        Ok(json!({"op":"stop_block_wait", "endpoint":endpoint,
            "wait":snapshot["block_waits"][&endpoint]}))
    };
    let (tx, _rx) = oneshot::channel();
    assert!(peer.exchange_blocks(source, true, Operation::Read(Request::Probe, tx))?);
    let stale = stop(&mut peer)?;
    let (tx, rx) = oneshot::channel();
    assert!(peer.exchange_blocks(source, true, Operation::Read(Request::Probe, tx))?);
    let Some(Response::Challenge(challenge)) = rx.await? else {
        panic!()
    };
    let current = stop(&mut peer)?;
    assert_ne!(stale, current);
    assert!(peer.apply(stale).is_err());

    let roster = &peer.directory.roster;
    let key = SigningKey::from_bytes(&[42; 32]);
    let mut graph = Blocks::new(peer.directory.genesis(), stable(&peer));
    let target = [8; 32];
    let Step::Decision(block) = graph
        .sign(roster, source.as_bytes(), &key, target, true, [3; 16])
        .unwrap()
    else {
        panic!()
    };
    let (revision, device) = block.signer();
    let wire = block.wire().to_vec();
    let id = block.id();
    graph.record(block).unwrap();
    let view = graph
        .freeze(
            roster,
            *source.as_bytes(),
            *peer.local.as_bytes(),
            &key,
            challenge,
            Coverage::Partial,
        )
        .unwrap();
    let before = peer.history.extensions.clone();
    for request in [
        Request::View(view.wire().to_vec().into()),
        Request::Page(view.id(), 0, vec![id]),
        Request::Statement(view.id(), 0, revision, device, wire.into()),
    ] {
        let (tx, _rx) = oneshot::channel();
        peer.exchange_blocks(source, true, Operation::Read(request, tx))?;
    }
    assert_eq!(stop(&mut peer)?, current);
    assert!(peer.direct.restricted().contains(&target));
    peer.apply(current.clone())?;
    assert!(peer.apply(current).is_err());
    assert_eq!(status(&mut peer)?, expected("unavailable"));
    assert!(!peer.direct.ready());
    peer.recheck_passes();
    for request in [Request::Finish(view.id()), Request::Probe] {
        let (tx, rx) = oneshot::channel();
        peer.exchange_blocks(source, true, Operation::Read(request, tx))?;
        assert!(matches!(rx.await?, Some(Response::Deferred)));
    }
    assert!(peer.direct.restricted().contains(&target));
    assert!(peer.direct.blocked.is_empty());
    assert_eq!(peer.history.extensions, before);
    peer.apply(confirm)?;
    assert!(status(&mut peer)?.is_null());
    assert!(peer.direct.ready());
    Ok(())
}

#[tokio::test]
async fn concurrent_recovery_publishes_each_pending_target_even_if_already_fenced() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (mut directory, first) = profiles(root.path())?;
    let second = pair_another(&mut directory, first)?;
    let dir = root.path().join("writer");
    let target = stable(&paused::session(
        &root.path().join("reader"),
        directory.clone(),
    )?);
    let mut peer = paused::session(&dir, directory.clone())?;
    peer.bootstrap_blocks()?;
    peer.apply(json!({"op":"continue_dm_recovery","review":peer.block_review()}))?;
    let unblock = json!({"op":"set_dm_block","account":hex::encode(target),"blocked":false,"review":peer.block_review()});
    let local = paused::endpoint(&dir).await?;
    let _one = connect_sibling(&mut peer, &local, first, 22).await?;
    let _two = connect_sibling(&mut peer, &local, second, 23).await?;
    let roster = &directory.roster;
    for (source, seed, account) in [(first, 42, [9; 32]), (second, 43, target)] {
        let read = |s: &mut Session<'_>, request| -> Result<_> {
            let (tx, mut rx) = oneshot::channel();
            let changed = s.exchange_blocks(source, true, Operation::Read(request, tx))?;
            Ok((changed, rx.try_recv()?.unwrap()))
        };
        let (_, Response::Challenge(nonce)) = read(&mut peer, Request::Probe)? else {
            panic!("missing challenge")
        };
        let mut graph = Blocks::new(directory.genesis(), stable(&peer));
        let key = SigningKey::from_bytes(&[seed; 32]);
        let Step::Decision(statement) = graph
            .sign(roster, source.as_bytes(), &key, account, false, [1; 16])
            .unwrap()
        else {
            panic!("empty graph")
        };
        let id = statement.id();
        let (revision, device) = statement.signer();
        let wire = statement.wire().to_vec().into();
        graph.record(statement).unwrap();
        let view = graph
            .freeze(
                roster,
                *source.as_bytes(),
                *peer.local.as_bytes(),
                &key,
                nonce,
                Coverage::Partial,
            )
            .unwrap();
        read(&mut peer, Request::View(view.wire().to_vec().into()))?;
        read(&mut peer, Request::Page(view.id(), 0, vec![id]))?;
        let (changed, response) = read(
            &mut peer,
            Request::Statement(view.id(), 0, revision, device, wire),
        )?;
        assert!(matches!(response, Response::Page(_, 1)));
        let snapshot = peer.snapshot(None, None)?;
        assert!(
            snapshot["pending_blocks"]
                .as_array()
                .unwrap()
                .contains(&json!(hex::encode(account)))
        );
        assert!(changed, "new pending target must wake the UI");
    }
    assert!(peer.apply(unblock.clone()).is_err());
    assert!(peer.exchange_blocks(second, true, Operation::Abandon)?);
    let snapshot = peer.snapshot(None, None)?;
    assert_eq!(snapshot["pending_blocks"], json!([hex::encode([9; 32])]));
    assert_eq!(
        snapshot["blocked_after_reset"],
        json!([hex::encode(target)])
    );
    peer.apply(unblock)?;
    assert_eq!(peer.direct.restricted(), &BTreeSet::from([[9; 32]]));
    Ok(())
}

#[tokio::test]
async fn other_accounts_get_neither_a_probe_nor_a_challenge_on_a_full_link() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (a, b, directory, _) = paused::profiles(root.path()).await?;
    let alice = root.path().join("alice");
    let bob = root.path().join("bob");
    let mut sender = paused::session(&alice, directory.clone())?;
    let mut reader = paused::session(&bob, directory)?;
    let (tx, _rx) = mpsc::channel(32);
    let (_a, _b) = tokio::try_join!(
        paused::connect(&mut sender, &a, &b, tx.clone()),
        paused::connect(&mut reader, &b, &a, tx)
    )?;
    let (tx, mut probe) = oneshot::channel();
    assert!(!sender.sync_direct(b.id(), true, Direct::Blocks(Operation::Write(None, tx)))?);
    assert!(matches!(
        probe.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    let (tx, mut challenge) = oneshot::channel();
    assert!(!reader.sync_direct(
        a.id(),
        true,
        Direct::Blocks(Operation::Read(Request::Probe, tx))
    )?);
    assert!(matches!(
        challenge.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    let owner = sender.directory.local_grant(a.id()).unwrap().account;
    let public = sender.directory.roster.history_key(&owner).unwrap();
    assert!(sender.wrap_history_key(b.id(), public).is_none());
    let (tx, mut key) = oneshot::channel();
    assert!(!sender.sync_direct(
        b.id(),
        true,
        Direct::Blocks(Operation::Read(Request::History(public), tx))
    )?);
    assert!(matches!(
        key.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(sender.direct.ledger.is_none() && reader.direct.ledger.is_none());
    Ok(())
}

#[test]
fn a_lost_pass_keeps_only_current_positive_gates_until_verified_reconnection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, source) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let mut peer = paused::session(&dir, directory.clone())?;
    let other = root.path().join("reader");
    let sender = paused::session(&other, directory.clone())?;
    let target = stable(&sender);
    let roster = &directory.roster;
    let key = SigningKey::from_bytes(&[42; 32]);
    let mut graph = Blocks::new(directory.genesis(), stable(&peer));
    let mut ids = vec![];
    for (account, blocked) in [(target, true), ([7; 32], false)] {
        let Step::Decision(statement) = graph
            .sign(roster, source.as_bytes(), &key, account, blocked, [1; 16])
            .unwrap()
        else {
            panic!("small frontier")
        };
        ids.push(statement.id());
        graph.record(statement).unwrap();
    }
    let freeze = |pass: &mut Exchange, peer: &mut Session<'_>| -> Result<View> {
        let Response::Challenge(nonce) = pass.receive(peer, source, Request::Probe)? else {
            panic!("no challenge")
        };
        Ok(graph
            .freeze(
                roster,
                *source.as_bytes(),
                *peer.local.as_bytes(),
                &key,
                nonce,
                Coverage::Partial,
            )
            .unwrap())
    };
    let mut pass = Exchange::default();
    let view = freeze(&mut pass, &mut peer)?;
    let id = view.id();
    let offer = || Request::View(view.wire().to_vec().into());
    assert!(matches!(pass.receive(&mut peer, source, offer())?, Response::Page(v, 0) if v == id));
    let original = peer.history.extensions.clone();
    assert!(
        matches!(pass.receive(&mut peer, source, Request::Page(id, 0, ids.clone()))?, Response::Want(v, 0) if v == id)
    );
    for (i, key) in ids.iter().enumerate() {
        let s = graph.get(key).unwrap();
        let (revision, device) = s.signer();
        let request = Request::Statement(id, i, revision, device, s.wire().to_vec().into());
        let reply = pass.receive(&mut peer, source, request)?;
        assert!(matches!(reply, Response::Want(_, 1) | Response::Page(_, 2)));
    }
    assert_eq!(peer.direct.restricted(), &BTreeSet::from([target, [7; 32]]));
    assert!(peer.direct.blocked.is_empty());
    assert_eq!(peer.history.extensions, original);
    drop(pass);
    peer.release_pass(source, false);
    assert_eq!(peer.direct.restricted(), &BTreeSet::from([target]));
    assert_eq!(
        peer.snapshot(None, None)?["pending_blocks"],
        json!([hex::encode(target)])
    );
    let wire = roster
        .sign_direct(
            sender.local.as_bytes(),
            &sender.key,
            stable(&peer),
            "pending",
            "arrives after release",
            1,
        )
        .unwrap();
    let (tx, mut rx) = oneshot::channel();
    assert!(!peer.sync_direct(sender.local, true, Direct::Receive(wire.clone().into(), tx))?);
    let wake = rx.try_recv()?.unwrap_err();
    assert!(peer.direct.entries.is_empty());
    assert!(!wake.has_changed()?);
    let send =
        json!({"op":"submit","chat":format!("@{}",hex::encode(target)),"id":"post","text":"held"});
    assert!(peer.apply(send.clone()).is_err());
    let mut fresh = Exchange::default();
    let next = freeze(&mut fresh, &mut peer)?;
    assert_ne!(next.id(), id);
    assert!(matches!(
        fresh.receive(&mut peer, source, offer())?,
        Response::Deferred
    ));
    assert_eq!(peer.history.extensions, original);
    assert!(peer.direct.restricted().contains(&target));
    // A complete view signed for the new challenge can lift the gate.
    let empty = Blocks::new(directory.genesis(), stable(&peer));
    let Response::Challenge(nonce) = fresh.receive(&mut peer, source, Request::Probe)? else {
        panic!("no challenge")
    };
    let view = empty
        .freeze(
            roster,
            *source.as_bytes(),
            *peer.local.as_bytes(),
            &key,
            nonce,
            Coverage::Partial,
        )
        .unwrap();
    assert!(matches!(
        fresh.receive(&mut peer, source, Request::View(view.wire().to_vec().into()))?,
        Response::Committed(id) if id == view.id()
    ));
    peer.release_pass(source, true);
    assert!(wake.has_changed()?);
    let (tx, mut rx) = oneshot::channel();
    assert!(peer.sync_direct(sender.local, true, Direct::Receive(wire.into(), tx))?);
    assert_eq!(
        rx.try_recv()?.unwrap(),
        DirectAck::Accepted { via_courier: false }
    );
    let view = peer.snapshot(None, None)?;
    assert!(view.get("pending_blocks").is_none());
    assert_eq!(view["rows"][0]["text"], "arrives after release");
    assert!(view["rows"][0]["already_displayed"].is_null());
    peer.apply(send)?;
    Ok(())
}

#[test]
fn only_complete_contributors_or_a_verified_baseline_finish_bootstrap() -> Result<()> {
    for legacy in [false, true] {
        let root = tempfile::tempdir()?;
        let (directory, source) = profiles(root.path())?;
        let dir = root.path().join("writer");
        let other = root.path().join("reader");
        let target = stable(&paused::session(&other, directory.clone())?);
        let open = || paused::session(&dir, directory.clone());
        let mut peer = open()?;
        if legacy {
            let bytes = journal::encode(&Record::Block {
                peer: target,
                blocked: true,
            })?;
            peer.direct.chain.append(&mut peer.history, &bytes)?;
            drop(peer);
            peer = open()?;
        }
        peer.bootstrap_blocks()?;
        let initial = if legacy { "legacy" } else { "partial" };
        assert_eq!(peer.snapshot(None, None)?["block_coverage"], initial);
        assert_eq!(peer.direct.ready(), legacy);
        #[cfg(target_os = "linux")]
        assert_eq!(peer.voice_eligible(), legacy);
        if !legacy {
            peer.apply(json!({"op":"set_dm_block","account":hex::encode(target),"blocked":true}))?;
            assert!(
                peer.apply(
                    json!({"op":"set_dm_block","account":hex::encode(target),"blocked":false})
                )
                .is_err()
            );
        }
        // A local edit after the barrier cannot turn this paired
        // installation into a legacy contributor, even after compaction.
        peer.history.compact()?;
        drop(peer);
        peer = open()?;
        peer.bootstrap_blocks()?;
        assert_eq!(peer.snapshot(None, None)?["block_coverage"], initial);
        for coverage in [Coverage::Partial, Coverage::Legacy, Coverage::Baseline] {
            let mut pass = Exchange::default();
            let Response::Challenge(nonce) = pass.receive(&mut peer, source, Request::Probe)?
            else {
                panic!("no challenge")
            };
            let empty = Blocks::new(directory.genesis(), stable(&peer));
            let view = empty
                .freeze(
                    &directory.roster,
                    *source.as_bytes(),
                    *peer.local.as_bytes(),
                    &SigningKey::from_bytes(&[42; 32]),
                    nonce,
                    coverage,
                )
                .unwrap();
            assert!(matches!(
                pass.receive(
                    &mut peer,
                    source,
                    Request::View(view.wire().to_vec().into())
                )?,
                Response::Page(_, 0)
            ));
            assert!(
                matches!(pass.receive(&mut peer, source, Request::Finish(view.id()))?,
                Response::Committed(id) if id == view.id())
            );
            // Model death after the import commits but before promotion.
            let before = peer.history.extensions.len();
            drop(peer);
            peer = open()?;
            peer.bootstrap_blocks()?;
            let promotes = matches!(
                (legacy, coverage),
                (true, Coverage::Legacy) | (false, Coverage::Baseline)
            );
            assert_eq!(
                peer.history.extensions.len(),
                before + usize::from(promotes)
            );
            let established =
                coverage == Coverage::Baseline || legacy && coverage == Coverage::Legacy;
            let view = peer.snapshot(None, None)?;
            assert_eq!(
                view["block_coverage"],
                if established { "baseline" } else { initial }
            );
            assert_eq!(view["blocked_accounts"], json!([hex::encode(target)]));
            assert_eq!(peer.direct.ready(), legacy || established);
            #[cfg(target_os = "linux")]
            assert_eq!(peer.voice_eligible(), legacy || established);
            #[cfg(target_os = "linux")]
            migration::compare(&peer, |db| {
                let restored = migration::stage_and_audit(db, &peer)?;
                assert!(restored.blocked.contains(&target));
                assert_eq!(restored.ledger.unwrap().baseline, established);
                Ok(())
            })?;
        }
    }
    Ok(())
}

#[test]
fn stronger_coverage_is_durable_even_when_no_decision_is_missing() -> Result<()> {
    for populated in [false, true] {
        let root = tempfile::tempdir()?;
        let (directory, source) = profiles(root.path())?;
        let dir = root.path().join("writer");
        let open = || paused::session(&dir, directory.clone());
        let device = directory.local_grant(source).unwrap().device;
        let key = SigningKey::from_bytes(&[42; 32]);
        let mut peer = open()?;
        peer.block_writer().migrate_blocks()?;
        if populated {
            peer.block_writer().sign_block([9; 32], true)?;
        }
        let original = peer.direct.ledger.as_ref().unwrap().graph.root();
        for (coverage, advance) in [
            (Coverage::Partial, false),
            (Coverage::Legacy, true),
            (Coverage::Legacy, false),
            (Coverage::Baseline, true),
            (Coverage::Partial, false),
            (Coverage::Legacy, false),
            (Coverage::Baseline, false),
        ] {
            let mut pass = Exchange::default();
            let Response::Challenge(nonce) = pass.receive(&mut peer, source, Request::Probe)?
            else {
                panic!("no challenge")
            };
            let graph = &peer.direct.ledger.as_ref().unwrap().graph;
            let view = graph
                .freeze(
                    &directory.roster,
                    *source.as_bytes(),
                    *peer.local.as_bytes(),
                    &key,
                    nonce,
                    coverage,
                )
                .unwrap();
            let page = view.page(&directory.roster, graph, 0).unwrap().to_vec();
            let before = peer.history.extensions.len();
            let request = Request::View(view.wire().to_vec().into());
            let mut reply = pass.receive(&mut peer, source, request)?;
            if advance {
                assert!(matches!(reply, Response::Page(v, 0) if v == view.id()));
                if populated {
                    reply = pass.receive(&mut peer, source, Request::Page(view.id(), 0, page))?;
                    assert!(matches!(reply, Response::Page(v, 1) if v == view.id()));
                }
                assert_eq!(peer.history.extensions.len(), before);
                reply = pass.receive(&mut peer, source, Request::Finish(view.id()))?;
            }
            assert!(matches!(reply, Response::Committed(v) if v == view.id()));
            let added = if advance {
                2 + usize::from(populated)
            } else {
                0
            };
            assert_eq!(peer.history.extensions.len(), before + added);
            peer.history.compact()?;
            drop(peer);
            peer = open()?;
            assert!(peer.direct.blocks_known());
            let ledger = peer.direct.ledger.as_ref().unwrap();
            assert_eq!(ledger.graph.root(), original);
            assert!(!ledger.sources.advances(device, coverage));
            if advance {
                assert_eq!(ledger.sources.0[&device], coverage);
            }
        }
    }
    Ok(())
}

#[test]
fn inventory_is_frozen_and_only_the_current_page_serves_missing_positions() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (directory, source) = profiles(root.path())?;
    let dir = root.path().join("writer");
    let peer = paused::session(&dir, directory.clone())?;
    let roster = &directory.roster;
    let key = SigningKey::from_bytes(&[42; 32]);
    let mut graph = Blocks::new(directory.genesis(), stable(&peer));
    let add = |graph: &mut Blocks, n: usize| {
        let nonce = u128::try_from(n).unwrap().to_be_bytes();
        let Step::Decision(statement) = graph
            .sign(
                roster,
                source.as_bytes(),
                &key,
                [9; 32],
                n.is_multiple_of(2),
                nonce,
            )
            .unwrap()
        else {
            panic!("single parent")
        };
        let id = statement.id();
        graph.record(statement).unwrap();
        id
    };
    let expected: Vec<_> = (0..=PAGE).map(|n| add(&mut graph, n)).collect();
    let view = graph
        .freeze(
            roster,
            *source.as_bytes(),
            *peer.local.as_bytes(),
            &key,
            [1; 32],
            Coverage::Partial,
        )
        .unwrap();
    let id = view.id();
    let mut pass = Sending {
        view,
        next: 0,
        through: 0,
        finished: false,
    };
    add(&mut graph, PAGE + 1);
    let mut next = |response| pass.next(roster, &graph, response);
    assert!(next(Response::Want(id, 0)).is_none());
    assert!(next(Response::Page([0; 32], 0)).is_none());
    assert!(
        matches!(next(Response::Page(id, 0)), Some(Request::Page(v, 0, ids)) if v == id && ids == expected[..PAGE])
    );
    assert!(next(Response::Want(id, PAGE)).is_none());
    assert!(
        matches!(next(Response::Want(id, 1)), Some(Request::Statement(v, 1, _, _, wire)) if v == id && &*wire == graph.get(&expected[1]).unwrap().wire())
    );
    assert!(next(Response::Want(id, 1)).is_none());
    assert!(next(Response::Page(id, PAGE - 1)).is_none());
    assert!(
        matches!(next(Response::Page(id, PAGE)), Some(Request::Page(v, PAGE, ids)) if v == id && ids == expected[PAGE..])
    );
    assert!(next(Response::Want(id, PAGE - 1)).is_none());
    assert!(matches!(next(Response::Page(id, PAGE + 1)), Some(Request::Finish(v)) if v == id));
    assert!(next(Response::Want(id, PAGE + 1)).is_none());
    Ok(())
}
