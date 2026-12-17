//! The member has already learned the grant. Exercise normal full-link
//! sync, independently replaying the proofs requested on this connection.
use super::*;
use lalia::{
    Ack,
    network_sync::{Action, Direct},
};
use tokio::sync::mpsc;

fn install(trial: &Trial, dir: &Path) -> Result<Directory> {
    let attempt = trial.prepare(dir)?;
    let receipt = trial.receipt(dir, attempt)?;
    let resume = || trial.scope.resume(dir, attempt, &trial.parent);
    resume()?.authorize(&receipt, 1000)?;
    resume()?.install(|_| Ok(()))?;
    Ok(Directory::load(dir, existing_identity(dir)?.public())?.0)
}

fn invite_members(trial: &mut Trial, root: &Path, members: &[&Path]) -> Result<()> {
    let pin = root.join("pin");
    fs::write(&pin, serde_json::to_vec(&trial.scope.pin)?)?;
    for dir in members {
        configure_fixture(
            dir,
            &[
                "request".into(),
                "127.0.0.1:4568".into(),
                pin.clone().into(),
            ],
        )?;
        let request: crate::network::profile::Request = read(&dir.join(REQUEST))?;
        trial.parent = trial
            .parent
            .invite(&SigningKey::from_bytes(&[5; 32]), request.account)
            .map_err(invalid)?;
    }
    Ok(())
}

fn select(dir: &Path) -> Result<()> {
    configure_fixture(dir, &["use-sqlite".into()])
}

fn open(dir: &Path, local: EndpointId) -> Result<Arc<Directory>> {
    Ok(Arc::new(Directory::load(dir, local)?.0))
}

async fn relay_channels(
    source: &mut crate::network::Session<'_>,
    a: &iroh::Endpoint,
    reader: &mut crate::network::Session<'_>,
    b: &iroh::Endpoint,
) -> Result<()> {
    let (tx, mut rx) = mpsc::channel(32);
    let (mut sending, mut receiving) = tokio::try_join!(
        paused::connect(source, a, b, tx.clone()),
        paused::connect(reader, b, a, tx)
    )?;
    let (mut safe, mut general) = (false, false);
    while !(safe && general) {
        let event = rx
            .recv()
            .await
            .ok_or("link ended before channel replication")?;
        if event.source.endpoint == b.id() {
            source.sync(event, &mut sending)?;
        } else {
            safe |= matches!(event.action, Action::Receive(..));
            general |= matches!(event.action, Action::ChatReceive(..));
            reader.sync(event, &mut receiving)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn fresh_device_recovers_retained_channels_from_a_restarted_member() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let writer = &tmp.path().join("writer");
    let member = &tmp.path().join("member");
    let fresh = &tmp.path().join("fresh");
    let mut trial = Trial::new()?;
    invite_members(&mut trial, tmp.path(), &[member])?;
    let first = install(&trial, writer)?;
    trial.parent = first.roster.clone();
    first.save_names(member, &first.names)?;
    select(writer)?;
    select(member)?;
    let a = paused::endpoint(writer).await?;
    let b = paused::endpoint(member).await?;
    let (safe, general, original, deposit);
    {
        let mut source = paused::session(writer, open(writer, a.id())?)?;
        let mut host = paused::session(member, open(member, b.id())?)?;
        for chat in [SAFE_CHAT, GENERAL_CHAT] {
            source.apply(json!({"op":"submit","chat":chat,"id":chat,"text":"before sign-in"}))?;
        }
        safe = *source.history.feed.ids().next_back().unwrap();
        original = source.history.channel.packet(&safe).unwrap().clone();
        let chat = source.general.as_ref().unwrap();
        general = *chat.feed.ids().next_back().unwrap();
        deposit = chat
            .storage_copy(&source.history, &source.directory, general)?
            .unwrap();
        relay_channels(&mut source, &a, &mut host, &b).await?;
    }
    a.close().await;
    let second = install(&trial, fresh)?;
    select(fresh)?;
    recovery::unlock(fresh, Code::parse(&trial.code)?)?;
    let c = paused::endpoint(fresh).await?;
    let check = |peer: &crate::network::Session<'_>| -> Result<()> {
        assert_eq!(peer.history.channel.packet(&safe), Some(&original));
        let copy = peer
            .general
            .as_ref()
            .unwrap()
            .storage_copy(&peer.history, &peer.directory, general)?
            .unwrap();
        assert!(copy.manifest == deposit.manifest && copy.deposit == deposit.deposit);
        Ok(())
    };
    {
        let mut host = paused::session(member, open(member, b.id())?)?;
        check(&host)?;
        let mut routes = lalia::network_routes::Routes::start(
            b.clone(),
            vec![],
            first.genesis(),
            lalia::transport::CHAT_GENERATION,
        )?;
        host.apply_directory(host.directory.with_roster(second.roster), &mut routes, None)?;
        drop(routes);
        let mut reader = paused::session(fresh, open(fresh, c.id())?)?;
        relay_channels(&mut host, &b, &mut reader, &c).await?;
        check(&reader)?;
    }
    b.close().await;
    let mut offline = paused::session(fresh, open(fresh, c.id())?)?;
    check(&offline)?;
    let view = offline.snapshot(None, None)?;
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        let rows = view["rows"].as_array().unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| r["chat"] == chat
                    && r["text"] == "before sign-in"
                    && r["status"] == "received")
                .count(),
            1
        );
        offline.apply(json!({"op":"submit","chat":chat,"id":chat,"text":"fresh writer"}))?;
    }
    Ok(())
}

#[tokio::test]
async fn fresh_device_reads_both_dm_directions_from_an_ordinary_peer() -> Result<()> {
    use lalia::network_sync::copies::{Placement, Step};
    use tokio::sync::oneshot;
    let tmp = tempfile::tempdir()?;
    let writer = &tmp.path().join("writer");
    let fresh = &tmp.path().join("fresh");
    let store = &tmp.path().join("store");
    let backup = &tmp.path().join("backup");
    let other = &tmp.path().join("other");
    let mut trial = Trial::new()?;
    invite_members(&mut trial, tmp.path(), &[store, backup, other])?;
    let first = install(&trial, writer)?;
    trial.parent = first.roster.clone();
    first.save_names(store, &first.names)?;
    first.save_names(backup, &first.names)?;
    select(store)?;
    select(backup)?;
    select(writer)?;
    let a = paused::endpoint(writer).await?;
    let b = paused::endpoint(store).await?;
    let d = paused::endpoint(backup).await?;
    let correspondent = existing_identity(other)?.public();
    let owner = first.roster.stable_account(&trial.scope.revision).unwrap();
    let account = |endpoint| {
        first
            .roster
            .stable_account(&first.local_grant(endpoint).unwrap().account)
            .unwrap()
    };
    let target = account(correspondent);
    let storage = account(b.id());
    let block = |peer: &mut crate::network::Session<'_>, id: Id, blocked: bool| {
        peer.apply(json!({"op":"set_dm_block","account":hex::encode(id),
            "blocked":blocked,"review":peer.block_review()}))
    };
    let chat = format!("@{}", hex::encode(target));
    let (head, previous, incoming);
    {
        let mut source = paused::session(writer, open(writer, a.id())?)?;
        let mut host = paused::session(store, open(store, b.id())?)?;
        source.bootstrap_blocks()?;
        host.bootstrap_blocks()?;
        source.apply(json!({"op":"continue_dm_recovery","review":source.block_review()}))?;
        block(&mut source, target, false)?;
        block(&mut source, storage, false)?;
        source.open_files();
        let mut routes = lalia::network_routes::Routes::start(
            crate::tests::local(tmp.path()).await,
            vec![],
            first.genesis(),
            lalia::transport::CHAT_GENERATION,
        )?;
        paused::offer_file_in(
            &mut source,
            &mut routes,
            &chat,
            &tmp.path().join("outgoing.png"),
            b"private image",
        )
        .await?;
        drop(routes);
        assert!(
            source
                .apply(json!({"op":"submit","chat":chat,"id":"example","text":"outgoing.png"}))
                .is_err()
        );
        let key = load_key(other, DEVICE)?;
        let send = |id, text, time| {
            first
                .roster
                .sign_direct(correspondent.as_bytes(), &key, owner, id, text, time)
                .unwrap()
        };
        incoming = send("remote", "incoming", 1000);
        for wire in [incoming.clone(), send("next", "second", 2000)] {
            let (answer, rx) = oneshot::channel();
            source.sync_direct(correspondent, true, Direct::Receive(wire.into(), answer))?;
            assert!(matches!(
                rx.await?,
                Ok(lalia::network_sync::DirectAck::Accepted { .. })
            ));
        }
        let (tx, mut rx) = mpsc::channel(32);
        let (mut sending, mut receiving) = tokio::try_join!(
            paused::connect(&mut source, &a, &b, tx.clone()),
            paused::connect(&mut host, &b, &a, tx)
        )?;
        let mut confirmed = Vec::new();
        while confirmed.len() < 3 {
            let event = rx.recv().await.ok_or("link closed before placement")?;
            if event.source.endpoint == b.id() {
                if let Action::Copies(Step::Placed(id, Placement::Stored)) = &event.action {
                    confirmed.push(*id);
                }
                source.sync(event, &mut sending)?;
            } else {
                host.sync(event, &mut receiving)?;
            }
        }
        let snapshot = host.snapshot(None, None)?;
        assert!(snapshot["history_sharing_used"].as_u64().unwrap() > 0);
        assert!(snapshot["rows"].as_array().unwrap().is_empty());
        let copies = host.copies.as_ref().unwrap();
        let address = confirmed[2];
        let mut page = copies.page(&first.roster, *a.id().as_bytes(), address)?;
        assert_eq!(page.len(), 3);
        previous = page.pop().unwrap();
        head = page.remove(0);
        host.apply(json!({"op":"set_history_sharing","bytes":0}))?;
        assert!(host.snapshot(None, None)?["history_sharing_review"].is_string());
        let rows = source.snapshot(None, None)?;
        assert!(
            rows["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["text"] == "outgoing.png" && r["status"] == "queued")
        );
    }
    // The source reuses its exact packet after a restart. Give one store
    // only the predecessor and lose that file on the other.
    let missing;
    {
        let mut source = paused::session(writer, open(writer, a.id())?)?;
        source.bootstrap_blocks()?;
        let offer = source.next_copy(d.id(), 0, 100_000_000)?.unwrap();
        assert!(offer.wire == previous);
        missing = offer.address;
        let mut host = paused::session(backup, open(backup, d.id())?)?;
        let (answer, rx) = oneshot::channel();
        host.sync_copies(
            a.id(),
            true,
            Step::Serve(
                lalia::network_sync::copies::Request::Deposit(hex::encode(previous)),
                answer,
            ),
        )?;
        assert!(
            matches!(rx.await?, lalia::network_sync::copies::Response::Stored(id) if id == missing)
        );
    }
    fs::remove_file(store.join("network.copies").join(hex::encode(missing)))?;
    a.close().await;
    let second = install(&trial, fresh)?;
    select(fresh)?;
    let c = paused::endpoint(fresh).await?;
    let rows = |v: &Value| {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["chat"] == chat)
            .cloned()
            .collect::<Vec<_>>()
    };
    for (dir, endpoint) in [(store, &b), (backup, &d)] {
        let mut host = paused::session(dir, open(dir, endpoint.id())?)?;
        let mut routes = lalia::network_routes::Routes::start(
            endpoint.clone(),
            vec![],
            first.genesis(),
            lalia::transport::CHAT_GENERATION,
        )?;
        host.apply_directory(
            host.directory.with_roster(second.roster.clone()),
            &mut routes,
            None,
        )?;
        drop(routes);
        let mut reader = paused::session(fresh, open(fresh, c.id())?)?;
        reader.bootstrap_blocks()?;
        if dir == store {
            reader.apply(json!({"op":"continue_dm_recovery","review":reader.block_review()}))?;
        } else {
            assert_eq!(reader.direct.missing_copies(), [missing]);
            assert_eq!(
                reader.import_copies(missing, vec![head.clone()])?,
                (None, false)
            );
            assert_eq!(reader.direct.missing_copies(), [missing]);
        }
        let (tx, mut rx) = mpsc::channel(32);
        let (mut serving, mut fetching) = tokio::try_join!(
            paused::connect(&mut host, endpoint, &c, tx.clone()),
            paused::connect(&mut reader, &c, endpoint, tx)
        )?;
        loop {
            let event = rx.recv().await.ok_or("link closed before recovery")?;
            if event.source.endpoint == endpoint.id() {
                let imported = if let Action::Copies(Step::Import(_, page, _)) = &event.action {
                    assert_eq!(page.len(), if dir == store { 2 } else { 1 });
                    true
                } else {
                    false
                };
                reader.sync(event, &mut fetching)?;
                if imported {
                    break;
                }
            } else {
                host.sync(event, &mut serving)?;
            }
        }
        assert!(rows(&reader.snapshot(None, None)?).is_empty());
        if dir == store {
            assert_eq!(reader.direct.missing_copies(), [missing]);
            assert_eq!(
                reader.snapshot(None, None)?["private_history_partial"],
                true
            );
            continue;
        }
        assert!(reader.direct.missing_copies().is_empty());
        block(&mut reader, target, false)?;
        let locked = reader.snapshot(None, None)?;
        assert!(rows(&locked).is_empty());
        assert_eq!(locked["private_history_partial"], true);
    }
    recovery::unlock(fresh, Code::parse(&trial.code)?)?;
    {
        let mut reader = paused::session(fresh, open(fresh, c.id())?)?;
        reader.bootstrap_blocks()?;
        reader.open_files();
        let unlocked = reader.snapshot(None, None)?;
        assert!(unlocked.get("private_history_partial").is_none());
        let restored = rows(&unlocked);
        assert_eq!(restored.len(), 3);
        assert_eq!(restored[0]["text"], "incoming");
        assert_eq!(restored[1]["text"], "second");
        assert_eq!(restored[2]["text"], "outgoing.png");
        let card = &unlocked["files"][0];
        assert_eq!(card["id"], restored[2]["event_id"]);
        assert_eq!(card["sender"], a.id().to_string());
        assert_eq!(card["download"], "offered");
        assert!(
            restored
                .iter()
                .all(|r| r["already_displayed"] == true && r["status"] == "received")
        );
        block(&mut reader, target, true)?;
        let hidden = reader.snapshot(None, None)?;
        assert!(rows(&hidden).is_empty());
        assert_eq!(hidden["files"], json!([]));
        block(&mut reader, target, false)?;
    }
    let mut reader = paused::session(fresh, open(fresh, c.id())?)?;
    reader.bootstrap_blocks()?;
    assert_eq!(rows(&reader.snapshot(None, None)?).len(), 3);
    let (answer, rx) = oneshot::channel();
    reader.sync_direct(correspondent, true, Direct::Next(0, answer))?;
    assert!(rx.await?.is_none());
    assert!(reader.next_copy(b.id(), 0, 100_000_000)?.is_none());
    // Only live delivery may acknowledge the original and mark it unread.
    let (answer, rx) = oneshot::channel();
    reader.sync_direct(
        correspondent,
        true,
        Direct::Receive(incoming.into(), answer),
    )?;
    assert!(matches!(
        rx.await?,
        Ok(lalia::network_sync::DirectAck::Accepted { .. })
    ));
    let merged = rows(&reader.snapshot(None, None)?);
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0]["text"], "incoming");
    assert_ne!(merged[0]["already_displayed"], true);
    assert_eq!(merged[1]["already_displayed"], true);

    // The store supplied the offer only. The original device can serve
    // the ciphertext directly to its newly signed-in sibling.
    let a = paused::endpoint(writer).await?;
    let mut source = paused::session(writer, open(writer, a.id())?)?;
    source.bootstrap_blocks()?;
    let mut routes = lalia::network_routes::Routes::start(
        crate::tests::local(tmp.path()).await,
        vec![],
        first.genesis(),
        lalia::transport::CHAT_GENERATION,
    )?;
    source.apply_directory(
        source.directory.with_roster(second.roster.clone()),
        &mut routes,
        None,
    )?;
    source.open_files();
    reader.open_files();
    assert_eq!(
        source.snapshot(None, None)?["files"][0]["download"],
        "cached"
    );
    let action = json!({"op":"file","action":{"op":"download","chat":chat,
        "sender":a.id().to_string(),"id":merged[2]["event_id"]}});
    reader.snapshot(None, None)?;
    assert_eq!(reader.file_command(Some(1), action), (Some(1), None));
    assert_eq!(
        reader.snapshot(None, None)?["files"][0]["download"],
        "waiting"
    );
    let (tx, mut rx) = mpsc::channel(32);
    let (mut sending, mut receiving) = tokio::try_join!(
        paused::connect(&mut source, &a, &c, tx.clone()),
        paused::connect(&mut reader, &c, &a, tx)
    )?;
    loop {
        let state = reader.snapshot(None, None)?["files"][0]["download"].take();
        if state == "cached" {
            break;
        }
        assert!(state == "waiting" || state == "fetching", "{state}");
        tokio::select! {
            update = crate::network::attachments::Files::next(&mut reader.files) => {
                reader.file_update(update, &mut receiving);
            }
            event = rx.recv() => {
                let event = event.ok_or("sibling link closed")?;
                if event.source.endpoint == a.id() {
                    reader.sync(event, &mut receiving)?;
                } else {
                    source.sync(event, &mut sending)?;
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn copy_reservations_survive_competing_stores_but_not_refusal_or_rotation() -> Result<()> {
    use crate::network::{Live, Session};
    use lalia::network_seal::direct::history::range::Views;
    use lalia::network_sync::copies::{Offer, Placement, Step};
    use tokio::sync::oneshot;

    fn next(sender: &mut Session<'_>, id: EndpointId, credit: u64) -> Result<Option<Offer>> {
        let (tx, mut rx) = oneshot::channel();
        sender.sync_copies(id, true, Step::Next(0, credit, tx))?;
        Ok(rx.try_recv()?)
    }

    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("writer");
    let stores = ["first", "second", "third"].map(|name| tmp.path().join(name));
    let mut trial = Trial::new()?;
    let older = tmp.path().join("older");
    trial.parent = install(&trial, &older)?.roster;
    invite_members(
        &mut trial,
        tmp.path(),
        &stores.each_ref().map(|s| s.as_path()),
    )?;
    install(&trial, &dir)?;
    select(&dir)?;
    let local = paused::endpoint(&dir).await?;
    let mut sender = paused::session(&dir, open(&dir, local.id())?)?;
    sender.bootstrap_blocks()?;
    sender.apply(json!({"op":"continue_dm_recovery","review":sender.block_review()}))?;
    let mut connections = vec![];
    for store in &stores {
        let remote = paused::endpoint(store).await?;
        let id = remote.id();
        let grant = sender.directory.local_grant(id).unwrap();
        let account = sender
            .directory
            .roster
            .stable_account(&grant.account)
            .unwrap();
        sender.apply(json!({"op":"set_dm_block","account":hex::encode(account),
            "blocked":false,"review":sender.block_review()}))?;
        let (out, incoming) = tokio::join!(
            local.connect(remote.addr(), lalia::transport::ALPN),
            async { remote.accept().await.unwrap().await }
        );
        sender
            .links
            .insert(id, Live::new(out?, oneshot::channel().0));
        connections.push((remote, incoming?));
    }
    let [a, b, c] = [0, 1, 2].map(|i| connections[i].0.id());
    let target = sender.directory.local_grant(c).unwrap();
    let peer = sender
        .directory
        .roster
        .stable_account(&target.account)
        .unwrap();
    let send =
        |id: &str| json!({"op":"submit","chat":format!("@{}",hex::encode(peer)),"id":id,"text":id});
    sender.apply(send("before"))?;
    let credit = 100_000_000;
    assert!(next(&mut sender, a, 1)?.is_none());
    let first = next(&mut sender, a, credit)?.unwrap();
    let address = first.address;
    assert!(next(&mut sender, b, credit)?.unwrap().wire == first.wire);
    assert!(next(&mut sender, c, credit)?.is_none());
    sender.sync_copies(a, true, Step::Placed(address, Placement::Refused))?;
    assert!(next(&mut sender, a, credit)?.is_none());
    assert!(next(&mut sender, c, credit)?.unwrap().wire == first.wire);
    sender.sync_copies(c, true, Step::Placed(address, Placement::Stored))?;
    sender.sync_copies(b, true, Step::Placed(address, Placement::Interrupted))?;
    assert!(next(&mut sender, b, credit)?.unwrap().wire == first.wire);
    sender.sync_copies(b, true, Step::Placed(address, Placement::Stored))?;

    // Only the exact addresses in a fresh inventory stand in for a deposit.
    sender.links.get_mut(&b).unwrap().copies = Default::default();
    let start = |sender: &mut Session<'_>, epoch| -> Result<()> {
        let (tx, mut rx) = oneshot::channel();
        sender.sync_copies(b, true, Step::Start(Some(epoch), tx))?;
        assert!(rx.try_recv()?.is_empty());
        Ok(())
    };
    start(&mut sender, 0)?;
    let (tx, rx) = oneshot::channel();
    sender.sync_copies(b, true, Step::Select(vec![address, [9; 32]], tx))?;
    assert_eq!(rx.await?, [[9; 32]]);
    assert!(next(&mut sender, b, u64::MAX)?.is_none());
    // After Free the store returns an empty inventory; replace the lost copy.
    start(&mut sender, 1)?;
    assert!(next(&mut sender, b, credit)?.unwrap().wire == first.wire);
    sender.sync_copies(b, true, Step::Placed(address, Placement::Stored))?;

    let mut views = Views::default();
    let before = views.verify(&sender.directory.roster, &first.wire)?.point;
    let old = sender
        .directory
        .local_grant(existing_identity(&older)?.public())
        .unwrap();
    let next_roster = rekey::revoke(
        &dir,
        &sender.directory.roster,
        rekey::Authority::Root(&SigningKey::from_bytes(&[2; 32])),
        old.account,
        old.device,
        &[],
    )?;
    sender.publish_directory(sender.directory.with_roster(next_roster))?;
    sender.apply(send("after"))?;
    sender.links.clear();
    let offer = sender.next_copy(b, 0, credit)?.unwrap();
    let after = views.verify(&sender.directory.roster, &offer.wire)?;
    assert_ne!(after.point.source.generation, before.source.generation);
    assert_ne!(after.point.source.handle, before.source.handle);
    assert_eq!((after.point.number, after.previous), (1, None));
    Ok(())
}

#[tokio::test]
async fn signed_in_siblings_unlock_all_generations_on_a_full_link() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let older = &tmp.path().join("older");
    let fresh = &tmp.path().join("fresh");
    let mut trial = Trial::new()?;
    let first = install(&trial, older)?;
    trial.parent = first.roster.clone();
    recovery::unlock(older, Code::parse(&trial.code)?)?;
    let second = install(&trial, fresh)?;
    trial.parent = second.roster.clone();
    let third = install(&trial, &tmp.path().join("third"))?;
    let generations = second.roster.history_generations(&trial.scope.revision);
    assert_eq!(generations.len(), 2);
    let a = paused::endpoint(older).await?;
    let b = paused::endpoint(fresh).await?;
    let mut sender = paused::session(older, Arc::new(first))?;
    let original = EndpointId::from_bytes(&trial.original)?;
    let prior = sender.wrap_history_key(original, generations[0]).unwrap();
    let mut routes = lalia::network_routes::Routes::start(
        a.clone(),
        vec![],
        second.genesis(),
        lalia::transport::CHAT_GENERATION,
    )?;
    sender.apply_directory(second.clone(), &mut routes, None)?;
    drop(routes);
    let second = Arc::new(second);
    let mut receiver = paused::session(fresh, second.clone())?;
    sender.bootstrap_blocks()?;
    receiver.bootstrap_blocks()?;
    assert_eq!(receiver.missing_history_keys(a.id()), generations);
    assert!(sender.wrap_history_key(b.id(), [0; 32]).is_none());
    let before = paused::snapshot(fresh)?;
    receiver.receive_history_key(a.id(), generations[0], &prior);
    let other = sender.wrap_history_key(b.id(), generations[1]).unwrap();
    receiver.receive_history_key(a.id(), generations[0], &other);
    assert_eq!(paused::snapshot(fresh)?, before);
    // Only the receiver knows about an unrelated third sign-in. A wrap
    // made at the prior tip still targets the same certified device.
    let mut routes = lalia::network_routes::Routes::start(
        b.clone(),
        vec![],
        third.genesis(),
        lalia::transport::CHAT_GENERATION,
    )?;
    receiver.apply_directory(third.clone(), &mut routes, None)?;
    drop(routes);
    receiver.receive_history_key(a.id(), generations[1], &other);
    assert_eq!(receiver.missing_history_keys(a.id()), &generations[..1]);
    drop(receiver);
    fs::remove_file(fresh.join(rekey::history_file(generations[1], false)))?;
    // The normal link test starts after directory catch-up. Learning an
    // addition mid-connection can retire the connection itself.
    let mut routes = lalia::network_routes::Routes::start(
        a.clone(),
        vec![],
        third.genesis(),
        lalia::transport::CHAT_GENERATION,
    )?;
    sender.apply_directory(third.clone(), &mut routes, None)?;
    drop(routes);
    let mut receiver = paused::session(fresh, Arc::new(third))?;
    receiver.bootstrap_blocks()?;

    let (tx, mut rx) = mpsc::channel(32);
    let (mut sending, mut receiving) = tokio::try_join!(
        paused::connect(&mut sender, &a, &b, tx.clone()),
        paused::connect(&mut receiver, &b, &a, tx)
    )?;
    let mut partial = false;
    while !receiver.missing_history_keys(a.id()).is_empty() {
        let event = rx.recv().await.ok_or("link closed before unlock")?;
        if event.source.endpoint == a.id() {
            receiver.sync(event, &mut receiving)?;
            let chat = receiver.general.as_ref().unwrap();
            if chat.missing_keys() == 1 {
                assert!(chat.can_receive_epochs());
                assert!(chat.recovery_warning().unwrap().contains("locked"));
                partial = true;
            }
        } else {
            sender.sync(event, &mut sending)?;
        }
    }
    assert!(partial);
    assert!(
        receiver
            .general
            .as_ref()
            .unwrap()
            .recovery_warning()
            .is_none()
    );
    assert!(!receiver.direct.ready());
    assert!(receiver.general.as_ref().unwrap().can_receive_epochs());
    drop(receiver);
    let (saved, _) = Directory::load(fresh, b.id())?;
    let restarted = paused::session(fresh, Arc::new(saved))?;
    assert!(restarted.missing_history_keys(a.id()).is_empty());
    assert!(restarted.general.as_ref().unwrap().can_receive_epochs());
    assert!(!fresh.join(ROOT).exists());
    for (index, public) in generations.into_iter().enumerate() {
        let file = rekey::history_file(public, index == 0);
        assert!(fs::read(older.join(&file))? == fs::read(fresh.join(&file))?);
    }
    let after = paused::snapshot(fresh)?;
    for name in FRESH_FILES {
        assert_eq!(after[&fresh.join(name)], before[&fresh.join(name)]);
    }
    Ok(())
}

#[tokio::test]
async fn older_non_root_removes_the_reviewed_device_and_preserves_history() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let older = &tmp.path().join("older");
    let newer = &tmp.path().join("newer");
    let mut trial = Trial::new()?;
    let first = install(&trial, older)?;
    trial.parent = first.roster.clone();
    let second = install(&trial, newer)?;
    let a = paused::endpoint(older).await?;
    let b = paused::endpoint(newer).await?;
    assert!(!older.join(ROOT).exists());
    let mut reader = paused::session(older, Arc::new(first))?;
    let mut routes = lalia::network_routes::Routes::start(
        a.clone(),
        vec![],
        second.genesis(),
        lalia::transport::CHAT_GENERATION,
    )?;
    reader.apply_directory(second.clone(), &mut routes, None)?;
    drop(routes);
    let mut writer = paused::session(newer, Arc::new(second.clone()))?;
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        writer.apply(json!({"op":"submit","chat":chat,"id":chat,"text":"before removal"}))?;
    }
    let (tx, mut rx) = mpsc::channel(32);
    let (mut receiving, mut sending) = tokio::try_join!(
        paused::connect(&mut reader, &a, &b, tx.clone()),
        paused::connect(&mut writer, &b, &a, tx)
    )?;
    let mut received = (false, false);
    while received != (true, true) {
        let event = rx.recv().await.ok_or("link closed before both posts")?;
        if event.source.endpoint == a.id() {
            writer.sync(event, &mut sending)?;
        } else {
            received.0 |= matches!(event.action, Action::Receive(..));
            received.1 |= matches!(event.action, Action::ChatReceive(..));
            reader.sync(event, &mut receiving)?;
        }
    }
    let notice = reader.snapshot(None, None)?["network_sign_in"].take();
    assert_eq!(notice["endpoint"], b.id().to_string());
    let remove = |grant: &Value, tip: &Value| {
        serde_json::to_vec(&json!({"op":"remove_sign_in","seq":7,"grant":grant,"remove_at":tip}))
    };
    let grant = &notice["grant"];
    let tip = &notice["remove_at"];
    assert_eq!(*tip, hex::encode(second.roster.tip()));
    for stale in [remove(grant, grant)?, remove(tip, tip)?] {
        assert!(reader.command(&stale, &mut receiving).1.is_some());
        assert_eq!(reader.snapshot(None, None)?["network_sign_in"], notice);
        assert!(reader.directory.active(b.id()));
    }
    let command = remove(grant, tip)?;
    assert_eq!(reader.command(&command, &mut receiving), (Some(7), None));
    assert!(!reader.directory.active(b.id()));
    assert!(
        reader
            .wrap_history_key(
                b.id(),
                second.roster.history_key(&trial.scope.revision).unwrap()
            )
            .is_none()
    );
    assert!(!reader.links.contains_key(&b.id()));
    assert!(reader.command(&command, &mut receiving).1.is_some());
    drop(reader);
    let (directory, log, key) = Directory::open(older, a.id())?;
    let current = directory.check_local(a.id(), &key)?;
    let roster = &directory.roster;
    assert!(!directory.active(b.id()));
    let generation = roster.history_key(&current.account).unwrap();
    assert_ne!(
        Some(generation),
        second.roster.history_key(&current.account)
    );
    let keys = Code::parse(&trial.code)?.open_history(roster, current.account)?;
    assert_eq!(keys.len(), 3);
    assert_eq!(keys.last().unwrap().public(), generation);
    // Use only the survivor wrap, never the locally generated copy.
    fs::remove_file(older.join(rekey::history_file(generation, false)))?;
    assert_eq!(
        rekey::load(older, roster, &current, generation)?.public(),
        generation
    );
    let removed = second.local_grant(b.id()).unwrap();
    assert!(rekey::load(newer, roster, &removed, generation).is_err());
    drop(log);
    let mut reader = paused::session(older, Arc::new(directory))?;
    let snapshot = reader.snapshot(None, None)?;
    assert!(snapshot.get("network_sign_in").is_none());
    assert_eq!(
        snapshot["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["text"] == "before removal")
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn a_fresh_run_waits_for_policy_and_follows_its_signed_dependencies() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let fresh = &tmp.path().join("fresh");
    let guest = &tmp.path().join("guest");
    let mut trial = Trial::new()?;
    let pin = tmp.path().join("pin");
    fs::write(&pin, serde_json::to_vec(&trial.scope.pin)?)?;
    configure_fixture(
        guest,
        &["request".into(), "127.0.0.1:4568".into(), pin.into()],
    )?;
    let request: crate::network::profile::Request = read(&guest.join(REQUEST))?;
    let remote = request.contact.endpoint;
    trial.parent = trial
        .parent
        .invite(&SigningKey::from_bytes(&[5; 32]), request.account)
        .map_err(invalid)?;
    let guest_grant = trial.parent.active(remote.as_bytes()).unwrap();
    let target = trial.parent.stable_account(&guest_grant.account).unwrap();
    let attempt = trial.prepare(fresh)?;
    let receipt = trial.receipt(fresh, attempt)?;
    let resume = || trial.scope.resume(fresh, attempt, &trial.parent);
    resume()?.authorize(&receipt, 1000)?;
    resume()?.install(|_| Ok(()))?;
    assert!(!fresh.join(HISTORY).exists());
    let local = existing_identity(fresh)?.public();
    let (directory, _) = Directory::load(fresh, local)?;
    let directory = Arc::new(directory);
    let grant = directory.local_grant(local).unwrap();
    assert_ne!(
        grant.device,
        trial.parent.active(&trial.original).unwrap().device
    );
    assert!(
        directory
            .roster
            .direct_peer(local.as_bytes(), target)
            .is_some()
    );

    let mut writer = paused::session(fresh, directory.clone())?;
    writer.bootstrap_blocks()?;
    let dm = json!({"op":"submit","chat":format!("@{}",hex::encode(target)),"id":"first","text":"private"});
    let before = paused::snapshot(fresh)?;
    assert!(writer.apply(dm.clone()).is_err());
    assert_eq!(paused::snapshot(fresh)?, before);
    for chat in [SAFE_CHAT, GENERAL_CHAT] {
        writer.apply(json!({"op":"submit","chat":chat,"id":chat,"text":"public"}))?;
    }
    // Partial recovery alone must not clear the target. An explicit
    // reviewed decision allows just this account while the sibling is away.
    writer.apply(json!({"op":"continue_dm_recovery","review":writer.block_review()}))?;
    assert!(writer.direct.ready());
    assert!(writer.apply(dm.clone()).is_err());
    writer.apply(json!({"op":"set_dm_block","account":hex::encode(target),
        "blocked":false,"review":writer.block_review()}))?;
    writer.apply(dm)?;
    drop(writer);

    let mut writer = paused::session(fresh, directory.clone())?;
    writer.bootstrap_blocks()?;
    let mut reader = paused::session(guest, directory.clone())?;
    reader.bootstrap_blocks()?;
    let a = paused::endpoint(fresh).await?;
    let b = paused::endpoint(guest).await?;
    let (tx, mut rx) = mpsc::channel(32);
    let (mut sending, mut receiving) = tokio::try_join!(
        paused::connect(&mut writer, &a, &b, tx.clone()),
        paused::connect(&mut reader, &b, &a, tx)
    )?;
    let mut replay = directory
        .roster
        .history_view(&[trial.scope.pin.genesis])
        .map_err(invalid)?;
    assert!(replay.active(local.as_bytes()).is_none());
    let mut accepted = None;
    let mut safe = false;
    let mut general = false;
    let mut delivered = false;
    while !(safe && general && delivered) {
        let event = rx.recv().await.ok_or("sync ended before delivery")?;
        if event.source.endpoint == remote {
            match &event.action {
                Action::Direct(Direct::Next(..))
                | Action::Page { .. }
                | Action::ChatPage { .. } => {
                    assert_eq!(replay.tip(), directory.roster.tip());
                }
                Action::Direct(Direct::Accepted { event, via_courier }) => {
                    assert_eq!(accepted, Some(*event));
                    assert!(!via_courier);
                    delivered = true;
                }
                _ => {}
            }
            writer.sync(event, &mut sending)?;
            continue;
        }
        assert_eq!(event.source.endpoint, local);
        match event.action {
            Action::OfferControls(ids, answer) => {
                answer
                    .send(
                        ids.into_iter()
                            .filter(|id| !replay.has_control(id))
                            .collect(),
                    )
                    .unwrap();
                continue;
            }
            Action::Control(proof, answer) => {
                replay = replay.append(&hex::decode(proof)?).map_err(invalid)?;
                answer.send(Ack::ACCEPTED).unwrap();
                continue;
            }
            Action::Direct(Direct::Receive(ref wire, _)) => {
                let post = replay
                    .receive_direct(remote.as_bytes(), local.as_bytes(), wire)
                    .unwrap();
                assert!(post.matches_writer(&grant));
                assert_eq!(post.text(), "private");
                let (_, seq, previous) = post.position.unwrap().parts();
                assert_eq!((seq, previous), (1, None));
                accepted = Some(post.event);
            }
            Action::Receive(..) => safe = true,
            Action::ChatReceive(..) => general = true,
            _ => {}
        }
        reader.sync(event, &mut receiving)?;
    }
    drop(reader);
    let mut reopened = paused::session(guest, directory)?;
    let snapshot = reopened.snapshot(None, None)?;
    let rows = snapshot["rows"].as_array().unwrap();
    assert_eq!(rows.iter().filter(|r| r["text"] == "public").count(), 2);
    assert_eq!(rows.iter().filter(|r| r["text"] == "private").count(), 1);
    Ok(())
}
