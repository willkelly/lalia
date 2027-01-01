//! Real nodes and real QUIC on loopback. The test decides when a dial goes
//! out, how many bytes the dialer gets across, and when a deadline passes.
use super::test_common::{seed_dev, seed_enc, seed_sk};
use iroh::address_lookup::MemoryLookup;
use iroh::endpoint::{Connection, RelayMode, presets};
use iroh::{Endpoint, EndpointAddr, SecretKey, TransportAddr};
use lalia_node::link_io::{AudienceStream, IoFuture, OneWay, Route, Socket, Streams, Transport};
use lalia_node::sync::{Node, Setup};
use lalia_node::{
    AudienceId, ChatCommand, ChatFeature, Clock, CommandOutcome, CommandRequest, CoreConfig,
    DeviceId, LinkClock, ManualClock, NetworkId, SignedEnvelope, WindowRow, builtin_features,
};
use lalia_proto::link::{Handle, State};
use lalia_proto::note::Kind;
use n0_future::Stream;
use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};

pub const NOW: i64 = 1_700_000_000_000;

pub fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

/// No disk answers until what this gives is dropped.
pub fn hold_disks(holds: Arc<std::sync::Mutex<()>>) -> std::sync::mpsc::Sender<()> {
    use std::sync::mpsc;
    let ((end, ended), (says, held)) = (mpsc::channel(), mpsc::channel());
    std::thread::spawn(move || {
        let _held = holds.lock().unwrap();
        says.send(()).unwrap();
        ended.recv().ok();
    });
    held.recv().unwrap();
    end
}

#[derive(Default)]
struct Time {
    now: watch::Sender<u64>,
    /// The driver asks for jitter when an attempt or Link ends, and for a
    /// new deadline after every other change.
    tick: watch::Sender<()>,
}

impl LinkClock for Time {
    fn now(&self) -> u64 {
        *self.now.borrow()
    }

    fn until(&self, due: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let mut now = self.now.subscribe();
        self.tick.send_replace(());
        Box::pin(async move {
            now.wait_for(|&at| at >= due).await.unwrap();
        })
    }

    fn jitter(&self) -> u8 {
        self.tick.send_replace(());
        0
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Loss {
    None,
    /// The connection dies after this many bytes on the network stream.
    Cut(usize),
    /// Nothing more arrives after them, but the connection stays up.
    Stall(usize),
}

struct Go {
    to: EndpointAddr,
    loss: Loss,
    up: oneshot::Sender<Up>,
}

/// What the test keeps of a connection it let through.
pub struct Up {
    pub conn: Connection,
    pub stalled: oneshot::Receiver<()>,
}

pub struct Dial {
    handle: Handle,
    go: oneshot::Sender<Go>,
}

struct Gate {
    endpoint: Endpoint,
    dials: mpsc::UnboundedSender<Dial>,
    file_connections: watch::Sender<u64>,
}

impl Transport for Gate {
    fn dial(&self, handle: Handle, _: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            let (go, wait) = oneshot::channel();
            self.dials
                .send(Dial { handle, go })
                .map_err(|_| anyhow::anyhow!("test is over"))?;
            let Go { to, loss, up } = wait.await?;
            let conn = self.endpoint.connect(to, lalia_node::link_io::ALPN).await?;
            let (stall, stalled) = oneshot::channel();
            let keep = Up {
                conn: conn.clone(),
                stalled,
            };
            up.send(keep).map_err(|_| anyhow::anyhow!("test is over"))?;
            let socket: Arc<dyn Socket> = Arc::new(Lossy {
                conn,
                loss,
                stall: std::sync::Mutex::new(Some(stall)),
            });
            Ok(socket)
        })
    }

    /// Needs [`Device::knows`].
    fn files(&self, peer: DeviceId) -> IoFuture<'_, Connection> {
        Box::pin(async move {
            let conn = self.endpoint.files(peer).await?;
            self.file_connections.send_modify(|n| *n += 1);
            Ok(conn)
        })
    }
}

struct Lossy {
    conn: Connection,
    loss: Loss,
    stall: std::sync::Mutex<Option<oneshot::Sender<()>>>,
}

impl Socket for Lossy {
    fn remote(&self) -> DeviceId {
        self.conn.remote()
    }

    fn route(&self) -> Route {
        self.conn.route()
    }

    fn selected_ip(&self) -> Option<(std::net::IpAddr, bool)> {
        self.conn.selected_ip()
    }

    fn routes(&self) -> Pin<Box<dyn Stream<Item = Route> + Send + '_>> {
        self.conn.routes()
    }

    fn network_stream(&self, outgoing: bool) -> IoFuture<'_, Streams> {
        Box::pin(async move {
            let (inner, recv) = self.conn.network_stream(outgoing).await?;
            let conn = self.conn.clone();
            let send = Limited {
                closed: Box::pin(async move { drop(conn.closed().await) }),
                inner,
                conn: self.conn.clone(),
                loss: self.loss,
                stall: self.stall.lock().unwrap().take(),
            };
            let streams: Streams = (Box::new(send), recv);
            Ok(streams)
        })
    }

    fn audience_stream(&self, outgoing: bool) -> IoFuture<'_, AudienceStream> {
        self.conn.audience_stream(outgoing)
    }

    fn open_one_way(&self, kind: Kind) -> IoFuture<'_, Box<dyn OneWay>> {
        self.conn.open_one_way(kind)
    }

    fn accept_one_way(&self) -> IoFuture<'_, Box<dyn AsyncRead + Unpin + Send>> {
        self.conn.accept_one_way()
    }

    fn close(&self) {
        Socket::close(&self.conn);
    }
}

struct Limited {
    inner: Box<dyn AsyncWrite + Unpin + Send>,
    conn: Connection,
    closed: Pin<Box<dyn Future<Output = ()> + Send>>,
    loss: Loss,
    stall: Option<oneshot::Sender<()>>,
}

impl AsyncWrite for Limited {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let left = match self.loss {
            Loss::None => bytes.len(),
            Loss::Cut(0) => {
                Socket::close(&self.conn);
                return Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()));
            }
            Loss::Stall(0) => {
                if let Some(stall) = self.stall.take() {
                    stall.send(()).ok();
                }
                ready!(self.closed.as_mut().poll(cx));
                return Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()));
            }
            Loss::Cut(left) | Loss::Stall(left) => left.min(bytes.len()),
        };
        let n = ready!(Pin::new(&mut self.inner).poll_write(cx, &bytes[..left]))?;
        match &mut self.loss {
            Loss::None => {}
            Loss::Cut(left) | Loss::Stall(left) => *left -= n,
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub async fn endpoint(seed: u8) -> Endpoint {
    loopback(seed, Ipv4Addr::LOCALHOST).await
}

async fn loopback(seed: u8, ip: Ipv4Addr) -> Endpoint {
    assert!(ip.is_loopback());
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .secret_key(SecretKey::from_bytes(&seed_sk(seed).to_bytes()))
        .clear_ip_transports()
        .bind_addr((ip, 0))
        .unwrap()
        .bind()
        .await
        .unwrap()
}

pub struct Device {
    pub id: DeviceId,
    pub node: Arc<Node>,
    pub file_connections: watch::Receiver<u64>,
    seed: u8,
    dir: PathBuf,
    time: Arc<Time>,
    wall: Arc<ManualClock>,
    dials: mpsc::UnboundedReceiver<Dial>,
    held: VecDeque<Dial>,
    // Kept from the start, so that no change between a look and a wait is missed.
    progress: watch::Receiver<()>,
    state: watch::Receiver<u64>,
    tick: watch::Receiver<()>,
}

impl Device {
    pub async fn open(seed: u8, dir: &Path) -> Self {
        Self::open_at(seed, dir, Ipv4Addr::LOCALHOST).await
    }

    pub async fn open_at(seed: u8, dir: &Path, ip: Ipv4Addr) -> Self {
        let endpoint = loopback(seed, ip).await;
        let time = Arc::new(Time::default());
        let wall = Arc::new(ManualClock::new(NOW));
        let (tx, dials) = mpsc::unbounded_channel();
        let (connections, file_connections) = watch::channel(0);
        let node = Node::open(Setup {
            store: CoreConfig::persistent(dir.join(format!("{seed}.sqlite")), builtin_features()),
            limits: Default::default(),
            network: network(),
            service: seed_dev(250),
            signing: seed_sk(seed),
            encryption: Some(seed_enc(seed)),
            transport: Arc::new(Gate {
                endpoint: endpoint.clone(),
                dials: tx,
                file_connections: connections,
            }),
            endpoint,
            deadlines: time.clone(),
            clock: wall.clone(),
            screen: Arc::new(lalia_screen::NoScreen),
            entropy: lalia_node::Entropy::system(),
        })
        .await
        .unwrap();
        crate::worker::watch(&node);
        Self {
            id: seed_dev(seed),
            file_connections,
            progress: node.watch_progress().unwrap(),
            state: node.watch_state(),
            tick: time.tick.subscribe(),
            node,
            seed,
            dir: dir.to_owned(),
            time,
            wall,
            dials,
            held: VecDeque::new(),
        }
    }

    pub async fn restart(&mut self) {
        self.node.shutdown().await.unwrap();
        let now = self.wall.now_ms();
        *self = Self::open(self.seed, &self.dir).await;
        self.wall.set_ms(now);
    }

    pub async fn apply(&self, roster: &SignedEnvelope) {
        self.node.apply_roster(roster.clone()).await.unwrap();
    }

    pub fn version(&self) -> u64 {
        self.node.trust().unwrap().roster().version()
    }

    pub fn contact(&self, other: &Self) -> State {
        self.node.contact(other.id)
    }

    pub fn addr(&self) -> EndpointAddr {
        let endpoint = self.node.endpoint();
        EndpointAddr::new(endpoint.id()).with_ip_addr(endpoint.bound_sockets()[0])
    }

    /// Where the other one is for files, which the test lets through.
    pub fn knows(&self, other: &Self) {
        let lookup = MemoryLookup::from_endpoint_info([other.addr()]);
        let endpoint = self.node.endpoint();
        endpoint.address_lookup().unwrap().add(lookup);
    }

    pub async fn post(&self, chat: AudienceId, text: &str) {
        let request = CommandRequest {
            chat,
            action_id: text.to_owned(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: ChatCommand::Post {
                label: Default::default(),
                text: text.to_owned(),
                reply_to: None,
                requested_ms: None,
                attachments: None,
                link_preview: None,
                mentioned_member_ids: None,
                poll: None,
            },
        };
        let done = self.node.command::<ChatFeature>(request).await.unwrap();
        assert!(matches!(done, CommandOutcome::Done { .. }));
    }

    pub fn shown(&self, chat: AudienceId) -> Vec<String> {
        let Ok(page) = self.node.window::<ChatFeature>(chat, None, 50) else {
            return Vec::new();
        };
        assert!(!page.has_more);
        page.rows
            .into_iter()
            .filter_map(|row| match row {
                WindowRow::Item { view, .. } => view.text,
                WindowRow::NotShown { .. } => panic!("damaged row"),
            })
            .collect()
    }

    /// No trace of the other device in anything the app shows or syncs.
    pub fn hides(&self, other: DeviceId) {
        assert_eq!(self.node.contact(other), State::Absent);
        let channels = self.node.channels(&[], |_| Default::default()).unwrap();
        assert!(!channels.routes.contains_key(&other));
        self.node.inspect_sync(|keeper, _, _, pairs| {
            assert!(keeper.snapshot(other, 0).is_none());
            assert!(!keeper.routes().contains_key(&other));
            assert!(pairs.keys().all(|&(peer, _)| peer != other));
            let Some(lalia_proto::link::Frame::Presence { devices, .. }) = keeper.presence() else {
                panic!("no presence");
            };
            assert!(!devices.contains(&other));
        });
    }

    /// Work, Links, deadlines and new dials.
    pub async fn changed(&mut self) {
        tokio::select! {
            r = self.progress.changed() => r.unwrap(),
            r = self.state.changed() => r.unwrap(),
            r = self.tick.changed() => r.unwrap(),
            dial = self.dials.recv() => self.held.push_back(dial.unwrap()),
        }
    }

    pub async fn until(&mut self, mut done: impl FnMut(&Self) -> bool) {
        while !done(self) {
            self.changed().await;
        }
    }

    pub fn next_due(&self) -> Option<u64> {
        self.node.inspect_sync(|keeper, _, _, _| keeper.next_due())
    }

    pub fn now(&self) -> u64 {
        self.time.now()
    }

    pub fn wall_now(&self) -> i64 {
        self.wall.now_ms()
    }

    /// Only the clock that entries are stamped with.
    pub fn wall_goes_on(&self, ms: i64) {
        self.wall.set_ms(self.wall.now_ms() + ms);
    }

    pub fn advance(&self, to: u64) {
        assert!(to >= self.time.now());
        self.time.now.send_replace(to);
    }

    /// The dial this node wants to make to `other`, once its backoff is over.
    pub async fn dial(&mut self, other: DeviceId) -> Dial {
        if let State::Waiting { due_ms } = self.node.contact(other) {
            self.advance(due_ms);
        }
        loop {
            if let Some(dial) = self.asked(other) {
                return dial;
            }
            self.changed().await;
        }
    }

    /// A dial already waiting for the test. Its attempt may be over.
    pub fn asked(&mut self, other: DeviceId) -> Option<Dial> {
        while let Ok(dial) = self.dials.try_recv() {
            self.held.push_back(dial);
        }
        self.held.retain(|dial| !dial.go.is_closed());
        let at = self.held.iter().position(|d| d.handle.peer == other)?;
        self.held.remove(at)
    }

    /// The attempt and the Link it became are both over.
    pub async fn over(&mut self, handle: Handle) {
        self.until(|d| {
            d.node.inspect_sync(|keeper, _, _, _| {
                keeper.snapshot(handle.peer, 0).is_none_or(|s| {
                    !s.attempts.contains_key(&handle) && !s.links.contains_key(&handle)
                })
            })
        })
        .await;
    }
}

impl Dial {
    /// None if the attempt was cancelled first.
    pub async fn go(self, to: &Device, loss: Loss) -> Option<(Handle, Up)> {
        let (up, wait) = oneshot::channel();
        let go = Go {
            to: to.addr(),
            loss,
            up,
        };
        self.go.send(go).ok()?;
        Some((self.handle, wait.await.ok()?))
    }
}
