//! Device Link protocol. Apply every transition under the same lock as
//! roster publication. Only the transport task owns its socket and streams.
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::{Arc, Weak};

use iroh::{EndpointId, RelayUrl, TransportAddr};
use lalia_proto::link::{Failure, Frame, Handle, Keeper};
use lalia_proto::roster::RosterState;
use lalia_proto::sync::Network;
use n0_future::future::poll_once;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::link_io::{Route, Socket, Streams};
use crate::link_timer::LinkClock;
use crate::sync::Node;
use crate::sync::online::Online;
use crate::sync::profile::Relays;
use crate::{DeviceId, Entropy};

pub(crate) enum Change {
    Connected(Option<lalia_proto::link::Capabilities>),
    Ended,
}

pub(crate) type Presence = watch::Receiver<Option<Arc<Frame>>>;
pub(crate) type Notification = Option<(Handle, Change)>;

pub(crate) struct Driver {
    pub(crate) clock: Arc<dyn LinkClock>,
    pub(crate) wake: Arc<Notify>,
    pub(crate) registered: Arc<Notify>,
}

struct Task {
    cancel: CancellationToken,
    dialed: Vec<TransportAddr>,
    socket: Option<Weak<dyn Socket>>,
    route: Route,
}

pub(crate) struct Links {
    relays: Option<Arc<Relays>>,
    public_home: bool,
    /// The last dial through our own relays found no path to these.
    missed: BTreeSet<DeviceId>,
    pub(crate) keeper: Keeper,
    tasks: BTreeMap<Handle, Task>,
    presence: watch::Sender<Option<Arc<Frame>>>,
    pub(crate) routes: Arc<BTreeMap<DeviceId, bool>>,
    /// How often our own relays have refused this device since one admitted it.
    pub(crate) relay_refusals: u32,
}

fn usable(id: DeviceId) -> bool {
    EndpointId::from_bytes(id.as_bytes()).is_ok()
}

impl Links {
    pub(crate) fn new(
        local: DeviceId,
        roster: &RosterState,
        relays: Option<Arc<Relays>>,
        entropy: &Entropy,
    ) -> anyhow::Result<Self> {
        let mut keeper = Keeper::new(local, roster.network_id(), entropy.bytes()?);
        keeper.configure(roster, usable);
        Ok(Self {
            relays,
            public_home: false,
            missed: BTreeSet::new(),
            presence: watch::Sender::new(keeper.presence().map(Arc::new)),
            keeper,
            tasks: BTreeMap::new(),
            routes: Arc::default(),
            relay_refusals: 0,
        })
    }

    pub(crate) fn home_changed(&mut self, public: bool) {
        self.public_home = public;
        self.missed.clear();
        if public {
            self.keeper.news_for_all();
            // A dial keeps its first addresses until QUIC gives up.
            // After this news the keeper starts again without a backoff.
            let outgrown = self.tasks.iter().filter(|(handle, task)| {
                task.socket.is_none()
                    && self
                        .dial_addrs(handle.peer)
                        .iter()
                        .any(|addr| !task.dialed.contains(addr))
            });
            self.cancel(outgrown.map(|(&handle, _)| handle));
        }
    }

    /// A new endpoint asks our own relays first, as at the start.
    pub(crate) fn online(&mut self) {
        self.public_home = false;
        // A dial just before the close may have failed because of ourselves.
        self.missed.clear();
        self.keeper.online();
    }

    fn dial_missed(&mut self, peer: DeviceId) {
        if self.relays.is_some() {
            self.missed.insert(peer);
        }
    }

    /// Through a public relay means its home is public. Any other way means
    /// that it was only offline.
    fn link_up(&mut self, peer: DeviceId, relay: Option<RelayUrl>) {
        let public = |r: &Relays| relay.is_some_and(|url| r.public.contains(&url));
        if !self.relays.as_deref().is_some_and(public) {
            self.missed.remove(&peer);
        }
    }

    fn dial_addrs(&self, peer: DeviceId) -> Vec<TransportAddr> {
        let mut addrs = Vec::new();
        if let Some(relays) = &self.relays {
            addrs.extend(relays.operators.iter().cloned().map(TransportAddr::Relay));
            if self.public_home || self.missed.contains(&peer) {
                addrs.extend(relays.public.iter().cloned().map(TransportAddr::Relay));
            }
        }
        addrs
    }

    pub(crate) fn socket(&self, handle: Handle) -> Option<Arc<dyn Socket>> {
        self.tasks.get(&handle)?.socket.as_ref()?.upgrade()
    }

    pub(crate) fn route(&self, peer: DeviceId) -> Option<Route> {
        self.keeper
            .snapshot(peer, 0)?
            .links
            .keys()
            .filter_map(|handle| self.tasks.get(handle).map(|task| &task.route))
            .max()
            .cloned()
    }

    pub(crate) fn file_route(&self, peer: DeviceId) -> lalia_proto::files::FileRoute {
        self.keeper
            .snapshot(peer, 0)
            .into_iter()
            .flat_map(|snapshot| snapshot.links.keys().copied())
            .filter_map(|handle| self.socket(handle))
            .map(|socket| crate::link_io::file_route(&*socket, &mut Default::default()))
            .max()
            .unwrap_or_default()
    }

    pub(crate) fn set_route(&mut self, handle: Handle, route: Route) {
        if let Some(task) = self.tasks.get_mut(&handle) {
            task.route = route;
        }
    }

    pub(crate) fn cancel(&self, handles: impl IntoIterator<Item = Handle>) {
        for handle in handles {
            if let Some(task) = self.tasks.get(&handle) {
                // Its task drops the socket as soon as it hears of this.
                let socket = self.socket(handle);
                task.cancel.cancel();
                if let Some(socket) = socket {
                    socket.close();
                }
            }
        }
    }

    fn expire(&mut self, now: u64, clock: &dyn LinkClock) {
        let expired = self.keeper.expire(now, || clock.jitter());
        for handle in &expired {
            tracing::warn!(?handle, "HandshakeTimeout");
        }
        self.cancel(expired);
    }

    fn publish(&mut self) {
        self.routes = Arc::new(self.keeper.routes());
        let number = self.keeper.presence_number();
        self.presence.send_if_modified(|current| {
            if matches!(current.as_deref(), Some(Frame::Presence { number: old, .. }) if *old == number) {
                return false;
            }
            *current = self.keeper.presence().map(Arc::new);
            true
        });
    }

    pub(crate) fn report(&mut self, driver: &Driver, handle: Handle, frame: &Frame) -> bool {
        if !self.keeper.report(handle, frame) {
            return false;
        }
        self.publish();
        driver.wake.notify_one();
        true
    }

    pub(crate) fn configure(&mut self, roster: &RosterState) -> bool {
        let before = self.keeper.presence_number();
        let close = self.keeper.configure(roster, usable);
        if self.keeper.presence_number() == before {
            return false;
        }
        self.missed.retain(|&peer| roster.is_device_active(peer));
        self.cancel(close);
        self.publish();
        true
    }

    pub(crate) fn stop(&mut self) {
        let close = self.keeper.stop();
        self.cancel(close);
        self.publish();
    }

    /// NodeTasks cancellation can drop the whole transport future, including
    /// its completion. Only settle these slots after the tracker is empty.
    pub(crate) fn drained(&mut self) {
        for (handle, _) in std::mem::take(&mut self.tasks) {
            self.keeper.ended(handle, 0, 0, Failure::Transport);
        }
    }
}

async fn closed(online: &Option<Online>) -> bool {
    match online {
        Some(online) => poll_once(online.transport.closed()).await.is_some(),
        None => true,
    }
}

impl Driver {
    pub(crate) fn start(node: &Arc<Node>) {
        let weak = Arc::downgrade(node);
        let wake = node.driver.wake.clone();
        let clock = node.driver.clock.clone();
        node.tasks.spawn(async move {
            loop {
                let Some(node) = weak.upgrade() else { return };
                // Until a new endpoint stands nothing is dialed, and every
                // open attempt ends by itself.
                let offline = closed(&node.online()).await;
                let Ok(due) = node.with_links(|links, _| {
                    if offline {
                        return None;
                    }
                    let now = clock.now();
                    links.expire(now, clock.as_ref());
                    for handle in links.keeper.take_ready(now) {
                        Self::start_link(&node, links, handle, None);
                    }
                    links.keeper.next_due()
                }) else {
                    return;
                };
                drop(node);
                if let Some(at) = due {
                    tokio::select! {
                        () = wake.notified() => {},
                        () = clock.until(at) => {},
                    }
                } else {
                    wake.notified().await;
                }
            }
        });
    }

    fn start_link(
        node: &Arc<Node>,
        links: &mut Links,
        handle: Handle,
        inbound: Option<Arc<dyn Socket>>,
    ) {
        let online = node.online();
        let cancel = CancellationToken::new();
        let addrs = links.dial_addrs(handle.peer);
        links.tasks.insert(
            handle,
            Task {
                cancel: cancel.clone(),
                dialed: addrs.clone(),
                socket: inbound.as_ref().map(Arc::downgrade),
                route: Route::Unknown,
            },
        );
        let weak = Arc::downgrade(node);
        let outgoing = inbound.is_none();
        let socket = inbound.ok_or_else(|| {
            let (online, cancel) = (online.clone(), cancel.clone());
            // A dial that is cancelled must not take a connection any more.
            node.tasks.network(async move {
                let Some(Online { transport, .. }) = online else {
                    return Err((Failure::Offline, false));
                };
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => Err((Failure::Cancelled, false)),
                    socket = transport.dial(handle, addrs) => socket.map_err(|error| {
                        tracing::debug!(?handle, ?error, "link dial failed");
                        (Failure::Transport, crate::link_io::unreachable(&error))
                    }),
                }
            })
        });
        node.tasks.spawn(async move {
            // Losing rights cancels the handle and publishes the new head
            // together. Never let a ready writer win that wake over close.
            // Until this attempt ends the peer cannot connect to us, so do
            // not wait here for a cancelled dial.
            let (failure, unreachable) = tokio::select! {
                biased;
                () = cancel.cancelled() => (Failure::Cancelled, false),
                end = async {
                    let socket = match socket {
                        Ok(socket) => socket,
                        Err(dial) => match dial.await.unwrap_or(Err((Failure::Transport, false))) {
                            Ok(socket) => socket,
                            Err(missed) => return missed,
                        },
                    };
                    let failure = run_link(&weak, handle, &socket, outgoing, &cancel).await;
                    socket.close();
                    (failure, false)
                } => end,
            };
            // Through the way it came or went, not the one that replaced it.
            let offline = closed(&online).await;
            drop(online);
            let failure = if offline { Failure::Offline } else { failure };
            if let Some(node) = weak.upgrade() {
                let driver = &node.driver;
                // Nothing is left to settle in a node that has ended.
                node.with_links(|links, change| {
                    links.tasks.remove(&handle);
                    if unreachable && !offline && !cancel.is_cancelled() {
                        links.dial_missed(handle.peer);
                    }
                    let now = driver.clock.now();
                    // A read may complete at the deadline before the timer wake.
                    // Expire removes only handshakes, so every live loss reports Ended.
                    links.expire(now, driver.clock.as_ref());
                    if links
                        .keeper
                        .snapshot(handle.peer, now)
                        .is_some_and(|p| p.links.contains_key(&handle))
                    {
                        *change = Some((handle, Change::Ended));
                    }
                    links
                        .keeper
                        .ended(handle, now, driver.clock.jitter(), failure);
                    links.publish();
                    driver.wake.notify_one();
                })
                .ok();
            }
        });
    }
}

pub(crate) fn accept_link(node: &Arc<Node>, socket: Arc<dyn Socket>) {
    let refused = socket.clone();
    let accepted = node.with_links(|links, _| {
        let (peer, now) = (socket.remote(), node.driver.clock.now());
        let handle = if let Some(handle) = links.keeper.incoming(peer) {
            links
                .keeper
                .quic_up(handle, now)
                .expect("inbound attempt was just registered under this lock");
            handle
        } else if let Some(handle) = links.keeper.admit(peer, now) {
            handle
        } else {
            socket.close();
            return;
        };
        node.driver.wake.notify_one();
        Driver::start_link(node, links, handle, Some(socket));
    });
    if accepted.is_err() {
        refused.close();
    }
}

async fn run_link(
    weak: &Weak<Node>,
    handle: Handle,
    socket: &Arc<dyn Socket>,
    outgoing: bool,
    cancel: &CancellationToken,
) -> Failure {
    if socket.remote() != handle.peer {
        return Failure::Protocol;
    }
    if outgoing {
        let Some(node) = weak.upgrade() else {
            return Failure::Inactive;
        };
        let driver = &node.driver;
        let up = node.with_links(|links, _| {
            links.keeper.quic_up(handle, driver.clock.now())?;
            links.tasks.get_mut(&handle).unwrap().socket = Some(Arc::downgrade(socket));
            driver.wake.notify_one();
            Ok(())
        });
        if let Err(reason) = up.unwrap_or(Err(Failure::Inactive)) {
            return reason;
        }
    }
    let Ok((mut send, mut recv)) = socket.network_stream(outgoing).await else {
        return Failure::Transport;
    };
    if weak.upgrade().is_some_and(|node| {
        node.with_links(|links, _| links.keeper.is_candidate(handle)) == Ok(true)
    }) {
        let Err(reason) = run_candidate(weak, handle, (send, recv), cancel).await;
        return reason;
    }
    let local = |incoming: Option<&Frame>| {
        let node = weak.upgrade().ok_or(Failure::Inactive)?;
        node.with_links(|links, _| match incoming {
            Some(hello) => links.keeper.reply(handle, hello, node.driver.clock.now()),
            None => links.keeper.hello(handle),
        })
        .unwrap_or(Err(Failure::Inactive))
    };
    if outgoing {
        let hello = match local(None) {
            Ok(hello) => hello,
            Err(reason) => return reason,
        };
        if let Err(reason) = send_frame(&mut send, &hello, cancel).await {
            return reason;
        }
    }
    let hello = match read_frame(&mut recv).await {
        Ok(frame) => frame,
        Err(reason) => return reason,
    };
    if !outgoing {
        let ours = match local(Some(&hello)) {
            Ok(ours) => ours,
            Err(reason) => return reason,
        };
        if let Err(reason) = send_frame(&mut send, &ours, cancel).await {
            return reason;
        }
    }
    let presence = {
        let Some(node) = weak.upgrade() else {
            return Failure::Inactive;
        };
        let driver = &node.driver;
        node.with_links(|links, change| {
            let close = links.keeper.connected(handle, &hello, driver.clock.now())?;
            links.link_up(handle.peer, socket.relay());
            links.set_route(handle, socket.route());
            links.cancel(close);
            links.publish();
            let Frame::Hello { capabilities, .. } = hello else {
                unreachable!("connected accepted only a Hello")
            };
            *change = Some((handle, Change::Connected(capabilities)));
            driver.wake.notify_one();
            Ok(links.presence.subscribe())
        })
        .unwrap_or(Err(Failure::Inactive))
    };
    let presence = match presence {
        Ok(rx) => rx,
        Err(reason) => return reason,
    };
    Node::network(weak.clone(), handle, socket, (send, recv), presence, cancel).await
}

async fn run_candidate(
    weak: &Weak<Node>,
    handle: Handle,
    (mut send, mut recv): Streams,
    cancel: &CancellationToken,
) -> Result<Infallible, Failure> {
    loop {
        let raw = read_raw(&mut recv).await?;
        let frame = Network::decode(&raw).map_err(|_| Failure::Protocol)?;
        let reply = weak
            .upgrade()
            .ok_or(Failure::Inactive)?
            .candidate_input(handle, frame)?;
        if let Some(hello) = reply {
            send_frame(&mut send, &hello, cancel).await?;
        }
    }
}

async fn read_frame(
    recv: &mut Box<dyn tokio::io::AsyncRead + Unpin + Send>,
) -> Result<Frame, Failure> {
    Frame::decode(&read_raw(recv).await?).map_err(|_| Failure::Protocol)
}

pub(crate) async fn read_raw(
    recv: &mut Box<dyn tokio::io::AsyncRead + Unpin + Send>,
) -> Result<Vec<u8>, Failure> {
    let mut prefix = [0; 4];
    recv.read_exact(&mut prefix)
        .await
        .map_err(|_| Failure::Transport)?;
    let len = Frame::body_length(prefix).map_err(|_| Failure::Protocol)?;
    let mut raw = vec![0; len + 4];
    raw[..4].copy_from_slice(&prefix);
    recv.read_exact(&mut raw[4..])
        .await
        .map_err(|_| Failure::Transport)?;
    Ok(raw)
}

async fn send_frame(
    send: &mut Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    frame: &Frame,
    cancel: &CancellationToken,
) -> Result<(), Failure> {
    let bytes = frame.encode().map_err(|error| {
        tracing::error!(%error, "cannot encode local link frame");
        Failure::Transport
    })?;
    // The watch can advance during the same poll, after the outer select
    // checked cancellation. Recheck after taking and encoding this frame.
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    send.write_all(&bytes).await.map_err(|_| Failure::Transport)
}
