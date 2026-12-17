//! Separate from direct pushes: a parked writer on this lane cannot
//! prevent the same courier serving another writer or the public lanes.
use super::*;
use crate::courier::MAX_RECORD;
use lalia_core::roster::direct::{MAX_WIRE, delivery::Scan};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::{
    sync::Notify,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Request {
    Probe { courier_sync: bool },
    Deposit { courier_deposit: String },
    Offer { courier_offer: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Stored,
    Full,
    Taken,
    Park,
    Refused,
    Later,
}

pub struct Parcel {
    pub ticket: Vec<u8>,
    pub body: Vec<u8>,
}

impl Parcel {
    fn decode(text: &str) -> Option<Self> {
        if text.len() > 2 * (2 + MAX_RECORD + MAX_WIRE + 30) {
            return None;
        }
        let bytes = decode_hex(text)?;
        let (len, payload) = bytes.split_first_chunk::<2>()?;
        let len = usize::from(u16::from_be_bytes(*len));
        if !(1..=MAX_RECORD).contains(&len) {
            return None;
        }
        let (ticket, body) = payload.split_at_checked(len)?;
        if body.is_empty() || body.len() > MAX_WIRE + 30 {
            return None;
        }
        Some(Self {
            ticket: ticket.to_vec(),
            body: body.to_vec(),
        })
    }

    fn encode(self) -> Option<String> {
        let len = u16::try_from(self.ticket.len()).ok()?.to_be_bytes();
        Some(hex::encode(
            [len.as_slice(), &self.ticket, &self.body].concat(),
        ))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Job {
    Deposit {
        position: usize,
        ticket: Id,
    },
    Offer {
        position: usize,
        sender: Id,
        ticket: Id,
    },
}

pub enum Courier {
    Next {
        offer: usize,
        deposit: usize,
        storing: bool,
        parked: Arc<BTreeSet<Id>>,
        answer: oneshot::Sender<Option<(Job, Parcel)>>,
    },
    Receive {
        deposit: bool,
        parcel: Parcel,
        // The driver retains only a weak subscription for a parked sender.
        ready: Weak<Notify>,
        answer: oneshot::Sender<Response>,
    },
    Result(Job, Response),
}

#[derive(Clone, Copy, Default)]
pub(super) struct Signal {
    storing: bool,
    epoch: u64,
    advertise: u64,
}

impl Feed {
    pub fn enable_couriers(&mut self, storing: bool) {
        self.couriers.get_or_insert_default().send_modify(|state| {
            state.storing = storing;
            state.advertise += 1;
            state.epoch += 1;
        });
    }

    pub fn wake_couriers(&self, rewind: bool) {
        if let Some(updates) = &self.couriers {
            updates.send_modify(|state| state.epoch += u64::from(rewind));
        }
    }

    /// Newly offline readers can make another plan eligible. Only the
    /// courier itself can signal that a previously deferred job is ready.
    pub fn courier_routes_changed(&self) {
        self.wake_couriers(false);
    }
}

type Incoming = (bool, Parcel, SendStream);
pub(super) type Work = mpsc::Receiver<Incoming>;

// Readiness names no accounts. A peer can repeatedly signal capacity
// then immediately park the same writer. Retain one pending rewind so
// an unrelated signal cannot strand the writer that really became ready.
#[derive(Default)]
struct Rewinds {
    next: Option<Instant>,
    pending: bool,
}

impl Rewinds {
    fn request(&mut self, now: Instant) -> bool {
        self.pending = self.next.is_some_and(|next| next > now);
        if self.pending {
            return false;
        }
        self.next = Some(now + Duration::from_millis(lalia_core::roster::direct::inbox::BATCH));
        true
    }

    async fn due(&self) {
        if let Some(next) = self.next.filter(|_| self.pending) {
            tokio::time::sleep_until(next).await;
        } else {
            std::future::pending().await
        }
    }
}

pub(super) struct Lane {
    incoming: mpsc::Sender<Incoming>,
    updates: watch::Receiver<Signal>,
    peer: watch::Sender<Option<bool>>,
    probe: Arc<Notify>,
    busy: AtomicBool,
}

impl Lane {
    pub(super) fn subscribe(updates: &watch::Sender<Signal>) -> (Self, Work) {
        let (incoming, work) = mpsc::channel(1);
        (
            Self {
                incoming,
                updates: updates.subscribe(),
                peer: watch::Sender::default(),
                probe: Arc::default(),
                busy: AtomicBool::default(),
            },
            work,
        )
    }

    pub(super) async fn enqueue(&self, request: Request, mut stream: SendStream, current: bool) {
        let reply = match request {
            Request::Probe { courier_sync } => {
                self.peer.send_replace(Some(courier_sync));
                Reply::CourierReady {
                    courier_ready: self.updates.borrow().storing,
                }
            }
            Request::Deposit {
                courier_deposit: ref text,
            }
            | Request::Offer {
                courier_offer: ref text,
            } if current && self.peer.borrow().is_some() => {
                let deposit = matches!(request, Request::Deposit { .. });
                if let Some(parcel) = Parcel::decode(text) {
                    let Err(error) = self.incoming.try_send((deposit, parcel, stream)) else {
                        return;
                    };
                    stream = error.into_inner().2;
                    self.busy.store(true, Ordering::Relaxed);
                    Reply::Courier {
                        courier: Response::Later,
                    }
                } else {
                    Reply::Courier {
                        courier: Response::Refused,
                    }
                }
            }
            _ => Reply::Courier {
                courier: Response::Later,
            },
        };
        let _ = transport::respond(&mut stream, &reply).await;
    }
}

impl Link {
    pub(super) async fn sync_couriers(&self, work: Option<Work>) {
        if let Some((lane, work)) = self.couriers.as_ref().zip(work) {
            let (ready, negotiated) = watch::channel(None);
            tokio::join!(
                self.read_couriers(lane, work),
                self.probe_couriers(lane, ready),
                self.write_couriers(lane, negotiated)
            );
        }
    }

    async fn read_couriers(&self, lane: &Lane, mut work: Work) {
        while let Some((deposit, parcel, mut stream)) = work.recv().await {
            if lane.busy.swap(false, Ordering::Relaxed) {
                lane.probe.notify_one();
            }
            let courier = self
                .ask(|answer| {
                    Action::Courier(Courier::Receive {
                        deposit,
                        parcel,
                        ready: Arc::downgrade(&lane.probe),
                        answer,
                    })
                })
                .await
                .unwrap_or(Response::Later);
            let _ = transport::respond(&mut stream, &Reply::Courier { courier }).await;
        }
    }

    async fn probe_couriers(&self, lane: &Lane, ready: watch::Sender<Option<u64>>) {
        let mut controls = self.controls_sent.subscribe();
        let mut updates = lane.updates.clone();
        let mut advertised = None;
        controls.mark_changed();
        loop {
            tokio::select! {
                result = controls.changed() => if result.is_err() { return; },
                _ = lane.probe.notified() => {}
                result = updates.changed() => {
                    if result.is_err() { return; }
                    if ready.borrow().is_some() && advertised == Some(updates.borrow().advertise) {
                        continue;
                    }
                }
            }
            let Some(sent) = *controls.borrow_and_update() else {
                continue;
            };
            if sent.revision != self.safe.tail.borrow().revision {
                continue;
            }
            let state = *updates.borrow_and_update();
            advertised = Some(state.advertise);
            let probe = Request::Probe {
                courier_sync: state.storing,
            };
            let observed = lane.peer.subscribe();
            match query(&self.connection, &probe).await {
                Ok(Reply::CourierReady { courier_ready }) => {
                    // A concurrent incoming advertisement takes precedence.
                    lane.peer.send_if_modified(|peer| {
                        if observed.has_changed().unwrap_or(true) {
                            return false;
                        }
                        *peer = Some(courier_ready);
                        true
                    });
                    ready.send_replace(Some(sent.revision));
                }
                Ok(Reply::Receipt(r)) if r.outcome() == Code::Unsupported => return,
                _ => {
                    ready.send_replace(None);
                }
            }
        }
    }

    async fn write_couriers(&self, lane: &Lane, mut negotiated: watch::Receiver<Option<u64>>) {
        let mut updates = lane.updates.clone();
        let mut peer = lane.peer.subscribe();
        let mut scans = [Scan::default(), Scan::default()];
        let mut parked = Arc::new(BTreeSet::new());
        let mut revision = None;
        let mut rewinds = Rewinds::default();
        loop {
            let publish = tokio::select! {
                result = negotiated.changed() => {if result.is_err() {return} false},
                result = peer.changed() => {if result.is_err() {return} false},
                result = updates.changed() => {if result.is_err() {return} true},
                _ = rewinds.due() => false,
            };
            let ready = !publish
                || negotiated.has_changed().unwrap_or(false)
                || peer.has_changed().unwrap_or(false);
            let Some(sent) = *negotiated.borrow_and_update() else {
                rewinds.pending = false;
                continue;
            };
            let Some(storing) = *peer.borrow_and_update() else {
                continue;
            };
            let signal = *updates.borrow_and_update();
            let rewind = revision != Some((sent, signal.epoch));
            revision = Some((sent, signal.epoch));
            if rewind {
                rewinds = Rewinds::default();
            }
            let resume = rewind || (ready && rewinds.request(Instant::now()));
            if resume {
                // Even a non-rewind Scan::wake would back up to an
                // interrupted transfer. Appends and route changes only
                // extend this pass; recovery goes through readiness too.
                for scan in &mut scans {
                    scan.wake(signal.epoch, true, rewind);
                }
                rewinds.pending = false;
                Arc::make_mut(&mut parked).clear();
            }
            let current = || {
                *negotiated.borrow() == Some(sent)
                    && sent == self.safe.tail.borrow().revision
                    && !peer.has_changed().unwrap_or(true)
                    && !negotiated.has_changed().unwrap_or(true)
                    && !updates.has_changed().unwrap_or(true)
            };
            let mut accepted = [false; 2];
            while current() {
                let Ok(next) = self
                    .ask(|answer| {
                        Action::Courier(Courier::Next {
                            offer: scans[0].cursor(),
                            deposit: scans[1].cursor(),
                            storing,
                            parked: parked.clone(),
                            answer,
                        })
                    })
                    .await
                else {
                    return;
                };
                let Some((job, parcel)) = next else {
                    if !current() {
                        break;
                    }
                    let a = scans[0].recover(accepted[0]);
                    let b = scans[1].recover(accepted[1]);
                    if a || b {
                        lane.probe.notify_one();
                    }
                    break;
                };
                if !current() {
                    break;
                }
                let Some(text) = parcel.encode() else { return };
                let (index, position, request) = match job {
                    Job::Deposit { position, .. } => (
                        1,
                        position,
                        Request::Deposit {
                            courier_deposit: text,
                        },
                    ),
                    Job::Offer { position, .. } => (
                        0,
                        position,
                        Request::Offer {
                            courier_offer: text,
                        },
                    ),
                };
                let result = query(&self.connection, &request).await;
                scans[index].finish(position + 1, result.is_err());
                let Ok(Reply::Courier { courier }) = result else {
                    continue;
                };
                match (job, courier) {
                    (Job::Offer { sender, .. }, Response::Park) => {
                        Arc::make_mut(&mut parked).insert(sender);
                        continue;
                    }
                    (Job::Offer { .. }, Response::Taken) => {
                        accepted[index] = true;
                        rewinds.next = rewinds.pending.then(Instant::now);
                    }
                    (Job::Deposit { .. }, Response::Stored) => accepted[index] = true,
                    (_, Response::Refused) | (Job::Deposit { .. }, Response::Full) => {}
                    _ => continue,
                }
                if self
                    .emit(Action::Courier(Courier::Result(job, courier)))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn repeated_peer_probes_coalesce_without_losing_a_second_writers_wake() {
        let mut rewinds = Rewinds::default();
        let start = Instant::now();
        assert!(rewinds.request(start));
        for _ in 0..1000 {
            assert!(!rewinds.request(Instant::now()));
        }
        tokio::time::advance(Duration::from_millis(29_999)).await;
        assert!(!rewinds.request(Instant::now()));
        rewinds.due().await;
        assert_eq!(Instant::now() - start, Duration::from_secs(30));
        assert!(rewinds.request(Instant::now()));
        assert!(!rewinds.pending);
    }
}
