//! Real node setup shared by manual dispatch and connected histories.
#[path = "sync_fanout_link.rs"]
pub mod link;
#[path = "partition.rs"]
pub mod partition;

use super::profile::{common::*, network};
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{Connection, ConnectionError, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode};
use lalia_core::{CoreConfig, ManualClock, StoreFault};
use lalia_node::LinkClock;
use lalia_node::link_io::{ALPN, AudienceStream, IoFuture, Opener, Socket, Streams, Transport};
use lalia_node::sync::{Node, Setup};
use lalia_proto::ids::DeviceId;
use lalia_proto::link::{Frame, Handle, State};
use std::future::pending;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

pub const NOW: i64 = 50_000;

struct Frozen;

impl LinkClock for Frozen {
    fn now(&self) -> u64 {
        0
    }
    fn jitter(&self) -> u8 {
        0
    }
    fn until(&self, _: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(pending())
    }
}

/// An address of its own for each endpoint. The others remember the port of a
/// device that was closed, and on 127.0.0.1 another device, also one of
/// another test process, can have that port next.
fn own_address() -> Ipv4Addr {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    // Only 127.0.0.1 is there without a setting.
    if cfg!(target_os = "macos") {
        return Ipv4Addr::LOCALHOST;
    }
    let [_, _, a, b] = std::process::id().to_be_bytes();
    let [.., c] = (next % 254 + 1).to_be_bytes();
    Ipv4Addr::new(127, a, b, c)
}

// The Links of these tests never touch the endpoint. Only files do.
pub async fn endpoint(seed: u8) -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .secret_key(iroh::SecretKey::from_bytes(&seed_sk(seed).to_bytes()))
        .alpns(vec![ALPN.to_vec()])
        .clear_ip_transports()
        .bind_addr((own_address(), 0))
        .unwrap()
        .bind()
        .await
        .unwrap()
}

/// In the product the Link makes the addresses known.
pub fn introduce(a: &Node, b: &Node) {
    for (a, b) in [(a, b), (b, a)] {
        let b = b.endpoint();
        let addr = EndpointAddr::new(b.id()).with_ip_addr(b.bound_sockets()[0]);
        let a = a.endpoint();
        a.address_lookup()
            .unwrap()
            .add(MemoryLookup::from_endpoint_info([addr]));
    }
}

fn setup(
    seed: u8,
    store: CoreConfig,
    endpoint: Endpoint,
    transport: Arc<dyn Transport>,
    now: i64,
) -> Setup {
    Setup {
        store,
        limits: Default::default(),
        network: network(),
        service: seed_dev(250),
        signing: seed_sk(seed),
        encryption: Some(seed_enc(seed)),
        endpoint,
        transport,
        deadlines: Arc::new(Frozen),
        clock: Arc::new(ManualClock::new(now)),
        screen: Arc::new(lalia_screen::NoScreen),
        entropy: lalia_node::Entropy::system(),
    }
}

/// Files go over the endpoint, everything else over the route.
pub fn over(endpoint: Endpoint, transport: Option<Arc<dyn Transport>>) -> Arc<dyn Transport> {
    Arc::new(ManualRoute {
        endpoint,
        transport,
    })
}

struct ManualRoute {
    endpoint: Endpoint,
    transport: Option<Arc<dyn Transport>>,
}

impl Transport for ManualRoute {
    fn dial(
        &self,
        handle: Handle,
        addrs: Vec<iroh::TransportAddr>,
    ) -> IoFuture<'_, Arc<dyn Socket>> {
        match &self.transport {
            Some(route) => route.dial(handle, addrs),
            None => Box::pin(pending()),
        }
    }

    fn closed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        match &self.transport {
            Some(route) => route.closed(),
            None => Box::pin(pending()),
        }
    }

    fn opener(&self) -> Arc<dyn Opener> {
        // A manual history never signals closure. The endpoint supplies
        // the ordinary one-shot opener even before the first Link.
        self.transport.as_deref().unwrap_or(&self.endpoint).opener()
    }

    fn files(&self, peer: DeviceId) -> IoFuture<'_, Connection> {
        let dial = self.endpoint.files(peer);
        let route = self.transport.as_ref().map(|route| route.files(peer));
        Box::pin(async move {
            // A route never connects here. It can only keep the dial waiting.
            if let Some(route) = route {
                route.await.ok();
            }
            let dialled = dial.await;
            // A dial that nobody answers must end because something happened,
            // not because the network library gives up some time.
            if let Err(error) = &dialled
                && error.chain().any(|e| {
                    matches!(
                        e.downcast_ref::<ConnectionError>(),
                        Some(ConnectionError::TimedOut)
                    )
                })
            {
                pending::<()>().await;
            }
            dialled
        })
    }
}

pub async fn manual(
    seed: u8,
    core: &CoreConfig,
    transport: Option<Arc<dyn Transport>>,
) -> Arc<Node> {
    Node::manual(configured(seed, core, transport).await)
        .await
        .unwrap()
}

pub async fn configured(
    seed: u8,
    core: &CoreConfig,
    transport: Option<Arc<dyn Transport>>,
) -> Setup {
    let endpoint = endpoint(seed).await;
    let route = over(endpoint.clone(), transport);
    setup(seed, core.clone(), endpoint, route, NOW)
}

pub async fn launch(core: &CoreConfig) -> Arc<Node> {
    manual(1, core, None).await
}

pub fn commits(node: &Node, fail_at: Option<usize>) -> Arc<AtomicUsize> {
    let counter = Arc::new(AtomicUsize::new(0));
    node.set_store_fault(StoreFault::CommitHook {
        fail_at,
        counter: counter.clone(),
    });
    counter
}

struct Inbound(Mutex<Option<Streams>>);

impl Socket for Inbound {
    fn remote(&self) -> DeviceId {
        seed_dev(2)
    }
    fn network_stream(&self, outgoing: bool) -> IoFuture<'_, Streams> {
        assert!(!outgoing);
        let streams = self.0.lock().unwrap().take().unwrap();
        Box::pin(async move { Ok(streams) })
    }
    fn audience_stream(&self, outgoing: bool) -> IoFuture<'_, AudienceStream> {
        assert!(!outgoing);
        Box::pin(pending())
    }
    fn close(&self) {}
}

async fn frame(read: &mut DuplexStream) -> Frame {
    let mut prefix = [0; 4];
    read.read_exact(&mut prefix).await.unwrap();
    let mut raw = prefix.to_vec();
    raw.resize(4 + Frame::body_length(prefix).unwrap(), 0);
    read.read_exact(&mut raw[4..]).await.unwrap();
    Frame::decode(&raw).unwrap()
}

// Script only Hello. A higher reported head prevents any audience
// transfer. Presence proves the real driver finished processing Hello.
pub async fn contact(node: &Arc<Node>) -> (DuplexStream, DuplexStream) {
    assert_ne!(node.contact(seed_dev(2)), State::Linked);
    let (send, mut read) = duplex(1);
    let (recv, mut write) = duplex(1);
    node.accept_link(Arc::new(Inbound(Mutex::new(Some((
        Box::new(send),
        Box::new(recv),
    ))))));
    let hello = Frame::Hello {
        network: network(),
        start: [7; 16],
        version: 2,
        body_hash: [9; 32],
        capabilities: None,
    };
    write.write_all(&hello.encode().unwrap()).await.unwrap();
    assert!(matches!(
        frame(&mut read).await,
        Frame::Hello { version: 1, .. }
    ));
    assert!(matches!(frame(&mut read).await, Frame::Presence { .. }));
    assert_eq!(node.contact(seed_dev(2)), State::Linked);
    node.inspect_sync(|_, _, _, pairs| assert!(pairs.is_empty()));
    (read, write)
}
