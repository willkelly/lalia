//! The relay task and real endpoints against relays on loopback that stop,
//! refuse and return. The endpoints have no UDP socket, so every connection
//! needs a relay. The generated histories for both relay tables are in
//! src/sync/relays_tests.rs. Here iroh decides when a Link is lost, so a test
//! takes up to a minute, and its cases run at once.
#[path = "../../test_common/network_notice.rs"]
mod network_notice;
#[path = "support/relay_peers.rs"]
#[allow(dead_code)]
mod peers;
#[path = "support/relay_server.rs"]
mod relay_server;
#[path = "support/voice_screen.rs"]
#[allow(dead_code)]
mod voice_screen;

use iroh::endpoint::{Builder, ConnectOptions, Connection, QuicTransportConfig, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, TransportAddr, Watcher};
use lalia_node as lalia;
use lalia_node::link_io::{ALPN, IoFuture, Opener, Socket, Transport};
use lalia_node::service_client::{News, SAYS_REMOVED, ServiceClient};
use lalia_node::sync::profile::{Relays, endpoint_builder};
use lalia_node::sync::{Node, Observation};
use lalia_node::{CoreConfig, LinkClock, builtin_features};
use lalia_proto::link::{Handle, State};
use lalia_proto::roster::{RosterBody, sign_roster};
use lalia_proto::service::general;
use n0_future::StreamExt;
use peers::{Dial, Time, device};
use relay_server::{Mode, Relay};
use std::collections::BTreeSet;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

type Urls = BTreeSet<RelayUrl>;

/// Two operators and one public relay.
struct Site([Arc<Relay>; 3]);

impl Site {
    async fn new(modes: [Mode; 3]) -> Self {
        let [a, b, c] = modes.map(Relay::start);
        Self([a.await, b.await, c.await])
    }

    fn url(&self, relay: usize) -> RelayUrl {
        self.0[relay].url.clone()
    }

    fn relays(&self) -> Relays {
        Relays::new([self.url(0), self.url(1)], vec![self.url(2)])
    }

    fn public(&self, urls: &Urls) -> bool {
        urls.contains(&self.0[2].url)
    }
}

/// Every map the relay task made, oldest first.
fn maps(node: &Node) -> watch::Receiver<Vec<Urls>> {
    let (tx, rx) = watch::channel(Vec::new());
    node.set_sync_observer(Some(Arc::new(move |fact| {
        if let Observation::RelayMap(urls) = fact {
            tx.send_modify(|all| all.push(urls));
        }
    })));
    rx
}

fn relay_only(relays: &Relays, seed: u8) -> Builder {
    endpoint_builder(Some(relays))
        .clear_ip_transports()
        .secret_key(peers::secret(seed))
}

fn memory() -> CoreConfig {
    CoreConfig::memory(builtin_features())
}

fn block_on(test: impl Future<Output = ()>) {
    network_notice::notice_network_changes();
    tokio::runtime::Runtime::new().unwrap().block_on(test);
}

/// Refuses device 3 until a dial has the new addresses. The clock stands
/// still, so only news brings the next one.
async fn redial(
    dials: &mut mpsc::UnboundedReceiver<Dial>,
    mut dial: Dial,
    old: &BTreeSet<TransportAddr>,
    new: &BTreeSet<TransportAddr>,
) -> Dial {
    while dial.addrs != *new {
        assert_eq!(dial.addrs, *old);
        // The node may have cancelled it already.
        dial.reply.send(Err(anyhow::anyhow!("refused"))).ok();
        dial = dials.recv().await.unwrap();
        assert_eq!(dial.handle.peer, device(3));
    }
    dial
}

/// The first operator is down, then returns. The second works only until both
/// peers were dialed, so that our home cannot be public before.
async fn home(second: Mode, public: Mode) {
    let site = Site::new([Mode::Down, Mode::Works, public]).await;
    let relays = site.relays();
    let endpoint = relay_only(&relays, 1).bind().await.unwrap();
    let mut status = endpoint.home_relay_status();
    let (transport, mut dials) = peers::transport();
    let time = Arc::new(Time::default());
    let setup = peers::setup(1, endpoint, transport, memory(), time.clone());
    let node = Node::open_with_relays(setup, relays).await.unwrap();
    let mut maps = maps(&node);
    let roster = peers::roster(1, &[(1, true), (2, true), (3, true)], &[1, 2, 3]);
    node.apply_roster(roster).await.unwrap();

    let at = |relays: &[usize]| -> BTreeSet<_> {
        let urls = relays.iter().map(|&i| TransportAddr::Relay(site.url(i)));
        urls.collect()
    };
    let mut far = None;
    let mut waiting = None;
    for _ in 0..2 {
        let dial = dials.recv().await.unwrap();
        assert_eq!(dial.addrs, at(&[0, 1]));
        if dial.handle.peer == device(2) {
            let (socket, end) = peers::healthy(device(2)).await;
            assert!(dial.reply.send(Ok(socket)).is_ok());
            far = Some(end);
        } else {
            waiting = Some(dial);
        }
    }
    // The fallback cancels a dial that has no Link yet.
    let mut progress = node.watch_progress().unwrap();
    while node.contact(device(2)) != State::Linked {
        progress.changed().await.unwrap();
    }
    site.0[1].set(second);
    let first = maps
        .wait_for(|all| all.iter().any(|urls| site.public(urls)))
        .await
        .unwrap()
        .clone();
    assert_eq!(first[0], BTreeSet::from([site.url(0)]), "second taken out");
    let (operators, every) = (at(&[0, 1]), at(&[0, 1, 2]));
    let dial = redial(&mut dials, waiting.unwrap(), &operators, &every).await;

    site.0[0].set(Mode::Works);
    let seen = first.len();
    maps.wait_for(|all| all[seen..].iter().any(|urls| !site.public(urls)))
        .await
        .unwrap();
    while !status
        .get()
        .iter()
        .any(|s| s.is_connected() && s.url() == &site.0[0].url)
    {
        status.updated().await.unwrap();
    }
    assert!(!site.public(maps.borrow().last().unwrap()));
    // A home that connects is news too.
    redial(&mut dials, dial, &every, &operators).await;
    assert_eq!(node.contact(device(2)), State::Linked, "home cut a Link");
    drop(far);
    peers::shutdown(&node, &time).await;
}

#[test]
fn home_moves_to_public_and_back() {
    block_on(async {
        let mut cases = JoinSet::new();
        for second in [Mode::Fails, Mode::Refuses] {
            for public in [Mode::Down, Mode::Works] {
                cases.spawn(home(second, public));
            }
        }
        while let Some(case) = cases.join_next().await {
            case.unwrap();
        }
    });
}

struct Real(Instant);

impl LinkClock for Real {
    fn now(&self) -> u64 {
        self.0.elapsed().as_millis().try_into().unwrap()
    }

    fn until(&self, due: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(tokio::time::sleep_until(
            self.0 + Duration::from_millis(due),
        ))
    }

    fn jitter(&self) -> u8 {
        0
    }
}

/// The addresses of each dial, and the relay that each one came up through.
#[derive(Default)]
struct Attempts {
    dials: Vec<BTreeSet<TransportAddr>>,
    relays: Vec<Option<RelayUrl>>,
    failed: Vec<(BTreeSet<TransportAddr>, String)>,
    conns: Vec<Connection>,
}

/// The last field says how many dials may go on. The others wait.
struct Recorder(Endpoint, watch::Sender<Attempts>, watch::Receiver<usize>);

impl Transport for Recorder {
    fn dial(&self, handle: Handle, addrs: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            let set: BTreeSet<_> = addrs.iter().cloned().collect();
            let mut count = 0;
            self.1.send_modify(|all| {
                all.dials.push(set.clone());
                count = all.dials.len();
            });
            self.2.clone().wait_for(|&go| go >= count).await?;
            let id = EndpointId::from_bytes(handle.peer.as_bytes())?;
            let addr = EndpointAddr::from_parts(id, addrs);
            let conn = self.0.connect(addr, ALPN).await.inspect_err(|error| {
                let failed = (set, format!("{error:#}"));
                self.1.send_modify(|all| all.failed.push(failed));
            })?;
            self.1.send_modify(|all| {
                all.relays.push(Socket::relay(&conn));
                all.conns.push(conn.clone());
            });
            let socket: Arc<dyn Socket> = Arc::new(conn);
            Ok(socket)
        })
    }

    fn check(&self, relay: RelayUrl) -> IoFuture<'_, ()> {
        self.0.check(relay)
    }
}

struct Device {
    node: Arc<Node>,
    clock: Arc<Real>,
    other: u8,
    maps: watch::Receiver<Vec<Urls>>,
    attempts: watch::Receiver<Attempts>,
    go: watch::Sender<usize>,
}

impl Device {
    async fn open(seed: u8, relays: Relays) -> Self {
        Self::start(seed, relays, None, usize::MAX).await
    }

    /// It has a direct address on this loopback interface too.
    async fn direct(seed: u8, relays: Relays, ip: IpAddr) -> Self {
        Self::start(seed, relays, Some(ip), usize::MAX).await
    }

    /// Its dial has begun and waits for `go`.
    async fn held(seed: u8, relays: Relays, ip: Option<IpAddr>) -> Self {
        let mut device = Self::start(seed, relays, ip, 0).await;
        let dialed = device.attempts.wait_for(|all| !all.dials.is_empty());
        dialed.await.unwrap();
        device
    }

    /// A device that has a Link does not dial, so the other one goes first.
    async fn second_link(&self) {
        self.until(|d| !d.links().is_empty()).await;
        self.go.send_replace(usize::MAX);
    }

    async fn start(seed: u8, relays: Relays, ip: Option<IpAddr>, go: usize) -> Self {
        let mut builder = relay_only(&relays, seed);
        if let Some(ip) = ip {
            builder = builder.bind_addr((ip, 0)).unwrap();
        }
        let endpoint = builder.bind().await.unwrap();
        let (tx, attempts) = watch::channel(Attempts::default());
        let (go, wait) = watch::channel(go);
        let transport = Arc::new(Recorder(endpoint.clone(), tx, wait));
        let clock = Arc::new(Real(Instant::now()));
        let setup = peers::setup(seed, endpoint, transport, memory(), clock.clone());
        let node = Node::open_with_relays(setup, relays).await.unwrap();
        let maps = maps(&node);
        node.apply_roster(roster(1)).await.unwrap();
        Self {
            node,
            clock,
            other: 3 - seed,
            maps,
            attempts,
            go,
        }
    }

    async fn shutdown(&self) {
        peers::shutdown(&self.node, &self.clock).await;
    }

    fn links(&self) -> BTreeSet<Handle> {
        self.node.inspect_sync(|keeper, _, _, _| {
            let peer = keeper.snapshot(device(self.other), 0);
            peer.map_or_else(BTreeSet::new, |p| p.links.keys().copied().collect())
        })
    }

    async fn until(&self, done: impl Fn(&Self) -> bool) {
        let mut progress = self.node.watch_progress().unwrap();
        while !done(self) {
            progress.changed().await.unwrap();
        }
    }

    /// The selected path of the last Link that this device dialed.
    async fn selects(&self, wanted: impl Fn(&TransportAddr) -> bool) {
        let conn = self.attempts.borrow().conns.last().unwrap().clone();
        let mut paths = conn.paths_stream();
        while !paths
            .next()
            .await
            .expect("the Link ended")
            .iter()
            .any(|path| path.is_selected() && wanted(path.remote_addr()))
        {}
    }

    /// The last Link that this device dialed has only relays left, or has ended.
    async fn loses_direct_path(&self) {
        let conn = self.attempts.borrow().conns.last().unwrap().clone();
        let mut paths = conn.paths_stream();
        while let Some(paths) = paths.next().await {
            if paths.iter().all(|path| path.remote_addr().is_relay()) {
                return;
            }
        }
    }

    /// Both devices dialed.
    async fn linked_directly(&self) {
        self.until(|d| d.links().len() == 2).await;
        self.selects(|addr| !addr.is_relay()).await;
    }

    async fn public(&mut self, site: &Site, used: bool) {
        let last = |all: &Vec<Urls>| all.last().is_some_and(|urls| site.public(urls) == used);
        self.maps.wait_for(last).await.unwrap();
    }
}

fn roster(version: u64) -> lalia_node::SignedEnvelope {
    peers::roster(version, &[(1, true), (2, true)], &[1, 2])
}

/// A dial that knows only the operators must not run into its timeout once
/// the public relay comes in.
#[test]
fn a_running_dial_follows_our_home_to_public() {
    block_on(async {
        let cases = [Mode::Refuses, Mode::Down, Mode::Silent].map(|mode| {
            tokio::spawn(async move {
                // The operators work until both devices have dialed, and those
                // dials wait until the public relay is in the map.
                let site = Site::new([Mode::Works; 3]).await;
                let mut a = Device::held(1, site.relays(), None).await;
                let mut b = Device::held(2, site.relays(), None).await;
                site.0[..2].iter().for_each(|relay| relay.set(mode));
                for device in [&mut a, &mut b] {
                    device.public(&site, true).await;
                    device.go.send_replace(1);
                }
                // The next dials wait too: a device with a Link has none.
                for device in [&mut a, &mut b] {
                    let next = device.attempts.wait_for(|all| all.dials.len() > 1);
                    drop(next.await.unwrap());
                }
                let public = TransportAddr::Relay(site.url(2));
                for device in [&a, &b] {
                    device.go.send_replace(usize::MAX);
                    device.until(|d| !d.links().is_empty()).await;
                    let all = device.attempts.borrow();
                    assert!(!all.dials[0].contains(&public), "began with operators");
                    let late = all.failed.iter().find(|(to, _)| !to.contains(&public));
                    assert!(late.is_none(), "{mode:?}: not cancelled: {late:?}");
                    assert!(all.dials[1].contains(&public), "went on with every relay");
                }
                a.shutdown().await;
                b.shutdown().await;
            })
        });
        for case in cases {
            case.await.unwrap();
        }
    });
}

async fn two_nodes(second: Mode) {
    let site = Site::new([Mode::Works, second, Mode::Works]).await;
    let forwarded = |relay: usize| site.0[relay].forwarded();
    let mut a = Device::held(1, site.relays(), None).await;
    let mut b = Device::open(2, site.relays()).await;
    let linked = |d: &Device| !d.links().is_empty();
    // Both Links, so that none of them can come up late and pass for new.
    a.second_link().await;
    a.until(|d| d.links().len() == 2).await;
    b.until(|d| d.links().len() == 2).await;
    assert!(forwarded(0) + forwarded(1) > 0);
    assert_eq!(
        forwarded(2),
        0,
        "public relay used beside a working operator"
    );

    let old = [a.links(), b.links()];
    site.0[0].set(Mode::Down);
    site.0[1].set(Mode::Down);
    a.public(&site, true).await;
    b.public(&site, true).await;
    a.until(|d| !d.links().is_subset(&old[0])).await;
    b.until(|d| !d.links().is_subset(&old[1])).await;
    assert!(forwarded(2) > 0);
    let relays = [&a, &b].map(|d| d.attempts.borrow().relays.clone());
    assert!(relays.concat().contains(&Some(site.url(2))));

    // The old Links may still be timing out. The new ones must stay.
    let new = |d: &Device, old: &BTreeSet<Handle>| d.links().difference(old).copied().collect();
    let new: [BTreeSet<Handle>; 2] = [new(&a, &old[0]), new(&b, &old[1])];
    site.0[0].set(Mode::Works);
    site.0[1].set(Mode::Works);
    a.public(&site, false).await;
    b.public(&site, false).await;
    for device in [&a, &b] {
        let mut status = device.node.endpoint().home_relay_status();
        while !status
            .get()
            .iter()
            .any(|s| s.is_connected() && s.url() != &site.0[2].url)
        {
            status.updated().await.unwrap();
        }
    }
    a.node.apply_roster(roster(2)).await.unwrap();
    b.until(|d| d.node.trust().unwrap().roster().version() == 2)
        .await;
    assert!(new[0].is_subset(&a.links()) && new[1].is_subset(&b.links()));

    // A new process finds its peer through an operator again.
    b.shutdown().await;
    a.until(|d| !linked(d)).await;
    let before = forwarded(0) + forwarded(1);
    let b = Device::open(2, site.relays()).await;
    b.until(linked).await;
    a.until(linked).await;
    assert!(forwarded(0) + forwarded(1) > before);
    a.shutdown().await;
    b.shutdown().await;
}

#[test]
fn two_nodes_move_to_public_and_back() {
    block_on(async {
        let cases = [Mode::Down, Mode::Works].map(|second| tokio::spawn(two_nodes(second)));
        for case in cases {
            case.await.unwrap();
        }
    });
}

/// Device 1 dials an absent peer until it also tries the public relay. Then
/// the peer comes up behind one relay, and leaves. Returns the next dial.
async fn dial_after_link_through(relay: usize) -> (BTreeSet<TransportAddr>, Site) {
    let site = Site::new([Mode::Works, Mode::Down, Mode::Works]).await;
    let mut a = Device::open(1, site.relays()).await;
    let every = |addrs: &BTreeSet<_>| addrs.contains(&TransportAddr::Relay(site.url(2)));
    a.attempts
        .wait_for(|all| all.dials.last().is_some_and(every))
        .await
        .unwrap();
    assert!(
        !every(&a.attempts.borrow().dials[0]),
        "began with operators"
    );
    assert!(a.maps.borrow().is_empty(), "our own home never moved");

    let relays = if relay == 2 {
        let dead = [
            Relay::start(Mode::Down).await,
            Relay::start(Mode::Down).await,
        ];
        Relays::new(dead.map(|r| r.url.clone()), vec![site.url(2)])
    } else {
        site.relays()
    };
    let b = Device::open(2, relays).await;
    a.until(|d| {
        d.node.inspect_sync(|keeper, _, _, _| {
            let peer = keeper.snapshot(device(2), 0).unwrap();
            peer.outgoing.is_none() && !peer.links.is_empty()
        })
    })
    .await;
    assert!(site.0[relay].forwarded() > 0);
    assert_eq!(site.0[2 - relay].forwarded(), 0, "the wrong relay was used");
    let count = a.attempts.borrow().dials.len();
    b.shutdown().await;
    let all = a.attempts.wait_for(|all| all.dials.len() > count);
    let next = all.await.unwrap().dials[count].clone();
    a.shutdown().await;
    (next, site)
}

#[test]
fn a_link_through_an_operator_ends_the_public_dials() {
    block_on(async {
        let (next, site) = dial_after_link_through(0).await;
        let operators = [0, 1].map(|i| TransportAddr::Relay(site.url(i)));
        assert_eq!(next, BTreeSet::from(operators));
    });
}

#[test]
fn a_link_through_a_public_relay_keeps_the_public_dials() {
    block_on(async {
        let (next, site) = dial_after_link_through(2).await;
        let every = [0, 1, 2].map(|i| TransportAddr::Relay(site.url(i)));
        assert_eq!(next, BTreeSet::from(every));
    });
}

/// The real check of an endpoint, and what each one found.
struct Checks {
    endpoint: Endpoint,
    found: watch::Sender<Vec<Option<bool>>>,
    /// Refuses this device as soon as it has passed the next check.
    fickle: Mutex<Option<Arc<Relay>>>,
}

impl Transport for Checks {
    fn dial(&self, _: Handle, _: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        unreachable!("no peer in this test")
    }

    fn check(&self, relay: RelayUrl) -> IoFuture<'_, ()> {
        self.found.send_modify(|all| all.push(None));
        Box::pin(async move {
            let result = self.endpoint.check(relay).await;
            if result.is_ok()
                && let Some(relay) = self.fickle.lock().unwrap().take()
            {
                relay.set(Mode::Refuses);
            }
            self.found
                .send_modify(|all| *all.last_mut().unwrap() = Some(result.is_ok()));
            result
        })
    }
}

fn refusals(node: &Node) -> u32 {
    let view = node.channels(&[], |_| Default::default());
    view.unwrap().relay_refusals
}

/// The first operator fails as our home and then meets every check there is.
/// The second is down, and a public relay works.
#[test]
fn checks_bring_an_operator_back() {
    const MINUTE: u64 = 60_000;
    block_on(async {
        let site = Site::new([Mode::Fails, Mode::Down, Mode::Works]).await;
        let relays = site.relays();
        let endpoint = relay_only(&relays, 1).bind().await.unwrap();
        let mut status = endpoint.home_relay_status().stream();
        let (tx, mut checks) = watch::channel(Vec::new());
        let transport = Arc::new(Checks {
            endpoint: endpoint.clone(),
            found: tx,
            fickle: Mutex::default(),
        });
        let time = Arc::new(Time::default());
        let mut due = time.due.subscribe();
        let setup = peers::setup(1, endpoint, transport.clone(), memory(), time.clone());
        let node = Node::open_with_relays(setup, relays).await.unwrap();
        let mut maps = maps(&node);

        // The second operator is down, so the public relay is the first to
        // answer after the first operator went out. That checks at once.
        checks.wait_for(|all| *all == [Some(false)]).await.unwrap();
        let mut now = 0;
        let mut results = vec![Some(false)];
        // Each check that a relay answers with no counts, and no other one.
        let mut refused = 0;
        for (wait, mode) in [
            (1, Mode::Fails),
            (2, Mode::Refuses),
            (4, Mode::Down),
            (8, Mode::Refuses),
            (15, Mode::Silent),
            (15, Mode::Works),
        ] {
            now += wait * MINUTE;
            due.wait_for(|&at| at == now).await.unwrap();
            assert_eq!(refusals(&node), refused, "before {mode:?}");
            refused += u32::from(mode == Mode::Refuses);
            site.0[0].set(mode);
            assert_eq!(*checks.borrow(), results, "no check before its time");
            if mode == Mode::Works {
                *transport.fickle.lock().unwrap() = Some(site.0[0].clone());
            }
            time.now.send_replace(now);
            if mode == Mode::Silent {
                results.push(None);
                now += 10_000;
                due.wait_for(|&at| at == now).await.unwrap();
                assert_eq!(*checks.borrow(), results);
                time.now.send_replace(now);
            } else {
                results.push(Some(mode == Mode::Works));
                checks.wait_for(|all| *all == results).await.unwrap();
            }
        }
        // It passed the check and then refused us as our home. The answer of
        // the public relay does not hurry it now, but a registration does.
        due.wait_for(|&at| at == now + 15 * MINUTE).await.unwrap();
        assert_ne!(refusals(&node), 0, "refused as our home");
        let out = Urls::from([site.url(1), site.url(2)]);
        maps.wait_for(|all| all.last() == Some(&out)).await.unwrap();
        site.0[0].set(Mode::Works);
        let mut state = node.watch_state();
        node.device_registered();
        // One of ours admits us again.
        while refusals(&node) != 0 {
            state.changed().await.unwrap();
        }
        let back = Urls::from([site.url(0), site.url(1)]);
        maps.wait_for(|all| all.last() == Some(&back))
            .await
            .unwrap();
        while !status
            .next()
            .await
            .unwrap()
            .iter()
            .any(|s| s.is_connected() && s.url() == &site.0[0].url)
        {}
        results.push(Some(true));
        assert_eq!(*checks.borrow(), results);
        peers::shutdown(&node, &time).await;
    });
}

/// A service that has one word for everything, or none, and counts the questions.
async fn says(word: Option<&'static str>) -> (ServiceClient, watch::Receiver<u32>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (tx, asked) = watch::channel(0);
    tokio::spawn(async move {
        let mut silent = Vec::new();
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tx.send_modify(|asked| *asked += 1);
            let Some(word) = word else {
                silent.push(stream);
                continue;
            };
            let body = format!("{{\"refused\":\"{word}\"}}");
            let length = body.len();
            let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{body}");
            // The question is the bytes until its JSON ends.
            let mut question = Vec::new();
            while !question.ends_with(b"}") {
                assert_ne!(stream.read_buf(&mut question).await.unwrap(), 0);
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    // The silent one uses it up. The others answer from this computer.
    let patience = Duration::from_millis(if word.is_some() { 60_000 } else { 200 });
    (ServiceClient::new(&address, patience).unwrap(), asked)
}

// Only a network that the service made has somebody to ask.
fn service_roster(version: u64, devices: &[(u8, bool)]) -> lalia::SignedEnvelope {
    let any = peers::roster(version, devices, &[1]);
    let mut body: RosterBody = lalia::decode_cbor(&any.payload).unwrap();
    body.audiences[0].audience_id = general(body.network_id);
    sign_roster(&peers::key(peers::SERVICE), &body).unwrap()
}

/// A roster can be announced on the same turn that starts a question.
/// The next announcement is always after that question has finished.
async fn questions(
    node: &Node,
    devices: &[(u8, bool)],
    news: &mut mpsc::UnboundedReceiver<News>,
    asked: &watch::Receiver<u32>,
) -> u32 {
    for _ in 0..2 {
        let next = node.trust().unwrap().roster().version() + 1;
        node.apply_roster(service_roster(next, devices))
            .await
            .unwrap();
        assert_eq!(news.recv().await, Some(News::Roster));
    }
    *asked.borrow()
}

/// The bridge and House ask on the first and last route and on each refusal
/// until answered. Only the word for a removal ends the watch.
#[test]
fn watching_the_service_for_bridge_and_house() {
    block_on(async {
        let site = Site::new([Mode::Works; 3]).await;
        let relays = site.relays();
        let endpoint = relay_only(&relays, 1).bind().await.unwrap();
        let (transport, mut dials) = peers::transport();
        let time = Arc::new(Time::default());
        let setup = peers::setup(1, endpoint, transport, memory(), time.clone());
        let node = Node::open_with_relays(setup, relays).await.unwrap();
        let devices = &[(1, true), (2, true), (3, true)];
        node.apply_roster(service_roster(1, devices)).await.unwrap();
        let (service, asked) = says(Some("device_unknown")).await;
        let (tell, mut news) = mpsc::unbounded_channel();
        let watch = node.clone().watch_service(Some(service), move |new| {
            tell.send(new).unwrap();
        });
        let watch = tokio::spawn(watch.unwrap());
        let mut state = node.watch_state();
        let routes = || {
            node.channels(&[], |_| Default::default())
                .unwrap()
                .routes
                .len()
        };
        let mut links = Vec::new();
        assert_eq!(questions(&node, devices, &mut news, &asked).await, 0);
        for (count, expected) in [(1, 1), (2, 1), (1, 1), (0, 2)] {
            if count > links.len() {
                let dial = dials.recv().await.unwrap();
                let (socket, far) = peers::healthy(dial.handle.peer).await;
                assert!(dial.reply.send(Ok(socket)).is_ok());
                links.push(far);
            } else {
                drop(links.pop().unwrap());
            }
            while routes() != count {
                state.changed().await.unwrap();
            }
            assert_eq!(questions(&node, devices, &mut news, &asked).await, expected);
        }
        peers::shutdown(&node, &time).await;
        drop(node);
        watch.await.unwrap();
    });
    for (word, ends) in [
        (Some("device_unknown"), false),
        (Some("device_removed"), true),
        (Some("person_removed"), true),
        (None, false),
    ] {
        block_on(async {
            let site = Site::new([Mode::Fails, Mode::Down, Mode::Works]).await;
            let (service, asked) = says(word).await;
            let relays = site.relays();
            let endpoint = relay_only(&relays, 1).bind().await.unwrap();
            let (found, mut checks) = watch::channel(Vec::new());
            let transport = Arc::new(Checks {
                endpoint: endpoint.clone(),
                found,
                fickle: Mutex::default(),
            });
            let time = Arc::new(Time::default());
            let setup = peers::setup(1, endpoint, transport, memory(), time.clone());
            let node = Node::open_with_relays(setup, relays).await.unwrap();
            let devices = &[(1, true)];
            node.apply_roster(service_roster(1, devices)).await.unwrap();
            checks.wait_for(|all| *all == [Some(false)]).await.unwrap();
            let (tell, mut news) = mpsc::unbounded_channel();
            let watch = node.clone().watch_service(Some(service), move |new| {
                tell.send(new).unwrap();
            });
            let watch = tokio::spawn(watch.unwrap());
            let mut state = node.watch_state();
            site.0[0].set(Mode::Refuses);
            let mut expected = 1;
            for count in 1..=3 {
                node.device_registered();
                while refusals(&node) < count {
                    state.changed().await.unwrap();
                }
                if !ends {
                    if word.is_none() {
                        expected = count;
                    }
                    assert_eq!(questions(&node, devices, &mut news, &asked).await, expected);
                }
            }
            if ends {
                let end = News::End(SAYS_REMOVED.into());
                assert_eq!(news.recv().await, Some(end));
            } else if word.is_some() {
                // An admission clears the answer. Only a new refusal asks again.
                site.0[0].set(Mode::Works);
                node.device_registered();
                while refusals(&node) != 0 {
                    state.changed().await.unwrap();
                }
                assert_eq!(questions(&node, devices, &mut news, &asked).await, 1);
                let mut maps = maps(&node);
                site.0[0].set(Mode::Refuses);
                maps.wait_for(|all| all.iter().any(|urls| !urls.contains(&site.url(0))))
                    .await
                    .unwrap();
                if refusals(&node) == 0 {
                    node.device_registered();
                }
                while refusals(&node) == 0 {
                    state.changed().await.unwrap();
                }
                expected = 2;
                assert_eq!(questions(&node, devices, &mut news, &asked).await, expected);
            }
            peers::shutdown(&node, &time).await;
            drop(node);
            watch.await.unwrap();
            assert_eq!(*asked.borrow(), expected);
        });
    }
}

#[test]
fn both_ends_know_the_relay_a_link_came_through() {
    block_on(async {
        let site = Site::new([Mode::Works, Mode::Down, Mode::Works]).await;
        let bind = |seed| {
            let builder = endpoint_builder(Some(&site.relays()))
                .secret_key(peers::secret(seed))
                .alpns(vec![ALPN.to_vec()]);
            async { peers::loopback(builder).bind().await.unwrap() }
        };
        let (near, far) = (bind(1).await, bind(2).await);
        far.online().await;
        let link = async |addr: TransportAddr| {
            let addr = EndpointAddr::from_parts(far.id(), [addr]);
            tokio::join!(async { near.connect(addr, ALPN).await.unwrap() }, async {
                far.accept().await.unwrap().await.unwrap()
            })
        };
        let (out, inbound) = link(TransportAddr::Relay(site.url(0))).await;
        for conn in [&out, &inbound] {
            assert_eq!(Socket::relay(conn), Some(site.url(0)));
        }
        let moves = async |conn: &Connection| {
            let mut paths = conn.paths_stream();
            let direct = paths.wait_any(|path| path.is_ip() && path.is_selected());
            direct.await.unwrap();
            assert_eq!(Socket::route(conn), lalia_node::link_io::Route::Direct);
        };
        // Now and then only one end moves to the direct path.
        tokio::select! {
            () = moves(&out) => {}
            () = moves(&inbound) => {}
        }
        for conn in [&out, &inbound] {
            assert_eq!(Socket::relay(conn), Some(site.url(0)), "came up through it");
        }
        out.close(0u32.into(), b"");
        inbound.close(0u32.into(), b"");
        near.close().await;

        let near = bind(3).await;
        let direct = *far.addr().ip_addrs().next().unwrap();
        let addr = EndpointAddr::from_parts(far.id(), [TransportAddr::Ip(direct)]);
        let (out, inbound) =
            tokio::join!(async { near.connect(addr, ALPN).await.unwrap() }, async {
                far.accept().await.unwrap().await.unwrap()
            });
        assert_eq!(Socket::relay(&out), None);
        assert_eq!(Socket::relay(&inbound), None);
    });
}

#[test]
fn screens_travel_over_either_operator_but_not_the_public_fallback() {
    use lalia_node::voice::{Command, Pictures, Tile};
    use lalia_proto::ids::{AUDIENCE_TAG_CHANNEL, AudienceId};
    use voice_screen::{Answer, Desktop};

    block_on(async {
        let mut channel = [1; 32];
        channel[0] = AUDIENCE_TAG_CHANNEL;
        let place = AudienceId::from_bytes(channel).into();
        for relay in 0..3 {
            let mut modes = [Mode::Down; 3];
            modes[relay] = Mode::Works;
            let site = Site::new(modes).await;
            // Only the sharer dials, so we can also check how much data
            // the very Link that carries the pictures accepts at once.
            let open = async |seed, screen| {
                let relays = site.relays();
                let endpoint = relay_only(&relays, seed).bind().await.unwrap();
                let clock = Arc::new(Real(Instant::now()));
                let (tx, attempts) = watch::channel(Attempts::default());
                let (go, wait) = watch::channel(if seed == 1 { usize::MAX } else { 0 });
                let transport = Arc::new(Recorder(endpoint.clone(), tx, wait));
                let mut setup = peers::setup(seed, endpoint, transport, memory(), clock);
                setup.screen = screen;
                let node = Node::open_with_relays(setup, relays).await.unwrap();
                node.apply_roster(roster(1)).await.unwrap();
                node.voice().send(Command::Join(place));
                (node, attempts, go)
            };
            let screen = Arc::new(Desktop::default());
            let (b, _, _hold) = open(2, Arc::new(Desktop::default())).await;
            let (a, attempts, _go) = open(1, screen.clone()).await;
            a.voice().send(Command::Share);
            let mut capture = screen.open.subscribe();
            capture.wait_for(|s| s.shares == 1).await.unwrap();
            screen.answer.send_replace(Answer::Shows(42));
            let mut view = b.voice().view();
            let offer = |v: &lalia_node::voice::View| v.places.get(&place)?.first()?.shared.clone();
            let shared = view.wait_for(|v| offer(v).is_some()).await.unwrap();
            let stream = offer(&shared).unwrap().stream;
            drop(shared);
            b.voice().send(Command::Watch((device(1), stream)));
            let expected = if relay == 2 {
                Tile::NoPath
            } else {
                Tile::Watching(Pictures::Playing)
            };
            let answered = view.wait_for(|v| offer(v).is_some_and(|s| s.tile == expected));
            answered.await.unwrap();
            assert!(site.0[relay].forwarded() > 0);
            let conn = attempts.borrow().conns.last().unwrap().clone();
            let burst = async || {
                // An unknown kind is ignored by the other end.
                let mut send = conn.open_uni().await.unwrap();
                let wrote = send.write(&[255; 65536]).await.unwrap();
                send.reset(0u32.into()).ok();
                wrote
            };
            if relay != 2 {
                assert!(burst().await <= 48 * 1024, "a picture could hold up voice");
                b.voice().send(Command::StopWatching);
                let mut mine = a.voice().view();
                mine.wait_for(|v| {
                    v.mine
                        .as_ref()
                        .and_then(|m| m.share.as_ref())
                        .is_some_and(|s| s.viewers.is_empty())
                })
                .await
                .unwrap();
            }
            assert_eq!(burst().await, 65536, "no limit without a viewer");
            a.shutdown().await.unwrap();
            b.shutdown().await.unwrap();
        }
    });
}

/// Two devices with one direct path: one has only IPv4 and the other only
/// IPv6, and this forwards between them. Both dial, so there are two Links.
struct Pair {
    site: Site,
    devices: [Device; 2],
    path: JoinHandle<()>,
    /// Still bound when the path stops, so that nobody is told.
    _sockets: [Arc<UdpSocket>; 2],
}

impl Pair {
    async fn linked() -> Self {
        let site = Site::new([Mode::Works; 3]).await;
        let a = Device::held(1, site.relays(), Some(Ipv4Addr::LOCALHOST.into())).await;
        let b = Device::direct(2, site.relays(), Ipv6Addr::LOCALHOST.into()).await;
        let v4 = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
        let v6 = Arc::new(UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap());
        let [end_a, end_b] = [&a, &b].map(|d| d.node.endpoint().bound_sockets()[0]);
        let forward = async |from: &UdpSocket, to: &UdpSocket, end| {
            let mut bytes = [0; 65536];
            loop {
                let len = from.recv(&mut bytes).await.unwrap();
                to.send_to(&bytes[..len], end).await.unwrap();
            }
        };
        let sockets = [v4.clone(), v6.clone()];
        let path = tokio::spawn(async move {
            tokio::join!(forward(&v4, &v6, end_b), forward(&v6, &v4, end_a));
        });
        let [near_a, near_b] = sockets.each_ref().map(|s| s.local_addr().unwrap());
        a.node.endpoint().add_external_addr(near_b).await;
        b.node.endpoint().add_external_addr(near_a).await;
        a.second_link().await;
        for device in [&a, &b] {
            device.linked_directly().await;
        }
        Self {
            site,
            devices: [a, b],
            path,
            _sockets: sockets,
        }
    }
}

/// Mostly the same Links move. Iroh's limits for a direct path and for the
/// connection end together though, so now and then one is dialed anew.
#[test]
fn a_link_moves_from_a_lost_direct_path_to_the_relay() {
    block_on(async {
        let pair = Pair::linked().await;
        let [a, b] = &pair.devices;
        let links = [a.links(), b.links()];
        pair.path.abort();
        a.loses_direct_path().await;
        b.loses_direct_path().await;
        a.node.apply_roster(roster(2)).await.unwrap();
        b.until(|d| d.node.trust().unwrap().roster().version() == 2)
            .await;
        for (device, old) in [a, b].into_iter().zip(&links) {
            device.until(|d| !d.links().is_empty()).await;
            let kept = device.links().intersection(old).count();
            eprintln!("{kept} of {} Links moved to the relay", old.len());
        }
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// With QUIC's own limit of 30 s, iroh kept one of two Links for up to a
/// minute. Both have to end before one connection that waits two minutes.
/// Returns whether they ended before one that waits 40 s. The relays must
/// carry nothing by then.
async fn noticed(site: &Site, devices: &[&Device], silence: impl FnOnce()) -> bool {
    let limit = |ms| {
        QuicTransportConfig::builder()
            .max_idle_timeout(Some(VarInt::from_u32(ms).into()))
            .build()
    };
    let plain = |seed| {
        Endpoint::builder(presets::Minimal)
            .transport_config(limit(120_000))
            .relay_mode(RelayMode::custom([0, 1, 2].map(|i| site.url(i))))
            .clear_ip_transports()
            .secret_key(peers::secret(seed))
            .alpns(vec![b"plain".to_vec()])
            .bind()
    };
    let (from, to) = (plain(8).await.unwrap(), plain(9).await.unwrap());
    let relays = [0, 1, 2].map(|i| TransportAddr::Relay(site.url(i)));
    let addr = EndpointAddr::from_parts(to.id(), relays);
    let connect = async |ms| {
        let options = ConnectOptions::new().with_transport_config(limit(ms));
        let dial = async {
            let dial = from.connect_with_opts(addr.clone(), b"plain", options);
            dial.await.unwrap().await.unwrap()
        };
        let accept = async { to.accept().await.unwrap().await.unwrap() };
        tokio::join!(dial, accept)
    };
    let (last, last_far) = connect(120_000).await;
    let (conn, far) = connect(40_000).await;
    assert!(devices.iter().all(|d| d.links().len() == 2));

    // Their limits start over here.
    for (from, to) in [(&last, &last_far), (&conn, &far)] {
        from.send_datagram(vec![0].into()).unwrap();
        to.read_datagram().await.unwrap();
    }
    silence();
    site.0.iter().for_each(|relay| relay.quiet());
    let mut in_time = true;
    for device in devices {
        tokio::select! {
            biased;
            () = device.until(|d| d.links().is_empty()) => {}
            _ = last.closed() => panic!("a Link does not end"),
        }
        in_time &= conn.close_reason().is_none();
        assert_ne!(
            device.node.contact(peers::device(device.other)),
            State::Linked
        );
        device.shutdown().await;
    }
    in_time
}

/// Which path ends first differs from run to run, and a busy machine can hold
/// up any one case, so most of them decide.
fn most_of_eight<F: Future<Output = bool> + Send + 'static>(case: fn() -> F) {
    block_on(async {
        let cases: JoinSet<_> = (0..8).map(|_| case()).collect();
        let in_time = cases.join_all().await.into_iter().filter(|&ok| ok).count();
        eprintln!("{in_time} of 8 in time");
        assert!(in_time > 4, "Links outlived a plain connection");
    });
}

#[test]
fn a_silent_device_is_noticed() {
    most_of_eight(|| async {
        let pair = Pair::linked().await;
        let [a, b] = &pair.devices;
        noticed(&pair.site, &[a, b], || pair.path.abort()).await
    });
}

const RELAYS: &str = "LALIA_TEST_RELAYS";

/// Not a test of its own: the process that the next test kills.
#[test]
#[ignore = "started by a_killed_device_is_noticed"]
fn killed_device() {
    let urls = std::env::var(RELAYS).unwrap();
    let urls: Vec<RelayUrl> = urls.split(' ').map(|url| url.parse().unwrap()).collect();
    let [a, b, c] = urls.try_into().unwrap();
    block_on(async {
        let relays = Relays::new([a, b], vec![c]);
        let _device = Device::direct(2, relays, Ipv4Addr::LOCALHOST.into()).await;
        // Ends with the test if that fails before the kill.
        let wait = || std::io::stdin().read_to_end(&mut Vec::new());
        tokio::task::spawn_blocking(wait).await.unwrap().unwrap();
    });
}

#[test]
fn a_killed_device_is_noticed() {
    most_of_eight(|| async {
        let site = Site::new([Mode::Works; 3]).await;
        let a = Device::held(1, site.relays(), Some(Ipv4Addr::LOCALHOST.into())).await;
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "killed_device"])
            .env(RELAYS, [0, 1, 2].map(|i| site.url(i).to_string()).join(" "))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        a.second_link().await;
        a.linked_directly().await;
        noticed(&site, &[&a], || {
            child.kill().unwrap();
            child.wait().unwrap();
        })
        .await
    });
}

/// An endpoint that closes, and the one that is opened after it.
struct Closing(Endpoint, Arc<Next>);
struct Next(Mutex<Option<Builder>>, mpsc::UnboundedSender<Endpoint>);

impl Transport for Closing {
    fn dial(&self, _: Handle, _: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        unreachable!("no peer in this test")
    }

    fn closed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.0.closed())
    }

    fn opener(&self) -> Arc<dyn Opener> {
        self.1.clone()
    }
}

impl Opener for Next {
    fn open(self: Arc<Self>) -> IoFuture<'static, (Endpoint, Arc<dyn Transport>)> {
        Box::pin(async move {
            let builder = self.0.lock().unwrap().take().unwrap();
            let endpoint = builder.bind().await?;
            self.1.send(endpoint.clone())?;
            let transport: Arc<dyn Transport> = Arc::new(Closing(endpoint.clone(), self));
            Ok((endpoint, transport))
        })
    }
}

#[test]
fn a_new_endpoint_falls_back_to_public_too() {
    block_on(async {
        let site = Site::new([Mode::Works; 3]).await;
        let relays = site.relays();
        let first = relay_only(&relays, 1).bind().await.unwrap();
        let (tx, mut opened) = mpsc::unbounded_channel();
        let next = Arc::new(Next(Some(relay_only(&relays, 1)).into(), tx));
        let transport = Arc::new(Closing(first.clone(), next));
        let time = Arc::new(Real(Instant::now()));
        let setup = peers::setup(1, first.clone(), transport, memory(), time.clone());
        let node = Node::open_with_relays(setup, relays).await.unwrap();
        let mut maps = maps(&node);
        first.online().await;
        first.close().await;
        opened.recv().await.unwrap().online().await;
        for relay in &site.0[..2] {
            relay.set(Mode::Down);
        }
        maps.wait_for(|all| all.iter().any(|urls| site.public(urls)))
            .await
            .unwrap();
        peers::shutdown(&node, &time).await;
    });
}
