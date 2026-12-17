//! Drive the real watch driver, controlling only QUIC I/O. Each step
//! polls once: a missing answer fails rather than hanging.

use super::*;
use hegel::{TestCase, generators as gs};
use serde_json::json;
use std::{
    sync::Arc,
    task::{Context, Waker},
};
use tokio::sync::Mutex;

enum Sent {
    Probe(oneshot::Sender<Ack>),
    Proposal(Header),
    Stream(Header, Worker<()>),
}

#[derive(Clone)]
struct Socket {
    sent: mpsc::UnboundedSender<Sent>,
    incoming: Arc<Mutex<mpsc::UnboundedReceiver<PendingHeader<()>>>>,
}

impl Wire for Socket {
    type Stream = ();

    fn open(&self, local: Header) -> Channel<()> {
        let (channel, worker) = Channel::new(local);
        self.sent.send(Sent::Stream(local, worker)).unwrap();
        channel
    }

    async fn probe(&self) -> std::io::Result<Ack> {
        let (tx, rx) = oneshot::channel();
        self.sent.send(Sent::Probe(tx)).unwrap();
        rx.await.map_err(std::io::Error::other)
    }

    async fn write_proposal(&self, header: Header) -> Result<(), Close> {
        self.sent.send(Sent::Proposal(header)).unwrap();
        Ok(())
    }

    async fn accept(&self) -> Option<PendingHeader<()>> {
        self.incoming.lock().await.recv().await
    }
}

struct End {
    driver: Cinema<Socket>,
    incoming: mpsc::UnboundedSender<PendingHeader<()>>,
    sent: mpsc::UnboundedReceiver<Sent>,
}

const RETRY_LINE: &[u8] = br#"{"op":"watch","seq":1,"action":{"op":"retry"}}"#;

impl End {
    fn new() -> (Self, Worker<()>) {
        let (tx, sent) = mpsc::unbounded_channel();
        let (incoming, rx) = mpsc::unbounded_channel();
        let mut driver = Cinema::new(Peer::new("a".into(), "b".into()), [1; 16]);
        driver.install(Socket {
            sent: tx,
            incoming: Arc::new(Mutex::new(rx)),
        });
        let mut end = Self {
            driver,
            incoming,
            sent,
        };
        let (initial, worker) = end.stream();
        assert_eq!(initial, Header::INITIAL);
        (end, worker)
    }

    fn offline() -> Self {
        let (mut end, initial) = Self::new();
        end.abandon();
        assert!(initial.events.is_closed());
        end
    }

    fn step(&mut self) -> Poll<Option<Effects>> {
        std::pin::pin!(self.driver.next()).poll(&mut Context::from_waker(Waker::noop()))
    }

    fn effect(&mut self) -> Effects {
        let Poll::Ready(Some(effect)) = self.step() else {
            panic!("missing watch update")
        };
        effect
    }

    fn accept(&mut self, read: PendingHeader<()>) {
        self.incoming.send(read).unwrap();
        assert!(matches!(self.step(), Poll::Ready(None)));
    }

    fn receive(&mut self, header: Header) -> Option<Effects> {
        self.accept(Box::pin(async move { Ok((header, ())) }));
        let Poll::Ready(effect) = self.step() else {
            panic!("header not processed: {header:?}")
        };
        effect
    }

    fn stream(&mut self) -> (Header, Worker<()>) {
        let Sent::Stream(header, worker) = self.sent.try_recv().unwrap() else {
            panic!("expected a stream")
        };
        (header, worker)
    }

    fn retry(&mut self) -> oneshot::Sender<Ack> {
        assert_eq!(
            self.driver.line(RETRY_LINE).unwrap().reset,
            Some(Reset::Retry)
        );
        assert!(self.step().is_pending());
        let Sent::Probe(reply) = self.sent.try_recv().unwrap() else {
            panic!("expected a probe")
        };
        reply
    }

    fn propose(&mut self, other: &mut Self) -> Header {
        self.retry().send(other.driver.probe()).unwrap();
        assert!(self.step().is_pending());
        let Sent::Proposal(header) = self.sent.try_recv().unwrap() else {
            panic!("expected a proposal")
        };
        assert_ne!(header.attempt, 0);
        assert_eq!(header.responding_to, 0);
        header
    }

    fn abandon(&mut self) {
        let line = br#"{"op":"watch","action":{"op":"abandon"}}"#;
        assert_eq!(self.driver.line(line).unwrap().reset, Some(Reset::Abandon));
        assert_eq!(self.driver.stream(), StreamState::Offline);
    }

    fn ready(&mut self, worker: &Worker<()>) {
        assert_eq!(self.driver.stream(), StreamState::Negotiating);
        worker.events.try_send(Incoming::Ready).unwrap();
        assert!(self.effect().error.is_none());
        assert_eq!(self.driver.stream(), StreamState::Ready);
    }
}

#[hegel::test]
fn only_a_live_legacy_refusal_disables_retry(tc: TestCase) {
    let mut end = End::offline();
    let refusal = Ack::Rejected {
        reason: "unsupported or oversized envelope".into(),
    };
    let steps = tc.draw(gs::vecs(gs::integers::<u8>()).min_size(2).max_size(16));
    for step in steps {
        let obsolete = end.retry();
        end.abandon();
        let reply = end.retry();
        assert!(obsolete.send(refusal.clone()).is_err());
        assert_eq!(
            end.driver.line(RETRY_LINE).unwrap().error,
            Some(Error::Busy)
        );
        let expected = match step % 4 {
            0 => {
                reply.send(Ack::ACCEPTED).unwrap();
                assert!(end.step().is_pending());
                assert!(matches!(end.sent.try_recv(), Ok(Sent::Proposal(_))));
                end.abandon();
                continue;
            }
            1 => {
                reply
                    .send(Ack::Deferred {
                        reason: "watch_retry_busy".into(),
                    })
                    .unwrap();
                Error::Busy
            }
            2 => {
                reply
                    .send(Ack::Deferred {
                        reason: format!("watch_retry_busy{step}"),
                    })
                    .unwrap();
                Error::Disconnected
            }
            _ => {
                drop(reply);
                Error::Disconnected
            }
        };
        let failed = end.effect();
        assert_eq!(failed.seq, None);
        assert_eq!(failed.error, Some(expected));
        assert_eq!(end.driver.stream(), StreamState::Offline);
        assert!(end.sent.is_empty());
    }
    end.retry().send(refusal).unwrap();
    let failed = end.effect();
    assert_eq!(failed.seq, None);
    assert_eq!(failed.error, Some(Error::Unsupported));
    let mut snapshot = json!({});
    end.driver.decorate(&mut snapshot);
    assert_eq!(snapshot["watch_stream"], "offline");
    assert_eq!(snapshot["watch_can_retry"], false);
    assert_eq!(snapshot["watch_retry_error"], "unsupported");
    assert_eq!(
        end.driver.line(RETRY_LINE).unwrap().error,
        Some(Error::Unsupported)
    );
    assert!(end.step().is_pending() && end.sent.is_empty());
}

#[hegel::test]
fn reordered_retries_pair_only_the_live_attempts(tc: TestCase) {
    let [mut a, mut b] = [End::offline(), End::offline()];
    // Hold a real addressed answer across cancellation. Also leave a
    // generated number of cancelled proposals in flight in both directions.
    let first = a.propose(&mut b);
    b.receive(first).unwrap();
    let (obsolete, old) = b.stream();
    assert_eq!(obsolete.responding_to, first.attempt);
    a.abandon();
    b.abandon();
    assert!(old.events.is_closed());
    let mut transit = vec![(0, obsolete)];
    let mut retired = [first.attempt, obsolete.attempt];
    for side in tc.draw(gs::vecs(gs::booleans()).min_size(1).max_size(8)) {
        let (sender, receiver) = if side {
            (&mut b, &mut a)
        } else {
            (&mut a, &mut b)
        };
        let cancelled = sender.propose(receiver);
        let index = usize::from(side);
        assert!(cancelled.attempt > retired[index]);
        retired[index] = cancelled.attempt;
        sender.abandon();
        transit.push((1 - index, cancelled));
    }
    let live = a.propose(&mut b);
    assert!(live.attempt > retired[0]);
    transit.push((1, live));
    let crossed = tc.draw(gs::booleans()).then(|| b.propose(&mut a));
    if let Some(other) = crossed {
        assert!(other.attempt > retired[1]);
        transit.push((0, other));
    }

    // Independently schedule every stream, including answers generated
    // during delivery. The oracle only knows the users' surviving intent
    // and the headers observed on the wire, not the driver's peer cursor.
    let mut ends = [a, b];
    let mut streams: [Option<(Header, Worker<()>)>; 2] = [None, None];
    let mut remaining = 3 * transit.len();
    while !transit.is_empty() {
        assert!(remaining > 0, "answer loop");
        remaining -= 1;
        let i = tc.draw(gs::integers::<usize>().max_value(transit.len() - 1));
        let (to, header) = transit.swap_remove(i);
        let end = &mut ends[to];
        // Neither a late boot preface nor a wrong address (even with a
        // very high sender number) can pair or poison later good answers.
        for wrong in [
            Header::INITIAL,
            Header {
                attempt: u64::MAX,
                responding_to: u64::MAX,
            },
        ] {
            assert!(end.receive(wrong).is_none());
            assert!(end.sent.is_empty());
        }
        let update = end.receive(header);
        if header.responding_to != 0 && header.responding_to <= retired[to] {
            assert!(update.is_none() && end.sent.is_empty());
        }
        if !end.sent.is_empty() {
            let (answer, mut worker) = end.stream();
            assert_eq!(answer.responding_to, header.attempt);
            assert!(answer.attempt > retired[to]);
            if let Some(local) = [Some(live), crossed][to] {
                assert_eq!(answer.attempt, local.attempt);
            }
            if header.responding_to == 0 {
                // Match either half of a provisional pair, but not both.
                // An old sender can name our live attempt (and vice versa).
                let stale_sender = Header {
                    attempt: header.attempt - 1,
                    responding_to: answer.attempt,
                };
                let stale_target = Header {
                    attempt: header.attempt,
                    responding_to: retired[to],
                };
                for wrong in [stale_sender, stale_target] {
                    assert!(end.receive(wrong).is_none());
                    assert!(end.sent.is_empty());
                    assert_eq!(
                        worker.offer.try_recv(),
                        Err(oneshot::error::TryRecvError::Empty)
                    );
                }
            }
            if let Some((_, mut previous)) = streams[to].replace((answer, worker)) {
                assert!(previous.events.is_closed());
                assert_eq!(
                    previous.offer.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                );
            }
            transit.push((1 - to, answer));
        }
        assert!(end.sent.is_empty());
        assert_ne!(end.driver.stream(), StreamState::Ready);
    }

    let [Some((left, mut l)), Some((right, mut r))] = streams else {
        panic!("retry did not converge")
    };
    assert_eq!(left.attempt, live.attempt);
    assert_eq!(left.responding_to, right.attempt);
    assert_eq!(right.responding_to, left.attempt);
    assert_eq!(l.offer.try_recv().unwrap().0, right);
    assert_eq!(r.offer.try_recv().unwrap().0, left);
    // Only after both workers got exactly the reciprocal stream could
    // they exchange the confirmation echoes and report Ready.
    ends[0].ready(&l);
    ends[1].ready(&r);
    assert!(ends[0].receive(obsolete).is_none());
    assert_eq!(ends[0].driver.stream(), StreamState::Ready);
    assert!(ends[0].sent.is_empty() && !l.events.is_closed());
}

#[hegel::test]
fn only_the_newest_proposal_survives_a_crossing_close(tc: TestCase) {
    let (mut a, mut initial) = End::new();
    let mut b = End::offline();
    assert!(a.receive(Header::INITIAL).is_none());
    assert_eq!(initial.offer.try_recv().unwrap().0, Header::INITIAL);
    let mut proposals = Vec::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(8)) {
        proposals.push(b.propose(&mut a));
        b.abandon();
    }
    let latest = b.propose(&mut a);
    proposals.push(latest);
    let ready_at = tc.draw(gs::integers::<usize>().max_value(proposals.len()));
    loop {
        if proposals.len() == ready_at {
            a.ready(&initial);
        }
        if proposals.is_empty() {
            break;
        }
        let i = tc.draw(gs::integers::<usize>().max_value(proposals.len() - 1));
        assert!(a.receive(proposals.swap_remove(i)).is_none());
        assert!(a.sent.is_empty() && !initial.events.is_closed());
    }
    if tc.draw(gs::booleans()) {
        let host = br##"{"op":"watch","seq":2,"action":{"op":"host","chat":"#dev","media_id":"clip","title":"Clip","duration_ms":10}}"##;
        assert!(a.driver.line(host).unwrap().send.is_some());
        let mut view = json!({});
        a.driver.decorate(&mut view);
        let escape =
            json!({"op":"watch","session":view["watch"]["session"],"action":{"op":"escape"}});
        let done = a
            .driver
            .line(&serde_json::to_vec(&escape).unwrap())
            .unwrap();
        assert_eq!(
            done.reset,
            Some(Reset::Escape {
                interrupted: Some(2)
            })
        );
        initial.exit.try_recv().unwrap();
    } else {
        initial
            .events
            .try_send(Incoming::Closed(Close::Escaped))
            .unwrap();
        a.effect();
    }
    assert!(initial.events.is_closed());
    a.effect();
    let (answer, mut left) = a.stream();
    assert_eq!(answer.responding_to, latest.attempt);
    assert!(b.receive(answer).is_none());
    let (reply, mut right) = b.stream();
    assert_eq!(reply.attempt, latest.attempt);
    assert_eq!(reply.responding_to, answer.attempt);
    assert!(a.receive(reply).is_none());
    assert_eq!(left.offer.try_recv().unwrap().0, reply);
    assert_eq!(right.offer.try_recv().unwrap().0, answer);
    a.ready(&left);
    b.ready(&right);
}

#[hegel::test]
fn only_an_incomplete_arrival_can_displace_an_incomplete_header(tc: TestCase) {
    let mut end = End::offline();
    let mut stalled = VecDeque::new();
    for complete in tc.draw(gs::vecs(gs::booleans()).min_size(4).max_size(20)) {
        if complete {
            assert!(end.receive(Header::INITIAL).is_none());
        } else {
            let (tx, rx) = oneshot::channel();
            end.accept(Box::pin(async move { rx.await.unwrap() }));
            assert!(end.step().is_pending());
            stalled.push_back(tx);
            if stalled.len() > 2 {
                assert!(stalled.pop_front().unwrap().is_closed());
            }
        }
        assert!(stalled.iter().all(|s| !s.is_closed()));
    }
    for header in stalled.into_iter().rev() {
        header.send(Ok((Header::INITIAL, ()))).unwrap();
        assert!(matches!(end.step(), Poll::Ready(None)));
    }
}
