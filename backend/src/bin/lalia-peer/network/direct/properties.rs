use super::super::paused::session;
use super::*;
use hegel::{TestCase, generators as gs};
use lalia_core::roster::{Account, AccountReset, Device, DeviceRequest, HistoryRekey, Recovery};

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn recipient(seed: u8) -> Id {
    lalia::hpke::Secret::from_bytes([seed; 32]).public()
}

// A founder and an invited account with two independent writers. The
// profile under test is the paired device, so either kind of cut applies.
pub(in crate::network) fn profiles(root: &Path) -> Result<(Arc<Directory>, EndpointId)> {
    let reader = root.join("reader");
    let writer = root.join("writer");
    configure_fixture(&reader, &["create".into(), "127.0.0.1:4511".into()])?;
    let (mut directory, founder) = Directory::load(&reader, existing_identity(&reader)?.public())?;
    let pin = root.join("pin");
    fs::write(&pin, serde_json::to_vec(&directory.roster.pin())?)?;
    configure_fixture(
        &writer,
        &["request".into(), "127.0.0.1:4512".into(), pin.into()],
    )?;
    let network = directory.roster.network();
    let other = EndpointId::from_bytes(&key(22).verifying_key().to_bytes())?;
    let guest = Account::certify_recipients(
        network,
        &key(2),
        &[Device {
            incarnation: [2; 32],
            endpoint: &key(22),
            signing_key: &key(42),
        }],
        None,
        &[recipient(2)],
        recipient(12),
    )
    .map_err(invalid)?
    .pin_recovery(network, &key(2), &key(70), recipient(70), [70; 80])
    .map_err(invalid)?;
    let base = directory.roster.invite(&founder, guest).map_err(invalid)?;
    let account = base.active(other.as_bytes()).unwrap().account;
    let request = DeviceRequest::new(
        base.pin(),
        account,
        &Device {
            incarnation: [3; 32],
            endpoint: &SigningKey::from_bytes(&existing_identity(&writer)?.to_bytes()),
            signing_key: &SigningKey::from_bytes(
                &fs::read(writer.join("network.device"))?.try_into().unwrap(),
            ),
        },
        recipient(3),
    )
    .map_err(invalid)?;
    directory.roster = base
        .pair_device(&key(2), account, request)
        .map_err(invalid)?;
    Ok((Arc::new(directory), other))
}

pub(super) fn pair_another(
    directory: &mut Arc<Directory>,
    sibling: EndpointId,
) -> Result<EndpointId> {
    let account = directory.local_grant(sibling).unwrap().account;
    let request = DeviceRequest::new(
        directory.roster.pin(),
        account,
        &Device {
            incarnation: [4; 32],
            endpoint: &key(23),
            signing_key: &key(43),
        },
        recipient(4),
    )
    .map_err(invalid)?;
    Arc::make_mut(directory).roster = directory
        .roster
        .pair_device(&key(2), account, request)
        .map_err(invalid)?;
    Ok(EndpointId::from_bytes(&key(23).verifying_key().to_bytes())?)
}

fn cut(writer: &mut Session<'_>, other: EndpointId, reset: bool) {
    let roster = &mut Arc::make_mut(&mut writer.directory).roster;
    let grant = roster.active(writer.local.as_bytes()).unwrap();
    let survivor = roster.active(other.as_bytes()).unwrap().device;
    let parent = roster.tip();
    let public = recipient(81);
    let wraps = BTreeMap::from([(survivor, [3; 80])]);
    *roster = if reset {
        let reset = AccountReset {
            parent,
            public,
            wraps,
            heads: vec![],
            past: BTreeMap::from([((survivor, recipient(12)), [4; 80])]),
            recovery: Recovery {
                signing: key(71).verifying_key().to_bytes(),
                recipient: recipient(71),
                wraps: BTreeMap::from([(recipient(12), [5; 80]), (public, [6; 80])]),
            },
        };
        roster.recover_account(grant.account, &key(70), &key(91), &key(71), reset)
    } else {
        let change = HistoryRekey {
            parent,
            device: grant.device,
            public,
            wraps,
        };
        roster.revoke_with_recovery(&key(2), grant.account, change, &[], [7; 80])
    }
    .unwrap();
}

pub(super) fn stable(session: &Session<'_>) -> Id {
    let grant = session.directory.local_grant(session.local).unwrap();
    session
        .directory
        .roster
        .stable_account(&grant.account)
        .unwrap()
}

fn check_projection(session: &mut Session<'_>) {
    let warm = session.snapshot(None, None).unwrap();
    let builds = |s: &Session<'_>| s.direct.threads.values().map(|t| t.builds).sum::<usize>();
    let before = builds(session);
    assert_eq!(session.snapshot(None, None).unwrap()["rows"], warm["rows"]);
    assert_eq!(builds(session), before);
    for thread in session.direct.threads.values_mut() {
        thread.projection.invalidate();
    }
    let cold = session.snapshot(None, None).unwrap();
    assert_eq!(warm["rows"], cold["rows"]);
    assert_eq!(warm["chats"], cold["chats"]);
}

#[hegel::test(test_cases = 12, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn direct_delivery_survives_interleavings(tc: TestCase) {
    let tmp = tempfile::tempdir().unwrap();
    let (directory, other) = profiles(tmp.path()).unwrap();
    let a = tmp.path().join("writer");
    let b = tmp.path().join("reader");
    let mut writer = session(&a, directory.clone()).unwrap();
    let mut reader = session(&b, directory).unwrap();
    let account = hex::encode(stable(&writer));
    let chat = format!("@{}", hex::encode(stable(&reader)));
    let mut blocked = false;
    let mut queued = vec![];
    let mut received = BTreeSet::new();
    let mut sent = BTreeSet::new();
    for step in 0..10 {
        let action = tc.draw(gs::integers::<u8>().max_value(7));
        if step == 0 || action == 0 {
            writer
                .apply(json!({"op":"submit","chat":chat,"id":step.to_string(),"text":"test"}))
                .unwrap();
            queued.push(*writer.direct.outgoing.last(&stable(&reader)).unwrap());
        } else if action == 1 {
            blocked = !blocked;
            reader
                .apply(json!({"op":"set_dm_block","account":account,"blocked":blocked,"review":reader.block_review()}))
                .unwrap();
        } else if action == 6 {
            if let Some(event) = queued.iter().rev().find(|event| received.contains(*event)) {
                reader.apply(json!({
                    "op":"displayed", "chat":format!("@{account}"), "event_id":hex::encode(event)
                })).unwrap();
            }
        } else if action == 7 {
            let directory = reader.directory.clone();
            drop(reader);
            reader = session(&b, directory).unwrap();
        } else {
            let (tx, mut rx) = oneshot::channel();
            writer
                .sync_direct(reader.local, true, Direct::Next(0, tx))
                .unwrap();
            let push = rx.try_recv().unwrap();
            assert_eq!(
                push.as_ref().map(|p| p.event),
                queued.iter().copied().find(|id| !sent.contains(id))
            );
            if let Some(push) = push {
                let (tx, mut rx) = oneshot::channel();
                reader
                    .sync_direct(writer.local, action != 2, Direct::Receive(push.wire, tx))
                    .unwrap();
                let answer = rx.try_recv().unwrap();
                if action == 2 {
                    assert!(matches!(answer, Ok(DirectAck::Deferred)));
                } else if blocked && !received.contains(&push.event) {
                    assert!(answer.is_err());
                } else {
                    assert_eq!(answer.unwrap(), DirectAck::Accepted { via_courier: false });
                    received.insert(push.event);
                    if action != 3 {
                        writer
                            .sync_direct(
                                reader.local,
                                true,
                                Direct::Accepted {
                                    event: push.event,
                                    via_courier: false,
                                },
                            )
                            .unwrap();
                        sent.insert(push.event);
                    }
                }
            }
        }
        for id in &queued {
            assert_eq!(writer.direct.outgoing.sent(id), sent.contains(id));
        }
        assert_eq!(reader.direct.entries.len(), received.len());
        check_projection(&mut reader);
        check_projection(&mut writer);
    }
    cut(&mut writer, other, tc.draw(gs::booleans()));
    check_projection(&mut writer);
    let directory = writer.directory.clone();
    drop(writer);
    let mut writer = session(&a, directory).unwrap();
    let view = writer.snapshot(None, None).unwrap();
    let rows = view["rows"].as_array().unwrap();
    assert_eq!(rows.len(), queued.len());
    for (row, event) in rows.iter().zip(queued) {
        assert_eq!(row["event_id"], hex::encode(event));
        if sent.contains(&event) {
            assert_eq!(row["status"], "sent");
        } else {
            assert_eq!(row["undeliverable"], true);
            assert_eq!(row["status"], "rejected");
        }
    }
}

pub(super) fn invite_third(directory: &mut Arc<Directory>, founder: &SigningKey) -> Result<Id> {
    let endpoint = key(36);
    let third = Account::certify(
        directory.roster.network(),
        &key(35),
        &[Device {
            incarnation: [9; 32],
            endpoint: &endpoint,
            signing_key: &key(37),
        }],
    )
    .map_err(invalid)?;
    Arc::make_mut(directory).roster = directory.roster.invite(founder, third).map_err(invalid)?;
    Ok(directory
        .roster
        .active(&endpoint.verifying_key().to_bytes())
        .unwrap()
        .account)
}

#[test]
fn late_duplicate_client_changes_only_its_thread_and_requires_known_authors() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut directory, _) = profiles(tmp.path())?;
    let a = tmp.path().join("writer");
    let b = tmp.path().join("reader");
    let founder = session(&b, directory.clone())?.key;
    let third = invite_third(&mut directory, &founder)?;
    let writer = session(&a, directory.clone())?;
    let mut reader = session(&b, directory.clone())?;
    let target = stable(&reader);
    let peer = stable(&writer);
    let other = directory.roster.stable_account(&third).unwrap();
    reader.apply(json!({"op":"submit","chat":format!("@{}",hex::encode(other)), "id":"a","text":"unchanged"}))?;
    let receive = |reader: &mut Session<'_>, created, text: &str| -> Result<()> {
        let wire = directory
            .roster
            .sign_direct(
                writer.local.as_bytes(),
                &writer.key,
                target,
                "duplicate",
                text,
                created,
            )
            .unwrap();
        let (tx, mut rx) = oneshot::channel();
        assert!(reader.sync_direct(writer.local, true, Direct::Receive(wire.into(), tx))?);
        assert_eq!(
            rx.try_recv()?.unwrap(),
            DirectAck::Accepted { via_courier: false }
        );
        Ok(())
    };
    let row = |view: &Value, text: &str| {
        view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["text"] == text)
            .unwrap()
            .clone()
    };
    receive(&mut reader, 2, "second")?;
    let first = row(&reader.snapshot(None, None)?, "second");
    let id = format!("{}:duplicate", writer.local);
    assert_eq!(first["id"], id);
    reader.apply(json!({"op":"displayed","chat":format!("@{}",hex::encode(peer)),"event_id":first["event_id"]}))?;
    assert_eq!(
        row(&reader.snapshot(None, None)?, "second")["already_displayed"],
        true
    );
    receive(&mut reader, 1, "first")?;
    let view = reader.snapshot(None, None)?;
    assert_eq!(row(&view, "first")["id"], id);
    assert_eq!(row(&view, "first")["late"], true);
    assert!(row(&view, "first")["already_displayed"].is_null());
    assert_eq!(
        row(&view, "second")["id"],
        format!(
            "{}:event:{}",
            writer.local,
            first["event_id"].as_str().unwrap()
        )
    );
    assert_eq!(reader.direct.threads[&peer].builds, 3);
    assert_eq!(reader.direct.threads[&other].builds, 1);

    let device = directory.local_grant(writer.local).unwrap().device;
    let mut authors = directory.authors();
    authors.remove(&device);
    let project = |reader: &mut Session<'_>, authors: &BTreeMap<_, _>| -> io::Result<Value> {
        let mut view = json!({"chats":[], "rows":[]});
        reader
            .direct
            .decorate(&mut view, authors, reader.local, &directory.roster)?;
        Ok(view)
    };
    assert!(project(&mut reader, &authors).is_err());
    authors.insert(device, reader.local);
    assert_eq!(
        row(&project(&mut reader, &authors)?, "first")["id"],
        "duplicate"
    );
    assert_eq!(reader.snapshot(None, None)?["rows"], view["rows"]);
    assert_eq!(reader.direct.threads[&other].builds, 1);
    #[cfg(target_os = "linux")]
    migration::compare(&reader, |db| {
        let restored = migration::stage_and_audit(db, &reader)?;
        let thread = &restored.threads[&peer];
        assert_eq!(thread.order, reader.direct.threads[&peer].order);
        let &backdated = thread.order.first().unwrap();
        assert_eq!(backdated.0, 1);
        assert!(thread.late.contains(&backdated.1) && thread.inbox.unread(backdated));
        Ok(())
    })?;
    Ok(())
}

#[test]
fn mirror_and_crossing_recipient_receipts_restore_separate_positions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, sibling) = profiles(tmp.path())?;
    let a = tmp.path().join("writer");
    let b = tmp.path().join("reader");
    let mut writer = session(&a, directory.clone())?;
    let reader = session(&b, directory.clone())?;
    let peer = hex::encode(stable(&reader));
    let chat = format!("@{peer}");
    for id in ["first", "next"] {
        writer.apply(json!({"op":"submit","chat":chat,"id":id,"text":"test"}))?;
    }
    let first = |writer: &mut Session<'_>, endpoint| -> Result<Option<Id>> {
        let (tx, mut rx) = oneshot::channel();
        writer.sync_direct(endpoint, true, Direct::Next(0, tx))?;
        Ok(rx.try_recv()?.map(|push| push.event))
    };
    let event = first(&mut writer, sibling)?.unwrap();
    assert!(!writer.sync_direct(
        sibling,
        true,
        Direct::Accepted {
            event,
            via_courier: true
        }
    )?);
    assert!(!writer.direct.entries[&event].via_courier);
    let next = first(&mut writer, sibling)?.unwrap();
    assert_ne!(event, next);
    drop(writer);

    let mut writer = session(&a, directory.clone())?;
    assert!(!writer.direct.outgoing.sent(&event));
    assert_eq!(first(&mut writer, sibling)?, Some(next));
    assert_eq!(first(&mut writer, reader.local)?, Some(event));
    #[cfg(target_os = "linux")]
    migration::compare(&writer, |db| {
        let restored = migration::stage_and_audit(db, &writer)?;
        assert!(!restored.outgoing.sent(&event));
        // Mirror [0,1) is acknowledged, recipient [0,2) still pending.
        for (destination, endpoint, position, expected) in [
            (Destination::Mirror, sibling, 2, next),
            (
                Destination::Recipient(stable(&reader)),
                reader.local,
                1,
                event,
            ),
        ] {
            assert_eq!(
                restored
                    .outgoing
                    .next(destination, endpoint.as_bytes(), 0, |_| true),
                Some((position, expected))
            );
        }
        Ok(())
    })?;
    let block = |blocked: bool| json!({"op":"set_dm_block","account":peer,"blocked":blocked});
    writer.apply(block(true))?;
    for endpoint in [sibling, reader.local] {
        assert_eq!(first(&mut writer, endpoint)?, None);
    }
    assert!(writer.sync_direct(
        reader.local,
        true,
        Direct::Accepted {
            event,
            via_courier: true
        }
    )?);
    assert!(!writer.sync_direct(
        reader.local,
        true,
        Direct::Accepted {
            event,
            via_courier: false
        }
    )?);
    drop(writer);

    let mut writer = session(&a, directory)?;
    assert!(writer.direct.outgoing.sent(&event));
    assert_eq!(writer.snapshot(None, None)?["rows"][0]["via_courier"], true);
    #[cfg(target_os = "linux")]
    migration::compare(&writer, |db| {
        let restored = migration::stage_and_audit(db, &writer)?;
        assert!(restored.outgoing.sent(&event) && restored.entries[&event].via_courier);
        for (destination, endpoint) in [
            (Destination::Mirror, sibling),
            (Destination::Recipient(stable(&reader)), reader.local),
        ] {
            assert_eq!(
                restored
                    .outgoing
                    .next(destination, endpoint.as_bytes(), 0, |_| true),
                Some((2, next))
            );
            assert_eq!(
                restored
                    .outgoing
                    .next(destination, endpoint.as_bytes(), 2, |_| true),
                None
            );
        }
        Ok(())
    })?;
    writer.apply(
        json!({"op":"set_dm_block","account":peer,"blocked":false,"review":writer.block_review()}),
    )?;
    for endpoint in [sibling, reader.local] {
        assert_eq!(first(&mut writer, endpoint)?, Some(next));
    }
    Ok(())
}

#[test]
fn paired_writers_can_interleave_identically_numbered_runs() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, other) = profiles(tmp.path())?;
    let a = tmp.path().join("writer");
    let b = tmp.path().join("reader");
    let writer = session(&a, directory.clone())?;
    let mut reader = session(&b, directory.clone())?;
    let local = stable(&reader);
    let mut firsts = vec![];
    let mut expected = BTreeSet::new();
    for run in 0..4 {
        for (source, key) in [(other, &key(42)), (writer.local, &writer.key)] {
            let sign = |position, text| {
                directory
                    .roster
                    .sign_direct_draft(
                        source.as_bytes(),
                        key,
                        local,
                        Draft {
                            client: text,
                            text,
                            created: 1,
                            position: Some(position),
                        },
                    )
                    .unwrap()
            };
            let start = Position::first([run; 16]);
            let first = sign(start, "before");
            let verify = |wire: &[u8]| {
                directory
                    .roster
                    .receive_direct(reader.local.as_bytes(), source.as_bytes(), wire)
                    .unwrap()
                    .event
            };
            let second = sign(start.next(verify(&first)).unwrap(), "after");
            let anchor = verify(&second);
            firsts.push((source, first, anchor));
            expected.insert(hex::encode(anchor));
            let (tx, mut rx) = oneshot::channel();
            assert!(reader.sync_direct(source, true, Direct::Receive(second.into(), tx))?);
            assert_eq!(
                rx.try_recv()?.unwrap(),
                DirectAck::Accepted { via_courier: false }
            );
        }
    }
    drop(reader);
    let mut reader = session(&b, directory)?;
    loop {
        let view = reader.snapshot(None, None)?;
        let mut marked = BTreeSet::new();
        for row in view["rows"].as_array().unwrap() {
            if let Some(gap) = row.get("direct_gap") {
                assert_eq!(gap, &json!({"missing":1}));
                marked.insert(row["event_id"].as_str().unwrap().to_owned());
            }
        }
        assert_eq!(marked, expected);
        let Some((source, first, anchor)) = firsts.pop() else {
            break;
        };
        // A body-free observation can change an already projected row
        // before the next insertion. No local deletion action is needed.
        let post = reader
            .directory
            .roster
            .receive_direct(reader.local.as_bytes(), source.as_bytes(), &first)
            .unwrap();
        reader
            .direct
            .threads
            .get_mut(&post.sender)
            .unwrap()
            .projection
            .invalidate()
            .suppress(post.observation().unwrap());
        assert!(expected.remove(&hex::encode(anchor)));
        let view = reader.snapshot(None, None)?;
        assert_eq!(
            view["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row.get("direct_gap").is_some())
                .count(),
            expected.len()
        );
        let (tx, mut rx) = oneshot::channel();
        assert!(reader.sync_direct(source, true, Direct::Receive(first.into(), tx))?);
        assert_eq!(
            rx.try_recv()?.unwrap(),
            DirectAck::Accepted { via_courier: false }
        );
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn paired_writers_share_unread_capacity() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, other) = profiles(tmp.path())?;
    let b = tmp.path().join("reader");
    let mut reader = session(&b, directory.clone())?;
    let a = tmp.path().join("writer");
    let writer = session(&a, directory.clone())?;
    let peer = stable(&writer);
    let local = stable(&reader);
    reader.direct.phase = 50;
    let mut parked = None;
    for (source, key) in [(other, &key(42)), (writer.local, &writer.key)] {
        let wire = directory
            .roster
            .sign_direct(source.as_bytes(), key, local, "id", "x", 1)
            .unwrap();
        let thread = reader.direct.threads.entry(peer).or_default();
        if source == other {
            for n in 1..MAX_UNREAD {
                thread.inbox.record((n.try_into()?, [0; 32]), 1, None);
            }
        }
        let (tx, mut rx) = oneshot::channel();
        reader.sync_direct(source, true, Direct::Receive(wire.into(), tx))?;
        let result = rx.try_recv()?;
        if source == other {
            assert_eq!(result.unwrap(), DirectAck::Accepted { via_courier: false });
        } else {
            parked = Some(result.unwrap_err());
        }
    }
    let parked = parked.unwrap();
    let event = *reader.direct.entries.keys().next().unwrap();
    reader.apply(json!({"op":"displayed","chat":format!("@{}", hex::encode(peer)),"event_id":hex::encode(event)}))?;
    assert_eq!(
        reader.snapshot(None, None)?["rows"][0]["already_displayed"],
        true
    );
    tokio::time::advance(Duration::from_millis(49)).await;
    reader.direct.release_capacity();
    assert!(!parked.has_changed()?);
    assert!(!reader.direct.threads.get_mut(&peer).unwrap().inbox.admit(
        Incoming::Remote(1),
        false,
        49
    ));
    reader.direct.next_capacity().await;
    reader.direct.release_capacity();
    assert!(parked.has_changed()?);
    let end = (i64::MAX, [255; 32]);
    // Clear the synthetic filler so a failed append is observable.
    reader
        .direct
        .threads
        .get_mut(&peer)
        .unwrap()
        .advance(end, None);
    let wire = directory
        .roster
        .sign_direct(
            writer.local.as_bytes(),
            &writer.key,
            local,
            "failed",
            "x",
            2,
        )
        .unwrap();
    fs::create_dir(b.join("broken"))?;
    fs::rename(b.join("network.journal"), b.join("broken/original"))?;
    fs::create_dir(b.join("network.journal"))?;
    let (tx, mut rx) = oneshot::channel();
    let error = reader
        .sync_direct(writer.local, true, Direct::Receive(wire.into(), tx))
        .unwrap_err();
    assert!(error.is::<io::Error>());
    assert!(rx.try_recv().is_err());
    let inbox = &mut reader.direct.threads.get_mut(&peer).unwrap().inbox;
    assert!(!inbox.unread_through(end));
    // The first successful admission used one token. The failed append
    // must have left all fifteen others, independent of time spent in I/O.
    for n in 0..15 {
        assert!(inbox.admit(Incoming::Remote(1), false, 50));
        inbox.record((n, [0; 32]), 1, Some(50));
    }
    assert!(!inbox.admit(Incoming::Remote(1), false, 50));
    Ok(())
}

#[test]
fn journal_retains_unknown_details_and_fences_critical_state() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let mut reader = session(&dir, directory.clone())?;
    let block = Record::Block {
        peer: [8; 32],
        blocked: true,
    };
    let mut extended = json!({"critical":true,"requires":[],"record":block});
    extended["record"]["block"]["extra"] = 42.into();
    let mut optional = json!({"critical":false,"requires":[],"record":{"future":{}}});
    let mut records = vec![];
    for payload in [
        journal::encode(&Record::Block {
            peer: [7; 32],
            blocked: true,
        })?,
        serde_json::to_vec(&extended)?,
        serde_json::to_vec(&optional)?,
    ] {
        reader.direct.chain.append(&mut reader.history, &payload)?;
        records.push(reader.history.extensions.last().unwrap().clone());
    }
    reader.history.compact()?;
    drop(reader);
    let mut reader = session(&dir, directory.clone())?;
    assert_eq!(reader.direct.blocked, BTreeSet::from([[7; 32], [8; 32]]));
    assert!(reader.direct.skipped);
    assert!(reader.direct.blocks_known());
    assert!(reader.history.extensions.ends_with(&records));
    let view = reader.snapshot(None, None)?;
    assert!(view["network_warning"].is_string());
    assert_eq!(view["direct_messages"], true);
    #[cfg(target_os = "linux")]
    assert!(reader.voice_eligible());
    optional["critical"] = true.into();
    reader
        .direct
        .chain
        .append(&mut reader.history, &serde_json::to_vec(&optional)?)?;
    drop(reader);
    let mut reader = session(&dir, directory)?;
    let snapshot = reader.snapshot(None, None)?;
    assert_eq!(snapshot["direct_state"], "paused_unsupported");
    assert!(snapshot["direct_messages"].is_null());
    #[cfg(target_os = "linux")]
    {
        // A block later in the journal may be missing from this prefix.
        reader.check_voice();
        assert!(matches!(reader.runner, runner::Launch::Disabled));
        reader.runner = runner::Launch::Unavailable;
        let view = reader.snapshot(None, None)?;
        assert!(view.get("voice_runner").is_none());
        assert!(view["network_warning"].as_str().unwrap().contains("voice"));
    }
    assert!(
        reader
            .apply(json!({"op":"set_dm_block","account":hex::encode([7;32]),"blocked":false}))
            .is_err()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn a_damaged_private_frame_cannot_reopen_voice_across_a_missing_block() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let mut reader = session(&dir, directory.clone())?;
    assert!(reader.voice_eligible());
    reader.history.append_extension(vec![PRIVATE, 0])?;
    let peer = stable(&session(&tmp.path().join("writer"), directory.clone())?);
    reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":true}))?;
    assert!(reader.direct.blocked.contains(&peer));
    drop(reader);
    let mut reader = session(&dir, directory)?;
    assert!(!reader.direct.blocked.contains(&peer));
    assert!(!reader.voice_eligible());
    reader.check_voice();
    assert!(matches!(reader.runner, runner::Launch::Disabled));
    Ok(())
}
