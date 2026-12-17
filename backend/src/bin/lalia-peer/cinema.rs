//! One watch stream in each direction, after the connection's boot exchange.
//! Neither a legacy peer nor a stalled watch reader can hold up chat.

use iroh::endpoint::{
    Connection, ReadError, ReadExactError, RecvStream, SendStream, VarInt, WriteError,
};
use lalia::{
    Ack, MAX_ENVELOPE, Peer,
    route::Boot,
    transport,
    watch::{Coordinator, Effects, Error, Message, Reset, StreamState},
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    future::{pending, poll_fn},
    pin::Pin,
    task::Poll,
    time::Instant,
};
use tokio::sync::{mpsc, oneshot};

const PREFACE: &[u8; 12] = b"lalia/watch\n";
const RETRY: &[u8; 12] = b"lalia/retry\n";
// A watch-only application code. Either direction can close first.
const ESCAPED: VarInt = VarInt::from_u32(0x57415443);

// Each frame can trigger a full client snapshot. Allow a burst of one
// second's worth of controls, then 50 frames/s, without a timer or backlog.
#[derive(Default)]
struct Budget {
    next_ms: u64,
}

impl Budget {
    const INTERVAL_MS: u64 = 20;
    const BURST: u8 = 50;

    fn admit(&mut self, now: u64) -> bool {
        // Include this frame in the burst. A single elapsed millisecond
        // is not enough to replenish a slot.
        let remaining = Self::INTERVAL_MS * u64::from(Self::BURST - 1);
        if self.next_ms.saturating_sub(now) > remaining {
            return false;
        }
        self.next_ms = self.next_ms.max(now).saturating_add(Self::INTERVAL_MS);
        true
    }
}

// A wire identifier, not display text. Older peers can still treat the
// whole acknowledgment as a transient deferral.
const RETRY_BUSY: &str = "watch_retry_busy";

// Charge at the probe, while the sender is waiting for an acknowledgement.
// Each accepted probe reserves a proposal, even if the headers of two
// consecutive attempts arrive out of order. Abandoned probes must neither
// accumulate unbounded credit nor block future retries.
#[derive(Default)]
struct Proposals {
    budget: Budget,
    reserved: u8,
}

impl Proposals {
    fn probe(&mut self, now: u64) -> Ack {
        if !self.budget.admit(now) {
            return Ack::Deferred {
                reason: RETRY_BUSY.into(),
            };
        }
        self.reserved = (self.reserved + 1).min(Budget::BURST);
        Ack::ACCEPTED
    }

    fn admit(&mut self, now: u64) -> bool {
        if self.reserved == 0 {
            return self.budget.admit(now);
        }
        self.reserved -= 1;
        true
    }
}

enum Incoming {
    Ready,
    Message(Message),
    Closed(Close),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Close {
    Failed,
    Escaped,
}

impl From<ReadExactError> for Close {
    fn from(error: ReadExactError) -> Self {
        match error {
            ReadExactError::ReadError(ReadError::Reset(ESCAPED)) => Self::Escaped,
            _ => Self::Failed,
        }
    }
}

impl From<WriteError> for Close {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Stopped(ESCAPED) => Self::Escaped,
            _ => Self::Failed,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Header {
    attempt: u64,
    responding_to: u64,
}

type Offer<S = RecvStream> = (Header, S);

async fn number(stream: &mut RecvStream) -> Result<u64, Close> {
    let mut bytes = [0; 8];
    stream.read_exact(&mut bytes).await?;
    Ok(u64::from_be_bytes(bytes))
}

impl Header {
    const INITIAL: Self = Self {
        attempt: 0,
        responding_to: 0,
    };

    async fn read(mut stream: RecvStream) -> Result<Offer, Close> {
        let mut marker = [0; PREFACE.len()];
        stream.read_exact(&mut marker).await?;
        if &marker == PREFACE {
            return Ok((Self::INITIAL, stream));
        }
        if &marker != RETRY {
            return Err(Close::Failed);
        }
        let attempt = number(&mut stream).await?;
        if attempt == 0 {
            return Err(Close::Failed);
        }
        let responding_to = number(&mut stream).await?;
        Ok((
            Self {
                attempt,
                responding_to,
            },
            stream,
        ))
    }

    async fn write(self, stream: &mut SendStream) -> Result<(), Close> {
        if self.attempt == 0 {
            stream.write_all(PREFACE).await?;
        } else {
            stream.write_all(RETRY).await?;
            stream.write_all(&self.attempt.to_be_bytes()).await?;
            stream.write_all(&self.responding_to.to_be_bytes()).await?;
        }
        Ok(())
    }
}

async fn read(stream: &mut RecvStream, events: &mpsc::Sender<Incoming>) -> Result<(), Close> {
    let mut bytes = vec![0; MAX_ENVELOPE];
    let mut next = Incoming::Ready;
    let start = Instant::now();
    let mut budget = Budget::default();
    while events.send(next).await.is_ok() {
        let mut header = [0; 4];
        stream.read_exact(&mut header).await?;
        let len = usize::try_from(u32::from_be_bytes(header)).map_err(|_| Close::Failed)?;
        if !budget.admit(start.elapsed().as_millis().try_into().unwrap_or(u64::MAX)) {
            return Err(Close::Failed);
        }
        let frame = bytes.get_mut(..len).ok_or(Close::Failed)?;
        stream.read_exact(frame).await?;
        next = Incoming::Message(serde_json::from_slice(frame).map_err(|_| Close::Failed)?);
    }
    Ok(())
}

async fn write(stream: &mut SendStream, mut queue: mpsc::Receiver<Message>) -> Result<(), Close> {
    let mut bytes = vec![0; MAX_ENVELOPE];
    while let Some(message) = queue.recv().await {
        let mut rest = bytes.as_mut_slice();
        serde_json::to_writer(&mut rest, &message).map_err(|_| Close::Failed)?;
        let len = MAX_ENVELOPE - rest.len();
        let header = u32::try_from(len).map_err(|_| Close::Failed)?.to_be_bytes();
        stream.write_all(&header).await?;
        stream.write_all(&bytes[..len]).await?;
    }
    Ok(())
}

enum Phase<S> {
    Waiting(u64, oneshot::Sender<Offer<S>>),
    Confirming,
    Ready,
}

pub(super) struct Channel<S> {
    // Dropping cancels both directions. Sending marks a deliberate escape.
    escape: oneshot::Sender<()>,
    queue: mpsc::Sender<Message>,
    // An attempt owns both queues. Dropping it fences even a Ready, frame or
    // close already queued by the old worker on this same connection.
    events: mpsc::Receiver<Incoming>,
    phase: Phase<S>,
}

struct Worker<S> {
    offer: oneshot::Receiver<Offer<S>>,
    events: mpsc::Sender<Incoming>,
    queue: mpsc::Receiver<Message>,
    exit: oneshot::Receiver<()>,
}

impl<S> Channel<S> {
    fn new(local: Header) -> (Self, Worker<S>) {
        let (deliver, offer) = oneshot::channel();
        let (events, incoming) = mpsc::channel(1);
        let (queue, rx) = mpsc::channel(2);
        let (escape, exit) = oneshot::channel();
        let channel = Self {
            escape,
            queue,
            events: incoming,
            phase: Phase::Waiting(local.responding_to, deliver),
        };
        let worker = Worker {
            offer,
            events,
            queue: rx,
            exit,
        };
        (channel, worker)
    }
}

// Keep the negotiation in the driver. The wire owns only stream I/O so
// independent streams can also be delivered deterministically in tests.
pub(super) trait Wire: Clone + Send + 'static {
    type Stream;
    fn open(&self, local: Header) -> Channel<Self::Stream>;
    fn probe(&self) -> impl Future<Output = std::io::Result<Ack>> + Send;
    fn write_proposal(&self, header: Header) -> impl Future<Output = Result<(), Close>> + Send;
    async fn accept(&self) -> Option<PendingHeader<Self::Stream>>;
}

impl Wire for Connection {
    type Stream = RecvStream;

    async fn probe(&self) -> std::io::Result<Ack> {
        transport::exchange(self, &Probe::WatchRetry).await
    }

    async fn write_proposal(&self, header: Header) -> Result<(), Close> {
        let mut stream = self.open_uni().await.map_err(|_| Close::Failed)?;
        header.write(&mut stream).await?;
        stream.finish().map_err(|_| Close::Failed)
    }

    async fn accept(&self) -> Option<PendingHeader<RecvStream>> {
        Some(Box::pin(Header::read(self.accept_uni().await.ok()?)))
    }

    fn open(&self, local: Header) -> Channel<RecvStream> {
        let connection = self.clone();
        let (
            channel,
            Worker {
                offer,
                events,
                queue,
                mut exit,
            },
        ) = Channel::new(local);
        tokio::spawn(async move {
            let mut outgoing = tokio::select! {
                biased;
                _ = &mut exit => return,
                result = connection.open_uni() => match result {
                    Ok(stream) => stream,
                    Err(_) => return,
                }
            };
            let stopped = outgoing.stopped();
            let mut incoming = None;
            let run = async {
                local.write(&mut outgoing).await?;
                let (peer, stream): Offer = offer.await.map_err(|_| Close::Failed)?;
                let stream = incoming.insert(stream);
                if local.attempt != 0 {
                    // Both proposers and responders write first. A late
                    // cancelled proposal alone cannot prove a live pair.
                    outgoing.write_all(&peer.attempt.to_be_bytes()).await?;
                    if number(stream).await? != local.attempt {
                        return Err(Close::Failed);
                    }
                }
                tokio::select! {
                    result = read(stream, &events) => result,
                    result = write(&mut outgoing, queue) => result,
                }
            };
            let result = tokio::select! {
                biased;
                signal = &mut exit => {
                    let code = if signal.is_ok() { ESCAPED } else { 0u32.into() };
                    let _ = outgoing.reset(code);
                    if let Some(stream) = &mut incoming {
                        let _ = stream.stop(code);
                    }
                    return;
                }
                stopped = stopped => Err(match stopped {
                    Ok(Some(ESCAPED)) => Close::Escaped,
                    _ => Close::Failed,
                }),
                result = run => result,
            };
            drop((incoming, outgoing));
            if let Err(reason) = result {
                let _ = events.send(Incoming::Closed(reason)).await;
            }
        });
        channel
    }
}

type PendingHeader<S> = Pin<Box<dyn Future<Output = Result<Offer<S>, Close>> + Send>>;
type Proposal = Pin<Box<dyn Future<Output = Error> + Send>>;

// A later stream can arrive while a valid header is still in flight.
// Keep two partial reads. Give a new arrival a chance to complete before
// retiring an older partial read: obsolete replies can arrive in bunches.
// read_exact is not cancel safe, so retain the futures across driver events.
struct Headers<S>(VecDeque<PendingHeader<S>>);

impl<S> Headers<S> {
    async fn next(&mut self) -> Result<Offer<S>, Close> {
        poll_fn(|cx| {
            for (i, header) in self.0.iter_mut().enumerate() {
                if let Poll::Ready(result) = header.as_mut().poll(cx) {
                    self.0.remove(i);
                    return Poll::Ready(result);
                }
            }
            if self.0.len() > 2 {
                self.0.pop_front();
            }
            Poll::Pending
        })
        .await
    }
}

// The route's one-way boot stream must stay exactly 16 bytes. Older peers
// explicitly reject unknown bidirectional envelopes, but never accept any
// further unidirectional streams after the initial watch preface.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(tag = "probe", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Probe {
    WatchRetry,
}

struct Link<W: Wire> {
    connection: W,
    retry_unsupported: bool,
    attempt: u64,
    peer: u64,
    // Proposals carry no frames. Keep local intent until an explicitly
    // addressed answer arrives, even when an older peer proposal crosses it.
    proposal: Option<Proposal>,
    // A retry may overtake the previous stream's reset on the wire.
    deferred: Option<u64>,
    headers: Headers<W::Stream>,
    proposals: Proposals,
}

impl<W: Wire> Link<W> {
    fn propose(&mut self) -> Option<()> {
        self.attempt = self.attempt.checked_add(1)?;
        let connection = self.connection.clone();
        let header = Header {
            attempt: self.attempt,
            responding_to: 0,
        };
        self.proposal = Some(Box::pin(async move {
            match connection.probe().await {
                Ok(Ack::Accepted { .. }) => {}
                Ok(Ack::Rejected { .. }) => return Error::Unsupported,
                Ok(Ack::Deferred { reason }) if reason == RETRY_BUSY => return Error::Busy,
                Ok(Ack::Deferred { .. }) | Err(_) => return Error::Disconnected,
            }
            if connection.write_proposal(header).await.is_ok() {
                // A successful write isn't a reply. Only an error here
                // should interrupt the outstanding request.
                return pending().await;
            }
            Error::Disconnected
        }));
        Some(())
    }

    fn answer(&self, responding_to: u64) -> Channel<W::Stream> {
        self.connection.open(Header {
            attempt: self.attempt,
            responding_to,
        })
    }
}

pub(super) struct Cinema<W: Wire = Connection> {
    coordinator: Coordinator,
    start: Instant,
    link: Option<Link<W>>,
    channel: Option<Channel<W::Stream>>,
}

impl<W: Wire> Cinema<W> {
    pub fn new(peer: Peer, boot: Boot) -> Self {
        Self {
            coordinator: Coordinator::new(peer, boot),
            start: Instant::now(),
            link: None,
            channel: None,
        }
    }

    fn now(&self) -> u64 {
        self.start
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }

    pub fn install(&mut self, connection: W) -> Effects {
        let previous = self.disconnect();
        self.channel = Some(connection.open(Header::INITIAL));
        self.link = Some(Link {
            connection,
            retry_unsupported: false,
            attempt: 0,
            peer: 0,
            proposal: None,
            deferred: None,
            headers: Headers(VecDeque::new()),
            proposals: Proposals::default(),
        });
        previous
    }

    pub fn probe(&mut self) -> Ack {
        let now = self.now();
        match &mut self.link {
            Some(link) => link.proposals.probe(now),
            None => Ack::Deferred {
                reason: "disconnected".into(),
            },
        }
    }

    pub fn disconnect(&mut self) -> Effects {
        self.link = None;
        self.interrupt()
    }

    fn interrupt(&mut self) -> Effects {
        self.channel = None;
        self.coordinator.disconnect(self.now())
    }

    fn stream(&self) -> StreamState {
        match &self.channel {
            None if self.link.as_ref().is_some_and(|l| l.proposal.is_some()) => {
                StreamState::Negotiating
            }
            None => StreamState::Offline,
            Some(c) if matches!(c.phase, Phase::Ready) => StreamState::Ready,
            Some(_) => StreamState::Negotiating,
        }
    }

    pub fn line(&mut self, bytes: &[u8]) -> Option<Effects> {
        // Reject oversized local metadata before it can create a room.
        // Reserve space for the session, endpoint IDs and protocol fields.
        if bytes.len() > MAX_ENVELOPE / 2 {
            let line: Value = serde_json::from_slice(bytes).ok()?;
            return (line["op"] == "watch").then(|| Effects {
                seq: line["seq"].as_u64(),
                error: Some(Error::InvalidCommand),
                ..Effects::default()
            });
        }
        let mut effect = self.coordinator.line(bytes, self.stream(), self.now())?;
        match effect.reset {
            Some(reset @ (Reset::Escape { .. } | Reset::Abandon | Reset::InvalidReply)) => {
                if let Some(link) = &mut self.link {
                    // A partial header might be the peer's next proposal.
                    // The attempt number will fence any late answer.
                    link.proposal = None;
                }
                if let Some(channel) = self.channel.take()
                    && matches!(reset, Reset::Escape { .. })
                {
                    let _ = channel.escape.send(());
                }
            }
            Some(Reset::Retry) => {
                // Without a route, ordinary local activity already wakes the dialer.
                if let Some(link) = &mut self.link {
                    if link.retry_unsupported {
                        effect.error = Some(Error::Unsupported);
                        effect.reset = None;
                    } else if link.propose().is_none() {
                        effect.error = Some(lalia_core::watch::WatchError::Exhausted.into());
                        effect.reset = None;
                    }
                }
            }
            None => {}
        }
        Some(effect)
    }

    // The only accept_uni after boot. The driver selects this alongside chat
    // and local input. Route replacement drops the acceptor and both queues
    // synchronously; no watch callback crosses the shared event mailbox.
    pub async fn next(&mut self) -> Option<Effects> {
        let Some(link) = &mut self.link else {
            return pending().await;
        };
        if self.channel.is_none()
            && let Some(id) = link.deferred.take()
        {
            return self.respond(id);
        }
        tokio::select! {
            biased;
            error = async { link.proposal.as_mut().unwrap().await }, if link.proposal.is_some() => {
                link.proposal = None;
                link.retry_unsupported = error == Error::Unsupported;
                let mut failed = self.interrupt();
                failed.error = Some(error);
                failed.retry_notice = true;
                Some(failed)
            }
            event = async { self.channel.as_mut().unwrap().events.recv().await }, if self.channel.is_some() => {
                self.receive(event.unwrap_or(Incoming::Closed(Close::Failed)))
            }
            result = link.headers.next() => {
                match result {
                    Ok(offer) => self.offer(offer),
                    Err(reason) if matches!(self.channel.as_ref()?.phase, Phase::Waiting(0, _)) => {
                        self.receive(Incoming::Closed(reason))
                    }
                    Err(_) => None,
                }
            }
            Some(header) = link.connection.accept() => {
                link.headers.0.push_back(header);
                None
            }
            // The chat session reports connection loss.
            else => pending().await,
        }
    }

    fn respond(&mut self, id: u64) -> Option<Effects> {
        let link = self.link.as_mut()?;
        if link.proposal.is_none() {
            link.attempt = link.attempt.checked_add(1)?;
        }
        self.channel = Some(link.answer(id));
        Some(Effects::default())
    }

    fn offer(&mut self, (peer, stream): Offer<W::Stream>) -> Option<Effects> {
        let now = self.now();
        let link = self.link.as_mut()?;
        let phase = self.channel.as_ref().map(|c| &c.phase);
        if peer.attempt == 0 {
            if !matches!(phase, Some(Phase::Waiting(0, _))) {
                return None;
            }
        } else if peer.responding_to == 0 {
            if peer.attempt <= link.peer || !link.proposals.admit(now) {
                return None;
            }
            link.peer = peer.attempt;
            if matches!(phase, Some(Phase::Ready | Phase::Confirming)) {
                link.deferred = Some(peer.attempt);
                return None;
            }
            return self.respond(peer.attempt);
        } else {
            if peer.responding_to != link.attempt || peer.attempt < link.peer {
                return None;
            }
            let paired = matches!(phase, Some(Phase::Waiting(id, _)) if *id == peer.attempt);
            if !paired {
                // A crossed proposal is provisional. A newer addressed
                // answer can supersede it without consuming our proposal.
                link.proposal.as_ref()?;
                self.channel = Some(link.answer(peer.attempt));
            }
            link.peer = peer.attempt;
            link.proposal = None;
        }
        let channel = self.channel.as_mut()?;
        if let Phase::Waiting(_, send) = std::mem::replace(&mut channel.phase, Phase::Confirming) {
            let _ = send.send((peer, stream));
        }
        None
    }

    fn receive(&mut self, incoming: Incoming) -> Option<Effects> {
        let channel = self.channel.as_mut()?;
        Some(match incoming {
            Incoming::Ready => {
                channel.phase = Phase::Ready;
                Effects::default()
            }
            Incoming::Message(message) => {
                let effect = self.coordinator.receive(message, self.now());
                if effect.silent {
                    return effect.send.and_then(|reply| self.send(reply));
                }
                if effect.reset == Some(Reset::InvalidReply) {
                    self.channel = None;
                }
                effect
            }
            Incoming::Closed(Close::Failed) => self.interrupt(),
            Incoming::Closed(Close::Escaped) => {
                self.channel = None;
                self.coordinator.peer_escaped(self.now())
            }
        })
    }

    pub fn send(&mut self, message: Message) -> Option<Effects> {
        if let Some(channel) = &self.channel {
            match channel.queue.try_send(message) {
                // If the worker exited, let its terminal event deliver
                // the actual reason (including an explicit peer escape).
                Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => return None,
                Err(mpsc::error::TrySendError::Full(_)) => {}
            }
        }
        // Losing even one frame invalidates ordered replay. Stop just watch.
        let mut failed = self.interrupt();
        failed.error.get_or_insert(Error::Disconnected);
        Some(failed)
    }

    pub fn decorate(&self, snapshot: &mut Value) {
        self.coordinator
            .decorate(snapshot, self.now(), self.stream());
        if self
            .link
            .as_ref()
            .is_some_and(|link| link.retry_unsupported)
        {
            snapshot["watch_can_retry"] = false.into();
            snapshot["watch_retry_error"] = Error::Unsupported.to_string().into();
        }
    }
}

#[cfg(test)]
#[path = "retry.rs"]
mod retry;

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use serde_json::json;

    // Keep the worker ends so the test controls the exact delivery order,
    // including callbacks queued before cancellation and sent afterwards.
    fn attempt(
        cinema: &mut Cinema,
    ) -> (
        mpsc::Sender<Incoming>,
        oneshot::Receiver<()>,
        mpsc::Receiver<Message>,
    ) {
        let (mut channel, worker) = Channel::new(Header::INITIAL);
        channel.phase = Phase::Confirming;
        cinema.channel = Some(channel);
        (worker.events, worker.exit, worker.queue)
    }

    #[hegel::test]
    fn late_callbacks_cannot_complete_or_interrupt_a_new_command(tc: TestCase) {
        let mut cinema = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        let mut retired = Vec::new();
        let steps = tc.draw(gs::vecs(gs::integers::<u8>()).min_size(2).max_size(30));
        for (i, step) in steps.into_iter().enumerate() {
            let (tx, _exit, _rx) = attempt(&mut cinema);
            if i != 0 {
                let old: &mpsc::Sender<Incoming> = &retired[usize::from(step) % i];
                let late = match step % 4 {
                    0 => Incoming::Ready,
                    1 => Incoming::Closed(Close::Failed),
                    2 => Incoming::Closed(Close::Escaped),
                    _ => Incoming::Message(Message::Reply {
                        id: 1,
                        result: Ok(None),
                    }),
                };
                assert!(old.try_send(late).is_err());
            }
            retired.push(tx.clone());
            tx.try_send(Incoming::Ready).unwrap();
            if step & 4 == 0 {
                let abandon = br#"{"op":"watch","action":{"op":"abandon"}}"#;
                assert_eq!(cinema.line(abandon).unwrap().reset, Some(Reset::Abandon));
            } else {
                let ready = cinema.channel.as_mut().unwrap().events.try_recv().unwrap();
                cinema.receive(ready).unwrap();
                let host = json!({"op":"watch","seq":i,"action":{"op":"host","chat":"#dev",
                    "media_id":"clip","title":"Clip","duration_ms":10}});
                let command = cinema.line(&serde_json::to_vec(&host).unwrap()).unwrap();
                assert!(command.send.is_some());
                tx.try_send(Incoming::Closed(Close::Failed)).unwrap();
                let done = if step & 8 == 0 {
                    cinema.disconnect()
                } else {
                    let event = cinema.channel.as_mut().unwrap().events.try_recv().unwrap();
                    cinema.receive(event).unwrap()
                };
                assert_eq!(done.seq, Some(u64::try_from(i).unwrap()));
                assert_eq!(done.error, Some(Error::Disconnected));
                assert!(cinema.disconnect().seq.is_none());
            }
            assert!(tx.is_closed());
            assert_eq!(cinema.stream(), StreamState::Offline);
        }
    }

    #[test]
    fn retry_budget_defers_at_the_probe_and_honours_accepted_probes() {
        let mut proposals = Proposals::default();
        for _ in 0..50 {
            assert_eq!(proposals.probe(100), Ack::ACCEPTED);
        }
        assert_eq!(
            json!(proposals.probe(119)),
            json!({"result":"deferred","reason":"watch_retry_busy"})
        );
        for _ in 0..50 {
            assert!(proposals.admit(119));
        }
        assert!(!proposals.admit(119));
        assert_eq!(proposals.probe(120), Ack::ACCEPTED);
        assert!(proposals.admit(120));
        assert!(!proposals.admit(120));
    }

    #[hegel::test]
    fn retry_admission_matches_a_refilling_bucket_and_bounded_tickets(tc: TestCase) {
        // Measure available credit in milliseconds, not the scheduler's
        // next timestamp. Idle time at capacity buys no fractional slot.
        let mut credit = 1000;
        let mut tickets = 0;
        let mut now = u64::from(tc.draw(gs::integers::<u32>()));
        let mut proposals = Proposals::default();
        let bursts = gs::tuples!(
            gs::sampled_from(&[0u64, 1, 19, 20, 21, 39, 40, 41, 999, 1000, 1001]),
            gs::booleans(),
            gs::sampled_from(&[1, 2, 3, 49, 50, 51])
        );
        let trace = tc.draw(gs::vecs(bursts).min_size(4).max_size(24));
        // Abandon a full burst of probes, then drain even unused tickets
        // and unreserved capacity so excess credit becomes observable.
        for (elapsed, probe, count) in [(0, true, 51), (20, true, 1)]
            .into_iter()
            .chain(trace)
            .chain([(0, false, 101)])
        {
            now += elapsed;
            credit = (credit + elapsed).min(1000);
            for _ in 0..count {
                let paid = !probe && tickets > 0;
                let allowed = paid || credit >= 20;
                if paid {
                    tickets -= 1;
                } else if allowed {
                    credit -= 20;
                    if probe {
                        tickets = (tickets + 1).min(50);
                    }
                }
                if probe {
                    let expected = if allowed {
                        Ack::ACCEPTED
                    } else {
                        Ack::Deferred {
                            reason: "watch_retry_busy".into(),
                        }
                    };
                    assert_eq!(proposals.probe(now), expected);
                } else {
                    assert_eq!(proposals.admit(now), allowed);
                }
            }
        }
    }

    #[test]
    fn watch_frame_budget_bounds_bursts_and_recovers_without_a_timer() {
        let mut budget = Budget::default();
        for _ in 0..50 {
            assert!(budget.admit(100));
        }
        assert!(!budget.admit(100));
        assert!(budget.admit(120));
        assert!(!budget.admit(120));
        assert!(budget.admit(10_000));
    }

    #[test]
    fn abandon_drops_only_the_negotiating_stream_and_ignores_a_late_preface() {
        let mut cinema = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        let (_events, mut exit, _rx) = attempt(&mut cinema);
        let mut snapshot = json!({"online":true});
        cinema.decorate(&mut snapshot);
        assert_eq!(snapshot["watch_stream"], "negotiating");
        let abandon = br#"{"op":"watch","seq":3,"action":{"op":"abandon"}}"#;
        let done = cinema.line(abandon).unwrap();
        assert_eq!(done.seq, Some(3));
        assert_eq!(done.reset, Some(Reset::Abandon));
        assert_eq!(exit.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        assert!(cinema.receive(Incoming::Ready).is_none());
        cinema.decorate(&mut snapshot);
        assert_eq!(snapshot["watch_stream"], "offline");
        assert_eq!(snapshot["watch_can_retry"], true);
        assert_eq!(snapshot["online"], true);
        assert_eq!(cinema.line(abandon).unwrap().error, Some(Error::Busy));
    }

    #[test]
    fn impossible_success_drops_only_watch_and_completes_the_offer_once() {
        let mut cinema = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        let (events, mut exit, _rx) = attempt(&mut cinema);
        cinema.receive(Incoming::Ready).unwrap();
        let host = br##"{"op":"watch","seq":7,"action":{"op":"host","chat":"#dev","media_id":"clip","title":"Clip","duration_ms":10}}"##;
        let Message::Request { id, .. } = cinema.line(host).unwrap().send.unwrap() else {
            unreachable!()
        };
        let done = cinema
            .receive(Incoming::Message(Message::Reply {
                id,
                result: Ok(Some(1)),
            }))
            .unwrap();
        assert_eq!(
            (done.seq, done.error),
            (Some(7), Some(Error::StaleResponse))
        );
        assert!(events.is_closed());
        assert_eq!(exit.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        assert!(cinema.receive(Incoming::Closed(Close::Failed)).is_none());
        let mut snapshot = json!({"online":true});
        cinema.decorate(&mut snapshot);
        assert_eq!(snapshot["online"], true);
        assert_eq!(snapshot["watch_stream"], "offline");
        assert_eq!(snapshot["watch_can_retry"], true);
        assert!(snapshot["watch"].is_null());
    }

    #[test]
    fn escape_signals_without_waiting_for_a_watch_writer_or_peer() {
        let mut cinema = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        let (_events, mut exit, _rx) = attempt(&mut cinema);
        cinema.receive(Incoming::Ready).unwrap();
        let host = br##"{"op":"watch","seq":1,"action":{"op":"host","chat":"#dev","media_id":"clip","title":"Clip","duration_ms":10}}"##;
        let request = cinema.line(host).unwrap().send.unwrap();
        assert!(cinema.send(request).is_none());
        let mut snapshot = json!({});
        cinema.decorate(&mut snapshot);
        let action = json!({"op":"watch","seq":2,"session":snapshot["watch"]["session"],"action":{"op":"escape"}});
        let done = cinema.line(&serde_json::to_vec(&action).unwrap()).unwrap();
        assert_eq!(
            done.reset,
            Some(Reset::Escape {
                interrupted: Some(1)
            })
        );
        assert!(exit.try_recv().is_ok());
        assert_eq!(cinema.stream(), StreamState::Offline);
        assert_eq!(Close::from(WriteError::Stopped(ESCAPED)), Close::Escaped);
        assert_eq!(
            Close::from(ReadExactError::ReadError(ReadError::Reset(ESCAPED))),
            Close::Escaped
        );
        assert_eq!(Close::from(WriteError::Stopped(0u32.into())), Close::Failed);
    }

    #[tokio::test]
    async fn queued_escape_finishes_a_command_that_raced_worker_shutdown() {
        let mut cinema = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        let (tx, _exit, rx) = attempt(&mut cinema);
        cinema.receive(Incoming::Ready).unwrap();
        drop(rx);
        tx.try_send(Incoming::Closed(Close::Escaped)).unwrap();
        let host = br##"{"op":"watch","seq":9,"action":{"op":"host","chat":"#dev","media_id":"clip","title":"Clip","duration_ms":10}}"##;
        let request = cinema.line(host).unwrap().send.unwrap();
        assert!(cinema.send(request).is_none());
        let event = cinema.channel.as_mut().unwrap().events.try_recv().unwrap();
        let done = cinema.receive(event).unwrap();
        assert_eq!(done.seq, Some(9));
        assert_eq!(done.error, Some(Error::Disconnected));
        let mut snapshot = json!({});
        cinema.decorate(&mut snapshot);
        assert_eq!(snapshot["watch"]["reason"], "peer_escaped");
        assert!(cinema.disconnect().seq.is_none());
    }

    #[tokio::test]
    async fn retry_during_the_new_preface_cannot_close_the_replacement_route() {
        let mut cinema = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        let mut snapshot = json!({});
        cinema.decorate(&mut snapshot);
        assert!(snapshot["watch"].is_null());
        assert_eq!(snapshot["watch_can_retry"], true);
        let retry = br#"{"op":"watch","seq":1,"action":{"op":"retry"}}"#;
        assert_eq!(cinema.line(retry).unwrap().reset, Some(Reset::Retry));
        let _worker = attempt(&mut cinema);
        cinema.decorate(&mut snapshot);
        assert_eq!(snapshot["watch_available"], false);
        assert_eq!(snapshot["watch_can_retry"], false);
        let again = cinema
            .line(br#"{"op":"watch","seq":2,"action":{"op":"retry"}}"#)
            .unwrap();
        assert_eq!(again.seq, Some(2));
        assert_eq!(again.error, Some(Error::Busy));
        assert!(again.reset.is_none());
        cinema.receive(Incoming::Ready).unwrap();
        cinema.decorate(&mut snapshot);
        assert_eq!(snapshot["watch_available"], true);
        assert_eq!(snapshot["watch_can_retry"], false);
    }

    #[tokio::test]
    async fn watch_failure_needs_an_explicit_retry_and_bad_frames_do_not_publish() {
        let mut cinema = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        let (_events, _exit, mut rx) = attempt(&mut cinema);
        cinema.receive(Incoming::Ready).unwrap();
        let retry = br#"{"op":"watch","seq":1,"action":{"op":"retry"}}"#;
        assert_eq!(cinema.line(retry).unwrap().error, Some(Error::Busy));
        let future = json!({"request":{"id":2,"request":{"future":{}}}});
        let incoming = Incoming::Message(serde_json::from_value(future).unwrap());
        assert!(cinema.receive(incoming).is_none());
        assert_eq!(
            json!(rx.try_recv().unwrap()),
            json!({"reply":{"id":2,"result":{"err":"unsupported"}}})
        );
        let failed = cinema.receive(Incoming::Closed(Close::Failed)).unwrap();
        assert!(failed.reset.is_none());
        assert_eq!(cinema.stream(), StreamState::Offline);
        let effect = cinema.line(retry).unwrap();
        assert_eq!(effect.seq, Some(1));
        assert_eq!(effect.reset, Some(Reset::Retry));
        assert!(effect.send.is_none() && effect.error.is_none());
        assert!(cinema.receive(Incoming::Ready).is_none());
        assert_eq!(cinema.stream(), StreamState::Offline);
    }
}
