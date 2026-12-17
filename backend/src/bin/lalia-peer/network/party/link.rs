//! One ordered stream each way on the authenticated full link, after boot.
//! A legacy peer sees only the preface. Chat owns the bidirectional streams.

use iroh::{
    EndpointId,
    endpoint::{Connection, SendStream},
};
use lalia_core::watch::Anchor;
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::{Notify, mpsc},
    task::JoinHandle,
    time,
};

const PREFACE: &[u8] = b"lalia/general/watch\0";
const QUEUE: usize = 32;
pub(super) const MAX_FRAME: usize = 32 * 1024;

pub(super) struct Event {
    pub endpoint: EndpointId,
    pub connection: usize,
    pub kind: Kind,
}

pub(super) enum Kind {
    Ready(Anchor),
    Clock(Anchor),
    Message(Vec<u8>),
    Reset,
    Closed,
}

enum Outgoing {
    Sample,
    Reply(u64, u64),
    Message(Vec<u8>),
}

#[derive(Default)]
struct Outbox {
    ready: OnceLock<mpsc::Sender<Outgoing>>,
    overflow: Notify,
}

pub(super) struct Link {
    outbox: Arc<Outbox>,
    task: JoinHandle<()>,
    closing: bool,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Link {
    pub(super) fn closing(&self) -> bool {
        self.closing
    }

    pub(super) fn reset(&mut self) {
        self.closing = true;
        self.outbox.overflow.notify_one();
    }

    fn enqueue(&mut self, frame: Outgoing) -> bool {
        if self.closing {
            return false;
        }
        let Some(queue) = self.outbox.ready.get() else {
            return false;
        };
        if queue.try_send(frame).is_err() {
            self.reset();
            return false;
        }
        true
    }

    pub(super) fn send(&mut self, bytes: Vec<u8>) -> bool {
        bytes.len() <= MAX_FRAME && self.enqueue(Outgoing::Message(bytes))
    }

    pub(super) fn sample(&mut self) -> bool {
        self.enqueue(Outgoing::Sample)
    }
}

struct EventSink {
    events: mpsc::Sender<Event>,
    endpoint: EndpointId,
    connection: usize,
}

const BURST: Duration = Duration::from_secs(1);
const COST: Duration = Duration::from_millis(20);

struct Budget {
    credit: Duration,
    last: time::Instant,
}

impl Budget {
    fn refill(&mut self) {
        let now = time::Instant::now();
        let elapsed = now - self.last;
        self.last = now;
        // Spend any backlog allowance first. It cannot refill from ordinary
        // traffic, and a gap of one frame interval forfeits the remainder.
        if self.credit <= BURST || elapsed >= COST {
            self.credit = (self.credit + elapsed).min(BURST);
        }
    }
}

impl EventSink {
    fn event(&self, kind: Kind) -> Event {
        Event {
            endpoint: self.endpoint,
            connection: self.connection,
            kind,
        }
    }

    async fn emit(&self, kind: Kind, budget: &mut Budget) -> Option<()> {
        let slot = match self.events.try_reserve() {
            Ok(slot) => slot,
            Err(mpsc::error::TrySendError::Closed(_)) => return None,
            Err(mpsc::error::TrySendError::Full(_)) => {
                // Only time spent blocked on this shared queue can buy a
                // second burst. Never count that time twice.
                budget.refill();
                let slot = self.events.reserve().await.ok()?;
                let now = time::Instant::now();
                budget.credit = (budget.credit + (now - budget.last)).min(2 * BURST);
                budget.last = now;
                slot
            }
        };
        slot.send(self.event(kind));
        Some(())
    }
}

fn terminal(result: Option<Kind>) -> Kind {
    result.unwrap_or(Kind::Closed)
}

pub(super) fn spawn(connection: Connection, zero: Instant, events: mpsc::Sender<Event>) -> Link {
    let outbox = Arc::new(Outbox::default());
    let worker = outbox.clone();
    let task = tokio::spawn(async move {
        let sink = EventSink {
            events,
            endpoint: connection.remote_id(),
            connection: connection.stable_id(),
        };
        let end = tokio::select! {
            _ = sink.events.closed() => return,
            _ = worker.overflow.notified() => Kind::Reset,
            result = run(connection, zero, &worker, &sink) => terminal(result),
        };
        // Release both streams before waiting for space for the terminal event.
        let _ = sink.events.send(sink.event(end)).await;
    });
    Link {
        outbox,
        task,
        closing: false,
    }
}

// RecvStream stops on drop, but SendStream would finish queued writes
// even after this link was revoked or its reader failed.
struct Output(SendStream);

impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.0.reset(0u32.into());
    }
}

async fn run(
    connection: Connection,
    zero: Instant,
    outbox: &Outbox,
    sink: &EventSink,
) -> Option<Kind> {
    let mut send = Output(connection.open_uni().await.ok()?);
    let stopped = send.0.stopped();
    let now = || zero.elapsed().as_nanos().try_into().unwrap_or(u64::MAX);
    let (queue, outgoing) = mpsc::channel(QUEUE);
    let (sent, pending) = mpsc::channel(QUEUE);
    send.0.write_all(PREFACE).await.ok()?;
    tokio::select! {
        _ = stopped => Some(Kind::Reset),
        _ = write(&mut send.0, now, outgoing, sent) => Some(Kind::Reset),
        result = async {
            let recv = connection.accept_uni().await.ok()?;
            read(recv, now, queue, pending, outbox, sink).await
        } => result,
    }
}

const SAMPLE: u8 = 0;
const REPLY: u8 = 1;
const MESSAGE: u8 = 2;
const MS: u64 = 1_000_000;

async fn write(
    stream: &mut SendStream,
    now: impl Fn() -> u64,
    mut outgoing: mpsc::Receiver<Outgoing>,
    sent: mpsc::Sender<(u64, u64)>,
) -> Option<()> {
    while let Some(frame) = outgoing.recv().await {
        match frame {
            Outgoing::Sample => {
                let id = rand::random();
                sent.try_send((id, now())).ok()?;
                stream.write_u8(SAMPLE).await.ok()?;
                stream.write_u64(id).await.ok()?;
            }
            Outgoing::Reply(id, received) => {
                stream.write_u8(REPLY).await.ok()?;
                stream.write_u64(id).await.ok()?;
                stream.write_u64(received).await.ok()?;
                stream.write_u64(now()).await.ok()?;
            }
            Outgoing::Message(bytes) => {
                stream.write_u8(MESSAGE).await.ok()?;
                stream.write_u16(bytes.len().try_into().ok()?).await.ok()?;
                stream.write_all(&bytes).await.ok()?;
            }
        }
    }
    None
}

// Exclude time waiting on the peer's writer. Estimate its clock at local
// receipt using half the remaining round trip, without subtracting origins.
fn sample(t1: u64, t2: u64, t3: u64, t4: u64) -> Option<(u64, Anchor)> {
    let rtt = t4.checked_sub(t1)?.checked_sub(t3.checked_sub(t2)?)?;
    let anchor = Anchor {
        local_ms: t4 / MS,
        peer_ms: t3.checked_add(rtt / 2)? / MS,
    };
    Some((rtt, anchor))
}

async fn read(
    mut stream: impl AsyncRead + Unpin,
    now: impl Fn() -> u64,
    queue: mpsc::Sender<Outgoing>,
    mut pending: mpsc::Receiver<(u64, u64)>,
    outbox: &Outbox,
    sink: &EventSink,
) -> Option<Kind> {
    // A transport reset can be repaired. A malformed or over-budget
    // stream terminates without inviting its sender to start over.
    macro_rules! receive {
        ($read:expr) => {
            match $read.await {
                Ok(value) => value,
                Err(_) => return Some(Kind::Reset),
            }
        };
    }
    let mut preface = [0; PREFACE.len()];
    receive!(stream.read_exact(&mut preface));
    if preface != PREFACE {
        return None;
    }
    queue.try_send(Outgoing::Sample).ok()?;
    let mut budget = Budget {
        credit: BURST,
        last: time::Instant::now(),
    };
    let mut first = true;
    let mut best = None;
    loop {
        let tag = receive!(stream.read_u8());
        if first && tag != SAMPLE {
            return None;
        }
        first = false;
        budget.refill();
        budget.credit = budget.credit.checked_sub(COST)?;
        let kind = match tag {
            SAMPLE => {
                let id = receive!(stream.read_u64());
                queue.try_send(Outgoing::Reply(id, now())).ok()?;
                continue;
            }
            REPLY => {
                let id = receive!(stream.read_u64());
                let (expected, t1) = pending.try_recv().ok()?;
                if id != expected {
                    return None;
                }
                let t2 = receive!(stream.read_u64());
                let t3 = receive!(stream.read_u64());
                let current = sample(t1, t2, t3, now())?;
                let selected = best.filter(|&(rtt, _)| rtt <= current.0).unwrap_or(current);
                if best.replace(selected).is_none() {
                    // Our reply to their initial probe precedes any data
                    // queued by the driver in response to Ready.
                    outbox.ready.set(queue.clone()).ok()?;
                    Kind::Ready(selected.1)
                } else {
                    Kind::Clock(selected.1)
                }
            }
            MESSAGE if best.is_some() => {
                let len = usize::from(receive!(stream.read_u16()));
                if len > MAX_FRAME {
                    return None;
                }
                let mut bytes = vec![0; len];
                receive!(stream.read_exact(&mut bytes));
                Kind::Message(bytes)
            }
            _ => return None,
        };
        sink.emit(kind, &mut budget).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asymmetric_paths_and_unrelated_clock_origins() {
        // 8 ms out, 50 ms queued, 2 ms back. The symmetric estimate
        // is 3 ms ahead of the actual peer time (1060 ms) at receipt.
        let (rtt, anchor) = sample(10 * MS, 1008 * MS, 1058 * MS, 70 * MS).unwrap();
        assert_eq!(rtt, 10 * MS);
        assert_eq!(anchor.peer_at(70), Ok(1063));
        assert_eq!(sample(10, 20, 19, 15), None);
        assert_eq!(sample(10, 20, 26, 15), None);
        assert_eq!(sample(10, u64::MAX, u64::MAX, 15), None);
    }

    fn reply(id: u64, received: u64, sent: u64) -> Vec<u8> {
        let mut bytes = vec![REPLY];
        bytes.extend(id.to_be_bytes());
        bytes.extend((received * MS).to_be_bytes());
        bytes.extend((sent * MS).to_be_bytes());
        bytes
    }

    async fn feed(
        connection: usize,
        frames: impl AsyncRead + Unpin,
        events: mpsc::Sender<Event>,
        outbox: &Outbox,
    ) -> Kind {
        let (queue, _outgoing) = mpsc::channel(QUEUE);
        let (sent, pending) = mpsc::channel(QUEUE);
        sent.try_send((1, 60 * MS)).unwrap();
        sent.try_send((2, 90 * MS)).unwrap();
        sent.try_send((3, 90 * MS)).unwrap();
        let mut bytes = PREFACE.to_vec();
        bytes.push(SAMPLE);
        bytes.extend(7u64.to_be_bytes());
        let sink = EventSink {
            events,
            endpoint: iroh::SecretKey::generate().public(),
            connection,
        };
        let result = read(
            bytes.as_slice().chain(frames),
            || 100 * MS,
            queue,
            pending,
            outbox,
            &sink,
        )
        .await;
        terminal(result)
    }

    async fn receive(frames: &[u8]) -> Vec<Kind> {
        let (events, mut rx) = mpsc::channel(128);
        let end = feed(1, frames, events, &Outbox::default()).await;
        let mut kinds = Vec::new();
        while let Some(event) = rx.recv().await {
            kinds.push(event.kind);
        }
        kinds.push(end);
        kinds
    }

    #[tokio::test]
    async fn ready_precedes_messages_and_clock_keeps_the_fastest_sample() {
        let mut frames = reply(1, 20, 20);
        frames.extend([MESSAGE, 0, 1, 255]);
        frames.extend(reply(2, 76, 80));
        frames.extend(reply(3, 90, 90));
        let events = receive(&frames).await;
        assert!(matches!(&events[..],
            [Kind::Ready(a), Kind::Message(bytes), Kind::Clock(b), Kind::Clock(c), Kind::Reset]
            if a.peer_ms == 40 && bytes == &[255] && b.peer_ms == 83 && b == c
        ));
    }

    #[tokio::test]
    async fn overflowing_a_live_outbox_ends_with_reset() {
        let local = async || crate::tests::local(tempfile::tempdir().unwrap().path()).await;
        let (a, b) = tokio::join!(local(), local());
        let (out, incoming) = tokio::join!(a.connect(b.addr(), lalia::transport::ALPN), async {
            b.accept().await.unwrap().await.unwrap()
        });
        let (tx, mut events) = mpsc::channel(1);
        let (peer_tx, mut peer_events) = mpsc::channel(1);
        let zero = Instant::now();
        let mut link = spawn(out.unwrap(), zero, tx);
        let _peer = spawn(incoming, zero, peer_tx);
        for rx in [&mut events, &mut peer_events] {
            assert!(matches!(rx.recv().await.unwrap().kind, Kind::Ready(_)));
        }

        // Both initial replies have crossed. On this current-thread runtime
        // the writer cannot drain the queue until we yield.
        for _ in 0..QUEUE {
            assert!(link.send(Vec::new()));
        }
        assert!(!link.send(Vec::new()));
        assert!(link.closing());
        assert!(matches!(events.recv().await.unwrap().kind, Kind::Reset));
        assert!(events.recv().await.is_none());
    }

    #[tokio::test]
    async fn malformed_frames_close_the_stream_but_truncation_resets_it() {
        for mut bad in [vec![MESSAGE, 0, 0], reply(2, 10, 10), vec![255]] {
            bad.extend(reply(1, 20, 20));
            assert!(matches!(&receive(&bad).await[..], [Kind::Closed]));
        }
        let mut oversized = reply(1, 20, 20);
        oversized.extend([MESSAGE, 0x80, 1]);
        oversized.extend(vec![0; MAX_FRAME + 1]);
        assert!(matches!(
            &receive(&oversized).await[..],
            [Kind::Ready(_), Kind::Closed]
        ));
        let mut truncated = reply(1, 20, 20);
        truncated.extend([MESSAGE, 0, 1]);
        assert!(matches!(
            &receive(&truncated).await[..],
            [Kind::Ready(_), Kind::Reset]
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn blocked_links_share_capacity_and_drain_only_a_bounded_backlog() {
        let (events, mut rx) = mpsc::channel(1);
        let occupied = events.clone().reserve_owned().await.unwrap();
        let mut frames = reply(1, 20, 20);
        for i in 0..101 {
            frames.extend([MESSAGE, 0, 1, i]);
        }
        let mut other = reply(1, 20, 20);
        other.extend([MESSAGE, 0, 1, 255]);
        let a = Outbox::default();
        let b = Outbox::default();
        let first = feed(1, frames.as_slice(), events.clone(), &a);
        let second = feed(2, other.as_slice(), events, &b);
        tokio::pin!(first, second);
        tokio::select! {
            biased;
            _ = &mut first => panic!("a full shared queue ended the first link"),
            _ = &mut second => panic!("a full shared queue ended the second link"),
            _ = std::future::ready(()) => (),
        }
        assert!(a.ready.get().is_some() && b.ready.get().is_some());
        time::advance(Duration::from_secs(60)).await;
        drop(occupied);
        let start = time::Instant::now();
        let drain = async {
            let mut backlog = Vec::new();
            let mut early = Vec::new();
            while let Some(event) = rx.recv().await {
                if event.connection == 1 {
                    backlog.push(event.kind);
                } else {
                    assert!(backlog.len() <= 2);
                    early.push(event.kind);
                }
            }
            assert!(matches!(&early[..], [Kind::Ready(_), Kind::Message(b)] if b == &[255]));
            assert!(matches!(backlog.first(), Some(Kind::Ready(_))));
            assert_eq!(backlog.len(), 101); // Ready plus 100, never the 101st message.
            for (i, kind) in (0u8..).zip(&backlog[1..]) {
                assert!(matches!(kind, Kind::Message(b) if b == &[i]));
            }
        };
        tokio::join!(first, second, drain);
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_gap_after_a_stall_forfeits_the_unused_backlog_allowance() {
        let (events, mut rx) = mpsc::channel(1);
        let occupied = events.clone().reserve_owned().await.unwrap();
        let (mut sender, stream) = tokio::io::duplex(512);
        sender.write_all(&reply(1, 20, 20)).await.unwrap();
        let outbox = Outbox::default();
        let reader = feed(1, stream, events, &outbox);
        let drain = async {
            assert!(outbox.ready.get().is_some());
            time::advance(Duration::from_secs(2)).await;
            drop(occupied);
            assert!(matches!(rx.recv().await.unwrap().kind, Kind::Ready(_)));
            time::advance(Duration::from_millis(20)).await;
            sender.write_all(&[MESSAGE, 0, 0].repeat(51)).await.unwrap();
            drop(sender);
            let mut count = 0;
            while let Some(event) = rx.recv().await {
                assert!(matches!(event.kind, Kind::Message(_)));
                count += 1;
            }
            assert_eq!(count, 50);
        };
        tokio::join!(biased; reader, drain);
    }

    #[tokio::test(start_paused = true)]
    async fn excess_including_probes_and_replies_stops_only_the_sender() {
        let (events, mut rx) = mpsc::channel(128);
        let mut flood = reply(1, 20, 20);
        flood.push(SAMPLE);
        flood.extend(8u64.to_be_bytes());
        flood.extend(reply(2, 80, 80));
        flood.extend([MESSAGE, 0, 0].repeat(60));
        let start = time::Instant::now();
        let end = feed(1, flood.as_slice(), events.clone(), &Outbox::default()).await;
        assert!(matches!(end, Kind::Closed));
        let mut other = reply(1, 20, 20);
        other.extend([MESSAGE, 0, 1, 42]);
        feed(2, other.as_slice(), events, &Outbox::default()).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert!(matches!(rx.recv().await.unwrap().kind, Kind::Ready(_)));
        assert!(matches!(rx.recv().await.unwrap().kind, Kind::Clock(_)));
        // Two samples and two replies leave 46 slots in the first burst.
        for _ in 0..46 {
            let event = rx.recv().await.unwrap();
            assert_eq!(event.connection, 1);
            assert!(matches!(event.kind, Kind::Message(_)));
        }
        let ready = rx.recv().await.unwrap();
        assert_eq!(ready.connection, 2);
        assert!(matches!(ready.kind, Kind::Ready(_)));
        let message = rx.recv().await.unwrap();
        assert_eq!(message.connection, 2);
        assert!(matches!(message.kind, Kind::Message(b) if b == [42]));
        assert!(rx.recv().await.is_none());
    }
}
