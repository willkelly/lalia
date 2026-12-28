//! A real Link driver at either end. The test owns only the transport
//! and deadline clock. Every connection gets fresh network and audience
//! streams; disconnect wakes pending reads on both ends.
use super::stream::{Read, Write};
use super::{
    AudienceId, BTreeMap, DeviceId, EntryHash, EventId, Node, Session, entry_envelope_hash, id,
    network,
};
use lalia_node::LinkClock;
use lalia_node::link_io::{
    AudienceStream, IoFuture, OneWay, Opener, RecvHalf, SendHalf, Socket, Streams, Transport,
};
use lalia_proto::link::{Frame, Handle, State};
use lalia_proto::note::Kind;
use lalia_proto::sync::pair::Reason;
use lalia_proto::sync::{Ack, Message, Open};
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody};
use std::future::pending;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, Waker, ready};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex,
};
use tokio::sync::{mpsc, watch};
use tokio::task;
use tokio_util::sync::{CancellationToken, DropGuard};

type Lost = Pin<Box<dyn Future<Output = ()> + Send>>;

struct Reader<R> {
    input: R,
    lost: Lost,
}
impl<R: AsyncRead + Unpin> AsyncRead for Reader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.lost.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()));
        }
        Pin::new(&mut self.input).poll_read(cx, out)
    }
}

type Transfer = Poll<Result<usize, Option<Reason>>>;
type Signal = Arc<Mutex<Option<Reason>>>;

#[derive(Clone, Debug)]
pub struct Prefix {
    pub hash: EntryHash,
    pub batch: Vec<EntryHash>,
    pub len: usize,
    pub frame: usize,
    pub later: bool,
    pub push: bool,
}
type Packet = (Vec<u8>, Option<Prefix>, Option<usize>);

// Keep handoff and final-byte receipt separate: a Link can die in between.
pub struct Answer {
    pub session: Session,
    pub push: bool,
    pub acks: Vec<Ack>,
    pub written: bool,
    pub read: bool,
}

#[derive(Clone, Copy)]
pub enum Target {
    /// Two people can use the same event id.
    Post(DeviceId, EventId),
    Wrap(EntryHash),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Done,
    PushAck,
}

// A slow network. The reader gets a proper prefix of one frame. The rest
// waits for its release, or is lost with the Link.
struct Late {
    reader: DeviceId,
    audience: AudienceId,
    reply: Reply,
    position: usize,
    delay: Delay,
}
#[derive(Clone, Default)]
pub struct Delay {
    /// The reader has used the whole prefix.
    pub arrived: CancellationToken,
    pub release: CancellationToken,
}

#[derive(Default)]
pub struct Traffic {
    late: Vec<Late>,
    pub(super) network: Option<super::network_writer::Gate>,
    pub(super) introduction: Option<super::helper::Cut>,
    pub(super) audience: Option<super::stream::Gate>,
    pub(super) valves: super::live::Valves,
    /// The sockets handed to each device, to see whether it let them go.
    pub sockets: Vec<(DeviceId, Weak<dyn Socket>)>,
    streams: Vec<(Open, CancellationToken)>,
    pub answers: Vec<Answer>,
    // The receiver's saved origin identifies which transmission actually
    // committed. Omit abandoned, duplicate and incomplete transmissions.
    sent: BTreeMap<(Session, EntryHash), bool>,
    // Keyed by the local endpoint, not by the process-local handle.
    pub resets: BTreeMap<Session, Reason>,
    pub stops: BTreeMap<Session, Reason>,
    interrupt: Option<(Target, usize)>,
    pub prefix: Option<Prefix>,
    pub reads: watch::Sender<()>,
    hold: Option<Hold>,
    // Opens that reached this endpoint stay in flight until the token.
    pub accepts: Option<(DeviceId, CancellationToken)>,
    /// When nothing at this endpoint uses its newest socket any more.
    pub over: BTreeMap<DeviceId, CancellationToken>,
}

// Backpressure one direction only. A Pending write must present the
// identical bytes when woken, including after another local commit.
struct Hold {
    session: Session,
    notify: mpsc::UnboundedSender<Vec<Ack>>,
    pending: Option<(Vec<u8>, Waker)>,
    release: bool,
}
impl Traffic {
    pub fn hold_acks(&mut self, session: Session) -> mpsc::UnboundedReceiver<Vec<Ack>> {
        let (notify, rx) = mpsc::unbounded_channel();
        assert!(self.hold.is_none());
        self.hold = Some(Hold {
            session,
            notify,
            pending: None,
            release: false,
        });
        rx
    }
    pub fn release_ack(&mut self, last: bool) {
        let hold = self.hold.as_mut().unwrap();
        let (_, wake) = hold.pending.as_ref().unwrap();
        wake.wake_by_ref();
        if last {
            self.hold = None;
        } else {
            hold.release = true;
        }
    }
    /// Delay the next such frame on its way to this reader.
    pub fn delay(
        &mut self,
        reader: DeviceId,
        audience: AudienceId,
        reply: Reply,
        position: usize,
    ) -> Delay {
        let delay = Delay::default();
        self.late.push(Late {
            reader,
            audience,
            reply,
            position,
            delay: delay.clone(),
        });
        delay
    }
    /// End this stream for both devices as a lost Link does, without a
    /// reason. The Link below it stays up.
    pub fn lose(&mut self, id: Session) {
        self.stream(id).unwrap().cancel();
    }
    /// Whether any byte of this stream was ever sent.
    pub fn opened(&self, id: Session) -> bool {
        self.stream(id).is_some()
    }
    fn stream(&self, id: Session) -> Option<&CancellationToken> {
        let opened =
            |o: &Open| (o.audience, o.start, o.counter) == (id.audience, id.start, id.counter);
        let (_, lost) = self.streams.iter().find(|s| opened(&s.0))?;
        Some(lost)
    }
    pub fn armed(&self) -> bool {
        self.interrupt.is_some()
    }
    pub fn arm(&mut self, target: Target, position: usize) {
        assert!(self.interrupt.replace((target, position)).is_none());
        self.prefix = None;
    }
    pub fn pushed(&self, origin: Session, hash: EntryHash) -> bool {
        self.sent[&(origin, hash)]
    }
    pub fn sent(&self, origin: Session, hash: EntryHash) -> bool {
        self.sent.contains_key(&(origin, hash))
    }
}
#[derive(Default)]
struct Stream {
    open: Option<Open>,
    done: usize,
    // The one stream which the audience gate holds.
    gated: bool,
    lost: CancellationToken,
}
struct Log {
    stream: Arc<Mutex<Stream>>,
    sender: DeviceId,
    traffic: Arc<Mutex<Traffic>>,
}
impl Log {
    // The gate sees every frame before it is logged, even an unsent Open.
    fn gate(&self, cx: &Context<'_>, bytes: &[u8]) -> Write {
        let mut stream = self.stream.lock().unwrap();
        let mut traffic = self.traffic.lock().unwrap();
        let Some(gate) = &mut traffic.audience else {
            return Write::Whole;
        };
        if !stream.gated {
            let open = stream.open.or_else(|| match Message::decode(bytes) {
                Ok(Message::Open(open)) => Some(open),
                _ => None,
            });
            stream.gated = open.is_some_and(|open| gate.bind(open));
        }
        if stream.gated && gate.sender == self.sender {
            gate.write(cx, stream.done == 2, bytes)
        } else {
            Write::Whole
        }
    }
    fn blocked(&self, cx: &Context<'_>, bytes: &[u8]) -> bool {
        let stream = self.stream.lock().unwrap();
        let mut traffic = self.traffic.lock().unwrap();
        let Some(hold) = &mut traffic.hold else {
            return false;
        };
        let Some(open) = stream.open else {
            return false;
        };
        let session = Session {
            peer: self.sender,
            audience: open.audience,
            start: open.start,
            counter: open.counter,
        };
        if hold.session != session {
            return false;
        }
        assert_eq!(stream.done, 2);
        let Message::Ack(acks) = Message::decode(bytes).unwrap() else {
            panic!("reverse Records overtook a held Ack");
        };
        if let Some((prior, _)) = hold.pending.take() {
            assert_eq!(prior, bytes);
            if std::mem::take(&mut hold.release) {
                return false;
            }
        } else {
            hold.notify.send(acks).unwrap();
        }
        hold.pending = Some((bytes.to_vec(), cx.waker().clone()));
        true
    }
    // The in-memory transport always accepts one whole frame per write.
    // A loss can deliver only its first n bytes to the receiving driver.
    fn packet(&self, bytes: &[u8]) -> Packet {
        let mut stream = self.stream.lock().unwrap();
        #[warn(clippy::wildcard_enum_match_arm)]
        match Message::decode(bytes).unwrap() {
            Message::Open(open) => {
                assert!(stream.open.replace(open).is_none());
                let mut traffic = self.traffic.lock().unwrap();
                traffic.streams.push((open, stream.lost.clone()));
            }
            Message::Done { .. } => stream.done += 1,
            Message::Ack(acks) => {
                let open = stream.open.unwrap();
                let mut traffic = self.traffic.lock().unwrap();
                let index = traffic.answers.len();
                traffic.answers.push(Answer {
                    session: Session {
                        peer: self.sender,
                        audience: open.audience,
                        start: open.start,
                        counter: open.counter,
                    },
                    push: stream.done == 2,
                    acks,
                    written: false,
                    read: false,
                });
                return (bytes.to_vec(), None, Some(index));
            }
            Message::Records(batch) => {
                let open = stream.open.unwrap();
                let origin = Session {
                    peer: self.sender,
                    audience: open.audience,
                    start: open.start,
                    counter: open.counter,
                };
                let push = match stream.done {
                    0 => false,
                    2 => true,
                    _ => panic!("records between Done frames"),
                };
                let mut traffic = self.traffic.lock().unwrap();
                if let Some((target, position)) = traffic.interrupt {
                    for env in batch.records() {
                        let selected = match target {
                            Target::Wrap(hash) => entry_envelope_hash(env) == hash,
                            Target::Post(signer, event) => {
                                env.domain == DOMAIN_ENTRY
                                    && env.signer == signer
                                    && lalia_proto::wire::decode::<EncryptedEntryBody>(&env.payload)
                                        .unwrap()
                                        .event_id
                                        == event
                            }
                        };
                        if selected {
                            let frame = bytes.len();
                            let len = prefix_len(position, frame);
                            let later = batch.records().get(1).is_some_and(|second| {
                                let raw = second.as_bytes();
                                // The original signed bytes are a CBOR byte string.
                                // Compare complete bytes, independent of length headers.
                                let start = bytes
                                    .windows(raw.len())
                                    .position(|part| part == raw)
                                    .unwrap();
                                len > start
                            });
                            let prefix = Prefix {
                                hash: entry_envelope_hash(env),
                                batch: batch.records().iter().map(entry_envelope_hash).collect(),
                                len,
                                frame,
                                later,
                                push,
                            };
                            return (bytes[..len].to_vec(), Some(prefix), None);
                        }
                    }
                }
                for env in batch.records() {
                    let key = (origin, entry_envelope_hash(env));
                    traffic.sent.entry(key).or_insert(push);
                }
            }
            Message::Select(..)
            | Message::Equal
            | Message::Split(_)
            | Message::Difference(_)
            | Message::Ids(_)
            | Message::Request(_)
            | Message::Superseded(_)
            | Message::End(_)
            | Message::Scope(_) => {}
        }
        (bytes.to_vec(), None, None)
    }
}

// The actual packet size is known only on the driver task. Scale a
// shrinkable draw monotonically onto every proper nonempty prefix.
pub fn prefix_len(position: usize, frame: usize) -> usize {
    let max = lalia_proto::link::MAX_SENT_FRAME_BYTES;
    assert!((2..=max).contains(&frame) && position <= max);
    1 + usize::try_from(
        u64::try_from(position).unwrap() * u64::try_from(frame - 2).unwrap()
            / u64::try_from(max).unwrap(),
    )
    .unwrap()
}
struct SendEnd {
    output: Option<mpsc::UnboundedSender<Packet>>,
    log: Log,
    reason: Signal,
    lost: CancellationToken,
}
struct ReceiveEnd {
    input: mpsc::UnboundedReceiver<Packet>,
    next: Option<Option<Packet>>,
    reason: Signal,
    lost: Lost,
    bytes: std::vec::IntoIter<u8>,
    cut: CancellationToken,
    last: Option<Prefix>,
    answer: Option<usize>,
    rest: Option<(Vec<u8>, Delay, Lost)>,
    traffic: Arc<Mutex<Traffic>>,
    stream: Arc<Mutex<Stream>>,
    local: DeviceId,
}

fn endpoint(stream: &Mutex<Stream>, local: DeviceId) -> Option<Session> {
    let open = stream.lock().unwrap().open?;
    Some(Session {
        peer: local,
        audience: open.audience,
        start: open.start,
        counter: open.counter,
    })
}

fn gate<'a>(
    stream: &Mutex<Stream>,
    traffic: &'a Mutex<Traffic>,
) -> Option<std::sync::MutexGuard<'a, Traffic>> {
    // Dropping a stream after a failed assertion must not fail once more.
    let gated = stream.lock().ok()?.gated;
    let traffic = traffic.lock().ok()?;
    (gated && traffic.audience.is_some()).then_some(traffic)
}

impl SendHalf for SendEnd {
    fn poll_write(&mut self, cx: &mut Context<'_>, bytes: &[u8]) -> Transfer {
        if self.lost.is_cancelled() {
            return Poll::Ready(Err(None));
        }
        let Some(output) = &self.output else {
            return Poll::Ready(Err(None));
        };
        if self.log.blocked(cx, bytes) {
            return Poll::Pending;
        }
        let mut accepted = bytes.len();
        let packet = match self.log.gate(cx, bytes) {
            Write::Whole => self.log.packet(bytes),
            Write::Pending => return Poll::Pending,
            Write::Part(n) => {
                accepted = n;
                (bytes[..n].to_vec(), None, None)
            }
            Write::Last(frame) => {
                // Log the frame once, but deliver only what is still missing.
                let mut packet = self.log.packet(&frame);
                packet.0.drain(..frame.len() - bytes.len());
                packet
            }
            Write::Failed(reason) => return Poll::Ready(Err(reason)),
        };
        // The reader must not see an answer before it counts as written.
        let mut traffic = self.log.traffic.lock().unwrap();
        let answer = packet.2;
        let result = output.send(packet);
        if result.is_ok()
            && let Some(index) = answer
        {
            traffic.answers[index].written = true;
        }
        drop(traffic);
        Poll::Ready(
            result
                .map(|_| accepted)
                .map_err(|_| *self.reason.lock().unwrap()),
        )
    }
    fn reset(&mut self, reason: Reason) {
        if let Some(id) = endpoint(&self.log.stream, self.log.sender) {
            let mut traffic = self.log.traffic.lock().unwrap();
            traffic.resets.insert(id, reason);
            // The driver still holds its writer. Who waits for the end of
            // this stream sees the finished change.
            traffic.reads.send_replace(());
        }
        if let Some(mut traffic) = gate(&self.log.stream, &self.log.traffic) {
            traffic
                .audience
                .as_mut()
                .unwrap()
                .reset(self.log.sender, reason);
        }
        self.reason.lock().unwrap().get_or_insert(reason);
        self.output.take();
    }
}
impl Drop for SendEnd {
    fn drop(&mut self) {
        // An end without a reason. It keeps an earlier reason.
        if let Some(mut traffic) = gate(&self.log.stream, &self.log.traffic) {
            let gate = traffic.audience.as_mut().unwrap();
            gate.reset(self.log.sender, Reason::Local);
        }
        self.reason.lock().unwrap().get_or_insert(Reason::Local);
        self.output.take();
    }
}
impl ReceiveEnd {
    fn late(&self, bytes: &[u8]) -> Option<(usize, Delay)> {
        let audience = self.stream.lock().unwrap().open?.audience;
        let mut traffic = self.traffic.lock().unwrap();
        if traffic.late.is_empty() {
            return None;
        }
        let reply = match Message::decode(bytes) {
            Ok(Message::Done { .. }) => Reply::Done,
            Ok(Message::Ack(_)) if traffic.answers[self.answer?].push => Reply::PushAck,
            _ => return None,
        };
        let index = traffic
            .late
            .iter()
            .position(|l| (l.reader, l.audience, l.reply) == (self.local, audience, reply))?;
        let late = traffic.late.swap_remove(index);
        Some((prefix_len(late.position, bytes.len()), late.delay))
    }
}
impl RecvHalf for ReceiveEnd {
    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Transfer {
        // An all-skipped page or a wraps-only Ack need not commit. The
        // observer takes the writer lock after this turn to check retirement.
        self.traffic.lock().unwrap().reads.send_replace(());
        if self.lost.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(None));
        }
        if self.bytes.len() == 0
            && let Some((bytes, delay, release)) = &mut self.rest
        {
            delay.arrived.cancel();
            ready!(release.as_mut().poll(cx));
            self.bytes = std::mem::take(bytes).into_iter();
            self.rest = None;
        }
        if self.bytes.len() == 0 {
            if self.next.is_none() {
                self.next = Some(ready!(self.input.poll_recv(cx)));
            }
            // The gate can keep an arrived Ack or reset from the driver.
            let live = self.stream.lock().unwrap().done == 2;
            let answered = (self.next.as_ref().unwrap().as_ref()).map(|p| live && p.2.is_some());
            if let Some(mut traffic) = gate(&self.stream, &self.traffic) {
                let gate = traffic.audience.as_mut().unwrap();
                match gate.read(cx, self.local, answered) {
                    Read::Ready => {}
                    Read::Pending => return Poll::Pending,
                    Read::Reset => return Poll::Ready(Err(*self.reason.lock().unwrap())),
                    Read::Failed => return Poll::Ready(Err(None)),
                }
            }
            let Some((mut bytes, last, answer)) = self.next.take().unwrap() else {
                return Poll::Ready(Err(*self.reason.lock().unwrap()));
            };
            self.last = last;
            self.answer = answer;
            if let Some((len, delay)) = self.late(&bytes) {
                let release = Box::pin(delay.release.clone().cancelled_owned());
                self.rest = Some((bytes.split_off(len), delay, release));
            }
            self.bytes = bytes.into_iter();
        }
        let n = buf.len().min(self.bytes.len());
        buf[..n].copy_from_slice(&self.bytes.as_slice()[..n]);
        self.bytes.by_ref().take(n).for_each(drop);
        if self.bytes.len() == 0
            && self.rest.is_none()
            && let Some(index) = self.answer.take()
        {
            self.traffic.lock().unwrap().answers[index].read = true;
        }
        if self.bytes.len() == 0
            && let Some(prefix) = self.last.take()
        {
            let mut traffic = self.traffic.lock().unwrap();
            assert!(traffic.interrupt.take().is_some());
            traffic.prefix = Some(prefix);
            drop(traffic);
            self.cut.cancel();
        }
        Poll::Ready(Ok(n))
    }
    fn stop(&mut self, reason: Reason) {
        if let Some(id) = endpoint(&self.stream, self.local) {
            self.traffic.lock().unwrap().stops.insert(id, reason);
        }
        self.reason.lock().unwrap().get_or_insert(reason);
        self.input.close();
        if let Some(mut traffic) = gate(&self.stream, &self.traffic) {
            traffic.audience.as_mut().unwrap().stop(self.local, reason);
        }
    }
}
impl Drop for ReceiveEnd {
    fn drop(&mut self) {
        self.reason.lock().unwrap().get_or_insert(Reason::Local);
        self.input.close();
        if let Some(mut traffic) = gate(&self.stream, &self.traffic) {
            let gate = traffic.audience.as_mut().unwrap();
            gate.stop(self.local, Reason::Local);
        }
    }
}
fn pipe(cut: &CancellationToken, log: Log, local: DeviceId) -> (Box<SendEnd>, Box<ReceiveEnd>) {
    let (output, input) = mpsc::unbounded_channel();
    let reason = Signal::default();
    let traffic = log.traffic.clone();
    let stream = log.stream.clone();
    let lost = stream.lock().unwrap().lost.clone();
    (
        Box::new(SendEnd {
            log,
            output: Some(output),
            reason: reason.clone(),
            lost: lost.clone(),
        }),
        Box::new(ReceiveEnd {
            stream,
            local,
            input,
            next: None,
            reason,
            lost: Box::pin(lost.cancelled_owned()),
            bytes: Default::default(),
            cut: cut.clone(),
            last: None,
            answer: None,
            rest: None,
            traffic,
        }),
    )
}

/// Its drop tells the sender that the reader is done.
struct Received(DuplexStream, #[allow(dead_code)] DropGuard);
impl AsyncRead for Received {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, out)
    }
}

struct Sent {
    output: DuplexStream,
    done: CancellationToken,
    cut: CancellationToken,
}
impl AsyncWrite for Sent {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.output).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.output).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.output).poll_shutdown(cx)
    }
}
impl OneWay for Sent {
    fn arrived(&mut self) -> IoFuture<'_, ()> {
        Box::pin(async {
            self.done.cancelled().await;
            Ok(())
        })
    }
    fn cut(&mut self) {
        self.cut.cancel();
    }
}

struct Wire {
    local: DeviceId,
    peer: DeviceId,
    traffic: Arc<Mutex<Traffic>>,
    release: CancellationToken,
    network: Mutex<Option<Streams>>,
    outgoing: mpsc::UnboundedSender<AudienceStream>,
    incoming: tokio::sync::Mutex<mpsc::UnboundedReceiver<AudienceStream>>,
    // One-way streams, beside sync.
    notes: mpsc::UnboundedSender<Reader<Received>>,
    noted: tokio::sync::Mutex<mpsc::UnboundedReceiver<Reader<Received>>>,
    // Nothing is lost here except with the Link.
    voice: mpsc::UnboundedSender<Vec<u8>>,
    voiced: tokio::sync::Mutex<mpsc::UnboundedReceiver<Vec<u8>>>,
    cut: CancellationToken,
    _over: DropGuard,
}
impl Socket for Wire {
    fn remote(&self) -> DeviceId {
        self.peer
    }
    fn route(&self) -> lalia_node::link_io::Route {
        lalia_node::link_io::Route::Direct
    }
    fn network_stream(&self, _: bool) -> IoFuture<'_, Streams> {
        Box::pin(async { Ok(self.network.lock().unwrap().take().unwrap()) })
    }
    fn audience_stream(&self, outgoing: bool) -> IoFuture<'_, AudienceStream> {
        Box::pin(async move {
            if outgoing {
                self.release.cancelled().await;
                let opens = self
                    .traffic
                    .lock()
                    .unwrap()
                    .audience
                    .as_ref()
                    .map(|g| g.opens.clone());
                if let Some(opens) = opens {
                    opens.cancelled().await;
                }
                let stream = Arc::new(Mutex::new(Stream {
                    lost: self.cut.child_token(),
                    ..Stream::default()
                }));
                let log = |sender| Log {
                    sender,
                    stream: stream.clone(),
                    traffic: self.traffic.clone(),
                };
                let (send, other_recv) = pipe(&self.cut, log(self.local), self.peer);
                let (other_send, recv) = pipe(&self.cut, log(self.peer), self.local);
                self.outgoing
                    .send(AudienceStream {
                        send: other_send,
                        recv: other_recv,
                    })
                    .map_err(|_| anyhow::anyhow!("closed Link"))?;
                Ok(AudienceStream { send, recv })
            } else {
                let crossing = self.traffic.lock().unwrap().accepts.clone();
                if let Some((local, token)) = crossing
                    && local == self.local
                {
                    token.cancelled().await;
                }
                let mut accepted = self.incoming.lock().await;
                tokio::select! {
                    _ = self.cut.cancelled() => anyhow::bail!("lost Link"),
                    result = accepted.recv() => result.ok_or_else(||anyhow::anyhow!("closed Link")),
                }
            }
        })
    }
    fn open_one_way(&self, kind: Kind) -> IoFuture<'_, Box<dyn OneWay>> {
        Box::pin(async move {
            let (mut output, input) = duplex(4096);
            output.write_all(&[kind.code()]).await?;
            let (done, cut) = (CancellationToken::new(), self.cut.child_token());
            let input = Received(input, done.clone().drop_guard());
            let lost = Box::pin(cut.clone().cancelled_owned());
            let sent = self.notes.send(Reader { input, lost });
            sent.map_err(|_| anyhow::anyhow!("closed Link"))?;
            let send: Box<dyn OneWay> = Box::new(Sent { output, done, cut });
            Ok(send)
        })
    }
    fn accept_one_way(&self) -> IoFuture<'_, Box<dyn AsyncRead + Unpin + Send>> {
        Box::pin(async move {
            let mut accepted = self.noted.lock().await;
            tokio::select! {
                _ = self.cut.cancelled() => anyhow::bail!("lost Link"),
                stream = accepted.recv() => {
                    let stream = stream.ok_or_else(|| anyhow::anyhow!("closed Link"))?;
                    let stream: Box<dyn AsyncRead + Unpin + Send> = Box::new(stream);
                    Ok(stream)
                }
            }
        })
    }
    fn send_datagram(&self, raw: Vec<u8>) -> bool {
        self.voice.send(raw).is_ok()
    }
    fn send_datagram_behind(&self, raw: Vec<u8>, _: usize) {
        self.send_datagram(raw);
    }
    fn read_datagram(&self) -> IoFuture<'_, Vec<u8>> {
        Box::pin(async move {
            let mut voiced = self.voiced.lock().await;
            tokio::select! {
                _ = self.cut.cancelled() => anyhow::bail!("lost Link"),
                raw = voiced.recv() => raw.ok_or_else(|| anyhow::anyhow!("closed Link")),
            }
        })
    }
    fn close(&self) {
        self.cut.cancel();
    }
}

pub struct Route {
    seed: u8,
    peer: DeviceId,
    now: watch::Sender<u64>,
    // What the device waits for at this moment, and which of its tasks does.
    dues: Mutex<Vec<(Option<task::Id>, u64)>>,
    // The task that opens the next endpoint. Only that one asks for the opener.
    keeper: Mutex<Option<task::Id>>,
    /// No time passes for a film, but every computer started at another one.
    pub micros: std::sync::atomic::AtomicI64,
    /// The device reads the time whenever one of its Links ends.
    pub asked: watch::Sender<()>,
    slept: std::sync::atomic::AtomicU64,
    woken: watch::Sender<()>,
    offer: mpsc::UnboundedSender<Arc<dyn Socket>>,
    dials: tokio::sync::Mutex<mpsc::UnboundedReceiver<Arc<dyn Socket>>>,
    dialled: watch::Sender<bool>,
    /// Closes the endpoint of now.
    open: Mutex<CancellationToken>,
    /// How often another one was wanted, and whether that fails.
    pub tries: Mutex<(usize, bool)>,
    /// Nobody answers the next dial for a file, once.
    pub silent: watch::Sender<bool>,
}
/// What the node takes for its endpoint. The test can close it, and the node
/// has to open another one.
struct Opened {
    route: Arc<Route>,
    open: CancellationToken,
}
impl Transport for Opened {
    fn dial(&self, h: Handle, addrs: Vec<iroh::TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                () = self.open.cancelled() => anyhow::bail!("closed endpoint"),
                socket = self.route.dial(h, addrs) => socket,
            }
        })
    }
    fn files(&self, peer: DeviceId) -> IoFuture<'_, iroh::endpoint::Connection> {
        self.route.files(peer)
    }
    fn closed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.open.cancelled())
    }
    fn opener(&self) -> Arc<dyn Opener> {
        *self.route.keeper.lock().unwrap() = task::try_id();
        self.route.clone()
    }
}
impl Opener for Route {
    fn open(self: Arc<Self>) -> IoFuture<'static, (iroh::Endpoint, Arc<dyn Transport>)> {
        Box::pin(async move {
            let fails = {
                let mut tries = self.tries.lock().unwrap();
                tries.0 += 1;
                tries.1
            };
            self.asked.send_replace(());
            anyhow::ensure!(!fails, "no endpoint");
            let endpoint = super::harness::endpoint(self.seed).await;
            let transport = super::harness::over(endpoint.clone(), Some(self.online()));
            Ok((endpoint, transport))
        })
    }
}
impl Transport for Route {
    fn files(&self, _: DeviceId) -> IoFuture<'_, iroh::endpoint::Connection> {
        let silent = self.silent.send_if_modified(std::mem::take);
        Box::pin(async move {
            if silent {
                pending::<()>().await;
            }
            anyhow::bail!("this dial goes to the endpoint")
        })
    }
    fn dial(&self, h: Handle, _: Vec<iroh::TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            if h.peer != self.peer {
                return pending().await;
            }
            self.dialled.send_replace(true);
            Ok(self.dials.lock().await.recv().await.unwrap())
        })
    }
}
impl LinkClock for Route {
    fn now(&self) -> u64 {
        self.asked.send_replace(());
        *self.now.borrow()
    }
    fn jitter(&self) -> u8 {
        0
    }
    fn micros(&self) -> i64 {
        self.micros.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn slept(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.slept.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn woken(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let mut woken = self.woken.subscribe();
        Box::pin(async move { woken.changed().await.unwrap() })
    }
    fn until(&self, due: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let mut ticks = self.now.subscribe();
        let wait = (task::try_id(), due);
        self.dues.lock().unwrap().push(wait);
        self.asked.send_replace(());
        let waiting = Waiting(self, wait);
        Box::pin(async move {
            let _waiting = waiting;
            ticks.wait_for(|&t| t >= due).await.unwrap();
        })
    }
}
struct Waiting<'a>(&'a Route, (Option<task::Id>, u64));
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut dues = self.0.dues.lock().unwrap();
        let i = dues.iter().position(|wait| *wait == self.1).unwrap();
        dues.swap_remove(i);
    }
}
impl Route {
    pub fn new(seed: u8, peer: u8) -> Arc<Self> {
        let (offer, dials) = mpsc::unbounded_channel();
        Arc::new(Self {
            seed,
            peer: id(peer),
            now: watch::Sender::default(),
            dues: Mutex::default(),
            keeper: Mutex::default(),
            asked: watch::Sender::default(),
            slept: Default::default(),
            micros: Default::default(),
            woken: Default::default(),
            offer,
            dials: dials.into(),
            dialled: watch::Sender::default(),
            open: Mutex::default(),
            tries: Mutex::default(),
            silent: watch::Sender::default(),
        })
    }

    /// The first endpoint, or the next one.
    pub fn online(self: &Arc<Self>) -> Arc<dyn Transport> {
        let open = CancellationToken::new();
        *self.open.lock().unwrap() = open.clone();
        Arc::new(Opened {
            route: self.clone(),
            open,
        })
    }

    pub fn close(&self) {
        self.open.lock().unwrap().cancel();
    }

    /// The time, without a sign that the device has read it.
    pub fn time(&self) -> u64 {
        *self.now.borrow()
    }

    pub fn peer(&self) -> DeviceId {
        self.peer
    }

    /// The open dial gets a connection that is lost already.
    pub fn refuse(&self, from: &Node) {
        let (outgoing, _, cut) = Self::sockets(
            from.device_id(),
            self.peer,
            Default::default(),
            CancellationToken::new(),
        );
        cut.cancel();
        assert!(self.offer.send(outgoing).is_ok());
    }

    /// The wait for the next endpoint. Another timer can be due at the same
    /// moment, so the moment alone says nothing.
    pub fn opens_at(&self, due: u64) -> bool {
        let keeper = *self.keeper.lock().unwrap();
        keeper.is_some() && self.dues.lock().unwrap().contains(&(keeper, due))
    }

    /// The computer sleeps and wakes. Whether the node is told at once.
    pub fn sleep(&self, told: bool) {
        let long = 2;
        self.slept
            .fetch_add(long, std::sync::atomic::Ordering::SeqCst);
        if told {
            self.woken.send_replace(());
        }
    }

    /// The next moment at which this device does something by itself.
    pub fn due(&self) -> Option<u64> {
        self.dues().into_iter().min()
    }

    /// Every moment for which it waits.
    pub fn dues(&self) -> Vec<u64> {
        let dues = self.dues.lock().unwrap();
        dues.iter().map(|wait| wait.1).collect()
    }

    /// Only a test lets time pass.
    pub fn advance(&self, now: u64) {
        assert!(now >= *self.now.borrow());
        self.now.send_replace(now);
    }

    /// The same for a moment that may have passed already.
    pub fn reach(&self, due: u64) {
        self.now.send_modify(|t| *t = due.max(*t));
    }

    // The node has dialled its peer at least once in this process.
    pub async fn dialled(&self) {
        let mut dialled = self.dialled.subscribe();
        dialled.wait_for(|&d| d).await.unwrap();
    }

    pub fn connect(
        &self,
        from: &Node,
        to: &Arc<Node>,
        traffic: Arc<Mutex<Traffic>>,
        release: CancellationToken,
    ) -> CancellationToken {
        assert_eq!(self.peer, to.device_id());
        super::harness::introduce(from, to);
        if let State::Waiting { due_ms } = from.contact(self.peer) {
            self.now.send_replace(due_ms);
        }
        let (outgoing, incoming, cut) =
            Self::sockets(from.device_id(), self.peer, traffic, release);
        to.accept_link(incoming);
        assert!(self.offer.send(outgoing).is_ok());
        cut
    }

    /// Either of the two is a removed device, and both hold the roster that
    /// removed it. A Hello without a newer roster gets no answer, only a close.
    /// While an old Link is still ending, the close can come before the Hello.
    /// Returns whether that was so.
    pub async fn rejected(from: &Node, to: &Arc<Node>) -> bool {
        let (outgoing, incoming, cut) = Self::sockets(
            from.device_id(),
            to.device_id(),
            Default::default(),
            CancellationToken::new(),
        );
        let trust = from.trust().unwrap();
        let hello = Frame::Hello {
            network: network(),
            start: [9; 16],
            version: trust.roster().version(),
            body_hash: trust.roster().body_hash().unwrap(),
            capabilities: None,
        };
        let ending =
            to.inspect_sync(|keeper, _, _, _| keeper.snapshot(from.device_id(), 0).is_some());
        to.accept_link(incoming);
        let (mut send, mut recv) = outgoing.network_stream(true).await.unwrap();
        let sent = send.write_all(&hello.encode().unwrap()).await;
        assert!(sent.is_ok() || ending, "not heard out: {sent:?}");
        let closed = async {
            assert!(
                recv.read_u8().await.is_err(),
                "an unlisted device got an answer"
            );
            cut.cancelled().await;
        };
        let mut moves = super::Moves::new([to]);
        tokio::pin!(closed);
        loop {
            moves.seen();
            tokio::select! {
                () = &mut closed => return ending,
                () = moves.changed() => {}
            }
        }
    }

    fn sockets(
        from: DeviceId,
        to: DeviceId,
        traffic: Arc<Mutex<Traffic>>,
        release: CancellationToken,
    ) -> (Arc<dyn Socket>, Arc<dyn Socket>, CancellationToken) {
        let cut = CancellationToken::new();
        let (a, b) = duplex(65536);
        let (ab, at_b) = mpsc::unbounded_channel();
        let (ba, at_a) = mpsc::unbounded_channel();
        let (notes_ab, notes_at_b) = mpsc::unbounded_channel();
        let (notes_ba, notes_at_a) = mpsc::unbounded_channel();
        let (voice_ab, voice_at_b) = mpsc::unbounded_channel();
        let (voice_ba, voice_at_a) = mpsc::unbounded_channel();
        let wire = |local,
                    peer,
                    stream: DuplexStream,
                    outgoing,
                    incoming,
                    (notes, noted),
                    (voice, voiced)|
         -> Arc<dyn Socket> {
            let (input, output) = tokio::io::split(stream);
            let output = super::network_writer::wrap(local, &traffic, Box::new(output));
            let output = traffic.lock().unwrap().valves.wrap(local, output);
            let read = Reader {
                input: super::helper::Tap::new(input, traffic.clone(), cut.clone()),
                lost: Box::pin(cut.clone().cancelled_owned()),
            };
            let over = CancellationToken::new();
            traffic.lock().unwrap().over.insert(local, over.clone());
            let socket: Arc<dyn Socket> = Arc::new(Wire {
                local,
                peer,
                traffic: traffic.clone(),
                release: release.clone(),
                network: Mutex::new(Some((output, Box::new(read)))),
                outgoing,
                incoming: tokio::sync::Mutex::new(incoming),
                notes,
                noted: tokio::sync::Mutex::new(noted),
                voice,
                voiced: tokio::sync::Mutex::new(voiced),
                cut: cut.clone(),
                _over: over.drop_guard(),
            });
            let weak = Arc::downgrade(&socket);
            traffic.lock().unwrap().sockets.push((local, weak));
            socket
        };
        (
            wire(
                from,
                to,
                a,
                ab,
                at_a,
                (notes_ab, notes_at_a),
                (voice_ab, voice_at_a),
            ),
            wire(
                to,
                from,
                b,
                ba,
                at_b,
                (notes_ba, notes_at_b),
                (voice_ba, voice_at_b),
            ),
            cut,
        )
    }
}
