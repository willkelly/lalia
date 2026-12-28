//! A later app may open one-way streams that this one does not know. The
//! peer here is a bare endpoint, so it can send whatever it likes.
#[path = "support/relay_peers.rs"]
#[allow(dead_code)]
mod peers;

use std::sync::Arc;

use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, TransportAddr};
use lalia_node as lalia;
use lalia_node::link_io::{ALPN, DATAGRAMS, Socket};
use lalia_node::sync::Node;
use lalia_node::{CoreConfig, builtin_features};
use lalia_proto::link::{Frame, State};
use lalia_proto::note::Kind;
use peers::{Time, device};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn endpoint(seed: u8) -> Endpoint {
    let transport = QuicTransportConfig::builder().datagram_send_buffer_size(DATAGRAMS);
    let builder = Endpoint::builder(presets::Minimal)
        .transport_config(transport.build())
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
        capabilities: None,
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
    let mut progress = node.watch_progress().unwrap();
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

/// A share that wants more than the path carries leaves room for a message:
/// the streams take turns with each packet, so it does not wait for the
/// pictures before it. One thread, so nothing leaves between the writes.
#[tokio::test]
async fn a_message_does_not_wait_behind_pictures() {
    const PICTURES: usize = 1_000_000;
    let (near, far) = (endpoint(1).await, endpoint(2).await);
    let ports = far.bound_sockets().into_iter().map(TransportAddr::Ip);
    let to = EndpointAddr::from_parts(far.id(), ports);
    let (ours, theirs) = tokio::join!(near.connect(to, ALPN), async {
        far.accept().await.unwrap().await.unwrap()
    });
    let ours: Arc<dyn Socket> = Arc::new(ours.unwrap());
    let mut pictures = ours.open_one_way(Kind::Pictures).await.unwrap();
    let mut message = ours.open_one_way(Kind::Live).await.unwrap();
    pictures.write_all(&vec![7; PICTURES]).await.unwrap();
    message.write_all(&[7; 2000]).await.unwrap();
    message.shutdown().await.unwrap();
    let read = std::cell::Cell::new(0);
    let receive = async || {
        let mut stream = theirs.accept_uni().await.unwrap();
        if stream.read_u8().await.unwrap() == Kind::Live.code() {
            assert_eq!(stream.read_to_end(PICTURES).await.unwrap().len(), 2000);
            return read.get();
        }
        let mut part = vec![0; 1 << 16];
        while read.get() < PICTURES {
            let size = stream.read(&mut part).await.unwrap().unwrap();
            read.set(read.get() + size);
        }
        PICTURES
    };
    let (one, other) = tokio::join!(receive(), receive());
    let before = one.min(other);
    println!("the message came after {before} bytes of pictures");
    assert!(before < 50_000, "after {before} bytes of pictures");
}

/// Nothing leaves here between the packets, as on a path that is full. The
/// sound of a shared app has to stand back then, and no word is lost.
#[tokio::test]
async fn a_voice_comes_before_the_sound_of_an_app() {
    const VOICE: u8 = 0;
    const WORDS: u8 = 25;
    let (near, far) = (endpoint(1).await, endpoint(2).await);
    let ports = far.bound_sockets().into_iter().map(TransportAddr::Ip);
    let to = EndpointAddr::from_parts(far.id(), ports);
    let (ours, theirs) = tokio::join!(near.connect(to, ALPN), async {
        far.accept().await.unwrap().await.unwrap()
    });
    let ours: Arc<dyn Socket> = Arc::new(ours.unwrap());
    for word in 0..WORDS {
        ours.send_datagram_behind([&[1, word][..], &[7; 350]].concat(), 1024);
        ours.send_datagram([&[VOICE, word][..], &[7; 93]].concat());
    }
    let (mut words, mut sound) = (Vec::new(), 0);
    while words.last() != Some(&(WORDS - 1)) {
        let packet = theirs.read_datagram().await.unwrap();
        if packet[0] == VOICE {
            words.push(packet[1]);
        } else {
            sound += 1;
        }
    }
    assert_eq!(words, (0..WORDS).collect::<Vec<_>>());
    assert!((1..6).contains(&sound), "{sound} packets of the app");
}
