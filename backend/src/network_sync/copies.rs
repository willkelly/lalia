//! One request in each direction at a time, only after control exchange.
//! The driver checks both grants and chooses each address. The transport
//! cannot acknowledge a delivery or put an event on a public inventory.
use super::*;

// Hex, JSON tags and framing must fit one existing transport envelope.
pub const WIRE_PAGE: usize = (crate::MAX_ENVELOPE - 512) / 2;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Heads(Option<Id>, u64),
    Fetch(#[serde(with = "id")] Id),
    Deposit(String),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Heads(u64, #[serde(with = "ids")] Vec<Id>),
    Page(Vec<String>),
    Stored(#[serde(with = "id")] Id),
    Refused,
}

pub struct Offer {
    pub next: usize,
    pub address: Id,
    pub wire: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Placement {
    Stored,
    Refused,
    Interrupted,
}

pub enum Step {
    Serve(Request, oneshot::Sender<Response>),
    Start(Option<u64>, oneshot::Sender<Vec<Id>>),
    Select(Vec<Id>, oneshot::Sender<Vec<Id>>),
    Import(Id, Vec<Vec<u8>>, oneshot::Sender<(Option<Id>, bool)>),
    Next(usize, u64, oneshot::Sender<Option<Offer>>),
    Placed(Id, Placement),
}

pub(super) type Work = mpsc::Receiver<(Request, SendStream)>;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct Signal {
    capacity: u64,
    gaps: u64,
}

pub(super) struct Lane {
    incoming: mpsc::Sender<(Request, SendStream)>,
    changes: watch::Receiver<Signal>,
}

impl Feed {
    pub fn enable_copies(&mut self) {
        self.copies.get_or_insert_default();
    }

    pub fn wake_copies(&self) {
        if let Some(changes) = &self.copies {
            changes.send_modify(|_| {});
        }
    }

    pub fn copy_capacity_changed(&self) {
        if let Some(changes) = &self.copies {
            changes.send_modify(|signal| signal.capacity += 1);
        }
    }

    pub fn copy_gap_found(&self) {
        if let Some(changes) = &self.copies {
            changes.send_modify(|signal| signal.gaps += 1);
        }
    }
}

impl Lane {
    pub(super) fn subscribe(changes: &watch::Sender<Signal>) -> (Self, Work) {
        let (incoming, work) = mpsc::channel(1);
        (
            Self {
                incoming,
                changes: changes.subscribe(),
            },
            work,
        )
    }

    pub(super) fn enqueue(&self, request: Request, stream: SendStream) {
        let _ = self.incoming.try_send((request, stream));
    }
}

impl Link {
    pub(super) async fn sync_copies(&self, work: Option<Work>) {
        if let Some((lane, work)) = self.copies.as_ref().zip(work) {
            let (ready, reverse) = watch::channel(None);
            tokio::join!(
                self.serve_copies(work, ready),
                self.write_copies(lane.changes.clone(), reverse)
            );
        }
    }

    async fn serve_copies(&self, mut work: Work, ready: watch::Sender<Option<(u64, u64)>>) {
        while let Some((request, mut stream)) = work.recv().await {
            let revision = self.safe.tail.borrow().revision;
            let mut reply = Response::Refused;
            if self.check_controls().is_ok() {
                if let Request::Heads(None, epoch) = request {
                    let signal = (revision, epoch);
                    ready.send_if_modified(|seen| seen.replace(signal) != Some(signal));
                }
                if let Ok(response) = self
                    .ask(|tx| Action::Copies(Step::Serve(request, tx)))
                    .await
                    && self.safe.tail.borrow().revision == revision
                {
                    reply = response;
                }
            }
            let _ = transport::respond(&mut stream, &Reply::Copies { copy_reply: reply }).await;
        }
    }

    async fn write_copies(
        &self,
        mut changes: watch::Receiver<Signal>,
        mut reverse: watch::Receiver<Option<(u64, u64)>>,
    ) {
        let mut controls = self.controls_sent.subscribe();
        let mut discovered = None;
        controls.mark_changed();
        loop {
            tokio::select! {
                result = controls.changed() => if result.is_err() { return; },
                result = changes.changed() => if result.is_err() { return; },
                result = reverse.changed() => {
                    if result.is_err() { return; }
                }
            }
            let Some(sent) = *controls.borrow_and_update() else {
                continue;
            };
            let signal = *changes.borrow_and_update();
            let remote = reverse.borrow_and_update().map(|(_, capacity)| capacity);
            if self.check_controls().is_err() {
                continue;
            }
            // New local DMs and released reservations need only placement.
            let scope = (sent.revision, signal, remote);
            let credit = match discovered {
                Some((previous, credit)) if previous == scope => credit,
                _ => {
                    let Some(credit) = self
                        .discover_copies(sent.revision, signal.capacity, remote)
                        .await
                    else {
                        continue;
                    };
                    discovered = Some((scope, credit));
                    credit
                }
            };
            self.deposit_copies(sent.revision, credit).await;
        }
    }

    async fn copy_query(&self, revision: u64, copy_sync: Request) -> Option<Response> {
        if self.safe.tail.borrow().revision != revision {
            return None;
        }
        let Packet(Reply::Copies { copy_reply }) =
            transport::private_query(&self.connection, &super::Request::Copies { copy_sync })
                .await
                .ok()?
        else {
            return None;
        };
        (self.safe.tail.borrow().revision == revision).then_some(copy_reply)
    }

    async fn discover_copies(&self, revision: u64, epoch: u64, remote: Option<u64>) -> Option<u64> {
        let gaps = self
            .ask(|tx| Action::Copies(Step::Start(remote, tx)))
            .await
            .ok()?;
        let mut after = None;
        let mut missing = gaps;
        loop {
            let Response::Heads(credit, heads) = self
                .copy_query(revision, Request::Heads(after, epoch))
                .await?
            else {
                return None;
            };
            for &address in &heads {
                if after.is_some_and(|a| a >= address) {
                    return None;
                }
                after = Some(address);
            }
            let count = heads.len();
            let mut progress = false;
            if !heads.is_empty() {
                let selected = self
                    .ask(|tx| Action::Copies(Step::Select(heads, tx)))
                    .await
                    .ok()?;
                progress = selected.len() < count;
                missing.extend(selected);
            }
            missing.sort_unstable();
            missing.dedup();
            for start in missing.drain(..) {
                let mut address = start;
                loop {
                    let Some(Response::Page(page)) =
                        self.copy_query(revision, Request::Fetch(address)).await
                    else {
                        return None;
                    };
                    if page.is_empty() {
                        break;
                    }
                    if page.len() > PAGE {
                        return None;
                    }
                    let bytes = page
                        .iter()
                        .map(|s| decode_hex(s))
                        .collect::<Option<Vec<_>>>()?;
                    let (previous, changed) = self
                        .ask(|tx| Action::Copies(Step::Import(address, bytes, tx)))
                        .await
                        .ok()?;
                    progress |= changed;
                    let Some(previous) = previous else {
                        break;
                    };
                    address = previous;
                }
            }
            // An untrusted listing of invented addresses cannot keep us
            // walking pages without at least one independently verified pin.
            if count < PAGE {
                return Some(credit);
            }
            if !progress {
                return None;
            }
        }
    }

    async fn deposit_copies(&self, revision: u64, credit: u64) -> Option<()> {
        let mut cursor = 0;
        while self.safe.tail.borrow().revision == revision {
            let Some(offer) = self
                .ask(|tx| Action::Copies(Step::Next(cursor, credit, tx)))
                .await
                .ok()?
            else {
                break;
            };
            let result = match self
                .copy_query(revision, Request::Deposit(hex::encode(offer.wire)))
                .await
            {
                Some(Response::Stored(id)) if id == offer.address => Placement::Stored,
                Some(Response::Refused) => Placement::Refused,
                _ => Placement::Interrupted,
            };
            self.emit(Action::Copies(Step::Placed(offer.address, result)))
                .await
                .ok()?;
            if result != Placement::Stored {
                break;
            }
            cursor = offer.next;
        }
        Some(())
    }
}
