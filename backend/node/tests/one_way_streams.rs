//! A later app may open one-way streams that this one does not know. The
//! peer here is a bare endpoint, so it can send whatever it likes.
#[path = "support/relay_peers.rs"]
#[allow(dead_code)]
mod peers;

use std::sync::Arc;

use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, TransportAddr};
use lalia_node as lalia;
use lalia_node::link_io::{ALPN, Socket};
use lalia_node::sync::Node;
use lalia_node::{CoreConfig, builtin_features};
use lalia_proto::link::{Frame, State};
use peers::{Time, device};
use tokio::io::AsyncReadExt;

async fn endpoint(seed: u8) -> Endpoint {
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(peers::secret(seed))
        .alpns(vec![ALPN.to_vec()]);
    peers::loopback(builder).bind().await.unwrap()
}

/// The peer's side of a new connection, up to its Hello.
async fn greet(far: &Connection) -> (iroh::endpoint::SendStream, iroh::endpoint::RecvStream) {
    let (mut send, mut recv) = far.accept_bi().await.unwrap();
    let len = recv.read_u32().await.unwrap();
    let mut hello = vec![0; len.try_into().unwrap()];
    recv.read_exact(&mut hello).await.unwrap();
    let hello = Frame::Hello {
        network: peers::network(),
        start: [2; 16],
        version: 1,
        body_hash: [0; 32],
    };
    send.write_all(&hello.encode().unwrap()).await.unwrap();
    (send, recv)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_of_an_unknown_kind_is_stopped_and_the_link_stays() {
    let (near, far) = (endpoint(1).await, endpoint(2).await);
    let (transport, mut dials) = peers::transport();
    let store = CoreConfig::memory(builtin_features());
    let setup = peers::setup(1, near.clone(), transport, store, Arc::new(Time::default()));
    let node = Node::open(setup).await.unwrap();
    let roster = peers::roster(1, &[(1, true), (2, true)], &[1, 2]);
    node.apply_roster(roster).await.unwrap();
    let dial = dials.recv().await.unwrap();

    let ports = far.bound_sockets().into_iter().map(TransportAddr::Ip);
    let to = EndpointAddr::from_parts(far.id(), ports);
    let (ours, theirs) = tokio::join!(near.connect(to, ALPN), async {
        far.accept().await.unwrap().await.unwrap()
    });
    let ours: Arc<dyn Socket> = Arc::new(ours.unwrap());
    assert!(dial.reply.send(Ok(ours)).is_ok());
    let _network = greet(&theirs).await;
    let mut progress = node.watch_progress();
    while node.contact(device(2)) != State::Linked {
        progress.changed().await.unwrap();
    }

    // One that ends before it names its kind is no fault either.
    theirs.open_uni().await.unwrap().finish().unwrap();
    // More than may be open at once: a stopped one gives its place back.
    for kind in [0xfe, 0xff].into_iter().cycle().take(40) {
        let mut stream = theirs.open_uni().await.unwrap();
        stream.write_all(&[kind, 1, 2, 3]).await.unwrap();
        let stopped = stream.stopped().await.unwrap();
        assert!(stopped.is_some(), "kind {kind} was read to its end");
    }
    assert_eq!(theirs.close_reason(), None);
    assert_eq!(node.contact(device(2)), State::Linked);

    theirs.close(0u32.into(), b"");
    while node.contact(device(2)) == State::Linked {
        progress.changed().await.unwrap();
    }
    node.shutdown().await.unwrap();
}
