//! Two sides of a QUIC connection, driven by hand, without sockets and with an
//! invented clock.
use noq_proto::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use noq_proto::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use noq_proto::rustls::crypto::{CryptoProvider, ring};
use noq_proto::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use noq_proto::rustls::server::AlwaysResolvesServerRawPublicKeys;
use noq_proto::rustls::sign::CertifiedKey;
use noq_proto::rustls::version::TLS13;
use noq_proto::rustls::{self, DigitallySignedStruct, SignatureScheme};
use noq_proto::{
    ClientConfig, Connection, ConnectionHandle, DatagramEvent, Endpoint, EndpointConfig, Event,
    FourTuple, PathError, PathEvent, PathId, PathStatus, ServerConfig, TransportConfig,
};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const STOCK: u32 = 8;
pub const LATENCY: Duration = Duration::from_millis(1);

/// This test is not about who the server is.
#[derive(Debug)]
struct Anyone;

impl ServerCertVerifier for Anyone {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        unreachable!("QUIC has TLS 1.3")
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[expect(deprecated, reason = "the ring provider that iroh is built with here")]
fn configs() -> (ClientConfig, ServerConfig) {
    let mut transport = TransportConfig::default();
    transport
        .max_idle_timeout(None)
        .max_concurrent_multipath_paths(STOCK)
        .default_path_max_idle_timeout(Some(Duration::from_secs(15)))
        .default_path_keep_alive_interval(Some(Duration::from_secs(5)));
    let transport = Arc::new(transport);
    let provider: Arc<CryptoProvider> = Arc::new(ring::default_provider());

    let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Anyone))
        .with_no_client_auth();
    let mut client = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()));
    client.transport_config(transport.clone());

    // The fixed beginnings of an Ed25519 key in PKCS 8 and of its public half.
    let seed = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
    let mut private = hex::decode("302e020100300506032b657004220420").unwrap();
    private.extend(seed.to_bytes());
    let mut public = hex::decode("302a300506032b6570032100").unwrap();
    public.extend(seed.verifying_key().to_bytes());
    let key = provider
        .key_provider
        .load_private_key(PrivatePkcs8KeyDer::from(private).into())
        .unwrap();
    let key = Arc::new(CertifiedKey::new(vec![public.into()], key));
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(key)));
    let mut server = ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()));
    server.transport_config(transport);
    (client, server)
}

pub struct Side {
    addr: SocketAddr,
    endpoint: Endpoint,
    conn: Option<(ConnectionHandle, Connection)>,
    pub events: Vec<PathEvent>,
}

pub struct Datagram {
    due: Instant,
    pub from: SocketAddr,
    pub to: SocketAddr,
    bytes: Vec<u8>,
}

pub struct Pair {
    pub now: Instant,
    pub client: Side,
    pub server: Side,
    /// The server's other address.
    pub second: SocketAddr,
    /// Whether the network loses this one.
    pub loses: Box<dyn FnMut(&Datagram) -> bool>,
    under_way: VecDeque<Datagram>,
}

impl Pair {
    pub fn connect() -> Self {
        let (client, server) = configs();
        let side = |addr: &str, server| Side {
            addr: addr.parse().unwrap(),
            endpoint: Endpoint::new(Arc::new(EndpointConfig::default()), server, false),
            conn: None,
            events: Vec::new(),
        };
        let mut pair = Self {
            now: Instant::now(),
            client: side("192.0.2.1:1", None),
            server: side("192.0.2.2:2", Some(Arc::new(server))),
            second: "198.51.100.2:2".parse().unwrap(),
            loses: Box::new(|_| false),
            under_way: VecDeque::new(),
        };
        let (now, to) = (pair.now, pair.server.addr);
        let conn = pair.client.endpoint.connect(now, client, to, "server");
        pair.client.conn = Some(conn.unwrap());
        pair.run(Duration::from_secs(1));
        assert!(!pair.client.conn().is_handshaking());
        pair
    }

    pub fn open_second(&mut self) -> Result<PathId, PathError> {
        let (now, second) = (self.now, FourTuple::from_remote(self.second));
        self.client
            .conn()
            .open_path(second, PathStatus::Backup, now)
    }

    /// Lets this much time pass, from one event to the next.
    pub fn run(&mut self, time: Duration) {
        let end = self.now + time;
        loop {
            for side in [&mut self.client, &mut self.server] {
                side.settle(self.now, &mut self.under_way);
            }
            let timers = [&self.client, &self.server].map(|side| side.conn.as_ref());
            let timers = timers.into_iter().flatten();
            let next = timers
                .filter_map(|(_, conn)| conn.poll_timeout())
                .chain(self.under_way.front().map(|datagram| datagram.due))
                .min();
            let Some(next) = next.filter(|&next| next <= end) else {
                self.now = end;
                return;
            };
            self.now = self.now.max(next);
            while self.under_way.front().is_some_and(|d| d.due <= self.now) {
                let datagram = self.under_way.pop_front().unwrap();
                if (self.loses)(&datagram) {
                    continue;
                }
                let to_client = datagram.to == self.client.addr;
                let to = if to_client {
                    &mut self.client
                } else {
                    &mut self.server
                };
                to.receive(self.now, datagram, &mut self.under_way);
            }
        }
    }
}

impl Side {
    pub fn conn(&mut self) -> &mut Connection {
        &mut self.conn.as_mut().unwrap().1
    }

    fn settle(&mut self, now: Instant, under_way: &mut VecDeque<Datagram>) {
        let Some((handle, conn)) = &mut self.conn else {
            return;
        };
        conn.handle_timeout(now);
        loop {
            while let Some(event) = conn.poll_endpoint_events() {
                if let Some(event) = self.endpoint.handle_event(*handle, event) {
                    conn.handle_event(event);
                }
            }
            while let Some(event) = conn.poll() {
                match event {
                    Event::Path(event) => self.events.push(event),
                    Event::ConnectionLost { reason } => panic!("connection lost: {reason}"),
                    Event::HandshakeDataReady
                    | Event::Connected
                    | Event::HandshakeConfirmed
                    | Event::Stream(_)
                    | Event::DatagramReceived
                    | Event::DatagramsUnblocked
                    | Event::NatTraversal(_) => {}
                }
            }
            let mut bytes = Vec::new();
            let Some(sent) = conn.poll_transmit(now, NonZeroUsize::MIN, &mut bytes) else {
                return;
            };
            under_way.push_back(Datagram {
                due: now + LATENCY,
                from: sent
                    .src_ip
                    .map_or(self.addr, |ip| (ip, self.addr.port()).into()),
                to: sent.destination,
                bytes,
            });
        }
    }

    fn receive(&mut self, now: Instant, datagram: Datagram, under_way: &mut VecDeque<Datagram>) {
        let Datagram {
            from, to, bytes, ..
        } = datagram;
        let path = FourTuple::new(from, Some(to.ip()));
        let mut answer = Vec::new();
        let event = self
            .endpoint
            .handle(now, path, None, bytes[..].into(), &mut answer);
        match event {
            Some(DatagramEvent::NewConnection(incoming)) => {
                let conn = self.endpoint.accept(incoming, now, &mut answer, None);
                self.conn = Some(conn.unwrap_or_else(|error| panic!("{:?}", error.cause)));
            }
            Some(DatagramEvent::ConnectionEvent(_, event)) => {
                self.conn.as_mut().unwrap().1.handle_event(event);
            }
            Some(DatagramEvent::Response(sent)) => under_way.push_back(Datagram {
                due: now + LATENCY,
                from: to,
                to: sent.destination,
                bytes: answer,
            }),
            None => {}
        }
        self.settle(now, under_way);
    }
}
