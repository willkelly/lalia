//! A capability probe on every opted-in full connection, independent of
//! whether either party has messages. No inventory. One outstanding push
//! per direction; only the driver can select or acknowledge a record.
use super::*;
use lalia_core::roster::direct::{MAX_WIRE, Wire, delivery::Scan};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Request {
    Probe { direct_sync: bool },
    Post { direct_text: Encoded },
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Encoded(String);

impl Drop for Encoded {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

pub struct Push {
    pub next: usize,
    pub event: Id,
    pub wire: Wire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockResult {
    Committed(Id),
    Unavailable,
    StagingLimit,
}

pub enum Direct {
    Blocks(blocks::Step),
    Next(usize, oneshot::Sender<Option<Push>>),
    Receive(
        Wire,
        oneshot::Sender<Result<DirectAck, watch::Receiver<()>>>,
    ),
    Accepted {
        event: Id,
        via_courier: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum DirectAck {
    Accepted { via_courier: bool },
    Rejected,
    Deferred,
}

// Only direct pushes exchange this detail. A storage response is never
// a direct acceptance and no public history acknowledgement carries it.
#[derive(Serialize, Deserialize)]
struct Delivery {
    #[serde(flatten)]
    receipt: Receipt,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    via_courier: bool,
}

impl Delivery {
    fn reply(result: DirectAck) -> Self {
        let ack = match result {
            DirectAck::Accepted { .. } => Ack::ACCEPTED,
            DirectAck::Rejected => Ack::Rejected {
                reason: "Invalid direct message.".into(),
            },
            DirectAck::Deferred => replaced(),
        };
        let code = (!matches!(ack, Ack::Accepted { .. })).then_some(Code::Refused);
        Self {
            receipt: Receipt { ack, code },
            via_courier: matches!(result, DirectAck::Accepted { via_courier: true }),
        }
    }
}

impl Feed {
    pub fn enable_direct(&mut self) {
        self.direct.get_or_insert_default();
    }

    /// New posts also revisit interrupted pushes. Explicit retry/unblock,
    /// new controls and peer readiness rewind even explicit refusals.
    pub fn wake_direct(&self, rescan: bool) {
        if rescan {
            self.wake_copies();
        }
        if let Some(updates) = &self.direct {
            updates.send_modify(|epoch| *epoch += u64::from(rescan));
        }
    }
}

pub(super) type Work = mpsc::Receiver<(Wire, SendStream)>;
pub(super) struct Lane {
    incoming: mpsc::Sender<(Wire, SendStream)>,
    updates: watch::Receiver<u64>,
    peer_ready: watch::Sender<bool>,
    busy: AtomicBool,
    probe: Notify,
}

impl Lane {
    pub(super) fn subscribe(updates: &watch::Sender<u64>) -> (Self, Work) {
        let (incoming, work) = mpsc::channel(1);
        (
            Self {
                incoming,
                updates: updates.subscribe(),
                peer_ready: watch::Sender::default(),
                busy: AtomicBool::default(),
                probe: Notify::new(),
            },
            work,
        )
    }

    // Process probes even when quota has parked the reverse direction.
    // A remote wake can rewind this link but never echoes another probe.
    pub(super) async fn enqueue(&self, request: Request, mut stream: SendStream) {
        let reply = match request {
            Request::Probe { direct_sync: true } => {
                self.peer_ready.send_replace(true);
                Reply::Direct { direct_ready: true }
            }
            Request::Post { direct_text }
                if *self.peer_ready.borrow() && direct_text.0.len() <= MAX_WIRE * 2 =>
            {
                if let Some(wire) = decode_hex(&direct_text.0) {
                    let Err(error) = self.incoming.try_send((wire.into(), stream)) else {
                        return;
                    };
                    stream = error.into_inner().1;
                    self.busy.store(true, Ordering::Relaxed);
                    Reply::deferred(Code::Refused, "direct queue full")
                } else {
                    rejected()
                }
            }
            _ => rejected(),
        };
        let _ = transport::respond(&mut stream, &reply).await;
    }
}

impl Link {
    pub(super) async fn sync_direct(&self, work: Option<Work>) {
        if let Some((lane, work)) = self.direct.as_ref().zip(work) {
            let (ready, negotiated) = watch::channel(None);
            tokio::join!(
                self.read_direct(lane, work),
                self.probe_direct(lane, ready),
                self.write_direct(lane, negotiated)
            );
        }
    }

    async fn read_direct(&self, lane: &Lane, mut work: Work) {
        while let Some((wire, mut stream)) = work.recv().await {
            // Only an actual queue refusal requests a new readiness probe.
            // Reading a message in the UI never sets this flag.
            if lane.busy.swap(false, Ordering::Relaxed) {
                lane.probe.notify_one();
            }
            // One bounded packet waits here. Recheck authority on wake.
            let reply = loop {
                match self
                    .ask(|tx| Action::Direct(Direct::Receive(wire.clone(), tx)))
                    .await
                {
                    Ok(Ok(ack)) => break Delivery::reply(ack),
                    Ok(Err(mut capacity)) => {
                        if capacity.changed().await.is_err() {
                            break Delivery::reply(DirectAck::Deferred);
                        }
                    }
                    Err(_) => break Delivery::reply(DirectAck::Deferred),
                }
            };
            let _ = transport::respond(&mut stream, &reply).await;
        }
    }

    // The peer may have declined work before seeing the same authority.
    // Announce convergence even with no outgoing messages, independently
    // of a push waiting on that peer's unread limit.
    async fn probe_direct(&self, lane: &Lane, ready: watch::Sender<Option<u64>>) {
        let mut controls = self.controls_sent.subscribe();
        let mut updates = lane.updates.clone();
        controls.mark_changed();
        loop {
            tokio::select! {
                result = controls.changed() => if result.is_err() { return; },
                _ = lane.probe.notified() => {}
                result = updates.changed(), if ready.borrow().is_none() => {
                    if result.is_err() { return; }
                }
            }
            let Some(sent) = *controls.borrow_and_update() else {
                continue;
            };
            if sent.revision != self.safe.tail.borrow().revision {
                continue;
            }
            updates.borrow_and_update();
            let probe = Request::Probe { direct_sync: true };
            match query(&self.connection, &probe).await {
                Ok(Reply::Direct { direct_ready: true }) => {
                    ready.send_replace(Some(sent.revision));
                }
                Ok(Reply::Receipt(r)) if r.outcome() == Code::Unsupported => {
                    ready.send_replace(None);
                    return;
                }
                _ => {
                    ready.send_replace(None);
                }
            }
        }
    }

    async fn write_direct(&self, lane: &Lane, mut negotiated: watch::Receiver<Option<u64>>) {
        let mut updates = lane.updates.clone();
        let mut peer = lane.peer_ready.subscribe();
        let mut scan = Scan::default();
        let mut revision = None;
        loop {
            let publish = tokio::select! {
                result = negotiated.changed() => {if result.is_err() {return;} false},
                result = peer.changed() => {if result.is_err() {return;} false},
                result = updates.changed() => {if result.is_err() {return;} true},
            };
            let Some(sent) = *negotiated.borrow() else {
                continue;
            };
            let independent =
                publish || updates.has_changed().unwrap_or(false) || revision != Some(sent);
            revision = Some(sent);
            scan.wake(*updates.borrow_and_update(), !publish, independent);
            let current =
                || *negotiated.borrow() == Some(sent) && sent == self.safe.tail.borrow().revision;
            let mut accepted = false;
            while current() {
                let Ok(push) = self
                    .ask(|tx| Action::Direct(Direct::Next(scan.cursor(), tx)))
                    .await
                else {
                    return;
                };
                let Some(push) = push else {
                    if current()
                        && !updates.has_changed().unwrap_or(true)
                        && !negotiated.has_changed().unwrap_or(true)
                        && !peer.has_changed().unwrap_or(true)
                        && scan.recover(accepted)
                    {
                        lane.probe.notify_one();
                    }
                    break;
                };
                if !current() {
                    break;
                }
                let request = Request::Post {
                    direct_text: Encoded(hex::encode(&*push.wire)),
                };
                let result =
                    transport::private_query::<Packet<Delivery>>(&self.connection, &request).await;
                drop(request);
                drop(push.wire);
                scan.finish(push.next, result.is_err());
                match result {
                    Ok(Packet(Delivery {
                        receipt:
                            Receipt {
                                ack: Ack::Accepted { .. },
                                code: None,
                            },
                        via_courier,
                    })) => {
                        accepted = true;
                        if self
                            .emit(Action::Direct(Direct::Accepted {
                                event: push.event,
                                via_courier,
                            }))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Ok(_) => continue,
                    Err(_) if self.connection.close_reason().is_some() => return,
                    Err(_) => continue,
                }
            }
        }
    }
}
