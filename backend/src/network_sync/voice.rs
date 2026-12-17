//! A dedicated ordered control lane each way, plus nonblocking datagrams
//! on the same authenticated full connection. No voice data on the chat
//! event queue. A session that has no runner does not advertise support.
use super::*;
use lalia_core::voice::{
    Request as Mic,
    pair::{self, Access, Binding, Effects, Frame, Pair, Playout, Ready, Received},
};
use std::time::Duration;

#[cfg(target_os = "linux")]
pub mod runner;
pub mod signal;
use signal::Signal;

const PREFACE: &[u8] = b"lalia/voice\0";
const MAX_CONTROL: usize = 8192;
const QUEUE: usize = 8;

/// Only supplied by the owner of an unrestricted network session. Probe
/// capability independently of a possibly incomplete initial roster.
pub struct Subscription {
    pub local: EndpointId,
    pub genesis: Id,
    pub ready: oneshot::Sender<Channel>,
}

impl Feed {
    /// Chat may start before runner authentication finishes. Hold only
    /// the incoming subscription stream until the owner enables voice.
    /// Dropping the sender declines voice for this connection's lifetime.
    pub fn session_with_voice(
        &self,
        ordinary: Option<&Feed>,
        connection: Connection,
        events: mpsc::Sender<Event>,
        keys: ChatKeys,
        subscription: oneshot::Receiver<Subscription>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let full = connection.alpn() == transport::ALPN;
        let supported = full && connection.max_datagram_size().is_some();
        self.start(
            ordinary.filter(|_| full),
            connection,
            events,
            keys,
            supported.then_some(subscription),
        )
    }
}

// `op` is the sole discriminator. Serde rejects duplicate known fields.
// No requirements are supported. Optional additions are deliberately
// ignored; these are hop-local controls, never forwarded or persisted.
#[derive(Deserialize)]
struct Header {
    op: String,
    #[serde(
        default,
        rename = "requires",
        alias = "required",
        alias = "critical",
        alias = "lalia_required",
        alias = "must_understand",
        alias = "mustUnderstand",
        alias = "kind"
    )]
    _requires: [IgnoredAny; 0],
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Control {
    Ready(#[serde(with = "ReadyFields")] Ready),
    Room(Signal),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Ready")]
struct ReadyFields {
    #[serde(with = "id")]
    call: Id,
    #[serde(with = "id")]
    commitment: Id,
    receive: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "echo"
    )]
    echo: Option<u64>,
}

fn echo<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(d).map(Some)
}

fn decode(bytes: &[u8]) -> Result<Option<Control>, ()> {
    if bytes.len() > MAX_CONTROL - 2 || !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(());
    }
    let header: Header = serde_json::from_slice(bytes).map_err(|_| ())?;
    if !matches!(header.op.as_str(), "ready" | "room") {
        return Ok(None);
    }
    let control = serde_json::from_slice(bytes).map_err(|_| ())?;
    if matches!(&control, Control::Room(signal) if matches!(signal.message, signal::Message::Unknown))
    {
        return Ok(None);
    }
    let valid = |index| (1..=pair::MAX_INDEX).contains(&index);
    if let Control::Ready(ready) = &control
        && (!valid(ready.receive) || !ready.echo.is_none_or(valid))
    {
        return Err(());
    }
    Ok(Some(control))
}

fn encode(control: Control) -> Option<Vec<u8>> {
    let mut bytes = vec![0, 0];
    serde_json::to_writer(&mut bytes, &control).ok()?;
    if bytes.len() > MAX_CONTROL {
        return None;
    }
    let len = u16::try_from(bytes.len() - 2).ok()?;
    bytes[..2].copy_from_slice(&len.to_be_bytes());
    Some(bytes)
}

// Never finish writing old offers after a teardown.
struct Output(SendStream);

impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.0.reset(0u32.into());
    }
}

async fn read(mut stream: RecvStream, inbox: mpsc::Sender<Control>) -> Option<()> {
    let mut bytes = vec![0; MAX_CONTROL - 2];
    loop {
        let mut header = [0; 2];
        stream.read_exact(&mut header).await.ok()?;
        let data = bytes.get_mut(..usize::from(u16::from_be_bytes(header)))?;
        stream.read_exact(data).await.ok()?;
        if let Some(message) = decode(data).ok()? {
            inbox.send(message).await.ok()?;
        }
    }
}

async fn write(mut stream: Output, mut outbox: mpsc::Receiver<Control>) -> Option<()> {
    while let Some(control) = outbox.recv().await {
        stream.0.write_all(&encode(control)?).await.ok()?;
    }
    Some(())
}

impl Link {
    async fn subscribe_voice(&self) -> Option<RecvStream> {
        let (mut send, mut recv) = self.connection.open_bi().await.ok()?;
        send.set_priority(1).ok()?;
        send.write_all(br#"{"voice_sync":true}"#).await.ok()?;
        send.finish().ok()?;
        let mut preface = [0; PREFACE.len()];
        recv.read_exact(&mut preface).await.ok()?;
        (preface == PREFACE).then_some(recv)
    }

    pub(super) async fn sync_voice(
        &self,
        subscription: Option<oneshot::Receiver<Subscription>>,
        incoming: oneshot::Receiver<SendStream>,
    ) -> Option<()> {
        let Subscription {
            local,
            genesis,
            mut ready,
        } = subscription?.await.ok()?;
        let mut controls = self.controls_sent.subscribe();
        tokio::select! {
            biased;
            _ = ready.closed() => return None,
            sent = controls.wait_for(|sent| sent.is_some_and(|s| s.revision == self.safe.tail.borrow().revision)) => {
                sent.ok()?;
            }
        }

        // Both sides must write their preface before waiting for the
        // reciprocal subscription. No stream competes with Watch's uni reader.
        let exchange = async {
            let receive = async { self.subscribe_voice().await.ok_or(()) };
            let send = async {
                let mut send = Output(incoming.await.map_err(|_| ())?);
                send.0.set_priority(1).map_err(|_| ())?;
                send.0.write_all(PREFACE).await.map_err(|_| ())?;
                Ok::<_, ()>(send)
            };
            tokio::try_join!(receive, send)
        };
        let (recv, send) = tokio::select! {
            biased;
            _ = ready.closed() => return None,
            streams = exchange => streams.ok()?,
        };
        let mut exporter = [0; 32];
        self.connection
            .export_keying_material(&mut exporter, b"EXPORTER-lalia-voice", &genesis)
            .ok()?;
        let indices = pair::Link::new(
            exporter,
            *local.as_bytes(),
            *self.source.endpoint.as_bytes(),
            self.connection.max_datagram_size()?,
        );
        let (inbox, controls) = mpsc::channel(QUEUE);
        // Preserve stream order but reserve a complete readiness window
        // that room advertisements and reconciliation cannot consume.
        let (outgoing, outbox) = mpsc::channel(QUEUE * 2);
        let stopped = send.0.stopped();
        ready
            .send(Channel {
                connection: self.connection.clone(),
                source: self.source,
                indices,
                controls,
                outgoing,
                parked: None,
                introduction: None,
            })
            .ok()?;
        tokio::select! {
            biased;
            _ = inbox.closed() => None,
            _ = stopped => None,
            result = read(recv, inbox.clone()) => result,
            result = write(send, outbox) => result,
        }
    }
}

/// One owner across successive calls. Drop on replacement. The driver
/// supplies live authority after every await and again before playout.
pub struct Channel {
    connection: Connection,
    source: Source,
    indices: pair::Link,
    controls: mpsc::Receiver<Control>,
    outgoing: mpsc::Sender<Control>,
    parked: Option<Signal>,
    introduction: Option<signal::Pending>,
}

pub struct Input {
    // Keep the connection alive until dispatch. Its stable_id is unique
    // only during its lifetime and can otherwise be reused on reconnect.
    connection: Connection,
    data: Data,
}

impl Input {
    pub fn is_datagram(&self) -> bool {
        matches!(self.data, Data::Datagram(_))
    }

    pub fn writable(&self) -> bool {
        matches!(self.data, Data::Writable)
    }
}

enum Data {
    Writable,
    Control(Ready),
    Room(Option<Box<Signal>>),
    Datagram(Vec<u8>),
}

impl Channel {
    pub fn source(&self) -> Source {
        self.source
    }

    pub fn is_open(&self) -> bool {
        self.limit().is_some()
    }

    fn limit(&self) -> Option<usize> {
        if self.indices.failure().is_some()
            || self.outgoing.is_closed()
            || self.controls.is_closed()
            || self.connection.close_reason().is_some()
        {
            return None;
        }
        self.connection
            .max_datagram_size()
            .map(|n| n.min(pair::MAX_DATAGRAM))
    }

    /// Cancellation-safe. None means retire the voice lane, not the
    /// network connection; call `check` before dropping it to flush output.
    pub async fn next(&mut self) -> Option<Input> {
        self.service(false).await
    }

    pub fn room_capacity(&self) -> bool {
        self.outgoing.capacity() > QUEUE
    }

    /// Park at most the head room request until one reply fits. Keep the
    /// ordered control intact across cancellation and datagram delivery.
    /// Only the session enqueues controls, synchronously after this await.
    pub async fn service(&mut self, pending: bool) -> Option<Input> {
        self.limit()?;
        let data = tokio::select! {
            biased;
            event = async {
                if !pending && self.parked.is_none() {
                    match self.controls.recv().await? {
                        Control::Ready(ready) => return Some(Data::Control(ready)),
                        Control::Room(signal) => self.parked = Some(signal),
                    }
                }
                if self.outgoing.capacity() <= QUEUE {
                    drop(self.outgoing.reserve_many(QUEUE + 1).await.ok()?);
                }
                Some(match self.parked.take() {
                    Some(signal) => Data::Room(Some(Box::new(signal))),
                    None => Data::Writable,
                })
            } => event?,
            result = self.connection.read_datagram() => {
                let packet = result.ok()?;
                // An invalid datagram is a drop, never a stream failure.
                Data::Datagram(if packet.len() <= pair::MAX_DATAGRAM { packet.to_vec() } else { Vec::new() })
            }
        };
        Some(Input {
            connection: self.connection.clone(),
            data,
        })
    }

    fn step(
        &mut self,
        pair: &mut Pair,
        access: Access<'_>,
        event: pair::Event,
        now: Duration,
    ) -> Effects {
        let event = if let Some(limit) = self.limit() {
            self.indices.update_path(limit);
            event
        } else {
            pair::Event::ControlFailed
        };
        let mut effects = pair.step(access, Some(&mut self.indices), event, now);
        if let Some(ready) = effects.send.take()
            && self.outgoing.try_send(Control::Ready(ready)).is_err()
        {
            let paused = pair.step(
                access,
                Some(&mut self.indices),
                pair::Event::ControlFailed,
                now,
            );
            effects.disabled = paused.disabled;
            effects.flush = effects.flush.or(paused.flush);
        }
        if effects.disabled.is_some() {
            self.controls.close();
        }
        effects
    }

    pub fn offer(&mut self, pair: &mut Pair, access: Access<'_>, now: Duration) -> Effects {
        self.step(pair, access, pair::Event::Offer, now)
    }

    pub fn check(&mut self, pair: &mut Pair, access: Access<'_>, now: Duration) -> Effects {
        self.step(pair, access, pair::Event::Check, now)
    }

    /// The caller handles flush/reconcile effects before any new frame.
    pub fn apply<'a>(
        &mut self,
        pair: &mut Pair,
        access: Access<'_>,
        input: &'a Input,
        now: Duration,
    ) -> (Effects, Option<Received<'a>>) {
        if input.connection.stable_id() != self.source.connection {
            return (Effects::default(), None);
        }
        match &input.data {
            Data::Room(_) | Data::Writable => (Effects::default(), None),
            Data::Control(ready) => (
                self.step(pair, access, pair::Event::Peer(*ready), now),
                None,
            ),
            Data::Datagram(bytes) => {
                let effects = self.check(pair, access, now);
                let packet = pair.receive(access, &self.indices, bytes, now);
                (effects, packet)
            }
        }
    }

    /// No await between the final check and QUIC. Never wait for space
    /// behind older datagrams and never fall back to reliable delivery.
    pub fn send(
        &mut self,
        pair: &mut Pair,
        access: Access<'_>,
        binding: Binding,
        mic: Mic,
        frame: Frame<'_>,
        now: Duration,
    ) -> (Effects, bool) {
        let Some(limit) = self.limit() else {
            return (self.check(pair, access, now), false);
        };
        self.indices.update_path(limit);
        match pair.send(access, &self.indices, binding, mic, frame, now) {
            Ok(data) => (
                Effects::default(),
                self.connection.send_datagram(data.into()).is_ok(),
            ),
            Err(pair::SendError::Rebind) => {
                (self.step(pair, access, pair::Event::Rebind, now), false)
            }
            Err(pair::SendError::Drop) => (self.check(pair, access, now), false),
        }
    }

    pub fn permits_render(&self, pair: &Pair, access: Access<'_>, permit: Playout) -> bool {
        self.limit().is_some() && pair.permits_render(access, &self.indices, permit)
    }
}

#[cfg(test)]
mod tests;
