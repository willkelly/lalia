//! Profile opening and the in-process session boundary. Only the first
//! successful join binds a prepared device. No signed roster is cached here.
use super::observe::clock;
use super::*;
use lalia_node::roster::{MAX_NAME_BYTES, RosterBody, RosterError};
use lalia_node::service::{DOMAIN_READ, HouseLine, ReadRequest};
use lalia_node::sync::profile::{
    Admin, Ask, ChannelChange, ChannelRefusal, Member, Offer, Opening, Reach, Refusal, Relays,
    StoreInUse, Writer,
};
use lalia_node::{
    AudienceRecord, DeviceKind, DeviceProvenance, DeviceRecord, FIRST_FORM, IncompatibleStore,
    STORE_FORM, ServiceJoin, SigningKey, Unreadable, X25519Secret, blake3_hash,
    create_initial_roster, decode_cbor as decode, derive_channel_id, encode_cbor as encode,
    sign_device_enrollment, sign_roster,
};
use minicbor::{Decode, Decoder, Encode, Encoder, bytes::ByteVec};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;

#[cfg(target_os = "linux")]
mod house;

#[cfg(feature = "convert")]
pub(crate) mod check;
#[cfg(feature = "convert")]
pub(crate) mod convert;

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
            Refusal::OtherDevices => Self::Other("other confirmed devices".to_owned()),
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

/// The first Hello can go out before SessionRuntime exists. Advertise
/// lists exactly when the app can give this profile extension controls.
#[cfg(any(test, feature = "installed-extensions"))]
fn with_lists(opening: Opening, dir: &Path) -> bool {
    opening == Opening::App && dir.is_absolute()
}

/// A later version that changes how a profile is saved first adds a key here,
/// so that this one stops before it touches the database.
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
    /// The form of all that the profile saves, 1 without it. It is written
    /// before the database is changed, so an older version keeps out.
    #[n(7)]
    form: Option<u32>,
    /// Form 8 itself meant opt-in. Later forms are shared with ordinary apps.
    #[n(8)]
    keep: Option<bool>,
}

fn io(error: impl std::fmt::Display) -> ApiError {
    ApiError::Other(error.to_string())
}

/// The start and the sign-in say themselves what did not work. The app knows a
/// full disk by three of these words (`codeOf` in `version_mark.dart`).
const DISK_FULL: &str = "Your disk is full. Free some space, then try again.";

/// The database does not open.
fn not_opened(
    error: &(dyn std::error::Error + 'static),
    other: fn(String) -> ApiError,
) -> ApiError {
    if lalia_node::is_disk_full(error) {
        return ApiError::Other(DISK_FULL.into());
    }
    other(error.to_string())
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

/// Only what stands in the place of the keys means that they are gone.
fn exists(path: &Path) -> Result<bool, ApiError> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Ok(_) if path.ends_with(IDENTITY) => Err(ApiError::InvalidIdentity),
        Err(error) => Err(ApiError::Unreadable(format!("{}: {error}", path.display()))),
        Ok(_) => Err(ApiError::Unreadable(format!(
            "{} is not an ordinary file",
            path.display()
        ))),
    }
}

/// The highest key of `Identity`.
const LAST_KEY: u32 = 8;

// An older House must not collect the files kept by a newer one. This
// number is reserved in the identity only; SQLite keeps its usual form.
const HOUSE_FORM: u32 = 8;

/// The saved identity without the keys above `LAST_KEY`, and whether it had
/// any. Nothing if it is no such map from its first to its last byte.
fn known_keys(bytes: &[u8]) -> Option<(Vec<u8>, bool)> {
    let mut from = Decoder::new(bytes);
    let keys = from.map().ok()??;
    let (mut known, mut count) = (Vec::<u8>::new(), 0);
    for _ in 0..keys {
        let start = from.position();
        let key = from.u32().ok()?;
        from.skip().ok()?;
        if key <= LAST_KEY {
            known.extend(&bytes[start..from.position()]);
            count += 1;
        }
    }
    if from.position() != bytes.len() {
        return None;
    }
    let mut map = Encoder::new(Vec::new());
    map.map(count).ok()?;
    map.writer_mut().extend(known);
    Some((map.into_writer(), count < keys))
}

fn unreadable(error: std::io::Error) -> ApiError {
    ApiError::Unreadable(error.to_string())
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
            form: Some(STORE_FORM),
            keep: None,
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

    fn enrollment(&self, network: NetworkId, name: String) -> Result<ServiceJoin, ApiError> {
        let device = SigningKey::from_bytes(&self.signing);
        let key = X25519Secret::from_bytes(self.encryption).public_key();
        Ok(ServiceJoin {
            name,
            device: DeviceId::from_bytes(device.verifying_key().to_bytes()),
            key,
            proof: sign_device_enrollment(&device, network, self.member, key)?,
        })
    }

    fn house_member(&self, network: NetworkId) -> MemberId {
        let device = SigningKey::from_bytes(&self.signing).verifying_key();
        HouseLine::member(network, DeviceId::from_bytes(device.to_bytes()))
    }

    fn read(file: &File, opening: Opening) -> Result<Self, ApiError> {
        let mut raw = Vec::new();
        file.take(4097).read_to_end(&mut raw).map_err(unreadable)?;
        if raw.len() > 4096 {
            return Err(ApiError::InvalidIdentity);
        }
        let file: (ByteVec, [u8; 32]) = decode(&raw).map_err(|_| ApiError::InvalidIdentity)?;
        let (bytes, checksum) = &file;
        if *checksum != blake3_hash(bytes) || encode(&file).map_err(io)? != raw {
            return Err(ApiError::InvalidIdentity);
        }
        let id: Identity = decode(bytes).map_err(|_| ApiError::InvalidIdentity)?;
        let (known, newer) = known_keys(bytes).ok_or(ApiError::InvalidIdentity)?;
        // A rewrite must round-trip the complete file, including optionals.
        let whole = if newer { &known } else { bytes.as_slice() };
        if encode(&id).map_err(io)? != whole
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
        // Only now, so that nothing damaged is taken for something newer.
        let house = id
            .binding
            .is_some_and(|b| id.member == id.house_member(b.network));
        if newer || id.form > Some(STORE_FORM) && !(house && id.form == Some(HOUSE_FORM)) {
            return Err(ApiError::NewerProfile);
        }
        if id.keep.is_some() && (!house || id.form <= Some(HOUSE_FORM) || id.keep != Some(true)) {
            return Err(ApiError::InvalidIdentity);
        }
        if house && !matches!(opening, Opening::House { .. }) {
            return Err(io("This folder belongs to House."));
        }
        Ok(id)
    }

    /// The writer sidecar remains locked across atomic replacement.
    fn save(&self, dir: &Path, replace: bool) -> Result<(), ApiError> {
        if self.form.is_some() {
            // The version before this one can open the profile no more.
            lalia_release::no_way_back().map_err(io)?;
        }
        let path = dir.join(IDENTITY);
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

    /// Whether the roster has this device as a bridge, which belongs to nobody.
    fn check_offer(
        &self,
        binding: Binding,
        offer: &SignedEnvelope,
        first: bool,
    ) -> Result<bool, ApiError> {
        let state = RosterState::new(binding.network, binding.service);
        let (next, effects) = roster_step(state, RosterEvent::IncomingRoster(offer.clone()));
        for effect in effects {
            if let RosterEffect::Rejected(reason) = effect {
                return Err(reason.into());
            }
        }
        let member = self.member(binding);
        let local = DeviceId::from_bytes(member.signing.verifying_key().to_bytes());
        // Only a bridge's device has a key and no owner.
        let owner = next.device_owner(local);
        let ours = next.is_device_active(local)
            && owner.is_none_or(|owner| owner == self.member)
            && next.pinned_fido2_reader(local).is_none()
            && next.device_enc_key(local) == Some(member.encryption.public_key());
        if first && !ours {
            return Err(ApiError::ProfileNotJoined);
        }
        Ok(owner.is_none())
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
pub(super) fn choose_reach(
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
const IDENTITY: &str = "identity.cbor";
/// What SQLite can leave beside a lost database. It may hold saved data.
const REMAINS: [&str; 3] = ["-wal", "-shm", "-journal"];
/// A profile held under its writer lock. Inspecting it writes nothing else.
pub(super) struct Profile {
    dir: PathBuf,
    opening: Opening,
    writer: Writer,
    saved: Option<Identity>,
    has_roster: bool,
    lost: bool,
    /// Where what was left of a lost database is, or goes.
    backup: Option<String>,
}

/// A fixed port may still belong to the previous process. Keep that
/// distinction until the caller decides whether a restart can help.
pub(super) enum OpenError {
    Port(ApiError),
    Profile(ApiError),
}

impl From<ApiError> for OpenError {
    fn from(error: ApiError) -> Self {
        Self::Profile(error)
    }
}

impl OpenError {
    fn into_api(self) -> ApiError {
        match self {
            Self::Port(error) | Self::Profile(error) => error,
        }
    }
}

impl Profile {
    pub(super) fn wait_until_free(dir: &Path) -> Result<(), ApiError> {
        Writer::wait_until_free(&dir.join(DATABASE)).map_err(io)
    }

    pub(super) fn inspect(dir: PathBuf) -> Result<Self, ApiError> {
        Self::inspect_as(dir, Opening::App)
    }

    pub(super) fn peer(dir: PathBuf) -> Result<Self, ApiError> {
        Self::inspect_as(dir, Opening::Peer)
    }

    fn inspect_as(dir: PathBuf, opening: Opening) -> Result<Self, ApiError> {
        match Self::find(dir, opening)? {
            (profile, true) => Err(ApiError::Damaged {
                way_back: !profile.is_founder(),
            }),
            (profile, false) => Ok(profile),
        }
    }

    /// The person chose to go on without the database, whatever a new look at
    /// it would find.
    pub(super) fn go_on(dir: PathBuf) -> Result<SessionOpenDto, ApiError> {
        let (mut profile, _) = Self::find(dir, Opening::App)?;
        if profile.is_founder() {
            return Err(ApiError::Damaged { way_back: false });
        }
        if profile.saved.is_none() {
            return Err(ApiError::ProfileNotJoined);
        }
        profile.set_aside()?;
        Err(ApiError::DatabaseLost)
    }

    /// Its network was made here with `create_profile`, which no app calls. A
    /// profile that signed in is bound to the key of the service, and nobody
    /// has that one. No sign-in gives a founder the newest roster, and no other
    /// device hands one to a device that has none.
    fn is_founder(&self) -> bool {
        (self.saved.as_ref()).is_some_and(|id| id.dev_signer.is_some())
    }

    /// The profile, and whether its database is there and cannot be trusted.
    fn find(dir: PathBuf, opening: Opening) -> Result<(Self, bool), ApiError> {
        let db = dir.join(DATABASE);
        let writer = Writer::acquire(&db).map_err(|e| {
            if e.is::<StoreInUse>() {
                ApiError::ProfileInUse
            } else {
                io(e)
            }
        })?;
        let path = dir.join(IDENTITY);
        let saved = if exists(&path)? {
            let file = File::open(&path).map_err(unreadable)?;
            Some(Identity::read(&file, opening)?)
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
        if present {
            // SQLite would read a file that it cannot write, and leave others beside it with the
            // same rights. With those it stays closed when the person has repaired the first.
            File::options().write(true).open(&db).map_err(unreadable)?;
        }
        let empty = present && db.metadata().map_err(io)?.len() == 0;
        // No table is asked for, so nothing of it changes. From the first form
        // on a store changes by itself when it opens.
        if present && !empty && saved.as_ref().is_some_and(|id| id.form < Some(FIRST_FORM)) {
            return Err(ApiError::IncompatibleStore(
                "this store has to be converted".into(),
            ));
        }
        if saved.is_none() && (present || remains) {
            return Err(ApiError::InvalidIdentity);
        }
        // After a loss only the database of a join counts. Any other may be
        // older than what the network has seen of this device. A founder has
        // no sign-in that gives it the newest roster, so its copy counts.
        let founder = saved.as_ref().is_some_and(|id| id.dev_signer.is_some());
        let counts = present && (backup.is_none() || founder);
        let mut damaged = false;
        let has_roster = if let Some(id) = saved.as_ref().filter(|_| counts) {
            let binding = id.binding.ok_or_else(|| {
                ApiError::IncompatibleStore("store without a network binding".into())
            })?;
            // SQLite deletes the WAL of an empty database even when it only
            // reads, and that WAL may be all that is left.
            !empty
                && match id.member(binding).has_roster(&writer) {
                    Ok(has) => {
                        damaged = !has && id.opened == Some(true);
                        has
                    }
                    // The one-time conversion raises the number of the profile
                    // first, and goes on from its new store.
                    Err(e)
                        if matches!(e.downcast_ref(), Some(IncompatibleStore::Form(_)))
                            && exists(&dir.join("lalia.new"))? =>
                    {
                        return Err(ApiError::IncompatibleStore(e.root_cause().to_string()));
                    }
                    Err(e) if Unreadable::is_in(&e) => {
                        damaged = true;
                        false
                    }
                    Err(e) => return Err(not_opened(&*e, ApiError::IncompatibleStore)),
                }
        } else {
            false
        };
        let opened = saved.as_ref().is_some_and(|id| id.opened == Some(true));
        // Creating a database can leave an empty one with a journal, but never
        // with a WAL.
        let wal = dir.join(format!("{DATABASE}-wal"));
        let cut = empty && exists(&wal)? && wal.metadata().map_err(io)?.len() > 0;
        let lost = !has_roster && (opened || backup.is_some() || !present && remains || cut);
        let profile = Self {
            dir,
            opening,
            writer,
            saved,
            has_roster,
            lost,
            backup,
        };
        Ok((profile, damaged))
    }

    /// Move all that is in the place of the lost database away. SQLite would
    /// replay a WAL into any other one there. Nothing here is ever deleted.
    fn set_aside(&mut self) -> Result<(), ApiError> {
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
        // The database goes first: without its WAL it could look like a whole
        // one.
        let mut left = Vec::new();
        for suffix in [""].into_iter().chain(REMAINS) {
            let name = format!("{DATABASE}{suffix}");
            if exists(&self.dir.join(&name))? {
                left.push(name);
            }
        }
        if left.is_empty() {
            return Ok(());
        }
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

    /// The keys are here, and what this device had saved is not.
    pub(super) fn is_lost(&self) -> bool {
        self.lost
    }

    pub(super) fn is_prepared(&self) -> bool {
        self.saved.is_some()
    }

    /// The network that it joined, and whose signature it believes.
    pub(super) fn network(&self) -> Option<(NetworkId, DeviceId)> {
        let binding = self.saved.as_ref()?.binding?;
        Some((binding.network, binding.service))
    }

    /// The public part of a bridge's keys, which are made once.
    pub(super) fn bridge(self) -> Result<(DeviceId, X25519Public), ApiError> {
        let id = match self.saved {
            Some(id) => id,
            None => {
                let id = Identity::new("Discord".into(), None)?;
                id.save(&self.dir, false)?;
                id
            }
        };
        let device = SigningKey::from_bytes(&id.signing).verifying_key();
        let key = X25519Secret::from_bytes(id.encryption).public_key();
        Ok((DeviceId::from_bytes(device.to_bytes()), key))
    }

    /// Whether this roster, whose signature is checked elsewhere, lists the keys
    /// of this profile as a bridge.
    pub(super) fn is_bridge_in(&self, roster: &SignedEnvelope) -> bool {
        let Some(id) = &self.saved else { return false };
        let own = SigningKey::from_bytes(&id.signing).verifying_key();
        let body: Result<RosterBody, _> = decode(&roster.payload);
        body.is_ok_and(|body| {
            let mut bridges = body.devices.iter();
            bridges.any(|d| {
                d.device_id.as_bytes() == own.as_bytes()
                    && matches!(d.kind, DeviceKind::BridgeDevice { .. })
            })
        })
    }

    /// Asks the service for its roster, before this device has one.
    pub(super) fn asks(&self, network: NetworkId) -> Result<Vec<u8>, ApiError> {
        let id = self.saved.as_ref().ok_or(ApiError::ProfileNotPrepared)?;
        let read = ReadRequest {
            network,
            roster: None,
        };
        let asked = SignedEnvelope::sign(&SigningKey::from_bytes(&id.signing), DOMAIN_READ, &read);
        Ok(asked?.as_bytes().to_vec())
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
            (false, Some(_)) => Some(Offer {
                roster: id.initial(binding)?,
                own_after: None,
            }),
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
        let offer = Offer {
            roster: id.initial(binding)?,
            own_after: None,
        };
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
        let request = id.enrollment(network, name)?;
        Ok(Some(encode(&request).map_err(io)?))
    }

    pub(super) fn join(
        mut self,
        join: &Join,
        service_time_ms: Option<u64>,
        local_only: bool,
    ) -> Result<SessionOpenDto, ApiError> {
        let reach = reach(local_only)?;
        let mut id = self.saved.clone().ok_or(ApiError::ProfileNotPrepared)?;
        let (binding, roster) = join.parse()?;
        id.check_network(binding)?;
        let is_bridge = id.check_offer(binding, &roster, !self.has_roster)?;
        if is_bridge {
            self.opening = Opening::Peer;
        }
        // A bridge waits for its own messages and counts on without a gap.
        let own_after = if self.lost && !is_bridge {
            Some(service_time_ms.ok_or(ApiError::NoServiceTime)?)
        } else {
            None
        };
        let offer = Offer { roster, own_after };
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
        id: Identity,
        binding: Binding,
        offer: Option<Offer>,
        reach: Reach,
    ) -> Result<SessionOpenDto, ApiError> {
        let opening = self.opening;
        self.try_open(id, binding, offer, reach, opening)
            .map_err(OpenError::into_api)
    }

    fn try_open(
        self,
        mut id: Identity,
        binding: Binding,
        offer: Option<Offer>,
        reach: Reach,
        opening: Opening,
    ) -> Result<SessionOpenDto, OpenError> {
        let handle = runtime().handle().clone();
        #[cfg(all(target_os = "macos", feature = "mac-films"))]
        let screen = {
            use lalia_screen::{Codec, Desk, MacSource};
            Desk::new(handle, Codec::Any, || Box::new(MacSource))
        };
        #[cfg(not(all(target_os = "macos", feature = "mac-films")))]
        let screen = {
            // Beside the app. Without it only sharing fails, and says so. That
            // also goes for an app that cannot tell where it is: the bare name
            // finds nothing.
            let program = std::env::current_exe().unwrap_or_default();
            let program = program.with_file_name("lalia-share");
            lalia_screen::Program::new(handle, program, Vec::new())
        };
        let mark = self.writer.mark_path().map_err(io)?;
        let keeping = matches!(opening, Opening::House { keep: true });
        let form = if keeping {
            HOUSE_FORM.max(STORE_FORM)
        } else {
            STORE_FORM
        };
        // Keep form 8 readable by the first retaining House. From then on
        // save the opt-in with the form, even on a first keep at the same form.
        let keep = (keeping && form > HOUSE_FORM).then_some(true);
        if id.form < Some(form) || id.keep != keep {
            id.form = Some(form);
            id.keep = keep;
            id.save(&self.dir, true)?;
        }
        let member = id.member(binding);
        #[cfg(feature = "installed-extensions")]
        let eligible = with_lists(opening, &self.dir);
        #[cfg(all(
            any(feature = "desktop-extensions", feature = "highlight-trial"),
            not(feature = "installed-extensions")
        ))]
        let eligible = id.dev_signer.is_some()
            && matches!(reach, Reach::Local { .. })
            && self.dir.is_absolute();
        #[cfg(all(
            any(feature = "highlight-trial", feature = "desktop-extensions"),
            any(target_os = "linux", target_os = "macos", windows)
        ))]
        let extensions =
            eligible.then(|| packages::dialog::Controls::new(self.dir.join("extensions")));
        #[cfg(all(
            feature = "installed-extensions",
            any(target_os = "linux", target_os = "macos", windows)
        ))]
        let opening = if extensions.is_some() {
            Opening::AppWithLists
        } else {
            opening
        };
        let open = member.open(
            self.writer,
            reach,
            offer,
            clock(),
            Arc::new(screen),
            opening,
        );
        let way_back = id.dev_signer.is_none();
        let node = runtime().block_on(open).map_err(|e| {
            let ended = e.downcast_ref() == Some(&Ended::Unreadable);
            if ended || Unreadable::is_in(&e) {
                return OpenError::Profile(ApiError::Damaged { way_back });
            }
            let error = not_opened(&*e, ApiError::Other);
            if e.is::<lalia_node::sync::profile::PortUnavailable>() {
                OpenError::Port(error)
            } else {
                OpenError::Profile(error)
            }
        })?;
        let mut marked = Ok(());
        if id.opened != Some(true) {
            id.opened = Some(true);
            marked = id.save(&self.dir, true);
        }
        if self.backup.is_some() {
            // If a power cut brought it back, the next start would give up
            // this database with all that is written from now on.
            marked = marked
                .and_then(|()| std::fs::remove_file(mark).map_err(io))
                .and_then(|()| lalia_node::flush(&self.dir).map_err(io));
        }
        if let Err(error) = marked {
            runtime().block_on(node.shutdown()).map_err(io)?;
            return Err(error.into());
        }
        let (closed_tx, _) = tokio::sync::watch::channel(false);
        let (show_tx, _) = tokio::sync::watch::channel(ShowSpec::default());
        let rt = Arc::new(SessionRuntime {
            #[cfg(all(
                any(feature = "highlight-trial", feature = "desktop-extensions"),
                any(target_os = "linux", target_os = "macos", windows)
            ))]
            extensions,
            member_id: id.member,
            node,
            network_id: binding.network,
            service_vk: binding.service,
            preferred_channel: binding.general,
            dev_roster_signer: id.signer(),
            closed_tx,
            leaves_films: Mutex::default(),
            show_tx,
            reader: Mutex::default(),
            calls: tokio::sync::watch::Sender::default(),
            searches: tokio::sync::watch::Sender::default(),
            asked: Mutex::default(),
            mention_call: AtomicU64::default(),
            mentions: Mutex::default(),
            badge: Mutex::default(),
            subtitles: Mutex::default(),
            #[cfg(any(unix, all(windows, feature = "windows-films")))]
            films: Default::default(),
        });
        // Its worker is at work already, and can have met damage.
        let directory = rt.node.directory().map_err(|ended| match ended {
            Ended::Unreadable => ApiError::Damaged { way_back },
            Ended::Fault => ended.into(),
        });
        if directory.is_err() {
            // It has ended, so closing has no more to say.
            runtime().block_on(rt.node.shutdown()).ok();
        }
        let dto = SessionOpenDto {
            session_id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            local_endpoint: hex::encode(rt.node.device_id().as_bytes()),
            member_id_hex: hex::encode(id.member.as_bytes()),
            device_id_hex: hex::encode(rt.node.device_id().as_bytes()),
            network_id_hex: hex::encode(binding.network.as_bytes()),
            service_signer_hex: hex::encode(binding.service.as_bytes()),
            default_chat_id_hex: rt.default_chat_id_hex(&directory?),
        };
        let leaves = runtime().spawn(voice::leave_deleted_films(rt.clone()));
        *rt.leaves_films.lock().unwrap() = Some(leaves);
        #[cfg(feature = "installed-extensions")]
        if rt.extensions.is_some() {
            extensions::resume_on_show(&rt);
        }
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
            let answer = match &self.dev_roster_signer {
                Some(signer) if !matches!(ask, Ask::Read) => {
                    let answer = self.node.answer(signer.clone(), ask).await;
                    answer.map(|answer| (None, answer.err().map(|refusal| refusal.word())))
                }
                Some(_) | None => {
                    let request = self.node.ask(ask).await;
                    request.map(|request| (Some(request), None))
                }
            };
            let (request, refused) = match answer {
                Ok(answer) => answer,
                Err(Refusal::NoSigner) => (None, Some("no_service")),
                Err(Refusal::OtherDevices) => (None, Some("other_devices")),
                Err(refusal) => return Err(refusal.into()),
            };
            Ok(AskedDto {
                request,
                refused: refused.map(str::to_owned),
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
            // It changes the list of the network and writes no entry.
            entry: None,
            nr: None,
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
    fn only_the_app_with_an_absolute_profile_offers_lists() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        assert!(with_lists(Opening::App, dir));
        assert!(!with_lists(Opening::App, Path::new("relative")));
        let bridge = Profile::peer(dir.into()).unwrap();
        assert!(!with_lists(bridge.opening, dir));
        for keep in [false, true] {
            assert!(!with_lists(Opening::House { keep }, dir));
        }
    }

    #[cfg(windows)]
    #[test]
    fn writer_and_backup_inherit_local_access_rules() {
        use crate::windows_profiles::{prepare, tests::everyone_can_read};

        let tmp = tempfile::tempdir().unwrap();
        let local = tmp.path().join("Local");
        let rights = |entries: &str| {
            let done = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command"])
                .arg(include_str!("../../tests/support/profile-rights.ps1"))
                .env("LALIA_TEST_LOCAL", &local)
                .env("LALIA_TEST_ENTRIES", entries)
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        rights("create");
        let home = "lalia-profiles/default";
        let dir = local.join(home);
        let mut profile = Profile::inspect(dir.clone()).unwrap();
        assert!(matches!(
            Profile::inspect(dir.clone()),
            Err(ApiError::ProfileInUse)
        ));

        // Simulate an old installation under a shared parent. Renaming a
        // file on NTFS can carry its original DACL into the recovery copy.
        let files = ["", "-wal", "-shm", "-journal"].map(|suffix| format!("{DATABASE}{suffix}"));
        for file in &files {
            std::fs::write(dir.join(file), file).unwrap();
            assert!(everyone_can_read(&dir.join(file)));
        }
        let outside = local.join("other");
        std::fs::write(&outside, b"untouched").unwrap();
        std::fs::hard_link(&outside, dir.join("link")).unwrap();
        prepare(&local).unwrap();
        assert!(everyone_can_read(&local));
        std::fs::remove_file(dir.join("link")).unwrap();
        assert!(everyone_can_read(&outside));
        // A private root means there is no second walk.
        let moved_in = dir.join("moved-in");
        std::fs::rename(&outside, &moved_in).unwrap();
        prepare(&local).unwrap();
        assert!(everyone_can_read(&moved_in));
        profile.set_aside().unwrap();
        drop(profile);
        let writer = Writer::acquire(&dir.join(DATABASE)).unwrap();
        let backup = writer.lost().unwrap().unwrap();
        let mut entries = vec![
            "lalia-profiles".into(),
            home.to_owned(),
            format!("{home}/{DATABASE}.writer"),
            format!("{home}/lost-database"),
            format!("{home}/{backup}"),
        ];
        for file in files {
            let moved = format!("{home}/{backup}/{file}");
            assert_eq!(std::fs::read_to_string(local.join(&moved)).unwrap(), file);
            assert!(!everyone_can_read(&local.join(&moved)));
            assert!(!dir.join(file).try_exists().unwrap());
            entries.push(moved);
        }
        rights(&entries.join(";"));
    }

    #[test]
    fn only_a_full_disk_is_called_one() {
        use rusqlite::ffi;
        let sqlite = |code| rusqlite::Error::SqliteFailure(ffi::Error::new(code), None);
        for code in [ffi::SQLITE_FULL, ffi::SQLITE_IOERR_SHMSIZE] {
            let refused = not_opened(&sqlite(code), ApiError::IncompatibleStore);
            let words = "Your disk is full. Free some space, then try again.";
            assert_eq!(refused, ApiError::Other(words.into()));
        }
        for code in [
            ffi::SQLITE_IOERR,
            ffi::SQLITE_IOERR_READ,
            ffi::SQLITE_IOERR_SHMOPEN,
            ffi::SQLITE_NOTADB,
            ffi::SQLITE_CORRUPT,
            ffi::SQLITE_CANTOPEN,
            ffi::SQLITE_READONLY,
            ffi::SQLITE_BUSY,
        ] {
            let words = sqlite(code).to_string();
            let refused = not_opened(&sqlite(code), ApiError::IncompatibleStore);
            assert_eq!(refused, ApiError::IncompatibleStore(words));
        }
        let refused = not_opened(
            &std::io::Error::from(ErrorKind::PermissionDenied),
            ApiError::Other,
        );
        assert_eq!(refused, ApiError::Other("permission denied".into()));
    }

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
