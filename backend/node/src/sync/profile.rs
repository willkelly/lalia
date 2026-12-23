//! Persistent member profiles. The writer owns every roster decision,
//! including idempotence and the bytes sent to a joiner.
use super::*;
use crate::link_io::{IoFuture, Socket, Transport};
use crate::{SystemClock, link_timer};
use iroh::endpoint::{Builder, NetReportConfig, QuicTransportConfig, VarInt, presets};
use iroh::{RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr};
pub use lalia_core::{StoreInUse, Writer};
use lalia_proto::dm::derive_fido2_reader_device_id;
use lalia_proto::ids::{MemberId, X25519Public};
use lalia_proto::link::Handle;
use lalia_proto::roster::{
    self, DeviceEnrollmentProof, DeviceKind, DeviceProvenance, DeviceRecord, RosterActor,
    RosterBody, RosterEffect, RosterError, RosterEvent, RosterIgnoreReason, TypedRosterRequest,
};
use lalia_proto::wire::{self, WireError};
use std::net::{Ipv4Addr, SocketAddrV4};

pub struct Relays {
    pub(crate) operators: [RelayUrl; 2],
    pub(crate) public: Vec<RelayUrl>,
    pub(super) map: RelayMap,
}

impl Relays {
    /// One home relay map per endpoint. The dial sets stay fixed as it changes.
    pub fn new(operators: [RelayUrl; 2], public: Vec<RelayUrl>) -> Self {
        Self {
            map: RelayMap::from_iter(operators.clone()),
            operators,
            public,
        }
    }
}

impl Default for Relays {
    fn default() -> Self {
        Self::new(
            ["https://relay1.wilk.dev/", "https://relay2.wilk.dev/"]
                .map(|url| url.parse().expect("canonical operator URL")),
            RelayMode::Default.relay_map().urls(),
        )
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

/// Which copy has which address is unknown, so a dial tries every one. Only
/// the wanted device has the key that iroh asks for.
struct Local(Endpoint, Vec<SocketAddrV4>);

impl Transport for Local {
    fn dial(&self, handle: Handle, mut addrs: Vec<TransportAddr>) -> IoFuture<'_, Arc<dyn Socket>> {
        let peers = self.1.iter();
        addrs.extend(peers.map(|&peer| TransportAddr::Ip(peer.into())));
        self.0.dial(handle, addrs)
    }
}

pub struct Member {
    pub network: NetworkId,
    pub service: DeviceId,
    pub signing: SigningKey,
    pub encryption: X25519Secret,
}

impl Member {
    /// Existing databases only. SQLite may recover its own WAL and sidecars.
    pub fn has_roster(&self, writer: &Writer) -> Result<bool> {
        writer.inspect_sync(Config {
            local: DeviceId::from_bytes(self.signing.verifying_key().to_bytes()),
            network: self.network,
            service: self.service,
            limits: Limits::default(),
        })
    }

    pub async fn open(
        self,
        writer: Writer,
        reach: Reach,
        offer: Option<SignedEnvelope>,
    ) -> Result<Arc<Node>> {
        let (relays, port, peers) = match reach {
            Reach::Relays(relays) => (Some(relays), None, Vec::new()),
            Reach::Local { port, peers } => (None, port, peers),
        };
        let mut builder = endpoint_builder(relays.as_ref())
            .secret_key(SecretKey::from_bytes(&self.signing.to_bytes()));
        if let Some(port) = port {
            let ours = if peers.iter().all(|peer| peer.ip().is_loopback()) {
                Ipv4Addr::LOCALHOST
            } else {
                Ipv4Addr::UNSPECIFIED
            };
            builder = builder.clear_ip_transports().bind_addr((ours, port))?;
        }
        // It receives every packet, so it must not run where calls wait.
        let endpoint = crate::tasks::network().spawn(builder.bind()).await??;
        let transport: Arc<dyn Transport> = if peers.is_empty() {
            Arc::new(endpoint.clone())
        } else {
            Arc::new(Local(endpoint.clone(), peers))
        };
        let setup = Setup {
            store: CoreConfig::persistent(writer.path(), builtin_features()),
            limits: Limits::default(),
            network: self.network,
            service: self.service,
            signing: self.signing,
            encryption: Some(self.encryption),
            transport,
            endpoint,
            deadlines: Arc::new(link_timer::System::new()?),
            clock: Arc::new(SystemClock),
        };
        let node = Node::launch_with_writer(setup, Some(writer), relays).await?;
        let result = async {
            if let Some(envelope) = offer {
                // A duplicate, stale or losing head is harmless on rejoin.
                node.apply_roster(envelope).await?;
            }
            node.input(move |s| {
                ensure!(
                    s.store.sync()?.trust().roster().body_hash().is_some(),
                    "missing roster"
                );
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
    /// Dev admission also includes all current channels.
    Admit {
        member: MemberId,
        name: Option<String>,
        device: DeviceId,
        key: X25519Public,
        proof: DeviceEnrollmentProof,
    },
    Reader(MemberId, X25519Public),
    Request(TypedRosterRequest),
}

#[derive(Debug)]
pub enum Refusal {
    MissingRoster,
    NoSigner,
    Wire(WireError),
    Rejected(RosterError),
    Ignored(RosterIgnoreReason),
    Audience(AudienceId, RosterError),
    Failed(anyhow::Error),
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
        let (env, _) = self.state.lock().unwrap().saved_roster()?;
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
            let key = X25519Secret::from_bytes(os_bytes()?).public_key();
            Ok(s.prepare(&signer, Admin::Reader(member, key)).map(drop))
        })
        .await?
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

    // One FIFO input holds the same state lock as an incoming Link roster
    // until authority returns. No competing head can slip in after signing.
    fn administer(&mut self, signer: &SigningKey, request: Admin) -> Result<Vec<u8>, Refusal> {
        let (envelope, changed) = self.prepare(signer, request)?;
        if changed {
            // The writer side of Node::apply_roster. Do not enqueue another
            // input between choosing the base and applying its successor.
            let change = self.authority(
                trust::Event::Roster(envelope.clone()),
                None,
                self.clock.now_ms(),
            )?;
            let Change::Roster { effects, .. } = change else {
                return Err(Refusal::MissingRoster);
            };
            applied(effects)?;
        }
        Ok(envelope.as_bytes().to_vec())
    }

    fn prepare(
        &self,
        signer: &SigningKey,
        request: Admin,
    ) -> Result<(SignedEnvelope, bool), Refusal> {
        let read = self.store.sync()?;
        let roster = read.trust().roster();
        let actor = roster
            .active_principal(self.local)
            .map_err(|_| RosterError::UnauthorizedActor)?;
        if signer.verifying_key().to_bytes() != *roster.service_signer().as_bytes() {
            return Err(RosterError::WrongSigner.into());
        }
        let (saved, body) = self.saved_roster()?;
        let requests = self.requests(&body, actor, request)?;
        let mut candidate = body.clone();
        for (member, request) in requests {
            match roster::propose_request(&candidate, RosterActor::Member(member), request) {
                Ok(next) => candidate = next,
                Err(RosterError::NoOpChange) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if candidate == body {
            return Ok((saved, false));
        }
        // A newer writer may have added fields. Forward the original freely,
        // but never sign a mutation that would silently discard those fields.
        if wire::encode(&body)? != saved.payload.as_slice()
            || wire::encode(&*saved)? != saved.as_bytes()
        {
            return Err(RosterError::UnknownVariant.into());
        }
        let env = roster::sign_roster(signer, &candidate)?;
        let (_, effects) = roster::step(roster.clone(), RosterEvent::IncomingRoster(env.clone()));
        applied(effects)?;
        Ok((env, true))
    }

    fn requests(
        &self,
        body: &RosterBody,
        actor: MemberId,
        request: Admin,
    ) -> Result<Vec<(MemberId, TypedRosterRequest)>, Refusal> {
        use TypedRosterRequest::*;
        let mut requests = Vec::new();
        let (owner, mut request) = match request {
            Admin::Admit {
                member,
                name,
                device,
                key,
                proof,
            } => {
                if !body
                    .members
                    .iter()
                    .any(|m| m.member_id == member && m.active)
                {
                    requests.push((
                        actor,
                        AddMember {
                            member_id: member,
                            display_name: name,
                        },
                    ));
                }
                for channel in &body.audiences {
                    if channel.audience_id.is_channel_id() && !channel.members.contains(&member) {
                        let mut members = channel.members.clone();
                        members.push(member);
                        requests.push((
                            actor,
                            SetChannelMembers {
                                audience_id: channel.audience_id,
                                members,
                            },
                        ));
                    }
                }
                (
                    member,
                    AddDevice {
                        device: DeviceRecord {
                            device_id: device,
                            active: true,
                            kind: DeviceKind::MemberDevice {
                                member_id: member,
                                enc_key: key,
                                provenance: DeviceProvenance::ServiceReadmitted,
                                enrollment_proof: Some(proof),
                            },
                        },
                        enrollment_proof: None,
                    },
                )
            }
            Admin::Reader(member, key) => {
                if actor != member {
                    return Err(RosterError::UnauthorizedActor.into());
                }
                let id = derive_fido2_reader_device_id(self.network, actor, key);
                let provenance =
                    roster::sign_principal_approval(&self.signing, self.network, actor, id, key)?;
                (
                    actor,
                    AddDevice {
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
                    },
                )
            }
            Admin::Request(request) => (actor, request),
        };
        // AddDevice accepts the proof separately or in the record. Compare
        // the representation that propose_request would actually store.
        if let AddDevice {
            device,
            enrollment_proof,
        } = &mut request
            && let DeviceKind::MemberDevice {
                enrollment_proof: stored,
                ..
            } = &mut device.kind
            && let Some(proof) = enrollment_proof.take()
        {
            *stored = Some(proof);
        }
        match &request {
            AddDevice { device, .. } if body.devices.contains(device) => {}
            AddMember {
                member_id,
                display_name,
            } if body.members.iter().any(|m| {
                m.active && m.member_id == *member_id && &m.display_name == display_name
            }) => {}
            CreateChannel {
                audience_id,
                initial_name,
                members,
                bridged,
                ..
            } if body.audiences.iter().any(|a| {
                a.audience_id == *audience_id
                    && &a.initial_name == initial_name
                    && a.is_bridged() == *bridged
                    && !a.is_archived()
                    && a.members.iter().collect::<BTreeSet<_>>() == members.iter().collect()
            }) => {}
            AddDevice { .. }
            | AddMember { .. }
            | CreateChannel { .. }
            | RemoveMember { .. }
            | SetRole { .. }
            | RevokeDevice { .. }
            | UpdateChannel { .. }
            | SetChannelMembers { .. } => requests.push((owner, request)),
        }
        Ok(requests)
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
