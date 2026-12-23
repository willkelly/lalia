//! Real node setup shared by manual dispatch and connected histories.
#[path = "sync_fanout_link.rs"]
pub mod link;
#[path = "partition.rs"]
pub mod partition;

use super::profile::{common::*, network};
use iroh::Endpoint;
use iroh::endpoint::presets;
use lalia_core::{CoreConfig, ManualClock, StoreFault};
use lalia_node::LinkClock;
use lalia_node::link_io::{ALPN, AudienceStream, IoFuture, Socket, Streams, Transport};
use lalia_node::sync::{Node, Setup};
use lalia_proto::ids::DeviceId;
use lalia_proto::link::{Frame, Handle, State};
use std::future::pending;
use std::pin::Pin;
use std::sync::atomic::AtomicUsize;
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

async fn endpoint(port: &Arc<partition::Port>, seed: u8) -> Endpoint {
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(iroh::SecretKey::from_bytes(&seed_sk(seed).to_bytes()))
        .alpns(vec![ALPN.to_vec()]);
    port.configure(builder).bind().await.unwrap()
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
    }
}

struct ManualRoute {
    _other_port: Arc<partition::Port>,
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
    let (_, port, other) = partition::pair();
    let route = Arc::new(ManualRoute {
        _other_port: other,
        transport,
    });
    setup(seed, core.clone(), endpoint(&port, seed).await, route, NOW)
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
        clock_ms: NOW,
        version: 2,
        body_hash: [9; 32],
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
