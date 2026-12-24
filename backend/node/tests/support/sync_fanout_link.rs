//! One real QUIC connection. Observe stream allocation separately from
//! the first write: the scheduler need not write in allocation order.
use super::{partition, seed_dev, seed_sk, setup};
use iroh::Endpoint;
use iroh::endpoint::{Connection, presets};
use lalia_node::SignedEnvelope;
use lalia_node::link_io::{ALPN, AudienceStream, IoFuture, SendHalf, Socket, Streams, Transport};
use lalia_node::sync::Node;
use lalia_proto::ids::DeviceId;
use lalia_proto::link::Handle;
use lalia_proto::sync::pair::Reason;
use lalia_proto::sync::{Message, Open};
use std::future::{pending, poll_fn};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

// Only L has a route. Keep the reverse dial outstanding until shutdown.
enum Route {
    Outgoing(Mutex<Option<Arc<dyn Socket>>>),
    IncomingOnly,
}

impl Transport for Route {
    fn dial(&self, handle: Handle, _: Vec<iroh::TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        let Self::Outgoing(route) = self else {
            return Box::pin(pending());
        };
        let socket = route.lock().unwrap().take().expect("second dial");
        assert_eq!(socket.remote(), handle.peer);
        Box::pin(async move { Ok(socket) })
    }
}

#[derive(Default)]
pub struct Log {
    pub streams: Vec<Option<Open>>,
    pub blocked: usize,
    pub ended: bool,
}

struct Wire {
    connection: Connection,
    release: CancellationToken,
    log: watch::Sender<Log>,
}

impl Socket for Wire {
    fn remote(&self) -> DeviceId {
        Socket::remote(&self.connection)
    }

    fn network_stream(&self, outgoing: bool) -> IoFuture<'_, Streams> {
        self.connection.network_stream(outgoing)
    }

    fn audience_stream(&self, outgoing: bool) -> IoFuture<'_, AudienceStream> {
        if !outgoing {
            return self.connection.audience_stream(false);
        }
        Box::pin(async move {
            self.release.cancelled().await;
            // Observe Pending on the driver's actual open, after the gate.
            // The same future and waker remain in service for stream credit.
            let mut open = self.connection.audience_stream(true);
            let mut blocked = false;
            let io = poll_fn(|cx| {
                let result = open.as_mut().poll(cx);
                if result.is_pending() && !blocked {
                    self.log.send_modify(|log| log.blocked += 1);
                    blocked = true;
                }
                result
            })
            .await?;
            let mut index = 0;
            self.log.send_modify(|log| {
                log.blocked -= usize::from(blocked);
                index = log.streams.len();
                log.streams.push(None);
            });
            Ok(AudienceStream {
                send: Box::new(FirstWrite {
                    send: io.send,
                    index: Some(index),
                    log: self.log.clone(),
                }),
                recv: io.recv,
            })
        })
    }

    fn close(&self) {
        self.log.send_modify(|log| log.ended = true);
        Socket::close(&self.connection);
    }
}

struct FirstWrite {
    send: Box<dyn SendHalf>,
    index: Option<usize>,
    log: watch::Sender<Log>,
}

impl SendHalf for FirstWrite {
    fn poll_write(
        &mut self,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<Result<usize, Option<Reason>>> {
        let result = self.send.poll_write(cx, bytes);
        if matches!(result, Poll::Ready(Ok(n)) if n > 0)
            && let Some(index) = self.index.take()
        {
            // The first call offers the entire encoded Open, even when
            // the transport accepts only a prefix. Check acceptance at H too.
            let Message::Open(open) = Message::decode(bytes).unwrap() else {
                panic!("first audience frame was not Open");
            };
            self.log.send_modify(|log| log.streams[index] = Some(open));
        }
        result
    }

    fn reset(&mut self, reason: Reason) {
        self.log.send_modify(|log| log.ended = true);
        self.send.reset(reason);
    }
}

pub struct Link {
    pub low: Arc<Node>,
    pub high: Arc<Node>,
    receiver: Connection,
    release: CancellationToken,
    pub log: watch::Receiver<Log>,
}

async fn endpoint(port: &Arc<partition::Port>, seed: u8) -> Endpoint {
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(iroh::SecretKey::from_bytes(&seed_sk(seed).to_bytes()))
        .alpns(vec![ALPN.to_vec()]);
    port.configure(builder).bind().await.unwrap()
}

pub async fn connect(mut seeds: [u8; 2], roster: SignedEnvelope) -> Link {
    seeds.sort_by_key(|&seed| seed_dev(seed));
    let [l, h] = seeds;
    let (_, a, b) = partition::pair();
    let (client, server) = tokio::join!(endpoint(&a, l), endpoint(&b, h));
    // Own the connection before the routers start, then observe the
    // production Socket implementation throughout Hello and all traffic.
    let (outgoing, incoming) = tokio::join!(client.connect(b.addr(server.id()), ALPN), async {
        server.accept().await.unwrap().await.unwrap()
    });
    let (tx, log) = watch::channel(Log::default());
    let release = CancellationToken::new();
    let wire = |connection| -> Arc<dyn Socket> {
        Arc::new(Wire {
            connection,
            release: release.clone(),
            log: tx.clone(),
        })
    };
    let online = |seed, endpoint, route| {
        setup(
            seed,
            Default::default(),
            endpoint,
            Arc::new(route),
            1_700_000_000_000,
        )
    };
    let route = Route::Outgoing(Mutex::new(Some(wire(outgoing.unwrap()))));
    let high = Node::open(online(h, server, Route::IncomingOnly))
        .await
        .unwrap();
    let low = Node::open(online(l, client, route)).await.unwrap();
    high.apply_roster(roster.clone()).await.unwrap();
    low.apply_roster(roster).await.unwrap();
    high.accept_link(wire(incoming.clone()));
    Link {
        low,
        high,
        receiver: incoming,
        release,
        log,
    }
}

impl Link {
    pub fn credit_sent(&self) -> bool {
        self.receiver.stats().frame_tx.max_streams_bidi > 0
    }

    pub async fn opens(&mut self, minimum: usize, total: usize) -> Vec<Open> {
        self.release.cancel();
        let log = self
            .log
            .wait_for(|log| {
                assert!(!log.ended);
                assert!(log.streams.len() <= total);
                log.streams.len() >= minimum
                    && log.blocked + log.streams.len() == total
                    && log.streams.iter().all(Option::is_some)
            })
            .await
            .unwrap();
        log.streams.iter().flatten().copied().collect()
    }
}
