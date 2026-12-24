//! Profile opening and the in-process session boundary. Only the first
//! successful join binds a prepared device. No signed roster is cached here.
use super::observe::clock;
use super::*;
use lalia_node::roster::{MAX_NAME_BYTES, RosterError};
use lalia_node::sync::profile::{
    Admin, Ask, ChannelChange, ChannelRefusal, Member, Reach, Refusal, Relays, StoreInUse, Writer,
};
use lalia_node::{
    AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, ServiceJoin, SigningKey,
    X25519Secret, blake3_hash, create_initial_roster, decode_cbor as decode, derive_channel_id,
    encode_cbor as encode, sign_device_enrollment, sign_roster,
};
use minicbor::{Decode, Encode, bytes::ByteVec};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;

impl From<Ended> for ApiError {
    fn from(ended: Ended) -> Self {
        Self::Other(ended.to_string())
    }
}

impl From<Refusal> for ApiError {
    fn from(reason: Refusal) -> Self {
        match reason {
            Refusal::NoSigner => Self::NoRosterSigner,
            Refusal::MissingRoster => Self::RosterUnavailable,
            Refusal::Wire(error) => error.into(),
            Refusal::Rejected(error) => error.into(),
            Refusal::Ignored(reason) => Self::Ignored(reason),
            Refusal::Audience(id, reason) => Self::AudienceRejected(id, reason),
            Refusal::Channel(reason) => Self::Channel(reason),
            Refusal::Failed(error) => Self::Other(error.to_string()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct Binding {
    #[n(0)]
    network: NetworkId,
    #[n(1)]
    service: DeviceId,
    #[n(2)]
    general: Option<AudienceId>,
}

#[derive(Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(super) struct Identity {
    #[n(0)]
    signing: [u8; 32],
    #[n(1)]
    encryption: [u8; 32],
    #[n(2)]
    member: MemberId,
    #[n(3)]
    name: String,
    #[n(4)]
    binding: Option<Binding>,
    #[n(5)]
    dev_signer: Option<[u8; 32]>,
    /// The store has had a roster. If it has none now, it was lost.
    #[n(6)]
    opened: Option<bool>,
}

fn io(error: impl std::fmt::Display) -> ApiError {
    ApiError::Other(error.to_string())
}

/// The name, or with a number if there is something of that name already.
fn free(dir: &Path, name: &str) -> String {
    let mut free = name.to_owned();
    let mut n = 1;
    while dir.join(&free).symlink_metadata().is_ok() {
        n += 1;
        free = format!("{name}-{n}");
    }
    free
}

fn exists(path: &Path) -> Result<bool, ApiError> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(ApiError::InvalidIdentity),
    }
}

impl Identity {
    fn new(name: String, member: Option<MemberId>) -> Result<Self, ApiError> {
        Ok(Self {
            signing: os_bytes()?,
            encryption: os_bytes()?,
            member: match member {
                Some(id) => id,
                None => MemberId::from_bytes(os_bytes()?),
            },
            name,
            binding: None,
            dev_signer: None,
            opened: None,
        })
    }

    fn founder(name: String) -> Result<Self, ApiError> {
        let signer = SigningKey::from_bytes(&os_bytes()?);
        let network = NetworkId::from_bytes(os_bytes()?);
        Ok(Self {
            binding: Some(Binding {
                network,
                service: DeviceId::from_bytes(signer.verifying_key().to_bytes()),
                general: Some(derive_channel_id(network, os_bytes()?)),
            }),
            dev_signer: Some(signer.to_bytes()),
            ..Self::new(name, None)?
        })
    }

    fn member(&self, binding: Binding) -> Member {
        Member {
            network: binding.network,
            service: binding.service,
            signing: SigningKey::from_bytes(&self.signing),
            encryption: X25519Secret::from_bytes(self.encryption),
        }
    }

    fn signer(&self) -> Option<SigningKey> {
        self.dev_signer.as_ref().map(SigningKey::from_bytes)
    }

    fn read(file: &File) -> Result<Self, ApiError> {
        let mut raw = Vec::new();
        file.take(4097)
            .read_to_end(&mut raw)
            .map_err(|_| ApiError::InvalidIdentity)?;
        if raw.len() > 4096 {
            return Err(ApiError::InvalidIdentity);
        }
        let file: (ByteVec, [u8; 32]) = decode(&raw).map_err(|_| ApiError::InvalidIdentity)?;
        let (bytes, checksum) = &file;
        if *checksum != blake3_hash(bytes) || encode(&file).map_err(io)? != raw {
            return Err(ApiError::InvalidIdentity);
        }
        let id: Identity = decode(bytes).map_err(|_| ApiError::InvalidIdentity)?;
        // A rewrite must round-trip the complete file, including optionals.
        if encode(&id).map_err(io)? != bytes.as_slice()
            || id.name.len() > MAX_NAME_BYTES
            || id
                .binding
                .and_then(|b| b.general)
                .is_some_and(|a| !a.is_channel_id())
            || id.signer().is_some_and(|k| {
                id.binding.and_then(|b| b.general).is_none()
                    || id.binding.map(|b| b.service)
                        != Some(DeviceId::from_bytes(k.verifying_key().to_bytes()))
            })
        {
            return Err(ApiError::InvalidIdentity);
        }
        Ok(id)
    }

    /// The writer sidecar remains locked across atomic replacement.
    fn save(&self, dir: &Path, replace: bool) -> Result<(), ApiError> {
        let path = dir.join("identity.cbor");
        let bytes = encode(self).map_err(io)?;
        let checksum = blake3_hash(&bytes);
        let file = encode(&(ByteVec::from(bytes), checksum)).map_err(io)?;
        create_private_dir(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
        tmp.write_all(&file).map_err(io)?;
        tmp.as_file().sync_all().map_err(io)?;
        if replace {
            tmp.persist(&path).map_err(io)?;
        } else {
            tmp.persist_noclobber(&path).map_err(io)?;
        }
        lalia_node::flush(dir).map_err(io)
    }

    fn initial(&self, binding: Binding) -> Result<SignedEnvelope, ApiError> {
        let member = self.member(binding);
        let enc_key = member.encryption.public_key();
        let proof = sign_device_enrollment(&member.signing, binding.network, self.member, enc_key)?;
        let body = create_initial_roster(
            binding.network,
            self.member,
            Some(self.name.clone()),
            DeviceRecord {
                device_id: DeviceId::from_bytes(member.signing.verifying_key().to_bytes()),
                kind: DeviceKind::MemberDevice {
                    member_id: self.member,
                    enc_key,
                    provenance: DeviceProvenance::ServiceReadmitted,
                    enrollment_proof: None,
                },
                active: true,
            },
            proof,
            vec![AudienceRecord {
                audience_id: binding.general.ok_or(ApiError::InvalidIdentity)?,
                members: vec![self.member],
                bridged: Some(false),
                initial_name: Some("General".into()),
                archived: None,
                dm_nonce: None,
                original_members: None,
            }],
        )?;
        let signer = self.signer().ok_or(ApiError::NoRosterSigner)?;
        Ok(sign_roster(&signer, &body)?)
    }

    /// The same keys and network always give the same request.
    fn request(&self, network: NetworkId) -> Result<JoinRequest, ApiError> {
        let device = SigningKey::from_bytes(&self.signing);
        let key = X25519Secret::from_bytes(self.encryption).public_key();
        let proof = sign_device_enrollment(&device, network, self.member, key)?;
        Ok(JoinRequest {
            member_id_hex: hex::encode(self.member.as_bytes()),
            member_name: self.name.clone(),
            device_id_hex: hex::encode(device.verifying_key().as_bytes()),
            enc_pub_hex: hex::encode(key.as_bytes()),
            enrollment_proof_hex: hex::encode(proof.signature.as_slice()),
        })
    }

    fn check_network(&self, new: Binding) -> Result<(), ApiError> {
        match self.binding {
            Some(old) if old.network != new.network => Err(RosterError::WrongNetwork.into()),
            Some(old) if old.service != new.service => Err(RosterError::WrongSigner.into()),
            Some(_) | None => Ok(()),
        }
    }

    fn check_offer(
        &self,
        binding: Binding,
        offer: &SignedEnvelope,
        first: bool,
    ) -> Result<(), ApiError> {
        let state = RosterState::new(binding.network, binding.service);
        let (next, effects) = roster_step(state, RosterEvent::IncomingRoster(offer.clone()));
        for effect in effects {
            if let RosterEffect::Rejected(reason) = effect {
                return Err(reason.into());
            }
        }
        if first {
            let member = self.member(binding);
            let local = DeviceId::from_bytes(member.signing.verifying_key().to_bytes());
            if !next.is_device_active(local)
                // Only a bridge's device has a key and no owner.
                || next.device_owner(local).is_some_and(|owner| owner != self.member)
                || next.pinned_fido2_reader(local).is_some()
                || next.device_enc_key(local) != Some(member.encryption.public_key())
            {
                return Err(ApiError::ProfileNotJoined);
            }
        }
        Ok(())
    }
}

impl Join {
    /// Checks the form only. The roster proves nothing until it is verified.
    fn parse(&self) -> Result<(Binding, SignedEnvelope), ApiError> {
        let binding = Binding {
            network: NetworkId::from_bytes(parse_hex32("network_id", &self.network_id_hex)?),
            service: DeviceId::from_bytes(parse_hex32("service_signer", &self.service_signer_hex)?),
            general: parse_hex32("general_id", &self.default_chat_id_hex)
                .ok()
                .map(AudienceId::from_bytes)
                .filter(|a| a.is_channel_id()),
        };
        Ok((binding, SignedEnvelope::from_bytes(&self.roster_cbor)?))
    }
}

fn reach(local_only: bool) -> Result<Reach, ApiError> {
    choose_reach(local_only, |name| {
        std::env::var_os(name).map(|text| text.to_string_lossy().into_owned())
    })
}

/// Without a relay nobody knows the addresses. A developer gives each copy its
/// own port and those of the others, with the address if it is on another
/// machine: `41002,192.0.2.7:41001`.
fn choose_reach(
    local_only: bool,
    setting: impl Fn(&str) -> Option<String>,
) -> Result<Reach, ApiError> {
    let peers = |name: &str| -> Result<Vec<SocketAddrV4>, ApiError> {
        let Some(text) = setting(name) else {
            return Ok(Vec::new());
        };
        if !local_only {
            return Err(io(format!("{name} needs LALIA_V2_LOCAL_ONLY=1")));
        }
        let peer = |text: &str| {
            let here = text
                .parse()
                .map(|port| SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
            let peer = here.or_else(|_| text.parse()).ok();
            peer.filter(|peer| peer.port() != 0 && !peer.ip().is_unspecified())
                .ok_or_else(|| io(format!("{name}: bad port {text:?}")))
        };
        text.split(',').map(peer).collect()
    };
    let port = match peers("LALIA_V2_PORT")?[..] {
        [] => None,
        [port] if port.ip().is_loopback() => Some(port.port()),
        _ => return Err(io("LALIA_V2_PORT takes one port")),
    };
    let peers = peers("LALIA_V2_PEER_PORTS")?;
    Ok(if local_only {
        Reach::Local { port, peers }
    } else {
        Reach::Relays(Relays::default())
    })
}

/// Call this before `Profile::inspect`, which leaves a lock file behind.
pub(super) fn check_name(name: &str) -> Result<(), ApiError> {
    if name.len() > MAX_NAME_BYTES {
        return Err(RosterError::LimitExceeded.into());
    }
    Ok(())
}

const DATABASE: &str = "lalia.sqlite3";
/// What SQLite can leave beside a lost database. It may hold saved data.
const REMAINS: [&str; 3] = ["-wal", "-shm", "-journal"];
/// A profile held under its writer lock. Inspecting it writes nothing else.
pub(super) struct Profile {
    dir: PathBuf,
    writer: Writer,
    saved: Option<Identity>,
    has_roster: bool,
    lost: bool,
    /// Where what was left of a lost database is, or goes.
    backup: Option<String>,
}

impl Profile {
    pub(super) fn wait_until_free(dir: &Path) -> Result<(), ApiError> {
        Writer::wait_until_free(&dir.join(DATABASE)).map_err(io)
    }

    pub(super) fn inspect(dir: PathBuf) -> Result<Self, ApiError> {
        let db = dir.join(DATABASE);
        let writer = Writer::acquire(&db).map_err(|e| {
            if e.is::<StoreInUse>() {
                ApiError::ProfileInUse
            } else {
                io(e)
            }
        })?;
        let path = dir.join("identity.cbor");
        let saved = if exists(&path)? {
            let file = File::open(&path).map_err(|_| ApiError::InvalidIdentity)?;
            Some(Identity::read(&file)?)
        } else {
            None
        };
        // Old join identities must never be mistaken for an empty profile.
        if exists(&dir.join("join_identity.cbor"))? {
            return Err(ApiError::IncompatibleStore("legacy join identity".into()));
        }
        let backup = writer.lost().map_err(io)?;
        let mut remains = backup.is_some();
        for suffix in REMAINS {
            remains |= exists(&dir.join(format!("{DATABASE}{suffix}")))?;
        }
        let present = exists(&db)?;
        let empty = present && db.metadata().map_err(io)?.len() == 0;
        if saved.is_none() && (present || remains) {
            return Err(ApiError::IncompatibleStore(
                "store without an identity".into(),
            ));
        }
        let has_roster = if let Some(id) = saved.as_ref().filter(|_| present) {
            let binding = id.binding.ok_or_else(|| {
                ApiError::IncompatibleStore("store without a network binding".into())
            })?;
            // SQLite deletes the WAL of an empty database even when it only
            // reads, and that WAL may be all that is left.
            !empty
                && id
                    .member(binding)
                    .has_roster(&writer)
                    .map_err(|e| ApiError::IncompatibleStore(e.to_string()))?
        } else {
            false
        };
        let opened = saved.as_ref().is_some_and(|id| id.opened == Some(true));
        // Creating a database can leave an empty one with a journal, but never
        // with a WAL.
        let wal = dir.join(format!("{DATABASE}-wal"));
        let cut = empty && exists(&wal)? && wal.metadata().map_err(io)?.len() > 0;
        let lost = !has_roster && (opened || backup.is_some() || !present && remains || cut);
        Ok(Self {
            dir,
            writer,
            saved,
            has_roster,
            lost,
            backup,
        })
    }

    /// Move what is left of the lost database out of SQLite's way. It would
    /// replay that into any other one in its place, new or put back from a
    /// copy. Nothing here is ever deleted.
    fn set_aside(&mut self) -> Result<(), ApiError> {
        let db = self.dir.join(DATABASE);
        let mut left = Vec::new();
        // One with tables but no roster still owns what is beside it.
        if !exists(&db)? || db.metadata().map_err(io)?.len() == 0 {
            for suffix in REMAINS {
                let name = format!("{DATABASE}{suffix}");
                if exists(&self.dir.join(&name))? {
                    left.push(name);
                }
            }
        }
        if left.is_empty() {
            return Ok(());
        }
        // First the name, in a file of its own: it says from here on that a
        // database was lost, and a stop at any point goes on in this folder.
        let backup = match &self.backup {
            Some(name) => name.clone(),
            None => {
                let now = chrono::Utc::now().format("backup-%Y-%m-%d-%H%M%S");
                let name = free(&self.dir, &now.to_string());
                self.writer.mark_lost(&name).map_err(io)?;
                self.backup = Some(name.clone());
                name
            }
        };
        let backup = self.dir.join(backup);
        create_private_dir(&backup)?;
        for name in left {
            let to = backup.join(free(&backup, &name));
            std::fs::rename(self.dir.join(name), to).map_err(io)?;
        }
        // Both, before anything takes the old place.
        lalia_node::flush(&backup).map_err(io)?;
        lalia_node::flush(&self.dir).map_err(io)
    }

    /// Belongs to this device alone, and stays the same with its key.
    pub(super) fn bridge_key(&self) -> Option<[u8; 32]> {
        let signing = self.saved.as_ref()?.signing;
        Some(blake3_hash(
            &[b"lalia/bridge-events/v1/", &signing[..]].concat(),
        ))
    }

    /// A crash can leave a founder without its first roster. Sign it again.
    /// Never do so once others can hold a newer one.
    pub(super) fn reopen(self, local_only: bool) -> Result<SessionOpenDto, ApiError> {
        self.reopen_at(reach(local_only)?)
    }

    /// Two profiles of one program cannot both take the port that is set.
    pub(super) fn reopen_alone(self) -> Result<SessionOpenDto, ApiError> {
        self.reopen_at(Reach::Local {
            port: None,
            peers: Vec::new(),
        })
    }

    fn reopen_at(mut self, reach: Reach) -> Result<SessionOpenDto, ApiError> {
        let id = self.saved.clone().ok_or(ApiError::ProfileNotJoined)?;
        let binding = id.binding.ok_or(ApiError::ProfileNotJoined)?;
        let offer = match (self.has_roster, id.dev_signer) {
            (true, _) => None,
            (false, _) if self.lost => {
                self.set_aside()?;
                return Err(ApiError::DatabaseLost);
            }
            (false, Some(_)) => Some(id.initial(binding)?),
            (false, None) => return Err(ApiError::ProfileNotJoined),
        };
        self.open(id, binding, offer, reach)
    }

    pub(super) fn create(self, name: String, local_only: bool) -> Result<SessionOpenDto, ApiError> {
        match &self.saved {
            Some(id) if id.dev_signer.is_none() => return Err(ApiError::ProfileNotFounder),
            Some(_) => return self.reopen(local_only),
            None => {}
        }
        let reach = reach(local_only)?;
        let id = Identity::founder(name)?;
        let binding = id.binding.ok_or(ApiError::InvalidIdentity)?;
        let offer = id.initial(binding)?;
        id.save(&self.dir, false)?;
        self.open(id, binding, Some(offer), reach)
    }

    pub(super) fn prepare(
        self,
        name: String,
        member: Option<String>,
        join: &Join,
    ) -> Result<JoinRequest, ApiError> {
        let (binding, _) = join.parse()?;
        let member = member
            .map(|s| parse_hex32("member_id", &s).map(MemberId::from_bytes))
            .transpose()?;
        let id = match self.saved {
            Some(id) => {
                id.check_network(binding)?;
                if let Some(other) = member.filter(|&m| m != id.member) {
                    return Err(RosterError::UnknownMember(other).into());
                }
                id
            }
            None => {
                let id = Identity::new(name, member)?;
                id.save(&self.dir, false)?;
                id
            }
        };
        id.request(binding.network)
    }

    /// What this folder asks of the service, with the keys that it keeps for
    /// this member and network. Nothing if the folder is another's.
    pub(super) fn sign_in(
        self,
        name: String,
        member: MemberId,
        network: NetworkId,
        service: DeviceId,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        let id = match self.saved {
            Some(id) => id,
            None => {
                let id = Identity::new(name.clone(), Some(member))?;
                id.save(&self.dir, false)?;
                id
            }
        };
        let other = id
            .binding
            .is_some_and(|b| (b.network, b.service) != (network, service));
        if other || id.member != member {
            return Ok(None);
        }
        let device = SigningKey::from_bytes(&id.signing);
        let key = X25519Secret::from_bytes(id.encryption).public_key();
        let request = ServiceJoin {
            name,
            device: DeviceId::from_bytes(device.verifying_key().to_bytes()),
            key,
            proof: sign_device_enrollment(&device, network, member, key)?,
        };
        Ok(Some(encode(&request).map_err(io)?))
    }

    pub(super) fn join(
        mut self,
        join: &Join,
        local_only: bool,
    ) -> Result<SessionOpenDto, ApiError> {
        let reach = reach(local_only)?;
        let mut id = self.saved.clone().ok_or(ApiError::ProfileNotPrepared)?;
        let (binding, offer) = join.parse()?;
        id.check_network(binding)?;
        id.check_offer(binding, &offer, !self.has_roster)?;
        let binding = match id.binding {
            Some(saved) => saved,
            None => {
                id.binding = Some(binding);
                id.save(&self.dir, true)?;
                binding
            }
        };
        if self.lost {
            self.set_aside()?;
        }
        self.open(id, binding, Some(offer), reach)
    }

    fn open(
        self,
        mut id: Identity,
        binding: Binding,
        offer: Option<SignedEnvelope>,
        reach: Reach,
    ) -> Result<SessionOpenDto, ApiError> {
        let mark = self.writer.mark_path().map_err(io)?;
        let node = runtime()
            .block_on(id.member(binding).open(self.writer, reach, offer, clock()))
            .map_err(io)?;
        let mut marked = Ok(());
        if id.opened != Some(true) {
            id.opened = Some(true);
            marked = id.save(&self.dir, true);
        }
        if self.backup.is_some() {
            marked = marked.and_then(|()| std::fs::remove_file(mark).map_err(io));
        }
        if let Err(error) = marked {
            runtime().block_on(node.shutdown()).map_err(io)?;
            return Err(error);
        }
        let (closed_tx, _) = tokio::sync::watch::channel(false);
        let (show_tx, _) = tokio::sync::watch::channel(ShowSpec::default());
        let rt = Arc::new(SessionRuntime {
            member_id: id.member,
            node,
            network_id: binding.network,
            service_vk: binding.service,
            preferred_channel: binding.general,
            dev_roster_signer: id.signer(),
            closed_tx,
            show_tx,
            reader: Mutex::default(),
            calls: tokio::sync::watch::Sender::default(),
        });
        let dto = SessionOpenDto {
            session_id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            local_endpoint: rt.node.endpoint().id().to_string(),
            member_id_hex: hex::encode(id.member.as_bytes()),
            device_id_hex: hex::encode(rt.node.device_id().as_bytes()),
            network_id_hex: hex::encode(binding.network.as_bytes()),
            service_signer_hex: hex::encode(binding.service.as_bytes()),
            default_chat_id_hex: rt.default_chat_id_hex(&rt.node.directory()?),
        };
        sessions().lock().unwrap().insert(dto.session_id, rt);
        Ok(dto)
    }
}

impl SessionRuntime {
    /// Look this up when it is shown: read access can come and go.
    pub(super) fn default_chat_id_hex(&self, directory: &Directory) -> String {
        directory
            .default_channel(self.preferred_channel)
            .map(|a| hex::encode(a.as_bytes()))
            .unwrap_or_default()
    }

    pub(super) fn join_offer(&self, roster_cbor: Vec<u8>) -> Result<Join, Ended> {
        let directory = self.node.directory()?;
        Ok(Join {
            network_id_hex: hex::encode(self.network_id.as_bytes()),
            service_signer_hex: hex::encode(self.service_vk.as_bytes()),
            default_chat_id_hex: self.default_chat_id_hex(&directory),
            roster_cbor,
        })
    }

    pub(super) async fn administer(&self, request: Admin) -> Result<Vec<u8>, ApiError> {
        Ok(self
            .node
            .administer(self.dev_roster_signer.clone(), request)
            .await?)
    }

    /// The app sends the question to the service, unless this device holds
    /// the key of the roster itself.
    pub(super) fn ask(&self, ask: Ask) -> Result<AskedDto, ApiError> {
        runtime().block_on(async {
            Ok(match &self.dev_roster_signer {
                Some(signer) if !matches!(ask, Ask::Read) => {
                    let answer = self.node.answer(signer.clone(), ask).await?;
                    AskedDto {
                        request: None,
                        refused: answer.err().map(|refusal| refusal.word().to_owned()),
                    }
                }
                Some(_) | None => match self.node.ask(ask).await {
                    Ok(request) => AskedDto {
                        request: Some(request),
                        refused: None,
                    },
                    Err(Refusal::NoSigner) => AskedDto {
                        request: None,
                        refused: Some("no_service".to_owned()),
                    },
                    Err(refusal) => return Err(refusal.into()),
                },
            })
        })
    }

    /// Whether somebody is there to sign a change that this device asks for.
    fn has_signer(&self, roster: &RosterState) -> bool {
        self.dev_roster_signer.is_some() || lalia_node::service::made(roster)
    }

    pub(super) fn can_manage_channels(&self, directory: &Directory) -> bool {
        let roster = directory.roster();
        roster.manages(directory.local) && self.has_signer(roster)
    }

    pub(super) fn can_rename_channels(&self, directory: &Directory) -> bool {
        let roster = directory.roster();
        roster.renames(directory.local) && self.has_signer(roster)
    }

    /// Every device derives another ID from the same action.
    pub(super) fn channel_id(&self, action_id: &str) -> AudienceId {
        let mut seed = self.node.device_id().as_bytes().to_vec();
        seed.extend(action_id.as_bytes());
        derive_channel_id(self.network_id, blake3_hash(&seed))
    }

    /// `channel` is the one that the answer names if the change is saved.
    pub(super) fn change_channel(
        &self,
        channel: AudienceId,
        change: ChannelChange,
    ) -> Result<ChannelAskDto, ApiError> {
        // Everybody who joins begins in General.
        let general = Some(channel) == self.preferred_channel
            || channel == lalia_node::service::general(self.network_id);
        let archive = matches!(change, ChannelChange::Archive { .. });
        let mut request = None;
        let result = if archive && general {
            Err(ApiError::Channel(ChannelRefusal::General))
        } else if self.dev_roster_signer.is_some() {
            let wish = Admin::Wish(Box::new(Wish::Channel(change)));
            runtime().block_on(self.administer(wish)).map(drop)
        } else {
            runtime().block_on(async {
                let holds = self.node.weigh_channel(change.clone()).await;
                // Also if it holds here: the service may have a newer roster.
                request = Some(self.node.ask(Ask::Change(change.into())).await?);
                holds.map(drop).map_err(ApiError::from)
            })
        };
        let answer = self.answered(channel, result)?;
        Ok(ChannelAskDto { request, answer })
    }

    fn answered(
        &self,
        channel: AudienceId,
        result: Result<(), ApiError>,
    ) -> Result<AnswerDto, ApiError> {
        let (item, refusal, reason) = match result {
            Ok(()) => (true, None, String::new()),
            // It says nothing about whether the change was saved.
            Err(error @ ApiError::Other(_)) => return Err(error),
            Err(error) => {
                let (kind, sentence) = refusal::channel(&error);
                (kind == RefusalKindDto::Conflict, Some(kind), sentence)
            }
        };
        Ok(AnswerDto {
            state_rev: *self.node.watch_state().borrow(),
            item: item.then(|| hex::encode(channel.as_bytes())),
            refusal,
            reason,
        })
    }

    pub(super) async fn preflight_reader(&self) -> Result<(), ApiError> {
        Ok(self
            .node
            .preflight_reader(self.dev_roster_signer.clone(), self.member_id)
            .await?)
    }

    pub(super) async fn enroll_reader(&self, key: X25519Public) -> Result<Vec<u8>, ApiError> {
        self.administer(Admin::Reader(self.member_id, key)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_are_only_for_copies_without_relays() {
        let choose = |local_only, port: Option<&str>, peers: Option<&str>| {
            choose_reach(local_only, |name| {
                match name {
                    "LALIA_V2_PORT" => port,
                    "LALIA_V2_PEER_PORTS" => peers,
                    other => panic!("read {other}"),
                }
                .map(Into::into)
            })
        };
        let refusal = |answer: Result<Reach, ApiError>| answer.err().unwrap().to_string();
        assert_eq!(
            refusal(choose(false, Some("41001"), None)),
            "LALIA_V2_PORT needs LALIA_V2_LOCAL_ONLY=1"
        );
        assert_eq!(
            refusal(choose(false, None, Some("41002"))),
            "LALIA_V2_PEER_PORTS needs LALIA_V2_LOCAL_ONLY=1"
        );
        assert!(matches!(choose(false, None, None), Ok(Reach::Relays(_))));
        for bad in ["", "0", "x", "41001,41002", "65536", "192.0.2.7:41001"] {
            assert!(choose(true, Some(bad), None).is_err(), "port {bad:?}");
        }
        for bad in [
            "",
            "41002,",
            "0",
            "192.0.2.7",
            "192.0.2.7:0",
            "0.0.0.0:41002",
        ] {
            assert!(choose(true, None, Some(bad)).is_err(), "peers {bad:?}");
        }
        let Ok(Reach::Local { port, peers }) =
            choose(true, Some("41001"), Some("41002,192.0.2.7:41003"))
        else {
            panic!("refused good ports")
        };
        let peers: Vec<_> = peers.iter().map(ToString::to_string).collect();
        assert_eq!(port, Some(41001));
        assert_eq!(peers, ["127.0.0.1:41002", "192.0.2.7:41003"]);
    }
}
