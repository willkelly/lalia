//! Compare the locked peer's private reduction with staged custody.
use super::*;
use crate::network::paused::{session, snapshot};
use lalia::network_log::database::{
    BlockHistory, Candidate, CourierPreferences, DirectHistory, DirectRow, DispatchFact, Scope,
};
use properties::{profiles, stable};
use std::os::unix::fs::PermissionsExt;

struct Replay<'a> {
    history: &'a History,
    messages: &'a Messages,
}

impl DirectHistory for Replay<'_> {
    fn dispatch(&self) -> io::Result<impl Iterator<Item = DispatchFact>> {
        self.messages.dispatch.facts()
    }

    fn originals(&self) -> impl Iterator<Item = &[u8]> {
        self.history
            .extensions
            .iter()
            .map(Vec::as_slice)
            .filter(|wire| wire.first() == Some(&PRIVATE))
    }

    fn rows(&self) -> impl Iterator<Item = io::Result<DirectRow<'_>>> {
        self.messages
            .threads
            .iter()
            .flat_map(move |(&peer, thread)| {
                thread.order.iter().map(move |&key @ (_, event)| {
                    let entry = self
                        .messages
                        .entries
                        .get(&event)
                        .ok_or_else(|| invalid(STORAGE))?;
                    Ok(DirectRow {
                        peer,
                        post: &entry.post,
                        received: entry.received,
                        origin: entry.origin,
                        via_courier: entry.via_courier,
                        late: thread.late.contains(&event),
                        unread: thread.inbox.unread(key),
                        watermark: thread.displayed,
                    })
                })
            })
    }

    fn outbox(&self) -> &Outbox {
        &self.messages.outgoing
    }

    fn blocks(&self) -> io::Result<BlockHistory<'_>> {
        self.messages.block_history()
    }

    fn preferences(&self) -> CourierPreferences {
        self.messages.couriers.preferences()
    }

    fn charges(&self) -> impl Iterator<Item = io::Result<seal::direct::Charge>> {
        self.messages.charges()
    }
}

pub(super) fn stage_and_audit(db: &mut Candidate, peer: &Session<'_>) -> io::Result<Messages> {
    let before = snapshot(peer.dir).unwrap();
    let result = inspect(db, peer);
    assert!(
        before == snapshot(peer.dir).unwrap(),
        "inspection modified source files"
    );
    result
}

fn inspect(db: &mut Candidate, peer: &Session<'_>) -> io::Result<Messages> {
    let history = &peer.history;
    let Journal::Open(log, Writer::Live) = &history.log else {
        return Err(invalid(STORAGE));
    };
    let log = log.journal()?;
    let messages = Messages::reduce(peer.dir, &peer.directory, history, &peer.key);
    if !messages.blocks_known() {
        return Err(invalid(STORAGE));
    }
    let replay = Replay {
        history,
        messages: &messages,
    };
    let roster = &peer.directory.roster;
    let archive = seal::Key::load(peer.dir)?;
    db.verify_private_floor(log, roster, &archive, &peer.key, replay.originals())?;
    db.stage_private_frames(log, roster, &archive, &peer.key, replay.originals())?;
    db.audit_private_frames(log, roster, &archive, &peer.key, replay.originals())?;
    db.stage_direct(log, roster, &archive, &peer.key, &replay)?;
    db.audit_direct(log, roster, &archive, &peer.key, &replay)?;
    Ok(messages)
}

pub(super) fn compare(
    peer: &Session<'_>,
    check: impl FnOnce(&mut Candidate) -> Result<()>,
) -> Result<()> {
    let staging = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let lock = || ProfileLock::acquire(staging.path());
    let roster = &peer.directory.roster;
    let scope = Scope::member(roster, *peer.local.as_bytes(), &peer.key)?;
    let id = Candidate::create(lock()?, &scope)?;
    let mut db = Candidate::open(lock()?, &scope, id)?;
    let Journal::Open(log, Writer::Live) = &peer.history.log else {
        panic!("expected committed journal");
    };
    let log = log.journal()?;
    db.stage_controls(roster)?;
    db.stage_general(log, roster, &seal::Key::load(peer.dir)?)?;
    db.close()?;
    check(&mut Candidate::open(lock()?, &scope, id)?)
}

#[test]
fn inspection_keeps_exact_delivery_and_blocks_without_reconciling() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let other = tmp.path().join("writer");
    let recipient = session(&other, directory.clone())?;
    let target = stable(&recipient);
    let mut peer = session(&dir, directory)?;
    peer.apply(json!({"op":"submit","chat":format!("@{}",hex::encode(target)),"id":"first","text":"synthetic"}))?;
    let event = *peer.direct.outgoing.last(&target).unwrap();
    let head = dir.join(chain::HEAD);
    let before = fs::read(&head)?;
    assert!(peer.sync_direct(
        recipient.local,
        true,
        Direct::Accepted {
            event,
            via_courier: true
        }
    )?);
    let after = fs::read(&head)?;
    let partial = dir.join("network.direct-head.partial");
    fs::write(&partial, b"unfinished")?;
    compare(&peer, |db| {
        let restored = stage_and_audit(db, &peer)?;
        assert!(restored.entries[&event].via_courier);
        assert!(!restored.outgoing.needs_receipt(
            &event,
            recipient.local.as_bytes(),
            Destination::Recipient(target)
        ));
        fs::write(&head, &before)?;
        assert!(stage_and_audit(db, &peer).is_err());
        Ok(())
    })?;
    // Even a fresh candidate must not repair a one-append lag.
    compare(&peer, |db| {
        assert!(stage_and_audit(db, &peer).is_err());
        Ok(())
    })?;
    assert_eq!(fs::read(&head)?, before);
    assert_eq!(fs::read(&partial)?, b"unfinished");
    fs::remove_file(&partial)?;
    fs::write(&head, &after)?;
    peer.apply(json!({"op":"set_dm_block","account":hex::encode(target),"blocked":true}))?;
    compare(&peer, |db| {
        assert!(stage_and_audit(db, &peer)?.blocked.contains(&target));
        Ok(())
    })
}

#[test]
fn equal_signed_times_use_event_order_across_a_display_mark() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let a = tmp.path().join("writer");
    let b = tmp.path().join("reader");
    let writer = session(&a, directory.clone())?;
    let mut reader = session(&b, directory.clone())?;
    let peer = stable(&writer);
    let sign = |client| {
        let wire = directory
            .roster
            .sign_direct(
                writer.local.as_bytes(),
                &writer.key,
                stable(&reader),
                client,
                "tie",
                17,
            )
            .unwrap();
        let post = directory
            .roster
            .receive_direct(reader.local.as_bytes(), writer.local.as_bytes(), &wire)
            .unwrap();
        (post.event, wire)
    };
    let mut packets = [sign("one"), sign("two")];
    packets.sort_by_key(|(event, _)| *event);
    let [(low, later), (high, earlier)] = packets;
    assert!(low < high);
    let receive = |reader: &mut Session<'_>, wire: Vec<u8>| -> Result<()> {
        let (tx, mut rx) = oneshot::channel();
        assert!(reader.sync_direct(writer.local, true, Direct::Receive(wire.into(), tx))?);
        assert_eq!(
            rx.try_recv()?.unwrap(),
            DirectAck::Accepted { via_courier: false }
        );
        Ok(())
    };
    receive(&mut reader, earlier)?;
    reader.apply(json!({"op":"displayed","chat":format!("@{}",hex::encode(peer)),"event_id":hex::encode(high)}))?;
    receive(&mut reader, later)?;
    let check = |messages: &Messages| {
        let thread = &messages.threads[&peer];
        assert!(thread.order.iter().copied().eq([(17, low), (17, high)]));
        assert_eq!(thread.displayed, (17, high));
        assert_eq!(thread.late, BTreeSet::from([low]));
        assert!(thread.inbox.unread((17, low)));
        assert!(!thread.inbox.unread((17, high)));
    };
    check(&reader.direct);
    compare(&reader, |db| {
        check(&stage_and_audit(db, &reader)?);
        Ok(())
    })
}

#[test]
fn sibling_text_never_becomes_local_work() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, sibling) = profiles(tmp.path())?;
    let target = stable(&session(&tmp.path().join("reader"), directory.clone())?);
    let dir = tmp.path().join("writer");
    let mut peer = session(&dir, directory.clone())?;
    let wire = directory
        .roster
        .sign_direct(
            sibling.as_bytes(),
            &SigningKey::from_bytes(&[42; 32]),
            target,
            "mirror",
            "synthetic",
            12,
        )
        .unwrap();
    let (tx, mut rx) = oneshot::channel();
    assert!(peer.sync_direct(sibling, true, Direct::Receive(wire.into(), tx))?);
    assert_eq!(
        rx.try_recv()?.unwrap(),
        DirectAck::Accepted { via_courier: false }
    );
    compare(&peer, |db| {
        let replay = stage_and_audit(db, &peer)?;
        let &(_, event) = replay.threads[&target].order.first().unwrap();
        assert!(replay.entries[&event].origin == Origin::Mirror);
        assert!(replay.outgoing.last(&target).is_none());
        assert!(replay.threads[&target].writer.is_none());
        Ok(())
    })
}

#[test]
fn a_later_local_text_does_not_repair_a_premature_receipt() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let other = tmp.path().join("writer");
    let recipient = session(&other, directory.clone())?;
    let mut peer = session(&dir, directory)?;
    let roster = &peer.directory.roster;
    let grant = roster.active(peer.local.as_bytes()).unwrap();
    let wire: Wire = roster
        .sign_direct(
            peer.local.as_bytes(),
            &peer.key,
            stable(&recipient),
            "later",
            "synthetic",
            10,
        )
        .unwrap()
        .into();
    let post = roster
        .restore_local_direct(grant.account, grant.device, &wire)
        .unwrap();
    peer.direct.save(
        &mut peer.history,
        &Record::Delivered(Delivered {
            recipient: true,
            event: post.event,
            endpoint: *recipient.local.as_bytes(),
            via_courier: false,
        }),
    )?;
    peer.direct.save(
        &mut peer.history,
        &Record::Text(Text {
            origin: Origin::Local,
            revision: grant.account,
            device: grant.device,
            received: 11,
            wire,
        }),
    )?;
    let restored = Messages::reduce(&dir, &peer.directory, &peer.history, &peer.key);
    assert_eq!(restored.pause, Some(Pause::Damaged));
    assert!(!restored.outgoing.sent(&post.event));
    compare(&peer, |db| {
        assert!(stage_and_audit(db, &peer).is_err());
        Ok(())
    })
}

#[test]
fn matching_custody_never_authorizes_an_unknown_required_effect() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (directory, _) = profiles(tmp.path())?;
    let dir = tmp.path().join("reader");
    let mut peer = session(&dir, directory)?;
    for critical in [false, true] {
        let payload = serde_json::to_vec(
            &json!({"critical":critical, "requires":[], "record":{"future":{}}}),
        )?;
        peer.direct.chain.append(&mut peer.history, &payload)?;
        let anchor = fs::read(dir.join(chain::HEAD))?;
        compare(&peer, |db| {
            if critical {
                assert!(stage_and_audit(db, &peer).is_err());
            } else {
                assert!(stage_and_audit(db, &peer)?.skipped);
            }
            Ok(())
        })?;
        assert_eq!(fs::read(dir.join(chain::HEAD))?, anchor);
    }
    Ok(())
}
