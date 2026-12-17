//! Only verified statements reach admission. For blocked text keep a
//! bounded unread charge until unblock, never the text or a receipt.
use super::*;
use lalia::{
    courier::OpenError,
    network_sync::courier::{Parcel, Response},
};
use lalia_core::roster::direct::inbox::{MAX_UNREAD, boundary};
use std::sync::Weak;

use seal::direct::Charge;

#[derive(Default)]
pub(super) struct Pending {
    held: std::collections::VecDeque<Id>,
    parked: BTreeMap<Id, Weak<Notify>>,
    pub(super) wake: Option<u64>,
}

impl Pending {
    pub(super) fn notify(&mut self, time: u64) {
        self.wake.take_if(|due| *due <= time);
        for link in std::mem::take(&mut self.parked).into_values() {
            if let Some(probe) = link.upgrade() {
                probe.notify_one();
            }
        }
    }
}

impl Messages {
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn charges(&self) -> impl Iterator<Item = io::Result<Charge>> {
        self.threads.iter().flat_map(|(&peer, thread)| {
            thread.pickup.held.iter().map(move |&event| {
                let bytes = thread
                    .inbox
                    .custody(event)
                    .ok_or_else(|| invalid(STORAGE))?;
                Ok(Charge { peer, event, bytes })
            })
        })
    }

    pub(super) fn restore_custody(&mut self, charge: Charge) -> std::result::Result<(), Pause> {
        if !self.blocked.contains(&charge.peer) || !(1..=MAX_TEXT).contains(&charge.bytes) {
            return Err(Pause::Damaged);
        }
        let thread = self.threads.entry(charge.peer).or_default();
        if thread.pickup.held.contains(&charge.event) {
            return Ok(());
        }
        // A journal from an earlier trial could have refunded custody
        // by time. Keep its newest allowance without fencing other DMs.
        if thread.pickup.held.len() >= MAX_UNREAD
            && let Some(old) = thread.pickup.held.pop_front()
        {
            thread.inbox.forget(old);
            self.skipped = true;
        }
        thread.inbox.hold(charge.event, charge.bytes, None);
        thread.pickup.held.push_back(charge.event);
        Ok(())
    }

    pub(super) fn clear_custody(&mut self, peer: Id, live: bool) {
        let elapsed = self.elapsed();
        if let Some(thread) = self.threads.get_mut(&peer) {
            for event in thread.pickup.held.drain(..) {
                if live {
                    thread.inbox.discard(event, elapsed, self.phase);
                } else {
                    thread.inbox.forget(event);
                }
            }
            if live {
                thread
                    .pickup
                    .wake
                    .get_or_insert(boundary(elapsed, self.phase));
            }
        }
    }
}

impl Session<'_> {
    pub(super) fn pickup(
        &mut self,
        courier: Id,
        parcel: Parcel,
        ready: Weak<Notify>,
        time: u64,
    ) -> io::Result<(Response, bool)> {
        let local = *self.local.as_bytes();
        let roster = &self.directory.roster;
        let Some(route) = lalia::courier::Route::pickup(roster, local, courier, &parcel.ticket)
        else {
            // Our control view may lag the courier's. No permanent refusal.
            return Ok((Response::Later, false));
        };
        let Some(deposit) = route.verify(&parcel.ticket, time) else {
            return Ok((Response::Refused, false));
        };
        let Ok(secret) = profile::device_recipient(self.dir, roster, self.local) else {
            return Ok((Response::Later, false));
        };
        let (post, mut wire) = match deposit.open(&secret, &parcel.body) {
            Ok(opened) => opened,
            Err(OpenError::UnsupportedWrap | OpenError::Key) => {
                return Ok((Response::Later, false));
            }
            Err(_) => return Ok((Response::Refused, false)),
        };
        let peer = post.sender;
        if self.direct.restricted().contains(&peer) && !self.direct.blocked.contains(&peer) {
            return Ok((Response::Later, false));
        }
        let elapsed = self.direct.elapsed();
        let thread = self.direct.threads.entry(peer).or_default();
        if self.direct.entries.contains_key(&post.event) || thread.pickup.held.contains(&post.event)
        {
            return Ok((Response::Taken, false));
        }
        let bytes = post.text().len();
        if !thread.inbox.admit(Incoming::Remote(bytes), false, elapsed) {
            thread
                .pickup
                .parked
                .retain(|_, link| link.strong_count() != 0);
            thread.pickup.parked.insert(courier, ready);
            return Ok((Response::Park, false));
        }
        if self.direct.blocked.contains(&peer) {
            let charge = Charge {
                peer,
                event: post.event,
                bytes,
            };
            self.direct
                .save(&mut self.history, &Record::Custody(charge))?;
            let elapsed = self.direct.elapsed();
            let thread = self.direct.threads.entry(peer).or_default();
            thread.pickup.held.push_back(post.event);
            thread.inbox.hold(post.event, bytes, Some(elapsed));
        } else {
            self.direct.accept(
                &mut self.history,
                post,
                std::mem::take(&mut *wire).into(),
                Origin::Courier,
            )?;
        }
        // Recheck any concurrent direct push; it can only be accepted
        // if there is a real text. Keep both publication paths identical.
        self.direct.threads[&peer].capacity.send_replace(());
        Ok((Response::Taken, true))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        super::paused::session,
        properties::{profiles, stable},
    };
    use super::*;
    use lalia::courier::Route;
    use lalia::network_sync::courier::Courier;
    use lalia_core::roster::{Account, Device};

    fn parties(root: &Path) -> Result<(Arc<Directory>, EndpointId)> {
        let (mut directory, _) = profiles(root)?;
        let key = |n| SigningKey::from_bytes(&[n; 32]);
        let relay = Account::certify(
            directory.roster.network(),
            &key(6),
            &[Device {
                incarnation: [6; 32],
                endpoint: &key(26),
                signing_key: &key(46),
            }],
        )
        .map_err(invalid)?;
        let founder = session(&root.join("reader"), directory.clone())?.key;
        Arc::make_mut(&mut directory).roster =
            directory.roster.invite(&founder, relay).map_err(invalid)?;
        Ok((
            directory,
            EndpointId::from_bytes(&key(26).verifying_key().to_bytes())?,
        ))
    }

    fn offer(
        reader: &mut Session<'_>,
        relay: EndpointId,
        parcel: Parcel,
        ready: &Arc<Notify>,
    ) -> Result<Response> {
        let (answer, mut result) = oneshot::channel();
        reader.sync_courier(
            *relay.as_bytes(),
            true,
            Courier::Receive {
                deposit: false,
                parcel,
                ready: Arc::downgrade(ready),
                answer,
            },
        )?;
        Ok(result.try_recv()?)
    }

    #[tokio::test(start_paused = true)]
    async fn taken_is_identical_but_only_a_committed_text_can_confirm_delivery() -> Result<()> {
        for blocked in [false, true] {
            let tmp = tempfile::tempdir()?;
            let (directory, relay) = parties(tmp.path())?;
            let dir = tmp.path().join("reader");
            let open = || session(&dir, directory.clone());
            let mut reader = open()?;
            let writer_dir = tmp.path().join("writer");
            let mut writer = session(&writer_dir, directory.clone())?;
            let peer = stable(&writer);
            let local = stable(&reader);
            let block = |b| json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":b});
            if blocked {
                reader.apply(block(true))?;
            }
            let route = Route::new(
                &directory.roster,
                *writer.local.as_bytes(),
                *reader.local.as_bytes(),
                *relay.as_bytes(),
            )
            .unwrap();
            let text = "offline custody synthetic text";
            writer.apply(json!({"op":"submit","id":"test","text":text,"chat":format!("@{}",hex::encode(local))}))?;
            let event = *writer.direct.outgoing.last(&local).unwrap();
            let wire = writer.direct.entries[&event]
                .post
                .local_wire()
                .unwrap()
                .clone();
            let sealed = route.seal(&wire, storage::millis(now()))?;
            let parcel = || Parcel {
                ticket: route.ticket(&sealed).unwrap(),
                body: sealed.body().to_vec(),
            };
            let ready = Arc::new(Notify::new());
            let mut bad = parcel();
            bad.body[0] ^= 1;
            assert_eq!(offer(&mut reader, relay, bad, &ready)?, Response::Refused);
            let first = parcel();
            let replay = Parcel {
                ticket: first.ticket.clone(),
                body: first.body.clone(),
            };
            let before = reader.history.extensions.len();
            let taken = offer(&mut reader, relay, first, &ready)?;
            assert_eq!(
                serde_json::to_vec(&json!({"courier":taken}))?,
                br#"{"courier":"taken"}"#
            );
            assert_eq!(reader.history.extensions.len(), before + 1);
            let head = fs::read(dir.join("network.direct-head"))?;
            let mut chain = chain::Chain::new(&dir, directory.genesis(), &reader.key);
            for record in &reader.history.extensions {
                if let [PRIVATE, data @ ..] = record.as_slice() {
                    let clear = chain.open(data)?;
                    if blocked {
                        assert!(!clear.windows(text.len()).any(|w| w == text.as_bytes()));
                        assert!(
                            !clear
                                .windows(2 * text.len())
                                .any(|w| w == hex::encode(text).as_bytes())
                        );
                    }
                }
            }
            chain.reconcile(false)?;
            drop(reader);
            let mut reader = open()?;
            assert_eq!(offer(&mut reader, relay, replay, &ready)?, Response::Taken);
            assert_eq!(
                offer(&mut reader, relay, parcel(), &ready)?,
                Response::Taken
            );
            let view = reader.snapshot(None, None)?;
            assert_eq!(
                view["rows"].as_array().unwrap().len(),
                usize::from(!blocked)
            );
            assert_eq!(view.to_string().contains(text), !blocked);
            #[cfg(target_os = "linux")]
            migration::compare(&reader, |db| {
                let restored = migration::stage_and_audit(db, &reader)?;
                if blocked {
                    assert!(!restored.entries.contains_key(&event));
                    assert!(restored.threads[&peer].pickup.held.contains(&event));
                } else {
                    assert!(restored.entries[&event].origin == Origin::Courier);
                    assert!(restored.entries[&event].via_courier);
                }
                Ok(())
            })?;
            assert!(!writer.direct.outgoing.sent(&event));
            let direct = |reader: &mut Session<'_>| -> Result<_> {
                let (tx, mut rx) = oneshot::channel();
                reader.sync_direct(writer.local, true, Direct::Receive(wire.clone(), tx))?;
                Ok(rx.try_recv()?)
            };
            assert_eq!(head, fs::read(dir.join("network.direct-head"))?);
            if blocked {
                assert!(direct(&mut reader)?.is_err());
                reader.apply(json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":false,"review":reader.block_review()}))?;
                assert!(reader.direct.threads[&peer].pickup.held.is_empty());
                assert!(reader.direct.entries.is_empty());
            }
            for _ in 0..2 {
                assert_eq!(
                    direct(&mut reader)?.unwrap(),
                    DirectAck::Accepted {
                        via_courier: !blocked
                    }
                );
            }
            assert_eq!(reader.direct.entries.len(), 1);
            writer.sync_direct(
                reader.local,
                true,
                Direct::Accepted {
                    event,
                    via_courier: !blocked,
                },
            )?;
            drop(writer);
            let mut writer = session(&writer_dir, directory.clone())?;
            let view = writer.snapshot(None, None)?;
            assert_eq!(view["rows"][0]["status"], "sent");
            assert_eq!(view["rows"][0]["via_courier"] == true, !blocked);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn full_pickup_parks_across_paths_and_only_wakes_on_the_private_boundary() -> Result<()> {
        for blocked in [false, true] {
            let tmp = tempfile::tempdir()?;
            let (directory, relay) = parties(tmp.path())?;
            let dir = tmp.path().join("reader");
            let mut reader = session(&dir, directory.clone())?;
            let writer_dir = tmp.path().join("writer");
            let writer = session(&writer_dir, directory.clone())?;
            let peer = stable(&writer);
            let local = stable(&reader);
            let route = Route::new(
                &directory.roster,
                *writer.local.as_bytes(),
                *reader.local.as_bytes(),
                *relay.as_bytes(),
            )
            .unwrap();
            let wire = directory
                .roster
                .sign_direct(
                    writer.local.as_bytes(),
                    &writer.key,
                    local,
                    "test",
                    "payload",
                    100,
                )
                .unwrap();
            let time = storage::millis(now());
            let sealed = route.seal(&wire, time + 10000)?;
            let parcel = || Parcel {
                ticket: route.ticket(&sealed).unwrap(),
                body: sealed.body().to_vec(),
            };
            reader.direct.phase = 100;
            let thread = reader.direct.threads.entry(peer).or_default();
            thread.inbox.record((1, [1; 32]), MAX_UNREAD_BYTES, None);
            if blocked {
                reader.apply(
                    json!({"op":"set_dm_block","account":hex::encode(peer),"blocked":true}),
                )?;
            }
            let ready = Arc::new(Notify::new());
            assert_eq!(offer(&mut reader, relay, parcel(), &ready)?, Response::Park);
            reader
                .direct
                .threads
                .get_mut(&peer)
                .unwrap()
                .advance((1, [1; 32]), Some((0, 100)));
            tokio::time::advance(Duration::from_millis(99)).await;
            reader.direct.release_capacity();
            tokio::select! {
                biased;
                _ = ready.notified() => panic!("display woke a courier before the boundary"),
                _ = std::future::ready(()) => {}
            }
            reader.direct.next_capacity().await;
            reader.direct.release_capacity();
            tokio::select! {
                biased;
                _ = ready.notified() => {}
                _ = std::future::ready(()) => panic!("lost readiness at the boundary"),
            }
            let courier = *relay.as_bytes();
            assert_eq!(
                reader
                    .pickup(courier, parcel(), Arc::downgrade(&ready), time)?
                    .0,
                Response::Taken
            );
            let inbox = &mut reader.direct.threads.get_mut(&peer).unwrap().inbox;
            assert!(!inbox.admit(Incoming::Remote(MAX_UNREAD_BYTES), false, 100));
            // Neither an explicit probe after expiry nor a restart can
            // distinguish a blocked charge from unread text.
            drop(reader);
            let mut reader = session(&dir, directory.clone())?;
            let late = sealed.expires() + 1;
            let inbox = &mut reader.direct.threads.get_mut(&peer).unwrap().inbox;
            inbox.record((2, [2; 32]), MAX_UNREAD_BYTES - "payload".len(), None);
            let fresh = directory
                .roster
                .sign_direct(
                    writer.local.as_bytes(),
                    &writer.key,
                    local,
                    "probe",
                    "x",
                    101,
                )
                .unwrap();
            let probe = route.seal(&fresh, late)?;
            let fresh = || Parcel {
                ticket: route.ticket(&probe).unwrap(),
                body: probe.body().to_vec(),
            };
            assert_eq!(
                reader
                    .pickup(courier, fresh(), Arc::downgrade(&ready), late)?
                    .0,
                Response::Park
            );
            reader.direct.expire_couriers(late.try_into()?);
            tokio::time::advance(Duration::from_secs(31)).await;
            reader.direct.release_capacity();
            tokio::select! {
                biased;
                _ = ready.notified() => panic!("expiry disclosed blocked custody"),
                _ = std::future::ready(()) => {}
            }
            assert_eq!(
                reader
                    .pickup(courier, fresh(), Arc::downgrade(&ready), late)?
                    .0,
                Response::Park
            );
        }
        Ok(())
    }
}
