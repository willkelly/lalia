//! Which relays a node uses, by the settings it has and by what happens to its connections.
//! `Plan` is private, and only the relay task can move our home, so both
//! histories live inside the crate. tests/relay_home.rs covers that task.
use super::{Home, Place, Plan};
use crate as lalia;
use crate::link_io::{IoFuture, Opener, Socket, Transport};
use crate::sync::{Node, profile::Relays};
use crate::{CoreConfig, builtin_features, device_links, link_io};
use hegel::{Hegel, Settings, TestCase, generators as gs};
use iroh::endpoint::{QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode, TransportAddr};
use lalia_proto::link::{Handle, State};
use peers::{Dial, Far, Time, device};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, UdpSocket};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[path = "../../tests/support/relay_peers.rs"]
pub(in crate::sync) mod peers;

type Row = (&'static str, &'static str);
type Rows = BTreeMap<Row, u64>;

fn histories(cases: u64, required: &[Row], mut run: impl FnMut(&TestCase, &mut Rows)) {
    let mut rows = Rows::new();
    Hegel::new(|tc| run(&tc, &mut rows))
        .settings(Settings::new().test_cases(cases))
        .run();
    for (row, n) in &rows {
        eprintln!("3h-relay\t{}\t{}\t{n}", row.0, row.1);
    }
    let missing: Vec<_> = required.iter().filter(|r| !rows.contains_key(r)).collect();
    assert!(missing.is_empty(), "rows not reached: {missing:?}");
}

/// Our home against the first table. The model keeps what happened, not the
/// state of `Plan`.
const MINUTE: u64 = 60_000;
const PUBLIC: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Server {
    Down,
    /// Answers probes, but neither a check nor our home gets in.
    Refuses,
    /// Admits a check and then fails as our home.
    Fails,
    /// Answers probes and leaves every connection hanging.
    Hangs,
    Works,
}
use Server::*;

const SERVERS: [Server; 5] = [Down, Refuses, Fails, Hangs, Works];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Operator {
    out: bool,
    /// When the wait began. None once the check has started.
    since: Option<u64>,
    check: Option<u64>,
    /// Failures since it last worked as our home or the network returned.
    failures: u32,
    /// It was our home after a check, so the next wait is the first again.
    proven: bool,
    passed: bool,
    /// It was our home since its last check, which passed.
    homed: bool,
    /// Its last check failed.
    denied: bool,
}

struct World<'a> {
    tc: &'a TestCase,
    rows: &'a mut Rows,
    now: u64,
    servers: [Server; 3],
    home: Option<(usize, Home)>,
    /// The map a running report has seen.
    report: Option<[bool; 3]>,
    answered: Option<[bool; 3]>,
    operators: [Operator; 2],
    public: bool,
    plan: Plan,
}

impl World<'_> {
    fn draw(&self, max: u64) -> u64 {
        self.tc.draw(gs::integers::<u64>().max_value(max))
    }

    fn jitter(&self) -> u8 {
        self.tc.draw(gs::integers::<u8>())
    }

    fn row(&mut self, row: Row) {
        *self.rows.entry(row).or_default() += 1;
    }

    fn map(&self) -> [bool; 3] {
        let [a, b] = self.plan.operators.map(|o| o.place == Place::In);
        [a, b, self.plan.public]
    }

    fn status(&self, i: usize) -> Home {
        match self.home {
            Some((relay, status)) if relay == i => status,
            _ => Home::Unknown,
        }
    }

    fn change(&mut self, relay: usize, to: Server) {
        self.servers[relay] = to;
        if to != Works && self.home == Some((relay, Home::Connected)) {
            self.set_home(Some((relay, Home::Failed)));
        }
    }

    /// Iroh tells us of a new home, a new status and each new failure.
    fn set_home(&mut self, home: Option<(usize, Home)>) {
        if self.home == home && !matches!(home, Some((_, Home::Failed))) {
            return;
        }
        self.home = home;
        let before = self.operators.map(|o| o.out);
        for i in 0..2 {
            if self.operators[i].out {
                continue;
            }
            match self.status(i) {
                Home::Connected => {
                    self.operators[i].proven |= self.operators[i].failures > 0;
                    self.operators[i].failures = 0;
                    self.operators[i].homed |= self.operators[i].passed;
                    self.operators[i].passed = false;
                }
                Home::Failed => {
                    self.row(match self.servers[i] {
                        Refuses => ("refused as home", "out"),
                        Fails if self.operators[i].failures > 0 => {
                            ("admitted by the check, failed as home", "out, longer wait")
                        }
                        Down => ("dropped us", "out"),
                        Fails | Hangs | Works => ("failed as home", "out"),
                    });
                    self.failed(i);
                }
                Home::Unknown => {}
            }
        }
        let out = self.operators.map(|o| o.out);
        if out != before && out == [true; 2] {
            self.last_went_out(before);
        }
        let status = [self.status(0), self.status(1)];
        let jitter = self.jitter();
        self.plan.home(status, self.now, jitter);
        self.compare();
    }

    fn last_went_out(&mut self, out_before: [bool; 2]) {
        for (i, was_out) in out_before.into_iter().enumerate() {
            let operator = &mut self.operators[i];
            if !was_out || operator.check.is_some() {
                continue;
            }
            if operator.denied {
                operator.since = None;
                operator.check = Some(self.now);
                self.row(("last one out, the other failed its check", "checks at once"));
            } else {
                self.row(("last one out, the other failed as home", "keeps its wait"));
            }
        }
    }

    fn failed(&mut self, i: usize) {
        if self.operators[i].proven {
            self.row(("was our home again, then failed", "first wait"));
        }
        let failures = self.operators[i].failures + 1;
        self.operators[i] = Operator {
            out: true,
            since: Some(self.now),
            check: None,
            failures,
            proven: false,
            passed: self.operators[i].passed,
            homed: self.operators[i].homed,
            denied: self.operators[i].denied,
        };
    }

    fn check_now(&mut self, registered: bool) {
        for i in 0..2 {
            let operator = &mut self.operators[i];
            if !operator.out {
                continue;
            }
            if operator.passed && !registered {
                self.row((
                    "network returned, passes checks but fails as home",
                    "keeps its wait",
                ));
                continue;
            }
            operator.failures = 0;
            if operator.check.is_some() {
                self.row(("a check was running", "it finishes"));
            } else {
                operator.since = None;
                operator.check = Some(self.now);
                if operator.homed && !registered {
                    self.row(HOMED);
                }
                self.row(("network returned or registered", "checks at once"));
            }
        }
    }

    /// A probe can get lost while the relay still works.
    fn deliver(&mut self, lost: Option<usize>) {
        let Some(map) = self.report.take() else {
            return;
        };
        let answered =
            std::array::from_fn(|i| map[i] && self.servers[i] != Down && lost != Some(i));
        let online = answered.contains(&true);
        if online && self.answered == Some([false; 3]) {
            self.check_now(false);
        }
        self.answered = Some(answered);
        let operators = [answered[0], answered[1]];
        self.plan.report(operators, online, self.now);
        self.compare();
        let choices: Vec<_> = (0..3).filter(|&i| answered[i]).collect();
        let next = (!choices.is_empty()).then(|| self.tc.draw(gs::sampled_from(choices)));
        if next != self.home.map(|(relay, _)| relay) {
            self.set_home(next.map(|relay| (relay, Home::Unknown)));
        }
    }

    fn connect(&mut self) {
        if let Some((relay, _)) = self.home {
            let status = match self.servers[relay] {
                Works => Home::Connected,
                Down | Refuses | Fails | Hangs => Home::Failed,
            };
            self.set_home(Some((relay, status)));
        }
    }

    fn answer(&mut self, i: usize) {
        if self.operators[i].check.is_none() {
            return;
        }
        let admitted = match self.servers[i] {
            Hangs => return,
            Works | Fails => true,
            Down | Refuses => false,
        };
        if admitted {
            self.row(("check succeeds", "back in the map"));
            self.operators[i].out = false;
            self.operators[i].since = None;
            self.operators[i].check = None;
            self.operators[i].passed = true;
            self.operators[i].denied = false;
            self.operators[i].homed = false;
        } else {
            self.operators[i].passed = false;
            self.operators[i].homed = false;
            self.operators[i].denied = true;
            self.row(("check fails", "stays out, longer wait"));
            self.failed(i);
        }
        let jitter = self.jitter();
        self.plan.checked(i, admitted, self.now, jitter);
        self.compare();
    }

    /// The timer may be late, but it runs before anything else is seen.
    fn pass(&mut self, ms: u64) {
        let dues = self.plan.operators.map(|o| o.place);
        self.now += ms;
        for (i, place) in dues.into_iter().enumerate() {
            match place {
                Place::Waiting(at) if at <= self.now => {
                    self.operators[i].since = None;
                    self.operators[i].check = Some(self.now);
                }
                Place::Checking(at) if at <= self.now => {
                    self.row(("check hangs for 10 s", "failed"));
                    self.operators[i].passed = false;
                    self.operators[i].homed = false;
                    self.operators[i].denied = true;
                    self.failed(i);
                }
                Place::In | Place::Waiting(_) | Place::Checking(_) => {}
            }
        }
        let jitter = self.jitter();
        self.plan.tick(self.now, jitter);
        self.compare();
    }

    fn until_due(&mut self) {
        let due = self.plan.next_due().unwrap_or(self.now);
        self.pass(due.saturating_sub(self.now));
    }

    fn compare(&mut self) {
        let mut dues = Vec::new();
        for i in 0..2 {
            let operator = self.operators[i];
            let place = self.plan.operators[i].place;
            let since = match (operator.out, operator.check, operator.since) {
                (false, _, _) => {
                    assert_eq!(place, Place::In);
                    continue;
                }
                (true, Some(start), _) => {
                    assert_eq!(place, Place::Checking(start + 10_000));
                    dues.push(start + 10_000);
                    continue;
                }
                (true, None, since) => since.unwrap(),
            };
            let wait = match operator.failures {
                1 => MINUTE,
                2 => 2 * MINUTE,
                3 => 4 * MINUTE,
                4 => 8 * MINUTE,
                _ => {
                    self.row(("check failed five times", "waits 15 minutes"));
                    15 * MINUTE
                }
            };
            let Place::Waiting(at) = place else {
                panic!("operator {i} should wait, not {place:?}");
            };
            assert!((since + wait / 10 * 9..=since + wait).contains(&at));
            dues.push(at);
        }
        assert_eq!(self.plan.next_due(), dues.into_iter().min());

        let Some(answered) = self.answered else {
            assert!(!self.plan.public);
            return;
        };
        let good =
            |i: usize| !self.operators[i].out && (answered[i] || self.status(i) == Home::Connected);
        let expected = if good(0) || good(1) {
            self.row(if answered[0] || answered[1] {
                ("operator answers", "operators only")
            } else {
                ("operator connected, probe lost", "operators only")
            });
            false
        } else if self.operators.iter().all(|o| o.out) {
            self.row(("both failed as home", "public added"));
            true
        } else if answered == [false; 3] {
            self.row(("nothing answers", "public kept"));
            true
        } else if !answered[0] && !answered[1] {
            self.row(("neither operator answers", "public added"));
            true
        } else {
            self.row(("report from before the removal", "wait for the next"));
            self.public
        };
        assert_eq!(self.plan.public, expected);
        if self.public && !expected {
            self.row(("public in use, operator returns", "public off"));
        }
        self.public = expected;
    }

    fn step(&mut self) {
        match self.draw(15) {
            0 | 1 => {
                let relay = self.tc.draw(gs::integers::<usize>().max_value(2));
                let to = self.tc.draw(gs::sampled_from(SERVERS.to_vec()));
                self.change(relay, to);
            }
            2 => (0..3).for_each(|i| self.change(i, Down)),
            3 | 4 => self.report = Some(self.map()),
            5 => self.deliver(None),
            6 => {
                self.report = Some(self.map());
                self.deliver(self.home.map(|(relay, _)| relay));
            }
            7 | 8 => self.connect(),
            9 => self.answer(self.tc.draw(gs::integers::<usize>().max_value(1))),
            10 => self.until_due(),
            11 => self.pass(self.draw(20 * MINUTE)),
            12 | 13 => self.iroh_settles(),
            14 => self.network_fails_a_returned_operator(),
            _ => {
                self.plan.check_now(self.now, |_| true);
                self.check_now(true);
                self.compare();
            }
        }
    }

    /// The steps for `HOMED`, which hardly ever come in this order by chance.
    fn network_fails_a_returned_operator(&mut self) {
        let Some(i) = (0..2).find(|&i| self.operators[i].out) else {
            return;
        };
        self.change(i, Works);
        self.change(1 - i, Down);
        while self.operators[i].check.is_none() {
            self.until_due();
        }
        self.answer(i);
        self.iroh_settles();
        (0..3).for_each(|relay| self.change(relay, Down));
        self.report = Some(self.map());
        self.deliver(None);
        self.change(PUBLIC, Works);
        self.report = Some(self.map());
        self.deliver(None);
    }

    /// Each map change starts another report. An operator can go out, pass
    /// a check at once, come back and fail again, but then it must wait.
    fn iroh_settles(&mut self) {
        for _ in 0..8 {
            let map = self.map();
            self.report = Some(map);
            self.deliver(None);
            self.connect();
            self.answer(0);
            self.answer(1);
            if map == self.map() {
                return;
            }
        }
        panic!("the map keeps changing");
    }

    /// Nothing changes any more. Iroh takes any relay that answers.
    fn settle(&mut self) {
        for i in 0..3 {
            let to = self.tc.draw(gs::sampled_from(SERVERS.to_vec()));
            self.change(i, to);
        }
        let operator = self.servers[..PUBLIC].contains(&Works);
        let public = self.servers[PUBLIC] == Works;
        // The longest wait, and a check that hangs, may still lie ahead.
        let settled = self.now + 15 * MINUTE + 10_000;
        let end = settled + 60 * MINUTE;
        while self.now < end {
            self.iroh_settles();
            if self.now > settled {
                let home = self.home.filter(|(_, status)| *status == Home::Connected);
                let home = home.map(|(relay, _)| relay < PUBLIC);
                let expected = (operator || public).then_some(operator);
                assert_eq!(home, expected, "home with {:?}", self.servers);
                assert_eq!(self.plan.public, !operator);
            }
            let due = self.plan.next_due().unwrap_or(end);
            self.pass(due.saturating_sub(self.now).min(MINUTE));
        }
        self.row(match (operator, public) {
            (true, _) => ("settled, an operator works", "it is our home"),
            (false, true) => ("settled, only a public relay works", "it is our home"),
            (false, false) => ("settled, no relay works", "public in use"),
        });
        if let Some((home, _)) = self.home {
            self.change(home, Down);
        }
    }
}

const HOMED: Row = (
    "home after a passed check, out again, network returns",
    "checks at once",
);

const HOME_ROWS: [Row; 26] = [
    HOMED,
    ("no report yet", "operators only"),
    ("a check was running", "it finishes"),
    ("admitted by the check, failed as home", "out, longer wait"),
    ("both failed as home", "public added"),
    ("check failed five times", "waits 15 minutes"),
    ("check fails", "stays out, longer wait"),
    ("check hangs for 10 s", "failed"),
    ("check succeeds", "back in the map"),
    ("dropped us", "out"),
    ("failed as home", "out"),
    ("last one out, the other failed as home", "keeps its wait"),
    ("last one out, the other failed its check", "checks at once"),
    ("neither operator answers", "public added"),
    ("network returned or registered", "checks at once"),
    (
        "network returned, passes checks but fails as home",
        "keeps its wait",
    ),
    ("nothing answers", "public kept"),
    ("operator answers", "operators only"),
    ("operator connected, probe lost", "operators only"),
    ("public in use, operator returns", "public off"),
    ("refused as home", "out"),
    ("report from before the removal", "wait for the next"),
    ("settled, an operator works", "it is our home"),
    ("settled, no relay works", "public in use"),
    ("settled, only a public relay works", "it is our home"),
    ("was our home again, then failed", "first wait"),
];

#[test]
fn our_home_follows_the_table() {
    histories(400, &HOME_ROWS, |tc, rows| {
        let mut world = World {
            tc,
            rows,
            now: 0,
            servers: [Works; 3],
            home: None,
            report: None,
            answered: None,
            operators: Default::default(),
            public: false,
            plan: Plan::default(),
        };
        // The task hears that there is no home yet, often before any report.
        if tc.draw(gs::booleans()) {
            let jitter = world.jitter();
            world.plan.home([Home::Unknown; 2], 0, jitter);
            world.row(("no report yet", "operators only"));
            world.compare();
        }
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(60)) {
            world.step();
        }
        world.settle();
    });
}

const PEERS: [u8; 3] = [2, 3, 4];
const OPERATORS: &str = "operators";
const BOTH: &str = "operators and public";
const HOME_PUBLIC: &str = "home public";
const TIMEOUT: &str = "timeout";
const NO_PATH: &str = "no path";
const REFUSED: &str = "refused";
const HANDSHAKE: &str = "failed handshake";
const CANCELLED: &str = "cancelled";
const LINK_UP: &str = "direct Link up";
const LINK_OPERATOR: &str = "Link up through an operator";
const LINK_PUBLIC: &str = "Link up through a public relay";
const LINKS: [&str; 3] = [LINK_UP, LINK_OPERATOR, LINK_PUBLIC];
const TO_PUBLIC: &str = "home to public";
const TO_OPERATOR: &str = "home to operator";
const LEFT: &str = "left and returned";
const RESTART: &str = "restart";
const CLOSED: &str = "our endpoint closed, another one stands";
const OUTGROWN: &str = "home to public during a dial";
const ANSWERED: &str = "home to public, then an answer to the old dial";

#[derive(Clone, Copy, Debug)]
enum Op {
    Fail(u8, &'static str),
    Up(u8, &'static str),
    Inbound(u8, &'static str),
    Lose(u8),
    Home,
    Member(u8),
    Room(u8),
    Wait,
    Restart,
    Close,
}

/// Real iroh results for dials that cannot succeed. Loopback only.
struct Lab {
    hasty: Endpoint,
    dialer: Endpoint,
    refuses: Endpoint,
    other: Endpoint,
    unanswered: UdpSocket,
}

fn no_relay() -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled)
}

impl Lab {
    async fn new() -> Self {
        let bind = |builder| async { peers::loopback(builder).bind().await.unwrap() };
        let idle = Duration::from_millis(20).try_into().unwrap();
        let quick = QuicTransportConfig::builder()
            .max_idle_timeout(Some(idle))
            // QUIC waits at least three probe timeouts whatever the limit.
            .initial_rtt(Duration::from_millis(1))
            .build();
        let alpn = |name: &[u8]| no_relay().alpns(vec![name.to_vec()]);
        let refuses = bind(alpn(link_io::ALPN)).await;
        let other = bind(alpn(b"other")).await;
        let (a, b) = (refuses.clone(), other.clone());
        tokio::spawn(async move {
            while let Some(incoming) = a.accept().await {
                incoming.refuse();
            }
        });
        tokio::spawn(async move {
            while let Some(incoming) = b.accept().await {
                assert!(incoming.await.is_err());
            }
        });
        Self {
            hasty: bind(no_relay().transport_config(quick)).await,
            dialer: bind(no_relay()).await,
            refuses,
            other,
            unanswered: UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        }
    }

    async fn error(&self, kind: &str) -> anyhow::Error {
        // Iroh remembers addresses, so a device without one is never dialed
        // in any other way.
        let id = |seed| peers::secret(seed).public();
        let (from, addr, expected) = match kind {
            TIMEOUT => {
                let silent = self.unanswered.local_addr().unwrap();
                let addr = EndpointAddr::new(id(90)).with_ip_addr(silent);
                (&self.hasty, addr, "timed out")
            }
            NO_PATH => (&self.dialer, EndpointAddr::new(id(91)), "No addressing"),
            REFUSED => (&self.dialer, self.refuses.addr(), "refused"),
            _ => (&self.dialer, self.other.addr(), "handshake failed"),
        };
        let error = from.connect(addr, link_io::ALPN).await.unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{kind}: {error:#}");
        error.into()
    }
}

struct Network<'a> {
    lab: &'a Lab,
    time: Arc<Time>,
    store: CoreConfig,
    node: Arc<Node>,
    calls: mpsc::UnboundedReceiver<Dial>,
    ports: Arc<Ports>,
    version: u64,
    active: BTreeSet<u8>,
    room: BTreeSet<u8>,

    dials: BTreeMap<u8, Dial>,
    seen: BTreeSet<Handle>,
    links: BTreeMap<u8, Vec<Far>>,

    // The model: the second table, and which of its rows the next dial shows.
    public_home: bool,
    both: BTreeSet<u8>,
    cause: BTreeMap<u8, Row>,
    news: BTreeSet<u8>,
}

/// The one before it may have given up both operators.
#[test]
fn a_new_endpoint_starts_with_our_own_relays() {
    let relays = relays();
    let first: BTreeSet<_> = relays.map.urls();
    relays.map.remove(&relays.operators[0]);
    let public = relays.public[0].clone();
    relays.map.insert(public.clone(), Arc::new(public.into()));
    relays.start_over();
    assert_eq!(relays.map.urls::<BTreeSet<_>>(), first);
}

fn relays() -> Relays {
    Relays::new([1, 2].map(peers::url), (3..=6).map(peers::url).collect())
}

/// The endpoints of one node, one after the other. All dial into one channel.
struct Ports {
    dials: Arc<dyn Transport>,
    time: Arc<Time>,
    /// How many there were, and what closes the newest.
    newest: Mutex<(usize, CancellationToken)>,
    /// The last one that the node has put in place: it waits for its close.
    stands: Mutex<usize>,
}

struct Port {
    ports: Arc<Ports>,
    number: usize,
    closed: CancellationToken,
}

impl Transport for Port {
    fn dial(&self, h: Handle, addrs: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        Box::pin(async move {
            // A closed endpoint dials nobody, also if both are ready.
            tokio::select! {
                biased;
                () = self.closed.cancelled() => anyhow::bail!("closed endpoint"),
                socket = self.ports.dials.dial(h, addrs) => socket,
            }
        })
    }

    fn closed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let before = std::mem::replace(&mut *self.ports.stands.lock().unwrap(), self.number);
        if before != self.number {
            self.ports.time.tick.send_replace(());
        }
        Box::pin(self.closed.cancelled())
    }

    fn opener(&self) -> Arc<dyn Opener> {
        self.ports.clone()
    }
}

impl Opener for Ports {
    fn open(self: Arc<Self>) -> IoFuture<'static, (Endpoint, Arc<dyn Transport>)> {
        Box::pin(async move {
            // Without a relay in the endpoint iroh makes no network report, so
            // the relay task stays quiet and the history alone moves our home.
            let builder = peers::loopback(no_relay()).secret_key(peers::secret(1));
            let endpoint = builder.bind().await?;
            let closed = CancellationToken::new();
            let number = {
                let mut newest = self.newest.lock().unwrap();
                *newest = (newest.0 + 1, closed.clone());
                newest.0
            };
            let port: Arc<dyn Transport> = Arc::new(Port {
                ports: self,
                number,
                closed,
            });
            Ok((endpoint, port))
        })
    }
}

async fn open(
    store: &CoreConfig,
    time: &Arc<Time>,
) -> (Arc<Node>, mpsc::UnboundedReceiver<Dial>, Arc<Ports>) {
    let (dials, calls) = peers::transport();
    let ports = Arc::new(Ports {
        dials,
        time: time.clone(),
        newest: Mutex::default(),
        stands: Mutex::default(),
    });
    let (endpoint, port) = ports.clone().open().await.unwrap();
    let setup = peers::setup(1, endpoint, port, store.clone(), time.clone());
    let node = Node::open_with_relays(setup, relays()).await.unwrap();
    (node, calls, ports)
}

/// A case that fails does not get to `shutdown`. The tasks of its node would
/// keep files open, until there are none left for the search for a shorter
/// case, and that hides the fault.
impl Drop for Network<'_> {
    fn drop(&mut self) {
        self.node.tasks.end();
    }
}

impl<'a> Network<'a> {
    async fn new(lab: &'a Lab, store: CoreConfig) -> Self {
        let time = Arc::new(Time::default());
        let (node, calls, ports) = open(&store, &time).await;
        Self {
            lab,
            time,
            store,
            node,
            calls,
            ports,
            version: 0,
            active: PEERS.into(),
            room: PEERS.into(),
            dials: BTreeMap::new(),
            seen: BTreeSet::new(),
            links: BTreeMap::new(),
            public_home: false,
            both: BTreeSet::new(),
            cause: BTreeMap::new(),
            news: BTreeSet::new(),
        }
    }

    fn state(&self, peer: u8) -> &'static str {
        if self.public_home {
            HOME_PUBLIC
        } else if self.both.contains(&peer) {
            BOTH
        } else {
            OPERATORS
        }
    }

    fn event(&mut self, peer: u8, event: &'static str) {
        self.cause.insert(peer, (self.state(peer), event));
    }

    fn contact(&self, peer: u8) -> State {
        self.node.contact(device(peer))
    }

    async fn until(&self, done: impl Fn(&Self) -> bool) {
        let mut progress = self.node.watch_progress().unwrap();
        let mut tick = self.time.tick.subscribe();
        while !done(self) {
            tokio::select! {
                r = progress.changed() => r.unwrap(),
                r = tick.changed() => r.unwrap(),
            }
        }
    }

    fn quiet(&self) -> bool {
        let now = *self.time.now.borrow();
        PEERS.iter().all(|&p| {
            self.node
                .inspect_sync(|keeper, _, _, _| match keeper.snapshot(device(p), now) {
                    None => !self.active.contains(&p),
                    Some(s) => {
                        !matches!(s.state, State::Ready | State::Ending)
                            && s.outgoing.is_none_or(|h| self.seen.contains(&h))
                    }
                })
        })
    }

    /// Take every dial the last step caused, and compare its relays.
    async fn collect(&mut self, rows: &mut Rows) {
        let mut tick = self.time.tick.subscribe();
        while !self.quiet() {
            let dial = tokio::select! {
                dial = self.calls.recv() => dial.unwrap(),
                r = tick.changed() => { r.unwrap(); continue; }
            };
            let peer = PEERS
                .into_iter()
                .find(|&p| device(p) == dial.handle.peer)
                .unwrap();
            assert!(self.active.contains(&peer), "dialed a removed device");
            let relays = relays();
            let mut expected: BTreeSet<_> = relays.operators.into_iter().collect();
            if self.public_home || self.both.contains(&peer) {
                expected.extend(relays.public);
            }
            assert_eq!(
                dial.addrs,
                expected.into_iter().map(TransportAddr::Relay).collect(),
                "dial of {peer} after {:?}",
                self.cause.get(&peer)
            );
            if let Some(row) = self.cause.remove(&peer) {
                *rows.entry(row).or_default() += 1;
            }
            assert!(self.seen.insert(dial.handle));
            self.dials.insert(peer, dial);
        }
        assert!(self.calls.is_empty());
        // A dial stops a little later than its attempt.
        let ended = PEERS.into_iter().filter(|p| {
            let dial = self.dials.get(p);
            dial.is_some_and(|dial| self.hello_due(dial.handle).is_none())
        });
        for peer in ended.collect::<Vec<_>>() {
            self.dials.remove(&peer);
        }
    }

    async fn shutdown(&self) {
        peers::shutdown(&self.node, &self.time).await;
        let running = self.dials.values().filter(|dial| !dial.reply.is_closed());
        assert_eq!(running.count(), 0, "a dial outlived its node");
    }

    fn enabled(&self) -> Vec<Op> {
        let mut ops = vec![Op::Home, Op::Home, Op::Restart, Op::Close];
        for p in PEERS {
            ops.push(Op::Member(p));
            // Any reset ends this state, so stay with it while it lasts.
            let weight = if self.state(p) == BOTH { 4 } else { 1 };
            if self.dials.contains_key(&p) {
                for kind in [TIMEOUT, NO_PATH, REFUSED, HANDSHAKE] {
                    ops.extend(vec![Op::Fail(p, kind); weight]);
                }
                for kind in LINKS {
                    ops.extend(vec![Op::Up(p, kind); weight]);
                }
            }
            if matches!(self.contact(p), State::Waiting { .. }) {
                ops.extend(vec![Op::Wait; 4 * weight]);
            }
            if self.active.contains(&p) {
                ops.push(Op::Room(p));
                if self.links.contains_key(&p) {
                    ops.push(Op::Lose(p));
                } else {
                    ops.extend(LINKS.map(|kind| Op::Inbound(p, kind)));
                }
            }
        }
        ops
    }

    /// The next step towards a dial that is under way in this state.
    fn toward(&self, peer: u8, state: &str) -> Option<Op> {
        if !self.active.contains(&peer) {
            Some(Op::Member(peer))
        } else if self.public_home != (state == HOME_PUBLIC) {
            Some(Op::Home)
        } else if self.links.contains_key(&peer) {
            Some(Op::Lose(peer))
        } else if !self.dials.contains_key(&peer) {
            Some(Op::Wait)
        } else if self.state(peer) == state {
            None
        } else if state == BOTH {
            Some(Op::Fail(peer, TIMEOUT))
        } else {
            // There and back again.
            Some(Op::Home)
        }
    }

    /// A row counts at the dial after its event. By chance alone a history
    /// seldom gets that far with a Link, or in a state that any reset ends.
    async fn reach(&mut self, tc: &TestCase, (state, event): Row, rows: &mut Rows) {
        let peer = PEERS[0];
        if event == CANCELLED && !self.room.contains(&peer) {
            self.step(tc, Op::Room(peer), rows).await;
        }
        while let Some(op) = self.toward(peer, state) {
            self.step(tc, op, rows).await;
        }
        if LINKS.contains(&event) {
            self.step(tc, Op::Up(peer, event), rows).await;
            self.step(tc, Op::Lose(peer), rows).await;
        } else if event == CANCELLED {
            self.step(tc, Op::Room(peer), rows).await;
        } else {
            self.step(tc, Op::Fail(peer, event), rows).await;
        }
        while !self.dials.contains_key(&peer) {
            self.step(tc, Op::Wait, rows).await;
        }
    }

    async fn publish(&mut self) {
        self.version += 1;
        let peers = PEERS.map(|p| (p, self.active.contains(&p)));
        let devices: Vec<_> = std::iter::once((1, true)).chain(peers).collect();
        let room: Vec<_> = std::iter::once(1)
            .chain(self.room.iter().copied())
            .collect();
        let roster = peers::roster(self.version, &devices, &room);
        self.node.apply_roster(roster).await.unwrap();
    }

    fn hello_due(&self, handle: Handle) -> Option<Option<u64>> {
        self.node.inspect_sync(|keeper, _, _, _| {
            let attempts = keeper.snapshot(handle.peer, 0)?.attempts;
            attempts.get(&handle).map(|attempt| attempt.hello_due)
        })
    }

    async fn fail(&mut self, tc: &TestCase, peer: u8, kind: &'static str, rows: &mut Rows) {
        let Dial { handle, reply, .. } = self.dials.remove(&peer).unwrap();
        let id = device(peer);
        // A handshake fails in QUIC, with a wrong Hello, a lost stream or
        // no Hello at all.
        let stage = if kind == HANDSHAKE {
            tc.draw(gs::integers::<u8>().max_value(3))
        } else {
            0
        };
        let mut far = None;
        let answer = if stage == 0 {
            Err(self.lab.error(kind).await)
        } else {
            let (socket, end) = match stage {
                1 => peers::stranger(id).await,
                2 => peers::healthy(id).await,
                _ => peers::silent(id).await,
            };
            if stage == 2 {
                socket.close();
            }
            far = Some(end);
            Ok(socket)
        };
        assert!(reply.send(answer).is_ok());
        self.event(peer, kind);
        if kind == TIMEOUT || kind == NO_PATH {
            self.both.insert(peer);
        }
        if stage == 3 {
            self.until(|n| n.hello_due(handle).unwrap().is_some()).await;
            let due = self.hello_due(handle).flatten().unwrap();
            self.time.now.send_replace(due);
        }
        self.until(|n| n.hello_due(handle).is_none()).await;
        drop(far);
        self.collect(rows).await;
        if self.news.remove(&peer) {
            assert!(self.dials.contains_key(&peer), "news skips one backoff");
        }
    }

    /// A node that never does what a step waits for is named, and does not hang.
    async fn step(&mut self, tc: &TestCase, op: Op, rows: &mut Rows) {
        let ended = tokio::time::timeout(Duration::from_secs(60), self.act(tc, op, rows)).await;
        assert!(ended.is_ok(), "{op:?} never came to its end");
    }

    async fn act(&mut self, tc: &TestCase, op: Op, rows: &mut Rows) {
        match op {
            Op::Fail(peer, kind) => self.fail(tc, peer, kind, rows).await,
            Op::Up(peer, event) | Op::Inbound(peer, event) => {
                let relays = relays();
                let relay = match event {
                    LINK_OPERATOR => Some(relays.operators[1].clone()),
                    LINK_PUBLIC => Some(relays.public[1].clone()),
                    _ => None,
                };
                let (socket, far) = peers::healthy_through(device(peer), relay).await;
                if matches!(op, Op::Up(..)) {
                    let dial = self.dials.remove(&peer).unwrap();
                    assert!(dial.reply.send(Ok(socket)).is_ok());
                    self.until(|n| n.hello_due(dial.handle).is_none()).await;
                } else {
                    device_links::accept_link(&self.node, socket);
                    self.until(|n| n.contact(peer) == State::Linked).await;
                }
                assert_eq!(self.contact(peer), State::Linked);
                self.links.entry(peer).or_default().push(far);
                self.event(peer, event);
                if event != LINK_PUBLIC {
                    self.both.remove(&peer);
                }
                self.news.remove(&peer);
            }
            Op::Lose(peer) => {
                self.links.remove(&peer);
                self.until(|n| n.contact(peer) != State::Linked).await;
            }
            Op::Home => {
                let waiting: Vec<_> = PEERS
                    .into_iter()
                    .filter(|&p| matches!(self.contact(p), State::Waiting { .. }))
                    .collect();
                let to = if self.public_home {
                    TO_OPERATOR
                } else {
                    TO_PUBLIC
                };
                for peer in self.active.clone() {
                    self.event(peer, to);
                }
                self.public_home = !self.public_home;
                self.both.clear();
                let url = TransportAddr::Relay(relays().public[0].clone());
                let outgrown: Vec<_> = self
                    .dials
                    .iter()
                    .filter(|(_, dial)| self.public_home && !dial.addrs.contains(&url))
                    .map(|(&peer, dial)| (peer, dial.handle))
                    .collect();
                let mut answers = Vec::new();
                for &(peer, _) in &outgrown {
                    let answered = tc.draw(gs::booleans());
                    self.event(peer, if answered { ANSWERED } else { OUTGROWN });
                    if answered {
                        let (socket, far) = peers::healthy(device(peer)).await;
                        answers.push((self.dials.remove(&peer).unwrap(), socket, far));
                    }
                }
                // What the relay task does after it changed the map.
                let public = self.public_home;
                self.node
                    .with_links(|links, _| links.home_changed(public))
                    .unwrap();
                let mut late = Vec::new();
                for (dial, socket, far) in answers {
                    dial.reply.send(Ok(socket)).ok();
                    late.push((dial.taken, far));
                }
                if public {
                    self.node.driver.wake.notify_one();
                    let dialing = self.dials.keys().filter(|p| !self.links.contains_key(p));
                    self.news.extend(dialing);
                }
                for &(_, handle) in &outgrown {
                    self.until(|n| n.hello_due(handle).is_none()).await;
                }
                for (taken, _) in late {
                    let taken = taken.await.is_ok();
                    assert!(!taken, "a cancelled dial took a connection");
                }
                self.collect(rows).await;
                for (peer, old) in outgrown {
                    // At once: the clock has not moved.
                    let new = self.dials.get(&peer).map(|dial| dial.handle);
                    let linked = self.links.contains_key(&peer);
                    assert!(new.is_none_or(|new| new != old) && new.is_none() == linked);
                    self.news.remove(&peer);
                }
                for peer in waiting {
                    assert_eq!(self.dials.contains_key(&peer), public, "news for {peer}");
                }
                for &peer in self.links.keys() {
                    assert_eq!(self.contact(peer), State::Linked, "home cut a Link");
                }
            }
            Op::Member(peer) => {
                if self.active.remove(&peer) {
                    self.event(peer, LEFT);
                    self.both.remove(&peer);
                    self.news.remove(&peer);
                    self.publish().await;
                    self.links.remove(&peer);
                } else {
                    self.active.insert(peer);
                    self.publish().await;
                }
            }
            Op::Room(peer) => {
                if self.room.remove(&peer) {
                    // Losing a chat cancels the dial and closes the Links.
                    if self.dials.contains_key(&peer) {
                        self.event(peer, CANCELLED);
                    }
                    self.news.remove(&peer);
                    self.publish().await;
                    self.links.remove(&peer);
                } else {
                    self.room.insert(peer);
                    self.publish().await;
                }
            }
            Op::Wait => {
                let due = self.node.inspect_sync(|keeper, _, _, _| keeper.next_due());
                self.time.now.send_replace(due.unwrap());
            }
            Op::Restart => {
                self.shutdown().await;
                for peer in self.active.clone() {
                    self.event(peer, RESTART);
                }
                self.public_home = false;
                self.both.clear();
                self.news.clear();
                self.dials.clear();
                self.links.clear();
                self.seen.clear();
                (self.node, self.calls, self.ports) = open(&self.store, &self.time).await;
            }
            Op::Close => {
                for peer in self.active.clone() {
                    self.event(peer, CLOSED);
                }
                let (opened, closed) = self.ports.newest.lock().unwrap().clone();
                closed.cancel();
                self.links.clear();
                self.until(|n| {
                    let busy = |p| matches!(n.contact(p), State::Linked | State::Dialling);
                    !PEERS.into_iter().any(busy)
                })
                .await;
                self.dials.clear();
                self.news.clear();
                self.public_home = false;
                self.both.clear();
                // Past the longest wait, as often as the node asks.
                let mut tick = self.time.tick.subscribe();
                while *self.ports.stands.lock().unwrap() <= opened {
                    self.time.now.send_modify(|now| *now += 15 * MINUTE);
                    tick.changed().await.unwrap();
                }
                self.collect(rows).await;
                let dialed: BTreeSet<_> = self.dials.keys().copied().collect();
                assert_eq!(dialed, self.active, "dialed after a new endpoint");
            }
        }
        self.collect(rows).await;
    }
}

#[test]
fn dials_follow_the_table() {
    let mut required = vec![
        (OPERATORS, TO_PUBLIC),
        (BOTH, TO_PUBLIC),
        (HOME_PUBLIC, TO_OPERATOR),
        (HOME_PUBLIC, OUTGROWN),
        (HOME_PUBLIC, ANSWERED),
    ];
    for event in [
        TIMEOUT,
        NO_PATH,
        REFUSED,
        HANDSHAKE,
        CANCELLED,
        LINK_UP,
        LINK_OPERATOR,
        LINK_PUBLIC,
        LEFT,
        RESTART,
        CLOSED,
    ] {
        required.extend([OPERATORS, BOTH, HOME_PUBLIC].map(|state| (state, event)));
    }
    let mut rare = [TIMEOUT, NO_PATH, REFUSED, HANDSHAKE, CANCELLED]
        .map(|event| (BOTH, event))
        .to_vec();
    for state in [OPERATORS, BOTH, HOME_PUBLIC] {
        rare.extend(LINKS.map(|event| (state, event)));
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let lab = runtime.block_on(Lab::new());
    histories(200, &required, |tc, rows| {
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let store = CoreConfig::persistent(dir.path().join("store.db"), builtin_features());
            let mut net = Network::new(&lab, store).await;
            net.publish().await;
            net.collect(rows).await;
            for _ in 0..tc.draw(gs::integers::<usize>().min_value(10).max_value(60)) {
                let enabled = net.enabled();
                let op = enabled[tc.draw(gs::integers().max_value(enabled.len() - 1))];
                tc.note(&format!("{op:?}"));
                net.step(tc, op, rows).await;
            }
            net.reach(tc, tc.draw(gs::sampled_from(rare.clone())), rows)
                .await;
            net.shutdown().await;
        });
    });
}

/// A node can stop before the runtimes gave its tasks a first turn. Then
/// `peers::shutdown` must count them all the same.
#[tokio::test]
async fn a_node_stops_before_its_first_turn() {
    let network = crate::tasks::network();
    let threads = network.metrics().num_workers();
    let held = Arc::new(std::sync::Barrier::new(threads + 1));
    let mut release = Vec::new();
    for _ in 0..threads {
        let held = held.clone();
        // The other side is dropped at the end, also when something fails.
        let (end, ended) = std::sync::mpsc::channel::<()>();
        release.push(end);
        network.spawn(async move {
            held.wait();
            ended.recv().ok();
        });
    }
    held.wait();
    let dir = tempfile::tempdir().unwrap();
    let store = CoreConfig::persistent(dir.path().join("store.db"), builtin_features());
    let time = Arc::new(Time::default());
    let (node, _calls, _ports) = open(&store, &time).await;
    tokio::join!(biased; peers::shutdown(&node, &time), async { drop(release) });
}
