//! The authenticated connection is held by its task. Policy keeps only
//! a weak handle so it can close the transport immediately on revocation.
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};

use anyhow::Result;
use iroh::endpoint::{
    Connection, LocalTransportAddr, PathId, PathList, ReadError, RecvStream, SendStream, VarInt,
    WriteError,
};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use iroh_relay::client::{self, ClientBuilder};
use iroh_relay::protos::handshake;
use lalia_proto::link::Handle;
use lalia_proto::note::Kind;
use lalia_proto::sync::pair::Reason;
use n0_future::{Stream, StreamExt};
use noq_proto::crypto::rustls::HandshakeData;
use noq_proto::rustls::NamedGroup;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::DeviceId;
use crate::device_links::accept_link;
use crate::sync::Node;

pub const ALPN: &[u8] = b"lalia/link";
pub type IoFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
pub type Streams = (
    Box<dyn AsyncWrite + Unpin + Send>,
    Box<dyn AsyncRead + Unpin + Send>,
);

/// Each half must signal Local if dropped before an explicit reset or stop.
/// Err(None) means loss without a recognized reason from the peer.
pub struct AudienceStream {
    pub send: Box<dyn SendHalf>,
    pub recv: Box<dyn RecvHalf>,
}

type Transfer = Poll<std::result::Result<usize, Option<Reason>>>;

pub trait SendHalf: Send + Unpin {
    fn poll_write(&mut self, cx: &mut Context<'_>, bytes: &[u8]) -> Transfer;
    fn reset(&mut self, reason: Reason);
}

pub trait RecvHalf: Send + Unpin {
    /// Ok(0) with a nonempty buffer indicates FIN.
    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Transfer;
    fn stop(&mut self, reason: Reason);
}

/// My end of a one-way stream. Dropping it sends the rest.
pub trait OneWay: AsyncWrite + Unpin + Send {
    /// After the shutdown: the peer has everything, or wants no more.
    fn arrived(&mut self) -> IoFuture<'_, ()>;
    /// Send no more, not even what was already written.
    fn cut(&mut self);
}

impl OneWay for SendStream {
    fn arrived(&mut self) -> IoFuture<'_, ()> {
        let stopped = self.stopped();
        Box::pin(async {
            stopped.await?;
            Ok(())
        })
    }

    fn cut(&mut self) {
        // An error: it has arrived or was cut before.
        self.reset(0u32.into()).ok();
    }
}

/// If several Links are live, report the best selected path among them.
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Route {
    #[default]
    Unknown,
    Relay(RelayUrl),
    Direct,
}

fn selected(paths: PathList<'_>) -> Route {
    let Some(path) = paths.iter().find(|path| path.is_selected()) else {
        return Route::Unknown;
    };
    if path.is_ip() {
        Route::Direct
    } else if let TransportAddr::Relay(url) = path.remote_addr() {
        Route::Relay(url.clone())
    } else {
        Route::Unknown
    }
}

/// So many bytes of datagrams wait at most, on each connection. The oldest
/// give way.
pub const DATAGRAMS: usize = 4096;

/// noq's normal limit on unacknowledged stream bytes per connection.
pub(crate) const SEND_WINDOW: u64 = 10_000_000;

pub trait Socket: Send + Sync {
    fn remote(&self) -> DeviceId;
    fn route(&self) -> Route {
        Route::Unknown
    }
    fn same_house(&self) -> bool {
        self.selected_ip().is_some_and(|(_, local)| local)
    }
    /// The selected direct path and its cost estimate from one snapshot.
    fn selected_ip(&self) -> Option<(std::net::IpAddr, bool)> {
        None
    }
    fn set_send_window(&self, _bytes: u64) {}
    /// The initial snapshot closes the gap between Hello and subscription.
    fn routes(&self) -> Pin<Box<dyn Stream<Item = Route> + Send + '_>> {
        Box::pin(n0_future::stream::pending())
    }
    /// The relay this connection was set up through, even if a direct path
    /// has replaced it since.
    fn relay(&self) -> Option<RelayUrl> {
        None
    }
    fn network_stream(&self, outgoing: bool) -> IoFuture<'_, Streams>;
    /// Open when outgoing, otherwise accept. Only after the network Hello.
    /// QUIC counts even unaccepted streams against the peer's per-Link limit.
    /// The iroh accept path raises it from the default 100 to `u32::MAX`.
    /// At the limit, opens must wait for credit as `open_bi` does, never close the Link.
    fn audience_stream(&self, _outgoing: bool) -> IoFuture<'_, AudienceStream> {
        Box::pin(async { anyhow::bail!("socket does not support audience streams") })
    }
    /// Start a one-way stream of this kind. Only after the network Hello.
    fn open_one_way(&self, _kind: Kind) -> IoFuture<'_, Box<dyn OneWay>> {
        Box::pin(std::future::pending())
    }
    /// The next one-way stream of the peer, from its kind byte on. Dropping
    /// it tells the peer to stop. Whoever takes one keeps reading or drops
    /// it, however slow its consumer is: unread streams fill the window that
    /// sync on this connection shares.
    fn accept_one_way(&self) -> IoFuture<'_, Box<dyn AsyncRead + Unpin + Send>> {
        Box::pin(std::future::pending())
    }
    /// Whether the transport accepted it. It may still get lost, and an
    /// older one that still waits gives way to it.
    fn send_datagram(&self, _raw: Vec<u8>) -> bool {
        false
    }
    /// Only if at most so many bytes wait here. So what is less urgent takes
    /// no place from the rest.
    fn send_datagram_behind(&self, _raw: Vec<u8>, _waiting: usize) {}
    fn read_datagram(&self) -> IoFuture<'_, Vec<u8>> {
        Box::pin(std::future::pending())
    }
    fn close(&self);
}

pub trait Transport: Send + Sync {
    fn dial(&self, handle: Handle, addrs: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>>;
    /// A connection for the bytes of files, to a device with a live Link.
    fn files(&self, _peer: DeviceId) -> IoFuture<'_, Connection> {
        Box::pin(async { anyhow::bail!("transport does not support files") })
    }
    /// Whether this relay admits our device. The caller sets the time limit.
    fn check(&self, _relay: RelayUrl) -> IoFuture<'_, ()> {
        Box::pin(async { anyhow::bail!("transport does not support relays") })
    }
    /// Ends when nothing comes or goes here any more.
    fn closed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::pending())
    }
    /// Opens another one like it.
    fn opener(&self) -> Arc<dyn Opener> {
        Arc::new(OnlyOnce)
    }
}

/// Holds nothing of what it opened: a port is free only once every handle of
/// the old endpoint is gone.
pub trait Opener: Send + Sync {
    fn open(self: Arc<Self>) -> IoFuture<'static, (Endpoint, Arc<dyn Transport>)>;
}

struct OnlyOnce;

impl Opener for OnlyOnce {
    fn open(self: Arc<Self>) -> IoFuture<'static, (Endpoint, Arc<dyn Transport>)> {
        Box::pin(async { anyhow::bail!("this transport opens only once") })
    }
}

/// A rejection, including a failed handshake, means we reached the peer.
pub(crate) fn unreachable(error: &anyhow::Error) -> bool {
    use iroh::endpoint::{ConnectError, ConnectWithOptsError, ConnectingError, ConnectionError};
    matches!(
        error.downcast_ref::<ConnectError>(),
        Some(
            ConnectError::Connect {
                source: ConnectWithOptsError::NoAddress { .. },
                ..
            } | ConnectError::Connecting {
                source: ConnectingError::ConnectionError {
                    source: ConnectionError::TimedOut,
                    ..
                },
                ..
            } | ConnectError::Connection {
                source: ConnectionError::TimedOut,
                ..
            }
        )
    )
}

/// The relay answered a check, and does not admit this device.
pub(crate) fn turned_away(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref(),
        Some(client::ConnectError::Handshake {
            source: handshake::Error::ServerDeniedAuth { .. },
            ..
        })
    )
}

impl Transport for Endpoint {
    fn dial(&self, handle: Handle, addrs: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            let remote = EndpointId::from_bytes(handle.peer.as_bytes())?;
            let addr = EndpointAddr::from_parts(remote, addrs);
            let conn = self.connect(addr, ALPN).await?;
            note_key_exchange(&conn);
            let socket: Arc<dyn Socket> = Arc::new(conn);
            Ok(socket)
        })
    }

    /// The Link has made the paths to this device known.
    fn files(&self, peer: DeviceId) -> IoFuture<'_, Connection> {
        Box::pin(async move {
            let remote = EndpointId::from_bytes(peer.as_bytes())?;
            Ok(self
                .connect(EndpointAddr::from(remote), iroh_blobs::ALPN)
                .await?)
        })
    }

    /// A connection beside iroh's own, so our home and Links stay put.
    fn check(&self, relay: RelayUrl) -> IoFuture<'_, ()> {
        Box::pin(async move {
            let dns = self.dns_resolver()?.clone();
            ClientBuilder::new(relay, self.secret_key().clone(), dns)
                .tls_client_config(self.tls_config().clone())
                .connect()
                .await?;
            Ok(())
        })
    }
}

/// The key exchange that a connection agreed on.
pub fn key_exchange(conn: &Connection) -> Option<NamedGroup> {
    let data = conn.handshake_data()?.downcast::<HandshakeData>().ok()?;
    data.negotiated_key_exchange_group
}

/// A line in the log that a person can send, once per run for each group:
/// 4588 is the hybrid X25519MLKEM768, 24 is secp384r1, which apps before
/// 0.0.5 agree on. This runs before the peer is known to be a member, so
/// whoever dials must not be able to add lines without end.
fn note_key_exchange(conn: &Connection) {
    static WRITTEN: AtomicU8 = AtomicU8::new(0);
    let key_exchange = key_exchange(conn).map_or(0, u16::from);
    // The hybrid, the three groups of ring, and one bit for all others.
    let known = [0x11ec, 24, 29, 23]
        .iter()
        .position(|&group| group == key_exchange);
    let bit = 1 << known.unwrap_or(4);
    if WRITTEN.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        tracing::warn!(key_exchange);
    }
}

async fn stream(conn: &Connection, outgoing: bool) -> Result<(SendStream, RecvStream)> {
    Ok(if outgoing {
        conn.open_bi().await?
    } else {
        conn.accept_bi().await?
    })
}

pub(crate) fn file_route(
    socket: &dyn Socket,
    path: &mut lalia_proto::link::LocalPath,
) -> lalia_proto::files::FileRoute {
    use lalia_proto::files::FileRoute;
    if let Some((ip, local)) = socket.selected_ip() {
        if path.observe(Some(ip), local) {
            FileRoute::Local
        } else {
            FileRoute::outside(ip)
        }
    } else {
        path.observe(None, false);
        match socket.route() {
            Route::Relay(url) => FileRoute::Relay(url.to_string()),
            Route::Unknown | Route::Direct => FileRoute::Unknown,
        }
    }
}

impl Socket for Connection {
    fn remote(&self) -> DeviceId {
        DeviceId::from_bytes(*self.remote_id().as_bytes())
    }

    fn route(&self) -> Route {
        selected(self.paths())
    }

    fn selected_ip(&self) -> Option<(std::net::IpAddr, bool)> {
        let paths = self.paths();
        let path = paths.iter().find(|p| p.is_selected())?;
        let TransportAddr::Ip(remote) = path.remote_addr() else {
            return None;
        };
        // The local IP on a direct path is the current interface address,
        // unlike a public address reported by a relay.
        let own = if let LocalTransportAddr::Ip(Some(ip)) = path.local_addr() {
            std::slice::from_ref(ip)
        } else {
            &[]
        };
        let ip = remote.ip();
        Some((
            ip,
            lalia_proto::link::same_house(ip, own, self.rtt(path.id())),
        ))
    }

    fn set_send_window(&self, bytes: u64) {
        Connection::set_send_window(self, bytes);
    }

    fn routes(&self) -> Pin<Box<dyn Stream<Item = Route> + Send + '_>> {
        Box::pin(self.paths_stream().map(selected))
    }

    fn relay(&self) -> Option<RelayUrl> {
        let paths = self.paths();
        let first = paths.get(PathId::ZERO)?;
        let TransportAddr::Relay(url) = first.remote_addr() else {
            return None;
        };
        Some(url.clone())
    }

    fn network_stream(&self, outgoing: bool) -> IoFuture<'_, Streams> {
        Box::pin(async move {
            let (send, recv) = stream(self, outgoing).await?;
            let streams: Streams = (Box::new(send), Box::new(recv));
            Ok(streams)
        })
    }

    fn audience_stream(&self, outgoing: bool) -> IoFuture<'_, AudienceStream> {
        Box::pin(async move {
            // Long-lived sessions must leave room for new audiences after Hello.
            if !outgoing {
                self.set_max_concurrent_bi_streams(VarInt::from_u32(u32::MAX));
            }
            let (send, recv) = stream(self, outgoing).await?;
            Ok(AudienceStream {
                send: Box::new(Sender(Some(send))),
                recv: Box::new(Receiver(Some(recv))),
            })
        })
    }

    fn send_datagram(&self, raw: Vec<u8>) -> bool {
        // It only fails when the connection ends or cannot carry it.
        Connection::send_datagram(self, raw.into()).is_ok()
    }

    fn send_datagram_behind(&self, raw: Vec<u8>, waiting: usize) {
        if self.datagram_send_buffer_space() + waiting >= DATAGRAMS {
            Socket::send_datagram(self, raw);
        }
    }

    fn read_datagram(&self) -> IoFuture<'_, Vec<u8>> {
        Box::pin(async move { Ok(Connection::read_datagram(self).await?.to_vec()) })
    }

    fn open_one_way(&self, kind: Kind) -> IoFuture<'_, Box<dyn OneWay>> {
        Box::pin(async move {
            let mut send = self.open_uni().await?;
            send.write_all(&[kind.code()]).await?;
            let send: Box<dyn OneWay> = Box::new(send);
            Ok(send)
        })
    }

    fn accept_one_way(&self) -> IoFuture<'_, Box<dyn AsyncRead + Unpin + Send>> {
        Box::pin(async move {
            let recv: Box<dyn AsyncRead + Unpin + Send> = Box::new(self.accept_uni().await?);
            Ok(recv)
        })
    }

    fn close(&self) {
        self.close(0u32.into(), b"link ended");
    }
}

fn code(reason: Reason) -> VarInt {
    VarInt::from_u32(match reason {
        // Our end of a session that the peer already ended.
        Reason::Restart | Reason::PeerFailed => 1,
        Reason::Permission => 2,
        Reason::Protocol => 3,
        Reason::UnknownAudience => 4,
        Reason::Local => 5,
    })
}

fn reason(code: VarInt) -> Option<Reason> {
    match code.into_inner() {
        1 => Some(Reason::Restart),
        2 => Some(Reason::Permission),
        3 => Some(Reason::Protocol),
        4 => Some(Reason::UnknownAudience),
        5 => Some(Reason::Local),
        _ => None,
    }
}

struct Sender(Option<SendStream>);
struct Receiver(Option<RecvStream>);

impl SendHalf for Sender {
    fn poll_write(&mut self, cx: &mut Context<'_>, bytes: &[u8]) -> Transfer {
        let send = self.0.as_mut().ok_or(None)?;
        Pin::new(send)
            .poll_write(cx, bytes)
            .map_err(|err| match err {
                WriteError::Stopped(code) => reason(code),
                WriteError::ConnectionLost(_)
                | WriteError::ClosedStream
                | WriteError::ZeroRttRejected => None,
            })
    }

    fn reset(&mut self, reason: Reason) {
        if let Some(mut send) = self.0.take() {
            send.reset(code(reason)).ok();
        }
    }
}

impl RecvHalf for Receiver {
    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Transfer {
        let recv = self.0.as_mut().ok_or(None)?;
        recv.poll_read(cx, buf).map_err(|err| match err {
            ReadError::Reset(code) => reason(code),
            ReadError::ConnectionLost(_) | ReadError::ClosedStream | ReadError::ZeroRttRejected => {
                None
            }
        })
    }

    fn stop(&mut self, reason: Reason) {
        if let Some(mut recv) = self.0.take() {
            recv.stop(code(reason)).ok();
        }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.reset(Reason::Local);
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop(Reason::Local);
    }
}

#[derive(Debug)]
struct Handler(Weak<Node>);

/// The only place that says what a device takes from others, at the start
/// and after its endpoint was replaced.
pub(crate) fn router(endpoint: Endpoint, node: &Weak<Node>, files: impl ProtocolHandler) -> Router {
    let _network = crate::tasks::network().enter();
    Router::builder(endpoint)
        .accept(ALPN, Handler(node.clone()))
        .accept(iroh_blobs::ALPN, files)
        .spawn()
}

impl ProtocolHandler for Handler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        crate::tasks::assert_network();
        note_key_exchange(&conn);
        if let Some(node) = self.0.upgrade() {
            let tasks = node.tasks.clone();
            tasks.spawn(async move { accept_link(&node, Arc::new(conn)) });
        } else {
            conn.close(0u32.into(), b"unavailable");
        }
        Ok(())
    }
}
