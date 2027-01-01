//! Persistent member profiles. The writer owns every roster decision,
//! including idempotence and the bytes sent to a joiner.
use super::*;
use crate::link_io::{IoFuture, Opener, Socket, Transport};
use crate::link_timer;
use ed25519_dalek::Signer;
use iroh::endpoint::{
    BindError, BindOpts, Builder, NetReportConfig, PreferredPorts, QuicTransportConfig, VarInt,
    presets,
};
use iroh::{RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr};
#[cfg(feature = "convert")]
pub use lalia_core::convert;
pub use lalia_core::{StoreInUse, Writer};
#[cfg(target_os = "linux")]
mod house;
#[cfg(target_os = "linux")]
pub use lalia_core::house::{ChannelFile, CopyState};
use lalia_proto::dm::derive_fido2_reader_device_id;
use lalia_proto::ids::{MemberId, X25519Public};
use lalia_proto::link::Handle;
use lalia_proto::roster::{
    self, DeviceKind, DeviceProvenance, DeviceRecord, RosterBody, RosterEffect, RosterError,
    RosterEvent, RosterIgnoreReason, TypedRosterRequest,
};
use lalia_proto::service::{
    Answer, ChangeRequest, DOMAIN_CHANGE, DOMAIN_READ, Input, ReadRequest, Service,
};
pub use lalia_proto::service::{Change as NetworkChange, Refusal as ServiceRefusal};
use lalia_proto::signer;
pub use lalia_proto::signer::{ChannelChange, ChannelRefusal, Mirror, Newcomer, Wish};
use lalia_proto::wire::WireError;
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4};
use std::pin::Pin;

pub struct Relays {
    port: Option<u16>,
    pub(crate) forward: bool,
    pub(crate) operators: [RelayUrl; 2],
    pub(crate) public: Vec<RelayUrl>,
    pub(super) map: RelayMap,
}

impl Relays {
    /// One home relay map per endpoint. The dial sets stay fixed as it changes.
    pub fn new(operators: [RelayUrl; 2], public: Vec<RelayUrl>) -> Self {
        Self {
            port: None,
            forward: false,
            map: RelayMap::from_iter(operators.clone()),
            operators,
            public,
        }
    }

    /// Keep the app's fallback relays and use a port forwarded to this host.
    pub fn listening(port: std::num::NonZeroU16, operators: Option<[&str; 2]>) -> Result<Self> {
        let mut relays = match operators {
            Some([a, b]) => Self::new(
                [a.parse()?, b.parse()?],
                RelayMode::Default.relay_map().urls(),
            ),
            None => Self::default(),
        };
        relays.port = Some(port.get());
        Ok(relays)
    }

    /// The map of an endpoint that is not open yet: our own relays alone.
    pub(super) fn start_over(&self) {
        for url in &self.public {
            self.map.remove(url);
        }
        for url in &self.operators {
            self.map.insert(url.clone(), Arc::new(url.clone().into()));
        }
    }
}

impl Default for Relays {
    fn default() -> Self {
        let mut relays = Self::new(
            ["https://relay1.wilk.dev/", "https://relay2.wilk.dev/"]
                .map(|url| url.parse().expect("canonical operator URL")),
            RelayMode::Default.relay_map().urls(),
        );
        relays.forward = true;
        relays
    }
}

pub fn endpoint_builder(relays: Option<&Relays>) -> Builder {
    // Two Links to one device share iroh's selected path. When it dies on one
    // of them, iroh opens it there anew, and that restarts the limit of the
    // whole connection. With QUIC's 30 s a crashed device then stayed online
    // for a minute. This must equal iroh's PATH_MAX_IDLE_TIMEOUT. Above it a
    // path opened anew restarts the limit, which tests/relay_home.rs notices.
    // Below it a move from a dead direct path to a relay loses the Link and
    // costs a redial, which no test notices. When both are due, noq ends the
    // connection first.
    let transport = QuicTransportConfig::builder()
        .max_idle_timeout(Some(VarInt::from_u32(15_000).into()))
        // Streams that nobody has accepted fill up too, also before the Hello.
        // Without these limits one connection can hold over 100 MB. One stream may
        // have 1.25 MB under way, enough for 100 Mbit/s over 100 ms. The whole
        // connection gets room for six such streams: sync, notes, a picture
        // stream and its next groups, 0.6 MB each at 5 Mbit/s. The connection
        // that carries files has the same limits for itself.
        .max_concurrent_uni_streams(VarInt::from_u32(16))
        .receive_window(VarInt::from_u32(8 << 20))
        .send_window(crate::link_io::SEND_WINDOW)
        // Under a second of one voice. More would only come too late.
        .datagram_send_buffer_size(crate::link_io::DATAGRAMS)
        .build();
    let builder = Endpoint::builder(presets::Minimal).transport_config(transport);
    let Some(relays) = relays else { return builder };
    // Avoid iroh's additional plaintext HTTP probe.
    let mut report = NetReportConfig::default();
    report.captive_portal_check = false;
    builder
        .relay_mode(RelayMode::Custom(relays.map.clone()))
        .net_report_config(report)
}

/// The roster that a start brings along.
pub struct Offer {
    pub roster: SignedEnvelope,
    /// After a lost database, the time of the service in milliseconds.
    pub own_after: Option<u64>,
}

impl From<SignedEnvelope> for Offer {
    fn from(roster: SignedEnvelope) -> Self {
        Self {
            roster,
            own_after: None,
        }
    }
}

/// How the devices of a profile find each other.
pub enum Reach {
    Relays(Relays),
    /// Copies on one machine or in one house, for development and trials. No
    /// relay is asked. `port` is ours, `peers` are the other copies. Only an
    /// address of another machine opens our port to the network.
    Local {
        port: Option<u16>,
        peers: Vec<SocketAddrV4>,
    },
}

/// What it takes to open the endpoint of a profile.
struct Recipe {
    key: SecretKey,
    relays: Option<Arc<Relays>>,
    port: Option<SocketAddrV4>,
    /// Which copy has which address is unknown, so a dial tries every one.
    /// Only the wanted device has the key that iroh asks for.
    peers: Vec<SocketAddrV4>,
}

/// The required IPv4 socket could not take the configured nonzero port.
#[derive(Debug, thiserror::Error)]
#[error("could not bind the requested UDP port")]
pub struct PortUnavailable;

const UDP_PORTS: std::ops::RangeInclusive<u16> = 48100..=48399;

fn preferred_ports(public: &[u8; 32]) -> PreferredPorts {
    let (low, high) = UDP_PORTS.into_inner();
    let first = low + u16::from_le_bytes([public[0], public[1]]) % (high - low + 1);
    PreferredPorts::new(UDP_PORTS, first).expect("nonzero ports with first in range")
}

async fn bind_preferred(
    builder: Builder,
    v4: Ipv4Addr,
    v6: Ipv6Addr,
    ports: PreferredPorts,
) -> Result<Endpoint> {
    // Leave the configured port zero: iroh treats a fixed port as a
    // possible static mapping on the router. Each family binds separately.
    let opts = BindOpts::default().set_preferred_ports(ports);
    let endpoint = builder
        .clear_ip_transports()
        .bind_addr_with_opts((v4, 0), opts.clone())?
        .bind_addr_with_opts((v6, 0), opts.set_is_required(false))?
        .bind()
        .await?;
    let bound = endpoint.bound_sockets();
    let udp4 = bound.iter().find(|a| a.is_ipv4()).map(|a| a.port());
    let udp6 = bound.iter().find(|a| a.is_ipv6()).map(|a| a.port());
    tracing::warn!(udp4, udp6);
    Ok(endpoint)
}

async fn bind_port(
    builder: Builder,
    addr: SocketAddrV4,
    ipv6: Option<Ipv6Addr>,
) -> Result<Endpoint> {
    let mut builder = builder.clear_ip_transports().bind_addr(addr)?;
    if let Some(ip) = ipv6 {
        let optional = BindOpts::default().set_is_required(false);
        builder = builder.bind_addr_with_opts((ip, addr.port()), optional)?;
    }
    let endpoint = match builder.bind().await {
        Err(error @ BindError::Sockets { .. }) if addr.port() != 0 => {
            return Err(error).context(PortUnavailable);
        }
        result => result?,
    };
    if addr.port() != 0 && !endpoint.bound_sockets().contains(&addr.into()) {
        endpoint.close().await;
        return Err(PortUnavailable.into());
    }
    Ok(endpoint)
}

impl Opener for Recipe {
    fn open(self: Arc<Self>) -> IoFuture<'static, (Endpoint, Arc<dyn Transport>)> {
        Box::pin(async move {
            if let Some(relays) = &self.relays {
                relays.start_over();
            }
            let builder = endpoint_builder(self.relays.as_deref()).secret_key(self.key.clone());
            let endpoint = if let Some(addr) = self.port {
                let ipv6 = self.relays.as_ref().map(|_| Ipv6Addr::UNSPECIFIED);
                bind_port(builder, addr, ipv6).await?
            } else if self.relays.is_some() {
                bind_preferred(
                    builder,
                    Ipv4Addr::UNSPECIFIED,
                    Ipv6Addr::UNSPECIFIED,
                    preferred_ports(self.key.public().as_bytes()),
                )
                .await?
            } else {
                builder.bind().await?
            };
            let transport: Arc<dyn Transport> = Arc::new(Opened(endpoint.clone(), self));
            Ok((endpoint, transport))
        })
    }
}

struct Opened(Endpoint, Arc<Recipe>);

impl Transport for Opened {
    fn dial(&self, handle: Handle, mut addrs: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        let peers = self.1.peers.iter();
        addrs.extend(peers.map(|&peer| TransportAddr::Ip(peer.into())));
        self.0.dial(handle, addrs)
    }

    fn check(&self, relay: RelayUrl) -> IoFuture<'_, ()> {
        self.0.check(relay)
    }

    fn closed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.0.closed())
    }

    fn opener(&self) -> Arc<dyn Opener> {
        self.1.clone()
    }

    fn files(&self, peer: DeviceId) -> IoFuture<'_, iroh::endpoint::Connection> {
        self.0.files(peer)
    }
}

pub struct Member {
    pub network: NetworkId,
    pub service: DeviceId,
    pub signing: SigningKey,
    pub encryption: X25519Secret,
}

/// Only House may keep channel files. Only the app collects edit alerts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    App,
    AppWithLists,
    AppWithListsAndDates,
    House { keep: bool },
    Peer,
}

impl Member {
    /// Existing databases only. SQLite may recover its own WAL and sidecars.
    pub fn has_roster(&self, writer: &Writer) -> Result<bool> {
        writer.inspect_sync(self.config())
    }

    /// Write the store at `from` into a new one, in today's form.
    #[cfg(feature = "convert")]
    pub fn convert(
        &self,
        from: &std::path::Path,
        to: &std::path::Path,
        step: &mut dyn FnMut(&'static str) -> Result<()>,
    ) -> Result<i64> {
        lalia_core::convert::convert(from, to, self.config(), step)
    }

    fn config(&self) -> Config {
        Config {
            local: DeviceId::from_bytes(self.signing.verifying_key().to_bytes()),
            network: self.network,
            service: self.service,
            limits: Limits::default(),
        }
    }

    pub async fn open(
        self,
        writer: Writer,
        reach: Reach,
        offer: Option<Offer>,
        clock: Arc<dyn Clock>,
        screen: Arc<dyn lalia_screen::Screen>,
        opening: Opening,
    ) -> Result<Arc<Node>> {
        let (relays, port, peers) = match reach {
            Reach::Relays(relays) => {
                let port = relays.port;
                (Some(Arc::new(relays)), port, Vec::new())
            }
            Reach::Local { port, peers } => (None, port, peers),
        };
        let ours = if relays.is_none() && peers.iter().all(|peer| peer.ip().is_loopback()) {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let recipe = Arc::new(Recipe {
            key: SecretKey::from_bytes(&self.signing.to_bytes()),
            relays: relays.clone(),
            port: port.map(|port| SocketAddrV4::new(ours, port)),
            peers,
        });
        // It receives every packet, so it must not run where calls wait.
        let (endpoint, transport) = crate::tasks::network().spawn(recipe.open()).await??;
        let mut store = CoreConfig::persistent(writer.path(), builtin_features());
        store.house = matches!(opening, Opening::House { keep: true });
        let setup = Setup {
            store,
            limits: Limits::default(),
            network: self.network,
            service: self.service,
            signing: self.signing,
            encryption: Some(self.encryption),
            transport,
            endpoint,
            deadlines: Arc::new(link_timer::System::new()?),
            clock,
            screen,
            entropy: Entropy::system(),
        };
        let node = Node::launch_with_writer(setup, Some((writer, opening)), relays).await?;
        let result = async {
            if let Some(offer) = offer {
                // A duplicate, stale or losing head is harmless on rejoin.
                node.apply_offer(offer.roster, offer.own_after).await?;
            }
            node.input(move |s| {
                ensure!(
                    s.store.sync()?.trust().roster().body_hash().is_some(),
                    "missing roster"
                );
                if matches!(
                    opening,
                    Opening::App | Opening::AppWithLists | Opening::AppWithListsAndDates
                ) {
                    s.store.watch_edits();
                }
                Ok(())
            })
            .await
        }
        .await;
        if let Err(error) = result {
            node.shutdown().await.context("close failed profile")?;
            return Err(error);
        }
        node.start_worker();
        Ok(node)
    }
}

pub enum Admin {
    Reader(MemberId, X25519Public),
    Wish(Box<Wish>),
    /// Let a bridge in, by the key itself.
    Bridge(DeviceId, X25519Public),
    /// What this bridge wishes, in a network whose key is here.
    Mirror(DeviceId, Vec<Mirror>),
}

/// What a device asks of the holder of the roster's key.
#[derive(Clone)]
pub enum Ask {
    /// The newest roster. The answer covers what this device brings.
    Read,
    Change(NetworkChange),
    /// "Yes, this new device is mine."
    Approve(DeviceId),
    /// Whoever asks has seen these confirmed devices of the person, and spoke
    /// to them. The rights of an admin go to no others.
    MakeAdmin(MemberId, BTreeSet<DeviceId>),
}

#[derive(Debug)]
pub enum Refusal {
    MissingRoster,
    NoSigner,
    /// The confirmed devices of the person are not those that were shown.
    OtherDevices,
    Wire(WireError),
    Rejected(RosterError),
    Ignored(RosterIgnoreReason),
    Audience(AudienceId, RosterError),
    Channel(ChannelRefusal),
    Failed(anyhow::Error),
}

impl From<Ended> for Refusal {
    fn from(ended: Ended) -> Self {
        Self::Failed(ended.into())
    }
}

impl From<signer::Refusal> for Refusal {
    fn from(refusal: signer::Refusal) -> Self {
        match refusal {
            signer::Refusal::Channel(reason) => Self::Channel(reason),
            signer::Refusal::Rejected(error) => Self::Rejected(error),
            signer::Refusal::Wire(error) => Self::Wire(error),
        }
    }
}

impl From<WireError> for Refusal {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

impl From<RosterError> for Refusal {
    fn from(error: RosterError) -> Self {
        Self::Rejected(error)
    }
}

impl From<anyhow::Error> for Refusal {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

impl Node {
    pub fn export_roster(&self) -> Result<Vec<u8>, Refusal> {
        let (env, _) = self.state.lock()?.saved_roster()?;
        Ok(env.as_bytes().to_vec())
    }

    /// No key or lock escapes the writer while waiting for a person. A
    /// fresh reader has the same encoded width as the actual reader.
    pub async fn preflight_reader(
        &self,
        signer: Option<SigningKey>,
        member: MemberId,
    ) -> Result<(), Refusal> {
        let signer = signer.ok_or(Refusal::NoSigner)?;
        self.input(move |s| {
            let key = X25519Secret::from_bytes(s.entropy.bytes()?).public_key();
            Ok(s.prepare(&signer, Admin::Reader(member, key)).map(drop))
        })
        .await?
    }

    /// The question for the service, signed by this device over the roster
    /// that it has now. `NoSigner` for a network that the service did not make.
    pub async fn ask(&self, ask: Ask) -> Result<Vec<u8>, Refusal> {
        self.input(move |s| {
            if !lalia_proto::service::made(s.store.sync()?.trust().roster()) {
                return Ok(Err(Refusal::NoSigner));
            }
            Ok(s.ask(ask).map(|asked| asked.as_bytes().to_vec()))
        })
        .await?
    }

    /// What the rules say to this change on the roster that this device has:
    /// whether it holds already. The service may know a newer roster.
    pub async fn weigh_channel(&self, change: ChannelChange) -> Result<bool, Refusal> {
        self.input(move |s| Ok(s.weigh(Wish::Channel(change))))
            .await?
    }

    /// The same where this device holds the key itself.
    pub async fn answer(
        &self,
        signer: SigningKey,
        ask: Ask,
    ) -> Result<Result<(), ServiceRefusal>, Refusal> {
        self.input(move |s| Ok(s.answer_here(&signer, ask))).await?
    }

    pub async fn administer(
        &self,
        signer: Option<SigningKey>,
        request: Admin,
    ) -> Result<Vec<u8>, Refusal> {
        let signer = signer.ok_or(Refusal::NoSigner)?;
        self.input(move |s| Ok(s.administer(&signer, request)))
            .await?
    }
}

impl State {
    fn saved_roster(&self) -> Result<(SignedEnvelope, RosterBody), Refusal> {
        let bytes = self
            .store
            .load_latest_roster()?
            .ok_or(Refusal::MissingRoster)?;
        let env = SignedEnvelope::from_bytes(&bytes)?;
        let read = self.store.sync()?;
        let roster = read.trust().roster();
        if env.signer != roster.service_signer()
            || roster.body_hash() != Some(*blake3::hash(&env.payload).as_bytes())
        {
            return Err(Refusal::MissingRoster);
        }
        let body = env.verify_and_decode(roster::DOMAIN_ROSTER)?;
        Ok((env, body))
    }

    fn weigh(&self, wish: Wish) -> Result<bool, Refusal> {
        let (saved, body) = self.saved_roster()?;
        let me = DeviceId::from_bytes(self.signing.verifying_key().to_bytes());
        Ok(signer::propose(&saved, &body, me, wish)?.is_none())
    }

    fn ask(&self, ask: Ask) -> Result<SignedEnvelope, Refusal> {
        let (saved, body) = self.saved_roster()?;
        let change = match ask {
            Ask::Read => {
                let request = ReadRequest {
                    network: self.network,
                    roster: Some(saved.as_bytes().to_vec().into()),
                };
                return Ok(SignedEnvelope::sign(&self.signing, DOMAIN_READ, &request)?);
            }
            Ask::Change(change) => change,
            Ask::Approve(device) => self.approval(&body, device)?,
            // The service takes the request only on this roster.
            Ask::MakeAdmin(member, seen) => {
                let sync = self.store.sync()?;
                let roster = sync.trust().roster();
                let confirmed: BTreeSet<_> = roster.confirmed_devices(member).collect();
                if roster.is_member_active(member) && confirmed != seen {
                    return Err(Refusal::OtherDevices);
                }
                NetworkChange::SetAdmin {
                    member,
                    admin: true,
                }
            }
        };
        let request = ChangeRequest {
            network: self.network,
            base: body.version,
            change,
        };
        Ok(SignedEnvelope::sign(
            &self.signing,
            DOMAIN_CHANGE,
            &request,
        )?)
    }

    /// The approval covers both keys of the new device, as the roster has them.
    fn approval(&self, body: &RosterBody, device: DeviceId) -> Result<NetworkChange, Refusal> {
        let found = body.devices.iter().find(|d| d.device_id == device);
        let Some(DeviceKind::MemberDevice {
            member_id, enc_key, ..
        }) = found.map(|d| &d.kind)
        else {
            return Err(RosterError::DeviceDropped(device).into());
        };
        let approval = roster::sign_principal_approval(
            &self.signing,
            self.network,
            *member_id,
            device,
            *enc_key,
        )?;
        let DeviceProvenance::PrincipalApproved { signature, .. } = approval else {
            return Err(RosterError::UnknownVariant.into());
        };
        Ok(NetworkChange::Approve { device, signature })
    }

    fn answer_here(
        &mut self,
        signer: &SigningKey,
        ask: Ask,
    ) -> Result<Result<(), ServiceRefusal>, Refusal> {
        let asked = self.ask(ask)?;
        let (saved, _) = self.saved_roster()?;
        let key = DeviceId::from_bytes(signer.verifying_key().to_bytes());
        let mut service = match Service::new(self.network, key, Some(saved)) {
            Ok(service) => service,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let next = match service.step(Input::Change(asked)) {
            Ok(Answer::Sign(next)) => next,
            Ok(Answer::Holds) => return Ok(Ok(())),
            Err(refusal) => return Ok(Err(refusal)),
        };
        let signature = signer.sign(&next.message()).to_bytes();
        if let Err(refusal) = service.signed(next, signature) {
            return Ok(Err(refusal));
        }
        let envelope = service.newest().ok_or(Refusal::MissingRoster)?.clone();
        self.save(envelope)?;
        Ok(Ok(()))
    }

    /// The writer side of Node::apply_roster. Do not enqueue another input
    /// between choosing the base and applying its successor.
    fn save(&mut self, envelope: SignedEnvelope) -> Result<(), Refusal> {
        let event = trust::Event::Roster(envelope);
        let change = self.authority(event, None)?;
        let saved = matches!(&change, Change::Roster { effects, .. }
            if effects.iter().any(|e| matches!(e, RosterEffect::Applied { .. })));
        if saved {
            Ok(())
        } else {
            Err(Refusal::MissingRoster)
        }
    }

    // One FIFO input holds the same state lock as an incoming Link roster
    // until authority returns. No competing head can slip in after signing.
    fn administer(&mut self, signer: &SigningKey, request: Admin) -> Result<Vec<u8>, Refusal> {
        let (envelope, changed) = self.prepare(signer, request)?;
        if changed {
            // `prepare` refused everything that may be refused. From here on
            // the answer says only whether the roster was saved.
            self.save(envelope.clone())?;
        }
        Ok(envelope.as_bytes().to_vec())
    }

    fn prepare(
        &self,
        signing: &SigningKey,
        request: Admin,
    ) -> Result<(SignedEnvelope, bool), Refusal> {
        let read = self.store.sync()?;
        let roster = read.trust().roster();
        let actor = roster
            .active_principal(self.local)
            .map_err(|_| RosterError::UnauthorizedActor)?;
        if signing.verifying_key().to_bytes() != *roster.service_signer().as_bytes() {
            return Err(RosterError::WrongSigner.into());
        }
        let (saved, body) = self.saved_roster()?;
        let by_device = |wish| signer::propose(&saved, &body, self.local, wish);
        let next = match request {
            Admin::Wish(wish) => by_device(*wish)?,
            Admin::Reader(member, key) => by_device(self.reader(actor, member, key)?)?,
            Admin::Bridge(device, key) => signer::let_bridge_in(&saved, &body, device, key)?,
            Admin::Mirror(bridge, wishes) => signer::mirror(&saved, &body, bridge, wishes)?,
        };
        let Some(next) = next else {
            return Ok((saved, false));
        };
        let env = roster::sign_roster(signing, &next)?;
        let (_, effects) = roster::step(roster.clone(), RosterEvent::IncomingRoster(env.clone()));
        applied(effects)?;
        Ok((env, true))
    }

    /// The approval needs the key of this device, so it is made here.
    fn reader(
        &self,
        actor: MemberId,
        member: MemberId,
        key: X25519Public,
    ) -> Result<Wish, Refusal> {
        if actor != member {
            return Err(RosterError::UnauthorizedActor.into());
        }
        let id = derive_fido2_reader_device_id(self.network, actor, key);
        let provenance =
            roster::sign_principal_approval(&self.signing, self.network, actor, id, key)?;
        Ok(Wish::Request(TypedRosterRequest::AddDevice {
            device: DeviceRecord {
                device_id: id,
                active: true,
                kind: DeviceKind::Fido2Reader {
                    member_id: actor,
                    enc_key: key,
                    provenance,
                },
            },
            enrollment_proof: None,
        }))
    }
}

fn applied(effects: Vec<RosterEffect>) -> Result<(), Refusal> {
    let mut applied = false;
    let mut refusal = Refusal::MissingRoster;
    for effect in effects {
        match effect {
            RosterEffect::Applied { .. } => applied = true,
            RosterEffect::Rejected(error) => return Err(error.into()),
            RosterEffect::Ignored(reason) => return Err(Refusal::Ignored(reason)),
            RosterEffect::AudienceRejected {
                audience_id,
                reason,
            } => {
                return Err(Refusal::Audience(audience_id, reason));
            }
            // A same-version fork that loses by hash has only a warning.
            RosterEffect::Warning(reason) => refusal = Refusal::Rejected(reason),
        }
    }
    applied.then_some(()).ok_or(refusal)
}

#[cfg(test)]
mod ports {
    use super::*;
    use std::io::ErrorKind;
    use std::net::{SocketAddr, UdpSocket};

    #[test]
    fn every_key_visits_every_port_once() {
        // Only the first two public bytes affect the starting point.
        let mut public = [0; 32];
        for prefix in 0..=u16::MAX {
            public[..2].copy_from_slice(&prefix.to_le_bytes());
            let first = 48100 + prefix % 300;
            let expected = (first..=48399).chain(48100..first);
            assert!(preferred_ports(&public).order(0).eq(expected));
        }
    }

    #[tokio::test]
    async fn a_conflict_on_either_family_keeps_both_families() {
        let v4 = Ipv4Addr::LOCALHOST;
        let v6 = Ipv6Addr::LOCALHOST;
        // Reserve a pair on both families away from the app's range.
        let (low, four, six) = (20000..30000)
            .find_map(|p| {
                let pair = [p, p + 1];
                let [a, b] = pair.map(|n| UdpSocket::bind((v4, n)));
                let [c, d] = pair.map(|n| UdpSocket::bind((v6, n)));
                Some((p, [a.ok()?, b.ok()?], [c.ok()?, d.ok()?]))
            })
            .unwrap();
        let high = low + 1;
        let ports = PreferredPorts::new(low..=high, high).unwrap();
        let open = || bind_preferred(endpoint_builder(None), v4, v6, ports);
        let outside = open().await.unwrap();
        let bound = outside.bound_sockets();
        assert_eq!(bound.len(), 2);
        assert!(bound.iter().all(|a| !(low..=high).contains(&a.port())));
        let [four_low, four_high] = four;
        let [six_low, six_high] = six;
        drop((four_low, six_high));
        let one = open().await.unwrap();
        let bound = one.bound_sockets();
        assert!(bound.contains(&(v4, low).into()), "{bound:?}");
        assert!(bound.contains(&(v6, high).into()), "{bound:?}");
        // Reopen while the previous endpoint still owns both sockets.
        drop((four_high, six_low));
        let two = open().await.unwrap();
        let bound = two.bound_sockets();
        assert!(bound.contains(&(v4, high).into()), "{bound:?}");
        assert!(bound.contains(&(v6, low).into()), "{bound:?}");
        for endpoint in [one, two, outside] {
            endpoint.close().await;
        }
    }

    #[tokio::test]
    async fn a_fixed_port_in_the_preferred_range_is_still_required() {
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, *UDP_PORTS.start());
        // If somebody already has it the test needs no socket of its own.
        let _held = UdpSocket::bind(addr);
        let result = bind_port(endpoint_builder(None), addr, Some(Ipv6Addr::LOCALHOST)).await;
        assert!(result.unwrap_err().is::<PortUnavailable>());
    }

    #[tokio::test]
    async fn both_families_take_the_same_port() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let v4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
        drop(socket);
        let endpoint = bind_port(endpoint_builder(None), v4, Some(Ipv6Addr::LOCALHOST))
            .await
            .unwrap();
        let bound = endpoint.bound_sockets();
        assert_eq!(bound.len(), 2, "{bound:?}");
        for addr in [SocketAddr::V4(v4), v6] {
            assert!(bound.contains(&addr), "{bound:?}");
            let error = UdpSocket::bind(addr).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::AddrInUse);
        }
        endpoint.close().await;
    }

    #[tokio::test]
    async fn a_taken_ipv6_port_leaves_ipv4_working() {
        let socket = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
        let v4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port());
        let endpoint = bind_port(endpoint_builder(None), v4, Some(Ipv6Addr::LOCALHOST))
            .await
            .unwrap();
        assert_eq!(endpoint.bound_sockets(), [SocketAddr::V4(v4)]);
        endpoint.close().await;
    }

    #[tokio::test]
    async fn a_taken_ipv4_port_refuses_even_with_ipv6() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let v4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port());
        for ipv6 in [None, Some(Ipv6Addr::LOCALHOST)] {
            let result = bind_port(endpoint_builder(None), v4, ipv6).await;
            let error = result.unwrap_err();
            assert!(error.is::<PortUnavailable>(), "{error:#}");
            assert!(matches!(
                error.downcast_ref::<BindError>(),
                Some(BindError::Sockets { source, .. }) if source.kind() == ErrorKind::AddrInUse
            ));
        }
    }

    #[tokio::test]
    async fn an_endpoint_setup_failure_is_not_a_port_conflict() {
        // No TLS provider.
        let v4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 12345);
        let error = bind_port(Builder::empty(), v4, None).await.unwrap_err();
        assert!(error.is::<BindError>());
        assert!(!error.is::<PortUnavailable>());
    }
}
