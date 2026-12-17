//! One authenticated direct route per configured network peer. The lower ID
//! dials for chat; a dial in the other direction announces a fresh boot.

use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Weak},
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayUrl, Watcher,
    endpoint::{
        ConnectError, ConnectWithOptsError, ConnectingError, Connection, ConnectionError,
        IncomingAddr, Side,
    },
};
use tokio::{
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch},
    task::{JoinHandle, JoinSet},
};

use crate::{
    invitation,
    route::{Boot, Effect, Event as Signal, Route},
    transport,
};

pub const MAX_LINKS: usize = 64;
// Allow the full n0 public relay set independently of the direct address limit.
const MAX_RELAYS: usize = 4;
const READY: &[u8] = b"lalia/ready";

// Do not route around a local policy decision, a peer refusal, or a
// protocol/authentication failure. Only a missing path warrants fallback.
fn unreachable_peer(error: &ConnectError) -> bool {
    matches!(
        error,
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
}

/// Listener protocols for the endpoint passed to [`Routes::start`].
pub fn alpns() -> Vec<Vec<u8>> {
    let mut protocols = transport::alpns();
    protocols.push(READY.to_vec());
    protocols
}

#[derive(Debug)]
pub enum Event {
    /// Replaces any previous connection for this endpoint. Only the caller
    /// reads and writes application streams.
    Online {
        endpoint: EndpointId,
        connection: Connection,
        text_generation: Option<u32>,
    },
    Offline {
        endpoint: EndpointId,
    },
    /// Authenticated for a final removal proof only, never a live session.
    Removed {
        endpoint: EndpointId,
        route: Retired,
    },
}

pub struct Routes {
    local: Local,
    genesis: [u8; 32],
    generation: u32,
    links: BTreeMap<EndpointId, Link>,
    removed: BTreeMap<EndpointId, Removed>,
    peers: watch::Sender<Peers>,
    send: mpsc::Sender<Queued>,
    events: mpsc::Receiver<Queued>,
    listener: JoinSet<()>,
}

#[derive(Clone)]
struct Local {
    endpoint: Endpoint,
    fallback: Arc<[RelayUrl]>,
}

impl Local {
    fn new(endpoint: Endpoint, fallback: &[RelayUrl]) -> io::Result<Self> {
        if fallback.len() > MAX_RELAYS
            || fallback.iter().any(|url| {
                url.scheme() != "https"
                    || invitation::validate_routes(std::iter::empty(), Some(url), None).is_err()
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected at most four HTTPS fallback relays without credentials, query or fragment",
            ));
        }
        Ok(Self {
            endpoint,
            fallback: fallback.into(),
        })
    }

    fn allows(&self, target: &EndpointAddr, source: &IncomingAddr) -> bool {
        match source {
            IncomingAddr::Ip(ip) => target.ip_addrs().any(|addr| addr == ip),
            IncomingAddr::Relay { url, endpoint_id } => {
                target.id == *endpoint_id
                    && target.relay_urls().next().is_some()
                    && (target.relay_urls().any(|relay| relay == url)
                        || self.fallback.contains(url))
            }
            _ => false,
        }
    }

    // A peer may be homed on a public relay while our own operators work.
    // Dial that peer without changing our home map or retrying direct paths.
    fn alternate(&self, target: &EndpointAddr) -> Option<EndpointAddr> {
        // Direct-only or already using the public set (even a subset).
        if self.fallback.is_empty() || target.relay_urls().all(|url| self.fallback.contains(url)) {
            return None;
        }
        let alternate = self
            .fallback
            .iter()
            .filter(|&url| !target.relay_urls().any(|relay| relay == url))
            .cloned()
            .fold(EndpointAddr::new(target.id), EndpointAddr::with_relay_url);
        (!alternate.addrs.is_empty()).then_some(alternate)
    }
}

// Pin the worker or admission across the queue, even on remove then re-add.
enum Queued {
    Online(Arc<Notify>, Weak<Active>, Boot, Option<u32>),
    Offline(Arc<Notify>, EndpointId),
    Removed(Arc<Admission>, Retired),
}

// Historical contacts need no worker. Reserve their slot before TLS when
// possible and hold it through delivery of the final proof.
struct Removed {
    admission: Arc<Admission>,
    // Dropping the sole receiver cancels negotiation. The weak reference
    // also lets us close a queued or delivered proof without owning it.
    active: watch::Receiver<Weak<Active>>,
}

struct Admission {
    target: EndpointAddr,
    slot: Arc<Semaphore>,
    active: watch::Sender<Weak<Active>>,
}

impl Removed {
    fn new(target: EndpointAddr) -> Self {
        let (send, active) = watch::channel(Weak::new());
        Self {
            admission: Arc::new(Admission {
                target,
                slot: Arc::new(Semaphore::new(1)),
                active: send,
            }),
            active,
        }
    }
}

impl Drop for Removed {
    fn drop(&mut self) {
        // Fence a concurrent admission before checking for its connection.
        self.admission.slot.close();
        if let Some(active) = self.active.borrow().upgrade() {
            active.0.close(0u32.into(), b"route ended");
        }
    }
}

struct Link {
    target: EndpointAddr,
    incoming: mpsc::Sender<Connection>,
    activity: Arc<Notify>,
    worker: JoinHandle<()>,
    // Close connections handed to the application synchronously on removal,
    // without waiting for the worker to observe cancellation.
    delivered: Option<(Arc<Active>, Boot)>,
}

impl Link {
    fn start(
        local: &Local,
        target: EndpointAddr,
        genesis: [u8; 32],
        generation: u32,
        events: mpsc::Sender<Queued>,
        delivered: Option<(Arc<Active>, Boot)>,
    ) -> Self {
        let (incoming, recv) = mpsc::channel(2);
        let activity = Arc::new(Notify::new());
        let setup = Setup {
            local: local.endpoint.id(),
            genesis,
            generation,
            boot: rand::random(),
        };
        let worker = tokio::spawn(link(
            local.clone(),
            target.clone(),
            setup,
            recv,
            activity.clone(),
            events,
            delivered.clone(),
        ));
        Self {
            target,
            incoming,
            activity,
            worker,
            delivered,
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some((active, _)) = self.delivered.take() {
            active.0.close(0u32.into(), b"route ended");
        }
        self.worker.abort();
    }
}

impl Routes {
    /// Takes over accepts on an endpoint bound with [`alpns()`].
    /// Supply only preauthorized active peers and the fingerprint of the
    /// independently verified local genesis, never a value from the wire.
    pub fn start(
        endpoint: Endpoint,
        targets: Vec<EndpointAddr>,
        genesis: [u8; 32],
        generation: u32,
    ) -> io::Result<Self> {
        Self::start_with_fallback(endpoint, targets, genesis, generation, &[])
    }

    /// For managed relays only. Supply locally selected public relays, never
    /// peer-provided URLs. Direct-only targets stay direct-only.
    pub fn start_with_fallback(
        endpoint: Endpoint,
        targets: Vec<EndpointAddr>,
        genesis: [u8; 32],
        generation: u32,
        fallback: &[RelayUrl],
    ) -> io::Result<Self> {
        let local = Local::new(endpoint, fallback)?;
        let (send, events) = mpsc::channel(MAX_LINKS * 2);
        let (peers, policies) = watch::channel(Peers::new());
        let mut routes = Self {
            local,
            genesis,
            generation,
            links: BTreeMap::new(),
            removed: BTreeMap::new(),
            peers,
            send,
            events,
            listener: JoinSet::new(),
        };
        routes.set(targets)?;
        routes.listener.spawn(listen(
            routes.local.clone(),
            policies,
            genesis,
            generation,
            routes.send.clone(),
        ));
        Ok(routes)
    }

    /// Replace the verified active subset. Invalid input leaves all links
    /// intact. Removed or changed links close immediately and emit no further
    /// events; the caller already knows which peers it removed.
    ///
    /// Direct incoming paths intentionally require the configured IP and
    /// port. After roaming or NAT remapping, supply verified new addresses
    /// here rather than implicitly trusting a new source.
    pub fn set(&mut self, targets: Vec<EndpointAddr>) -> io::Result<()> {
        if targets.len() > MAX_LINKS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many network routes",
            ));
        }
        let verified = self.verify(targets)?;
        // Publish atomically with worker startup: even an immediate dial
        // back in response to a new announcement must see the new policy.
        self.peers.send_modify(|peers| {
            self.links
                .retain(|id, link| verified.get(id) == Some(&link.target));
            self.removed.retain(|id, _| !verified.contains_key(id));
            peers.retain(|peer| self.removed.contains_key(&peer.target().id));
            for (id, target) in verified {
                let peer = self.links.entry(id).or_insert_with(|| {
                    Link::start(
                        &self.local,
                        target,
                        self.genesis,
                        self.generation,
                        self.send.clone(),
                        None,
                    )
                });
                peers.push(Incoming::Live(peer.target.clone(), peer.incoming.clone()));
            }
        });
        Ok(())
    }

    /// Switch only the locally selected relays, keeping delivered sessions
    /// until they close. Supply exactly the current active subset (including
    /// offline peers), with unchanged direct addresses and ports.
    pub fn switch_relays(&mut self, targets: Vec<EndpointAddr>) -> io::Result<()> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "relay switch requires the same peers and direct addresses with relays",
            )
        };
        if targets.len() != self.links.len() {
            return Err(invalid());
        }
        let verified = self.verify(targets)?;
        for (id, target) in &verified {
            let old = &self.links.get(id).ok_or_else(invalid)?.target;
            if old.relay_urls().next().is_none()
                || target.relay_urls().next().is_none()
                || !old.ip_addrs().eq(target.ip_addrs())
            {
                return Err(invalid());
            }
        }

        // Hand off only delivered sessions. A fresh worker fences old accepts,
        // pending dials and queued events just as it does for a normal set.
        self.peers.send_modify(|peers| {
            peers.retain(|peer| matches!(peer, Incoming::Removed(_)));
            for (id, target) in verified {
                let link = self.links.get_mut(&id).unwrap();
                if link.target != target {
                    *link = Link::start(
                        &self.local,
                        target,
                        self.genesis,
                        self.generation,
                        self.send.clone(),
                        link.delivered.take(),
                    );
                }
                peers.push(Incoming::Live(link.target.clone(), link.incoming.clone()));
            }
        });
        Ok(())
    }

    /// Replace the verified former contacts allowed to request a removal
    /// proof. Call after `set`; active routes take precedence. Dropping or
    /// changing a target revokes even a notice already handed to the caller.
    pub fn set_removed(&mut self, targets: Vec<EndpointAddr>) -> io::Result<()> {
        let verified = self.verify(targets)?;
        self.peers.send_modify(|peers| {
            self.removed
                .retain(|id, peer| verified.get(id) == Some(&peer.admission.target));
            peers.retain(|peer| matches!(peer, Incoming::Live(..)));
            for (id, target) in verified {
                if self.links.contains_key(&id) {
                    continue;
                }
                let peer = self
                    .removed
                    .entry(id)
                    .or_insert_with(|| Removed::new(target));
                peers.push(Incoming::Removed(peer.admission.clone()));
            }
        });
        Ok(())
    }

    fn verify(&self, targets: Vec<EndpointAddr>) -> io::Result<BTreeMap<EndpointId, EndpointAddr>> {
        let invalid = |reason| io::Error::new(io::ErrorKind::InvalidInput, reason);
        let mut verified = BTreeMap::new();
        for target in targets {
            if target.id == self.local.endpoint.id() || verified.contains_key(&target.id) {
                return Err(invalid("self or duplicate network route"));
            }
            if target.ip_addrs().count() > invitation::MAX_ADDRESSES
                || target.relay_urls().count() > MAX_RELAYS
                || target.addrs.iter().any(|a| !a.is_ip() && !a.is_relay())
            {
                return Err(invalid("unsupported network addresses"));
            }
            // Validate the direct addresses once, including the empty-target check.
            let mut relays = target.relay_urls();
            invitation::validate_routes(target.ip_addrs().copied(), relays.next(), None)
                .map_err(invalid)?;
            for relay in relays {
                invitation::validate_routes(std::iter::empty(), Some(relay), None)
                    .map_err(invalid)?;
            }
            verified.insert(target.id, target);
        }
        Ok(verified)
    }

    /// Coalesce user activity for this peer. A healthy route ignores wakes.
    pub fn wake(&self, endpoint: EndpointId) {
        if let Some(link) = self.links.get(&endpoint) {
            link.activity.notify_one();
        }
    }

    /// Revoke incoming and outgoing routes now. Transfer ownership of
    /// the already authenticated connection for a final control notice.
    /// Dropping the notice closes the connection even on cancellation.
    pub fn retire(&mut self, endpoint: EndpointId) -> Option<Retired> {
        let mut link = self.links.remove(&endpoint)?;
        self.peers
            .send_modify(|peers| peers.retain(|peer| peer.target().id != endpoint));
        link.delivered.take().map(|(active, _)| Retired {
            active,
            _slots: None,
        })
    }

    /// Cancel safe. Returns `None` when the endpoint shuts down.
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            let queued = tokio::select! {
                biased;
                _ = self.local.endpoint.closed() => return None,
                item = self.events.recv() => item?,
            };
            match queued {
                Queued::Removed(source, route) => {
                    if !source.slot.is_closed() && route.connection().close_reason().is_none() {
                        return Some(Event::Removed {
                            endpoint: source.target.id,
                            route,
                        });
                    }
                }
                Queued::Online(source, active, boot, text_generation) => {
                    let Some(active) = active.upgrade() else {
                        continue;
                    };
                    let endpoint = active.0.remote_id();
                    if let Some(link) = self.links.get_mut(&endpoint)
                        && Arc::ptr_eq(&source, &link.activity)
                    {
                        let connection = active.0.clone();
                        link.delivered = Some((active, boot));
                        return Some(Event::Online {
                            endpoint,
                            connection,
                            text_generation,
                        });
                    }
                }
                Queued::Offline(source, endpoint) => {
                    if let Some(link) = self.links.get_mut(&endpoint)
                        && Arc::ptr_eq(&source, &link.activity)
                    {
                        link.delivered = None;
                        return Some(Event::Offline { endpoint });
                    }
                }
            }
        }
    }
}

type Peers = Vec<Incoming>;

#[derive(Clone)]
enum Incoming {
    Live(EndpointAddr, mpsc::Sender<Connection>),
    Removed(Arc<Admission>),
}

impl Incoming {
    fn target(&self) -> &EndpointAddr {
        match self {
            Self::Live(target, _) => target,
            Self::Removed(peer) => &peer.target,
        }
    }

    async fn closed(&self) {
        match self {
            Self::Live(_, tx) => tx.closed().await,
            Self::Removed(peer) => peer.active.closed().await,
        }
    }
}

type ProofSlots = [OwnedSemaphorePermit; 2];

enum Handshake {
    Live(OwnedSemaphorePermit),
    Passive {
        global: OwnedSemaphorePermit,
        slots: BTreeMap<EndpointId, OwnedSemaphorePermit>,
    },
}

impl Handshake {
    fn reserve(
        candidates: &BTreeMap<EndpointId, Incoming>,
        live: &Arc<Semaphore>,
        proofs: &Arc<Semaphore>,
    ) -> Option<Self> {
        // A shared path must remain available to a live member even when
        // a former contact on that path is already receiving a notice.
        if candidates.values().any(|p| matches!(p, Incoming::Live(..))) {
            return Some(Self::Live(live.clone().try_acquire_owned().ok()?));
        }
        let global = proofs.clone().try_acquire_owned().ok()?;
        // Until TLS identifies the caller, a second request on this path
        // might be from any of the same contacts. Fail closed if any is busy.
        let mut slots = BTreeMap::new();
        for (&id, candidate) in candidates {
            if let Incoming::Removed(peer) = candidate {
                slots.insert(id, peer.slot.clone().try_acquire_owned().ok()?);
            }
        }
        Some(Self::Passive { global, slots })
    }

    fn into_proof(self, peer: &Admission, proofs: Arc<Semaphore>) -> Option<ProofSlots> {
        match self {
            Self::Passive { global, mut slots } => Some([slots.remove(&peer.target.id)?, global]),
            Self::Live(permit) => {
                // TLS resolved a mixed path to a removed contact. Never
                // keep live capacity during route negotiation or delivery.
                drop(permit);
                Some([
                    peer.slot.clone().try_acquire_owned().ok()?,
                    proofs.try_acquire_owned().ok()?,
                ])
            }
        }
    }
}

async fn listen(
    local: Local,
    peers: watch::Receiver<Peers>,
    genesis: [u8; 32],
    generation: u32,
    events: mpsc::Sender<Queued>,
) {
    let live = Arc::new(Semaphore::new(MAX_LINKS * 2));
    let proofs = Arc::new(Semaphore::new(MAX_LINKS));
    let mut pending = JoinSet::new();
    // One-shot local diagnostic. A relay's pre-TLS source hint is not
    // authenticated membership; never publish it as presence or history.
    let mut trace = std::env::var("LALIA_TRACE_RELAY_IGNORE")
        .ok()
        .and_then(|id| id.parse::<EndpointId>().ok());
    loop {
        let request = tokio::select! {
            biased;
            Some(_) = pending.join_next(), if !pending.is_empty() => continue,
            request = local.endpoint.accept() => match request {
                Some(request) => request,
                None => break,
            }
        };
        let source = request.remote_addr();
        // Pin the eligible workers before TLS. An old accept can never
        // reach a replacement, even when it has the same ID and address.
        let candidates: BTreeMap<_, _> = peers
            .borrow()
            .iter()
            .filter(|peer| local.allows(peer.target(), &source))
            .map(|peer| (peer.target().id, peer.clone()))
            .collect();
        if candidates.is_empty() {
            // Another permitted path may be racing this one.
            request.ignore();
            if let IncomingAddr::Relay { endpoint_id, .. } = source
                && trace == Some(endpoint_id)
            {
                trace = None;
                eprintln!("Ignored relay request for the selected endpoint");
            }
            continue;
        }
        // Prove return reachability before charging either handshake pool.
        if !request.remote_addr_validated() {
            let _ = request.retry();
            continue;
        }
        let Some(handshake) = Handshake::reserve(&candidates, &live, &proofs) else {
            request.refuse();
            continue;
        };
        let local = local.clone();
        let proofs = proofs.clone();
        let events = events.clone();
        pending.spawn(async move {
            let revoked = async {
                for peer in candidates.values() {
                    peer.closed().await;
                }
            };
            let Ok(connection) = (tokio::select! {
                _ = revoked => return,
                result = request => result,
            }) else {
                return;
            };
            match candidates.get(&connection.remote_id()) {
                Some(Incoming::Live(_, tx)) => {
                    let _ = tx.try_send(connection);
                }
                Some(Incoming::Removed(peer)) => {
                    let Some(slots) = handshake.into_proof(peer, proofs) else {
                        return;
                    };
                    let setup = Setup {
                        local: local.endpoint.id(),
                        genesis,
                        generation,
                        boot: rand::random(),
                    };
                    tokio::select! {
                        biased;
                        _ = peer.active.closed() => {}
                        _ = peer.accept(local, setup, connection, slots, events) => {}
                    }
                }
                None => {}
            }
        });
    }
}

impl Admission {
    async fn accept(
        self: &Arc<Self>,
        local: Local,
        setup: Setup,
        connection: Connection,
        slots: ProofSlots,
        events: mpsc::Sender<Queued>,
    ) {
        let connection = match setup.negotiate(connection).await {
            Some(Update::Open(connection, ..)) => connection,
            Some(Update::Signal(Signal::Ready(boot))) if !self.slot.is_closed() => {
                // Only the boot that just proved its genesis can request
                // this callback. Never enter the live route state machine.
                let Some(Update::Open(connection, current, _)) =
                    setup.dial(local, self.target.clone(), Effect::Dial).await
                else {
                    return;
                };
                if current != boot {
                    return;
                }
                connection
            }
            _ => return,
        };
        let active = Arc::new(Active(connection));
        if self.active.send(Arc::downgrade(&active)).is_ok() && !self.slot.is_closed() {
            let route = Retired {
                active,
                _slots: Some(slots),
            };
            let _ = events.send(Queued::Removed(self.clone(), route)).await;
        }
    }
}

#[derive(Clone, Copy)]
struct Setup {
    local: EndpointId,
    genesis: [u8; 32],
    generation: u32,
    boot: Boot,
}

enum Update {
    Signal(Signal),
    Open(Connection, Boot, Option<u32>),
}

async fn write(connection: &Connection, bytes: &[u8]) -> Option<()> {
    let mut stream = connection.open_uni().await.ok()?;
    stream.write_all(bytes).await.ok()?;
    stream.finish().ok()
}

async fn read<const N: usize>(connection: &Connection) -> Option<[u8; N]> {
    let mut stream = connection.accept_uni().await.ok()?;
    stream.read_to_end(N).await.ok()?.try_into().ok()
}

impl Setup {
    // Check the negotiated protocol against the authenticated dial direction.
    async fn negotiate(self, connection: Connection) -> Option<Update> {
        let lower = self.local < connection.remote_id();
        let announcement = lower != (connection.side() == Side::Client);
        match connection.alpn() {
            READY if announcement => {}
            alpn if !announcement && transport::is_chat_alpn(alpn) => {}
            _ => return None,
        }

        // Separate halves prevent reflection. Neither proof can be reused on
        // another connection, and neither endpoint sends its genesis.
        let mut proof = [0; 64];
        connection
            .export_keying_material(&mut proof, b"EXPORTER-lalia-network-route", &self.genesis)
            .ok()?;
        let (a, b) = proof.split_at(32);
        let (ours, theirs) = if lower { (a, b) } else { (b, a) };
        write(&connection, ours).await?;
        if read::<32>(&connection).await? != theirs {
            return None;
        }

        let boot = if lower {
            read(&connection).await?
        } else {
            write(&connection, &self.boot).await?;
            self.boot
        };
        if announcement {
            if lower {
                connection.close(0u32.into(), b"ready");
                return Some(Update::Signal(Signal::Ready(boot)));
            }
            connection.closed().await;
            return Some(Update::Signal(Signal::Announced));
        }

        let generation = if connection.alpn() == transport::TEXT_ALPN {
            write(&connection, &self.generation.to_be_bytes()).await?;
            Some(u32::from_be_bytes(read(&connection).await?))
        } else {
            None
        };
        Some(Update::Open(connection, boot, generation))
    }

    async fn dial(self, local: Local, target: EndpointAddr, effect: Effect) -> Option<Update> {
        let remote = target.id;
        let connect = async |addr| {
            if effect == Effect::Dial {
                transport::connect(&local.endpoint, addr).await
            } else {
                local.endpoint.connect(addr, READY).await
            }
        };
        // Only transport failure permits one more attempt. A connected peer
        // must pass the same identity and proof checks on either path.
        let connection = match connect(target.clone()).await {
            Ok(connection) => connection,
            Err(error) if unreachable_peer(&error) => {
                connect(local.alternate(&target)?).await.ok()?
            }
            Err(_) => return None,
        };
        if connection.remote_id() != remote {
            return None;
        }
        self.negotiate(connection).await
    }
}

#[derive(Debug)]
struct Active(Connection);

#[derive(Debug)]
pub struct Retired {
    active: Arc<Active>,
    _slots: Option<ProofSlots>,
}

impl Retired {
    pub(crate) fn connection(&self) -> &Connection {
        &self.active.0
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.close(0u32.into(), b"route ended");
    }
}

async fn link(
    local: Local,
    target: EndpointAddr,
    mut setup: Setup,
    mut incoming: mpsc::Receiver<Connection>,
    activity: Arc<Notify>,
    events: mpsc::Sender<Queued>,
    delivered: Option<(Arc<Active>, Boot)>,
) {
    let endpoint = target.id;
    let initiator = setup.local < endpoint;
    let mut route = Route::new(initiator);
    let mut active = delivered.map(|(active, boot)| {
        // The higher ID owns the boot token. Preserve it on both sides so a
        // relay change neither announces a restart nor mistakes one for it.
        if !initiator {
            setup.boot = boot;
        }
        route.step(Signal::Opened(active.0.stable_id(), boot));
        active
    });
    let mut outbound = JoinSet::new();
    let mut pending = JoinSet::new();
    let mut addresses = local.endpoint.watch_addr();
    let mut previous = addresses.get();
    let mut relays = local.endpoint.home_relay_status();
    let relay = target.relay_urls().next().is_some();
    let mut effect = route.step(Signal::Start);
    loop {
        match effect {
            Some(action @ (Effect::Dial | Effect::Announce)) => {
                outbound.spawn(setup.dial(local.clone(), target.clone(), action));
            }
            Some(Effect::Close) => {
                if let Some(old) = &active {
                    old.0.close(0u32.into(), b"peer restarted");
                }
            }
            Some(Effect::Install) => unreachable!("handled on open"),
            None => {}
        }
        effect = None;
        let update = tokio::select! {
            _ = local.endpoint.closed() => break,
            _ = activity.notified() => Update::Signal(Signal::Activity),
            request = incoming.recv() => {
                let Some(connection) = request else { break };
                // Allow a new boot past an incomplete handshake. A slow peer
                // cannot occupy another link's negotiation slots.
                if pending.len() < 2 {
                    pending.spawn(setup.negotiate(connection));
                }
                continue;
            }
            Some(result) = pending.join_next(), if !pending.is_empty() => {
                let Ok(Some(update)) = result else { continue };
                update
            }
            // A failed task must release the core's outstanding dial, just
            // like a refused connection, so a later wake can start another.
            Some(result) = outbound.join_next(), if !outbound.is_empty() => {
                match result {
                    Ok(Some(update)) => update,
                    _ if initiator => Update::Signal(Signal::DialFailed),
                    _ => Update::Signal(Signal::Announced),
                }
            }
            _ = async { active.as_ref().unwrap().0.closed().await }, if active.is_some() => {
                let old = active.take().unwrap();
                let closed = Signal::Closed(old.0.stable_id());
                if events.send(Queued::Offline(activity.clone(), endpoint)).await.is_err() { break }
                Update::Signal(closed)
            }
            change = addresses.updated() => {
                let Ok(address) = change else { break };
                if previous == address { continue }
                previous = address;
                Update::Signal(Signal::NetworkChanged)
            }
            change = relays.updated(), if relay => {
                let Ok(status) = change else { break };
                if !status.iter().any(|s| s.is_connected()) { continue }
                Update::Signal(Signal::NetworkChanged)
            }
        };
        match update {
            Update::Signal(signal) => effect = route.step(signal),
            Update::Open(connection, boot, text_generation) => {
                if connection.close_reason().is_some() {
                    if initiator {
                        effect = route.step(Signal::DialFailed);
                    }
                    continue;
                }
                let opened = Signal::Opened(connection.stable_id(), boot);
                if route.step(opened) == Some(Effect::Install) {
                    let guard = Arc::new(Active(connection));
                    let queued = Arc::downgrade(&guard);
                    // The driver may still hold the previous guard until it
                    // reads the replacement. End the displaced route now.
                    if let Some(old) = active.replace(guard) {
                        old.0.close(0u32.into(), b"peer restarted");
                    }
                    if events
                        .send(Queued::Online(
                            activity.clone(),
                            queued,
                            boot,
                            text_generation,
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ack;
    use iroh::endpoint::{
        BeforeConnectOutcome, Builder, EndpointHooks, NetReportConfig, PortmapperConfig, presets,
    };
    use std::time::Duration;

    const GENESIS: [u8; 32] = [17; 32];

    fn loopback_builder() -> Builder {
        Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(NetReportConfig::minimal())
            .alpns(alpns())
    }

    async fn loopback() -> Endpoint {
        loopback_builder().bind().await.unwrap()
    }

    async fn three() -> [Endpoint; 3] {
        let mut endpoints = [loopback().await, loopback().await, loopback().await];
        endpoints.sort_by_key(Endpoint::id);
        endpoints
    }

    fn direct(endpoint: &Endpoint) -> Local {
        Local::new(endpoint.clone(), &[]).unwrap()
    }

    async fn online(routes: &mut Routes, peer: &Endpoint, generation: Option<u32>) -> Connection {
        let Some(Event::Online {
            endpoint,
            connection,
            text_generation,
        }) = routes.next().await
        else {
            panic!("expected an online route");
        };
        assert_eq!(endpoint, peer.id());
        assert_eq!(connection.remote_id(), endpoint);
        assert_eq!(text_generation, generation);
        connection
    }

    async fn exchange(from: &Connection, to: &Connection) {
        let (ack, ()) = tokio::try_join!(
            transport::exchange(from, &"hello"),
            transport::accept_message(to, |message: String| async move {
                assert_eq!(message, "hello");
                Ack::ACCEPTED
            })
        )
        .unwrap();
        assert_eq!(ack, Ack::ACCEPTED);
    }

    async fn removed(routes: &mut Routes, peer: &Endpoint) -> Retired {
        let Some(Event::Removed { endpoint, route }) = routes.next().await else {
            panic!("expected a removal notice");
        };
        assert_eq!(endpoint, peer.id());
        assert_eq!(route.connection().remote_id(), endpoint);
        assert!(routes.retire(endpoint).is_none());
        route
    }

    #[tokio::test]
    async fn fallback_requires_at_most_four_valid_https_relays_even_without_peers() {
        let endpoint = loopback().await;
        let start = |urls: &[RelayUrl]| {
            Routes::start_with_fallback(endpoint.clone(), vec![], GENESIS, 1, urls)
        };
        let mut urls: Vec<_> = (8441..=8444)
            .map(|port| format!("https://127.0.0.1:{port}/").parse().unwrap())
            .collect();
        drop(start(&urls).unwrap());
        urls.push("https://127.0.0.1:8445/".parse().unwrap());
        assert_eq!(
            start(&urls).err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        for invalid in [
            "http://127.0.0.1/",
            "https://127.0.0.1:0/",
            "https://user@127.0.0.1/",
            "https://127.0.0.1/?query",
            "https://127.0.0.1/#fragment",
        ] {
            urls[1] = invalid.parse().unwrap();
            assert_eq!(
                start(&urls[..2]).err().unwrap().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[tokio::test]
    async fn fallback_only_admits_the_listed_relay_peer() {
        let [a, b, c] = three().await;
        let relay = |port| format!("https://127.0.0.1:{port}/").parse().unwrap();
        let fallback = [relay(8442), relay(8443)];
        let local = Local::new(a.clone(), &fallback).unwrap();
        let target = b.addr().with_relay_url(relay(8441));
        let source = |endpoint_id, port| IncomingAddr::Relay {
            url: relay(port),
            endpoint_id,
        };
        assert!(local.allows(&target, &source(b.id(), 8441)));
        assert!(local.allows(&target, &source(b.id(), 8442)));
        assert!(!local.allows(&target, &source(c.id(), 8442)));
        assert!(!local.allows(&target, &source(b.id(), 8444)));
        assert!(!local.allows(&b.addr(), &source(b.id(), 8442)));
        assert!(!direct(&a).allows(&target, &source(b.id(), 8442)));
    }

    #[derive(Debug)]
    struct Refuse(mpsc::Sender<(EndpointAddr, Vec<u8>)>);

    impl EndpointHooks for Refuse {
        async fn before_connect<'a>(
            &'a self,
            addr: &'a EndpointAddr,
            alpn: &'a [u8],
        ) -> BeforeConnectOutcome {
            self.0.try_send((addr.clone(), alpn.to_vec())).unwrap();
            BeforeConnectOutcome::Reject
        }
    }

    #[tokio::test]
    async fn refusal_never_retries_ready_or_chat_on_public_relays() {
        let (send, mut attempts) = mpsc::channel(2);
        let a = loopback_builder().hooks(Refuse(send)).bind().await.unwrap();
        let b = loopback().await;
        let relay = |port| format!("https://127.0.0.1:{port}/").parse().unwrap();
        let local = Local::new(a.clone(), &[relay(8442), relay(8443), relay(8443)]).unwrap();
        let setup = Setup {
            local: a.id(),
            genesis: GENESIS,
            generation: 1,
            boot: [1; 16],
        };
        let mut check =
            async |local: &Local, target: EndpointAddr, alternate: Option<EndpointAddr>| {
                assert_eq!(local.alternate(&target), alternate);
                for (effect, alpn) in [(Effect::Dial, transport::ALPN), (Effect::Announce, READY)] {
                    assert!(
                        setup
                            .dial(local.clone(), target.clone(), effect)
                            .await
                            .is_none()
                    );
                    let (actual, protocol) = attempts.try_recv().unwrap();
                    assert_eq!(actual, target);
                    assert_eq!(protocol, alpn);
                    assert!(attempts.is_empty());
                }
            };
        let operator = b.addr().with_relay_url(relay(8441));
        let single = EndpointAddr::new(b.id()).with_relay_url(relay(8443));
        let public = single.clone().with_relay_url(relay(8442));
        check(&local, operator.clone(), Some(public.clone())).await;
        let mixed = operator.clone().with_relay_url(relay(8442));
        check(&local, mixed.clone(), Some(single.clone())).await;
        check(&local, mixed.with_relay_url(relay(8443)), None).await;
        check(&local, public, None).await;
        check(&local, single, None).await;
        check(&local, b.addr(), None).await;
        check(&direct(&a), operator, None).await;
    }

    #[tokio::test]
    async fn only_a_missing_address_or_timeout_permits_another_path() {
        let local = loopback().await;
        let missing = iroh::SecretKey::generate().public();
        let error = local.connect(missing, READY).await.unwrap_err();
        assert!(unreachable_peer(&error), "{error:?}");
        for (cause, retry) in [
            (ConnectionError::TimedOut, true),
            (ConnectionError::VersionMismatch, false),
            (ConnectionError::Reset, false),
            (ConnectionError::LocallyClosed, false),
        ] {
            assert_eq!(unreachable_peer(&cause.clone().into()), retry);
            assert_eq!(
                unreachable_peer(&ConnectingError::from(cause).into()),
                retry
            );
        }
    }

    #[tokio::test]
    async fn failed_ready_and_chat_proofs_never_try_public_relays() {
        let [a, b, _] = three().await;
        let operator: RelayUrl = "https://127.0.0.1:8441/".parse().unwrap();
        let public: RelayUrl = "https://127.0.0.1:8442/".parse().unwrap();
        for (from, to, effect) in [(&a, &b, Effect::Dial), (&b, &a, Effect::Announce)] {
            let local = Local::new(from.clone(), std::slice::from_ref(&public)).unwrap();
            let target = to.addr().with_relay_url(operator.clone());
            let setup = Setup {
                local: from.id(),
                genesis: GENESIS,
                generation: 1,
                boot: [1; 16],
            };
            let reflect = async {
                let connection = to.accept().await.unwrap().await.unwrap();
                let proof = read::<32>(&connection).await.unwrap();
                write(&connection, &proof).await.unwrap();
                connection.closed().await;
            };
            let (result, ()) = tokio::join!(setup.dial(local, target, effect), reflect);
            assert!(result.is_none());
            let info = from.remote_info(to.id()).await.unwrap();
            let known = |url| {
                let relay = iroh::TransportAddr::Relay(url);
                info.addrs().any(|a| a.addr() == &relay)
            };
            assert!(known(operator.clone()));
            assert!(!known(public.clone()));
        }
    }

    #[tokio::test]
    async fn mixed_routes_validate_every_relay_before_replacing_a_link() {
        let id = iroh::SecretKey::generate().public();
        let target = EndpointAddr::new(id)
            .with_ip_addr("127.0.0.1:9000".parse().unwrap())
            .with_ip_addr("[::1]:9000".parse().unwrap())
            .with_relay_url("https://127.0.0.1:8441/".parse().unwrap())
            .with_relay_url("https://127.0.0.1:8442/".parse().unwrap());
        let mut routes = Routes::start(loopback().await, vec![target.clone()], GENESIS, 1).unwrap();
        let invalid = target
            .clone()
            .with_relay_url("https://127.0.0.1:8443/?query".parse().unwrap());
        assert_eq!(
            routes.set(vec![invalid]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(routes.links[&id].target, target);
    }

    #[tokio::test]
    async fn a_relay_switch_cannot_change_peers_direct_paths_or_enable_relays() {
        let [a, b, c] = three().await;
        let relay = "https://127.0.0.1:8441/".parse().unwrap();
        let target = b.addr().with_relay_url(relay);
        let mut routes = Routes::start(a, vec![target.clone()], GENESIS, 1).unwrap();
        let other = *c.addr().ip_addrs().next().unwrap();
        for invalid in [
            vec![],
            vec![EndpointAddr::from_parts(c.id(), target.addrs.clone())],
            vec![target.clone().with_ip_addr(other)],
            vec![b.addr()],
        ] {
            assert_eq!(
                routes.switch_relays(invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert_eq!(routes.links[&b.id()].target, target);
        }
        routes.set(vec![b.addr()]).unwrap();
        assert!(routes.switch_relays(vec![target.clone()]).is_err());
        routes.set(vec![]).unwrap();
        assert!(routes.switch_relays(vec![target]).is_err());
        routes.switch_relays(vec![]).unwrap();
    }

    #[tokio::test]
    async fn switching_relays_preserves_chat_and_changes_admission_and_the_next_dial() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let [a, b, _] = three().await;
            let old = b.addr().with_relay_url("https://127.0.0.1:8441/".parse().unwrap());
            let new = b.addr()
                .with_relay_url("https://127.0.0.1:8442/".parse().unwrap())
                .with_relay_url("https://127.0.0.1:8443/".parse().unwrap());
            let mut routes = Routes::start(a.clone(), vec![old.clone()], GENESIS, 1).unwrap();
            let peer = Setup {
                local: b.id(),
                genesis: GENESIS,
                generation: 1,
                boot: [1; 16],
            };
            let accept = async || {
                let conn = b.accept().await.unwrap().await.unwrap();
                let Some(Update::Open(chat, ..)) = peer.negotiate(conn).await else {
                    panic!("chat refused");
                };
                chat
            };
            let first = accept().await;
            let installed = online(&mut routes, &b, None).await;
            let invalid = new.clone().with_relay_url("https://127.0.0.1:8444/?query".parse().unwrap());
            assert!(routes.switch_relays(vec![invalid]).is_err());
            assert_eq!(routes.peers.borrow()[0].target(), &old);
            exchange(&installed, &first).await;

            routes.switch_relays(vec![new.clone()]).unwrap();
            assert_eq!(routes.peers.borrow()[0].target(), &new);
            // An announcement from the same boot must not displace this chat.
            let ready = b.connect(a.addr(), READY).await.unwrap();
            assert!(matches!(peer.negotiate(ready).await, Some(Update::Signal(Signal::Announced))));
            exchange(&first, &installed).await;

            first.close(0u32.into(), b"disconnected");
            assert!(matches!(routes.next().await, Some(Event::Offline { endpoint }) if endpoint == b.id()));
            let second = accept().await;
            let replacement = online(&mut routes, &b, None).await;
            exchange(&replacement, &second).await;
            let info = a.remote_info(b.id()).await.unwrap();
            for addr in &new.addrs {
                assert!(info.addrs().any(|known| known.addr() == addr));
            }
            routes.set(vec![old]).unwrap();
            assert!(replacement.close_reason().is_some());
        })
        .await
        .expect("relay switch stalled");
    }

    #[tokio::test]
    async fn removal_admission_accepts_only_the_listed_peer_and_its_four_relays() {
        let mut routes = Routes::start(loopback().await, vec![], GENESIS, 1).unwrap();
        let id = iroh::SecretKey::generate().public();
        let relay = |port| format!("https://127.0.0.1:{port}/").parse().unwrap();
        let mut target = EndpointAddr::new(id);
        for port in 8441..=8444 {
            target = target.with_relay_url(relay(port));
        }
        routes.set_removed(vec![target.clone()]).unwrap();
        let excess = target.with_relay_url(relay(8445));
        assert_eq!(
            routes.set_removed(vec![excess]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let peers = routes.peers.borrow();
        let [Incoming::Removed(peer)] = peers.as_slice() else {
            panic!("expected only a removal admission");
        };
        let admitted = |endpoint_id, port| {
            let source = IncomingAddr::Relay {
                url: relay(port),
                endpoint_id,
            };
            routes.local.allows(&peer.target, &source)
        };
        for port in 8441..=8444 {
            assert!(admitted(id, port));
        }
        assert!(!admitted(id, 8445));
        assert!(!admitted(routes.local.endpoint.id(), 8442));
    }

    #[tokio::test]
    async fn passive_handshakes_and_deliveries_never_borrow_live_capacity() {
        let [a, b, c] = three().await;
        let first = Removed::new(a.addr());
        let second = Removed::new(b.addr());
        let passive = |peer: &Removed| {
            BTreeMap::from([(
                peer.admission.target.id,
                Incoming::Removed(peer.admission.clone()),
            )])
        };
        let (tx, _rx) = mpsc::channel(1);
        let mut shared = passive(&first);
        shared.insert(c.id(), Incoming::Live(c.addr(), tx));
        let live = Arc::new(Semaphore::new(1));
        let proofs = Arc::new(Semaphore::new(1));
        let reserve = |peers: &BTreeMap<_, _>| Handshake::reserve(peers, &live, &proofs);
        let pending = reserve(&passive(&first)).unwrap();
        assert!(reserve(&passive(&second)).is_none());
        let active = reserve(&shared).unwrap();
        assert!(reserve(&shared).is_none());
        drop(active);
        let delivery = pending
            .into_proof(&first.admission, proofs.clone())
            .unwrap();
        assert!(reserve(&passive(&second)).is_none());
        let mixed = reserve(&shared).unwrap();
        assert!(mixed.into_proof(&first.admission, proofs.clone()).is_none());
        drop(delivery);
        let mixed = reserve(&shared).unwrap();
        let _delivery = mixed.into_proof(&first.admission, proofs.clone()).unwrap();
        assert!(reserve(&shared).is_some());
        assert!(reserve(&passive(&second)).is_none());
    }

    #[tokio::test]
    async fn a_stalled_former_contact_is_refused_before_tls_without_blocking_a_live_path() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let [a, b, c] = three().await;
            let mut hub = Routes::start(c.clone(), vec![b.addr()], GENESIS, 1).unwrap();
            let target = a.addr().with_ip_addr(*b.addr().ip_addrs().next().unwrap());
            hub.set_removed(vec![target]).unwrap();
            let stalled = transport::connect(&a, c.addr()).await.unwrap();
            read::<32>(&stalled).await.unwrap();
            // A post-TLS rejection would already have returned a connection.
            assert!(transport::connect(&a, c.addr()).await.is_err());
            let mut live = Routes::start(b.clone(), vec![c.addr()], GENESIS, 1).unwrap();
            let outgoing = online(&mut live, &c, None).await;
            let incoming = online(&mut hub, &b, None).await;
            exchange(&outgoing, &incoming).await;
            hub.set_removed(vec![]).unwrap();
            stalled.closed().await;
            exchange(&incoming, &outgoing).await;
        })
        .await
        .expect("live route blocked by a passive handshake");
    }

    #[tokio::test]
    async fn removed_contacts_can_request_proof_in_either_direction_but_never_wake_a_route() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let [a, b, c] = three().await;
            c.set_alpns(vec![transport::TEXT_ALPN.to_vec(), READY.to_vec()]);
            // A fresh manager has never had either contact online.
            let mut hub = Routes::start(b.clone(), vec![], GENESIS, 2).unwrap();
            hub.set_removed(vec![a.addr(), c.addr()]).unwrap();
            let left = Setup {
                local: a.id(),
                genesis: GENESIS,
                generation: 1,
                boot: [1; 16],
            };
            let right = Setup {
                local: c.id(),
                boot: [3; 16],
                ..left
            };
            let announce = |peer: Setup| peer.dial(direct(&c), b.addr(), Effect::Announce);
            assert!(
                announce(Setup {
                    genesis: [18; 32],
                    ..right
                })
                .await
                .is_none()
            );

            // Use a complete chat and teardown as the observation window:
            // neither startup, wake, nor a bad READY may initiate contact.
            let quiet_chat = async |hub: &mut Routes| {
                hub.wake(a.id());
                hub.wake(c.id());
                tokio::select! {
                    biased;
                    _ = a.accept() => panic!("announced to a removed contact"),
                    _ = c.accept() => panic!("unsolicited dial to a removed contact"),
                    () = async {
                        let Some(Update::Open(chat, ..)) =
                            left.dial(direct(&a), b.addr(), Effect::Dial).await
                        else {
                            panic!("removed contact's chat refused");
                        };
                        let route = removed(hub, &a).await;
                        exchange(route.connection(), &chat).await;
                        drop(route);
                        chat.closed().await;
                    } => {}
                }
            };
            quiet_chat(&mut hub).await;

            let callback = async || {
                assert!(matches!(
                    announce(right).await,
                    Some(Update::Signal(Signal::Announced))
                ));
                c.accept().await.unwrap().await.unwrap()
            };
            let pending = callback().await;
            read::<32>(&pending).await.unwrap();
            hub.set_removed(vec![a.addr()]).unwrap();
            hub.set_removed(vec![a.addr(), c.addr()]).unwrap();
            pending.closed().await;

            let Some(Update::Open(chat, _, Some(2))) = right.negotiate(callback().await).await
            else {
                panic!("expected one text dial back");
            };
            let route = removed(&mut hub, &c).await;
            // A duplicate announcement cannot displace a proof in flight.
            assert!(announce(right).await.is_none());
            hub.set_removed(vec![c.addr()]).unwrap();
            exchange(route.connection(), &chat).await;
            drop(route);
            chat.closed().await;
            hub.set_removed(vec![a.addr(), c.addr()]).unwrap();
            quiet_chat(&mut hub).await;
        })
        .await
        .expect("passive route negotiation stalled");
    }

    #[tokio::test]
    async fn changing_removed_contacts_fences_pending_queued_and_delivered_proofs() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let [a, b, c] = three().await;
            let mut hub = Routes::start(b.clone(), vec![], GENESIS, 1).unwrap();
            let target = a.addr().with_ip_addr(*c.addr().ip_addrs().next().unwrap());
            hub.set_removed(vec![target]).unwrap();
            if let Ok(impostor) = transport::connect(&c, b.addr()).await {
                assert!(impostor.accept_uni().await.is_err());
            }
            let pending = transport::connect(&a, b.addr()).await.unwrap();
            read::<32>(&pending).await.unwrap();
            hub.set_removed(vec![a.addr()]).unwrap();
            pending.closed().await;

            let dial = async || {
                let setup = Setup {
                    local: a.id(),
                    genesis: GENESIS,
                    generation: 1,
                    boot: [0; 16],
                };
                let Some(Update::Open(chat, ..)) =
                    setup.dial(direct(&a), b.addr(), Effect::Dial).await
                else {
                    panic!("chat refused");
                };
                chat
            };
            // The returned boot proves the listener accepted our proof.
            // Revoke and re-add before consuming the queued notice.
            let queued = dial().await;
            hub.set_removed(vec![]).unwrap();
            hub.set_removed(vec![a.addr()]).unwrap();
            queued.closed().await;
            let current = dial().await;
            let guard = removed(&mut hub, &a).await;
            exchange(guard.connection(), &current).await;
            hub.set_removed(vec![]).unwrap();
            assert!(guard.connection().close_reason().is_some());
            current.closed().await;

            hub.set_removed(vec![a.addr()]).unwrap();
            let last = dial().await;
            let guard = removed(&mut hub, &a).await;
            hub.set(vec![a.addr()]).unwrap();
            assert!(guard.connection().close_reason().is_some());
            last.closed().await;
            let live = dial().await;
            exchange(&online(&mut hub, &a, None).await, &live).await;
        })
        .await
        .expect("removal fence stalled");
    }

    #[tokio::test]
    async fn restarting_either_neighbor_preserves_the_other_route() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let [a, b, c] = three().await;
            c.set_alpns(vec![transport::TEXT_ALPN.to_vec(), READY.to_vec()]);
            let start = |peer: &Endpoint, generation| {
                Routes::start(peer.clone(), vec![b.addr()], GENESIS, generation).unwrap()
            };
            let mut hub = Routes::start(b.clone(), vec![a.addr(), c.addr()], GENESIS, 2).unwrap();
            let mut left = start(&a, 1);
            let ab = online(&mut left, &b, None).await;
            let ba = online(&mut hub, &a, None).await;
            assert_eq!(ab.alpn(), transport::ALPN);
            let mut right = start(&c, 3);
            let cb = online(&mut right, &b, Some(2)).await;
            let bc = online(&mut hub, &c, Some(3)).await;
            assert_eq!(bc.alpn(), transport::TEXT_ALPN);
            exchange(&ab, &ba).await;
            exchange(&bc, &cb).await;

            // Drop the lower ID's route manager, keeping its bound endpoint
            // and a caller-held connection, then start with a fresh boot.
            drop(left);
            ab.closed().await;
            assert!(
                matches!(hub.next().await, Some(Event::Offline { endpoint }) if endpoint == a.id())
            );
            exchange(&cb, &bc).await;
            let mut left = start(&a, 1);
            let ab = online(&mut left, &b, None).await;
            let ba = online(&mut hub, &a, None).await;

            drop(right);
            cb.closed().await;
            assert!(
                matches!(hub.next().await, Some(Event::Offline { endpoint }) if endpoint == c.id())
            );
            exchange(&ba, &ab).await;
            let mut right = start(&c, 4);
            let cb = online(&mut right, &b, Some(2)).await;
            let bc = online(&mut hub, &c, Some(4)).await;
            exchange(&cb, &bc).await;
            exchange(&ab, &ba).await;
        })
        .await
        .expect("loopback restarts stalled");
    }

    #[tokio::test]
    async fn changing_the_verified_subset_fences_old_connections_and_keeps_other_links() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let [a, b, c] = three().await;
            let mut hub = Routes::start(b.clone(), vec![c.addr()], GENESIS, 1).unwrap();
            let mut right = Routes::start(c.clone(), vec![b.addr()], GENESIS, 1).unwrap();
            let bc = online(&mut hub, &c, None).await;
            let cb = online(&mut right, &b, None).await;

            let dial = async || {
                let setup = Setup {
                    local: a.id(),
                    genesis: GENESIS,
                    generation: 1,
                    boot: [0; 16],
                };
                let conn = transport::connect(&a, b.addr()).await.unwrap();
                let Some(Update::Open(connection, ..)) = setup.negotiate(conn).await else {
                    panic!("chat refused");
                };
                connection
            };
            hub.set(vec![a.addr(), c.addr()]).unwrap();
            let first = dial().await;
            let installed = online(&mut hub, &a, None).await;
            assert!(hub.set(vec![c.addr(), c.addr()]).is_err());
            exchange(&first, &installed).await;

            // A second chat displaces the first. Leave its Online queued
            // across both removal and re-admission of the exact same ID.
            let second = dial().await;
            first.closed().await;
            hub.set(vec![c.addr()]).unwrap();
            hub.wake(a.id());
            second.closed().await;
            exchange(&cb, &bc).await;
            hub.set(vec![c.addr(), a.addr()]).unwrap();
            let third = dial().await;
            let current = online(&mut hub, &a, None).await;
            exchange(&third, &current).await;

            let amended = a.addr().with_ip_addr(*c.addr().ip_addrs().next().unwrap());
            hub.set(vec![amended, c.addr()]).unwrap();
            assert!(current.close_reason().is_some());
            third.closed().await;
            let fourth = dial().await;
            exchange(&online(&mut hub, &a, None).await, &fourth).await;
            exchange(&bc, &cb).await;
        })
        .await
        .expect("route update stalled");
    }

    #[tokio::test]
    async fn activity_wakes_a_failed_dial_and_removal_cancels_a_pending_redial() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let mut pair = [loopback().await, loopback().await];
            pair.sort_by_key(Endpoint::id);
            let [a, b] = pair;
            let mut routes = Routes::start(a.clone(), vec![b.addr()], GENESIS, 1).unwrap();
            let accept = async || b.accept().await.unwrap().await.unwrap();
            let chat = async || {
                let peer = Setup {
                    local: b.id(),
                    genesis: GENESIS,
                    generation: 1,
                    boot: [1; 16],
                };
                let Some(Update::Open(connection, ..)) = peer.negotiate(accept().await).await
                else {
                    panic!("chat refused");
                };
                connection
            };
            let failed = accept().await;
            read::<32>(&failed).await.unwrap();
            failed.close(0u32.into(), b"not ready");
            routes.wake(b.id());
            let first = chat().await;
            let installed = online(&mut routes, &b, None).await;
            exchange(&installed, &first).await;

            // The next dial proves Offline is already queued. Revoke the
            // route mid-handshake and re-add it before reading any events.
            first.close(0u32.into(), b"disconnected");
            let pending = accept().await;
            read::<32>(&pending).await.unwrap();
            routes.set(vec![]).unwrap();
            pending.closed().await;
            routes.set(vec![b.addr()]).unwrap();
            let fresh = chat().await;
            exchange(&online(&mut routes, &b, None).await, &fresh).await;
        })
        .await
        .expect("activity wake stalled");
    }

    #[tokio::test]
    async fn only_a_new_authenticated_boot_displaces_a_live_dial() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let mut pair = [loopback().await, loopback().await];
            pair.sort_by_key(Endpoint::id);
            let [a, b] = pair;
            let mut routes = Routes::start(a.clone(), vec![b.addr()], GENESIS, 1).unwrap();
            let peer = Setup {
                local: b.id(),
                genesis: GENESIS,
                generation: 1,
                boot: [1; 16],
            };
            let accept = async |setup: Setup| {
                let conn = b.accept().await.unwrap().await.unwrap();
                let Some(Update::Open(connection, ..)) = setup.negotiate(conn).await else {
                    panic!("chat refused");
                };
                connection
            };
            let announce = async |setup: Setup| {
                let conn = b.connect(a.addr(), READY).await.unwrap();
                setup.negotiate(conn).await
            };
            let first = accept(peer).await;
            let installed = online(&mut routes, &b, None).await;
            let fresh = Setup { boot: [2; 16], ..peer };
            assert!(announce(Setup { genesis: [18; 32], ..fresh }).await.is_none());
            assert!(matches!(announce(peer).await, Some(Update::Signal(Signal::Announced))));
            exchange(&installed, &first).await;
            assert!(matches!(announce(fresh).await, Some(Update::Signal(Signal::Announced))));
            assert!(matches!(routes.next().await, Some(Event::Offline { endpoint }) if endpoint == b.id()));
            first.closed().await;
            let second = accept(fresh).await;
            exchange(&online(&mut routes, &b, None).await, &second).await;
        })
        .await
        .expect("boot negotiation stalled");
    }

    #[tokio::test]
    async fn only_a_listed_identity_with_matching_genesis_can_replace_a_route() {
        tokio::time::timeout(Duration::from_secs(60), async {
            let [other, a, b] = three().await;
            let target = a
                .addr()
                .with_ip_addr(*other.addr().ip_addrs().next().unwrap());
            let mut routes = Routes::start(b.clone(), vec![target], GENESIS, 1).unwrap();
            let setup = Setup {
                local: a.id(),
                genesis: GENESIS,
                generation: 1,
                boot: [0; 16],
            };
            let dial = || transport::connect(&a, b.addr());
            let Some(Update::Open(first, ..)) = setup.negotiate(dial().await.unwrap()).await else {
                panic!("first connection refused");
            };
            let installed = online(&mut routes, &a, None).await;

            // Even an explicitly listed address cannot stand in for the ID.
            if let Ok(impostor) = transport::connect(&other, b.addr()).await {
                assert!(impostor.accept_uni().await.is_err());
            }
            let wrong = Setup {
                genesis: [18; 32],
                ..setup
            };
            let mismatch = dial().await.unwrap();
            assert!(wrong.negotiate(mismatch.clone()).await.is_none());
            mismatch.closed().await;
            let reflected = dial().await.unwrap();
            let proof = read::<32>(&reflected).await.unwrap();
            write(&reflected, &proof).await.unwrap();
            assert!(reflected.accept_uni().await.is_err());
            exchange(&first, &installed).await;

            let Some(Update::Open(second, ..)) = setup.negotiate(dial().await.unwrap()).await
            else {
                panic!("replacement refused");
            };
            let replacement = online(&mut routes, &a, None).await;
            first.closed().await;
            exchange(&second, &replacement).await;
        })
        .await
        .expect("loopback authentication stalled");
    }
}
