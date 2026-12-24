//! Peers made of in-memory streams, for tests that look at where a node dials.
use super::lalia::link_io::{AudienceStream, IoFuture, Route, Socket, Streams, Transport};
use super::lalia::sync::{Node, Setup};
use super::lalia::{CoreConfig, LinkClock, ManualClock, SigningKey, X25519Secret};
use iroh::endpoint::Builder;
use iroh::{Endpoint, RelayUrl, SecretKey, TransportAddr};
use lalia_proto::ids::{AUDIENCE_TAG_CHANNEL, AudienceId, DeviceId, MemberId, NetworkId};
use lalia_proto::link::{Frame, Handle};
use lalia_proto::roster::{
    AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, MemberRecord, Role, RosterBody,
    sign_device_enrollment, sign_roster,
};
use lalia_proto::wire::SignedEnvelope;
use std::collections::BTreeSet;
use std::future::{Future, poll_fn};
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
use tokio::sync::{mpsc, oneshot, watch};

const NOW: i64 = 1_700_000_000_000;
const SERVICE: u8 = 250;

pub fn network() -> NetworkId {
    NetworkId::from_bytes([8; 32])
}

pub fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

pub fn secret(seed: u8) -> SecretKey {
    SecretKey::from_bytes(&[seed; 32])
}

pub fn device(seed: u8) -> DeviceId {
    DeviceId::from_bytes(key(seed).verifying_key().to_bytes())
}

/// One device per member. Member 1 is this node.
pub fn roster(version: u64, devices: &[(u8, bool)], room: &[u8]) -> SignedEnvelope {
    let member = |seed| MemberId::from_bytes([seed; 32]);
    let mut channel = [1; 32];
    channel[0] = AUDIENCE_TAG_CHANNEL;
    let members = devices.iter().map(|&(seed, _)| MemberRecord {
        first: vec![device(seed)],
        member_id: member(seed),
        role: if seed == 1 {
            Role::Founder
        } else {
            Role::Member
        },
        active: true,
        display_name: None,
    });
    let records = devices.iter().map(|&(seed, active)| {
        let enc_key = X25519Secret::from_bytes([seed; 32]).public_key();
        let proof = sign_device_enrollment(&key(seed), network(), member(seed), enc_key).unwrap();
        DeviceRecord {
            device_id: device(seed),
            kind: DeviceKind::MemberDevice {
                member_id: member(seed),
                enc_key,
                provenance: DeviceProvenance::ServiceReadmitted,
                enrollment_proof: Some(proof),
            },
            active,
        }
    });
    let body = RosterBody {
        network_id: network(),
        version,
        members: members.collect(),
        devices: records.collect(),
        audiences: vec![AudienceRecord {
            audience_id: AudienceId::from_bytes(channel),
            members: room.iter().map(|&seed| member(seed)).collect(),
            bridged: Some(false),
            initial_name: Some("General".into()),
            archived: None,
            dm_nonce: None,
            original_members: None,
        }],
    };
    sign_roster(&key(SERVICE), &body).unwrap()
}

pub fn url(port: u16) -> RelayUrl {
    format!("http://127.0.0.1:{port}").parse().unwrap()
}

/// Everything a test binds stays on loopback.
pub fn loopback(builder: Builder) -> Builder {
    builder
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
}

pub fn setup(
    seed: u8,
    endpoint: Endpoint,
    transport: Arc<dyn Transport>,
    store: CoreConfig,
    deadlines: Arc<dyn LinkClock>,
) -> Setup {
    Setup {
        store,
        limits: Default::default(),
        network: network(),
        service: device(SERVICE),
        signing: key(seed),
        encryption: Some(X25519Secret::from_bytes([seed; 32])),
        endpoint,
        transport,
        deadlines,
        clock: Arc::new(ManualClock::new(NOW)),
    }
}

/// The dialer, the relay task and the one for files each hold the clock for as
/// long as they run.
/// One that panicked or returned has let go of it already.
pub async fn shutdown<C: LinkClock>(node: &Node, clock: &Arc<C>) {
    let running = Arc::strong_count(clock);
    node.shutdown().await.unwrap();
    let ended = running - Arc::strong_count(clock);
    assert_eq!(
        ended, 3,
        "the dialer, the relay task or the one for files died early"
    );
}

/// Time moves only when the test says so.
#[derive(Default)]
pub struct Time {
    pub now: watch::Sender<u64>,
    /// The driver asks for jitter, under the writer, when an attempt or Link
    /// ends, and for a new deadline after every other change.
    pub tick: watch::Sender<()>,
    /// The last deadline that was asked for.
    pub due: watch::Sender<u64>,
}

impl LinkClock for Time {
    fn now(&self) -> u64 {
        *self.now.borrow()
    }

    fn until(&self, due: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let mut now = self.now.subscribe();
        self.tick.send_replace(());
        self.due.send_replace(due);
        Box::pin(async move {
            now.wait_for(|&at| at >= due).await.unwrap();
        })
    }

    fn jitter(&self) -> u8 {
        self.tick.send_replace(());
        0
    }
}

pub struct Dial {
    pub handle: Handle,
    pub addrs: BTreeSet<TransportAddr>,
    pub reply: oneshot::Sender<anyhow::Result<Arc<dyn Socket>>>,
    /// Hears that the dial took the reply, or an error once it has ended.
    pub taken: oneshot::Receiver<()>,
}

struct Dials(mpsc::UnboundedSender<Dial>);

/// Letting go of a transport takes a moment, so that a node which does not
/// wait for it is noticed.
struct Slow;

impl Drop for Slow {
    fn drop(&mut self) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

pub fn transport() -> (Arc<dyn Transport>, mpsc::UnboundedReceiver<Dial>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(Dials(tx)), rx)
}

impl Transport for Dials {
    fn dial(&self, handle: Handle, addrs: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            let (reply, mut rx) = oneshot::channel();
            let (took, taken) = oneshot::channel();
            let mut dial = Some(Dial {
                handle,
                addrs: addrs.into_iter().collect(),
                reply,
                taken,
            });
            let _slow = Slow;
            // Seen only once it waits, so that a test which cancels it and
            // then replies knows which of the two came first.
            let socket = poll_fn(|cx| {
                let socket = Pin::new(&mut rx).poll(cx);
                if let Some(dial) = dial.take() {
                    self.0.send(dial).ok();
                }
                socket
            });
            let socket = socket.await?;
            took.send(()).ok();
            socket
        })
    }
}

/// The far end of a Link. Dropping it loses the Link.
pub struct Far {
    _ends: [DuplexStream; 2],
}

struct Near(DeviceId, Mutex<Option<Streams>>, Option<RelayUrl>);

impl Socket for Near {
    fn remote(&self) -> DeviceId {
        self.0
    }

    fn relay(&self) -> Option<RelayUrl> {
        self.2.clone()
    }

    fn route(&self) -> Route {
        Route::Direct
    }

    fn network_stream(&self, _: bool) -> IoFuture<'_, Streams> {
        let streams = self.1.lock().unwrap().take();
        Box::pin(async { streams.ok_or_else(|| anyhow::anyhow!("closed")) })
    }

    fn audience_stream(&self, _: bool) -> IoFuture<'_, AudienceStream> {
        Box::pin(std::future::pending())
    }

    fn close(&self) {
        self.1.lock().unwrap().take();
    }
}

/// The peer's Hello is in the buffer before the node reads.
async fn socket(
    peer: DeviceId,
    hello: Option<NetworkId>,
    relay: Option<RelayUrl>,
) -> (Arc<dyn Socket>, Far) {
    let (near_tx, far_rx) = duplex(1 << 20);
    let (mut far_tx, near_rx) = duplex(1 << 20);
    if let Some(network) = hello {
        let frame = Frame::Hello {
            network,
            start: *peer.as_bytes().first_chunk().unwrap(),
            version: 1,
            body_hash: [0; 32],
        };
        far_tx.write_all(&frame.encode().unwrap()).await.unwrap();
    }
    let streams: Streams = (Box::new(near_tx), Box::new(near_rx));
    let far = Far {
        _ends: [far_rx, far_tx],
    };
    (Arc::new(Near(peer, Mutex::new(Some(streams)), relay)), far)
}

pub async fn healthy(peer: DeviceId) -> (Arc<dyn Socket>, Far) {
    healthy_through(peer, None).await
}

pub async fn healthy_through(peer: DeviceId, relay: Option<RelayUrl>) -> (Arc<dyn Socket>, Far) {
    socket(peer, Some(network()), relay).await
}

pub async fn silent(peer: DeviceId) -> (Arc<dyn Socket>, Far) {
    socket(peer, None, None).await
}

pub async fn stranger(peer: DeviceId) -> (Arc<dyn Socket>, Far) {
    socket(peer, Some(NetworkId::from_bytes([9; 32])), None).await
}
