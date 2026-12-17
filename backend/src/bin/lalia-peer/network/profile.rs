//! Offline exchange of public, signed membership evidence. An inviter
//! supplies the genesis pin. Only explicitly exchanged contacts supply
//! addresses. A local relay can also reach certified member endpoints.
use super::{
    Channel, History, Id, ProfileLock, Relay, Result, SigningKey, Store, existing_identity,
    invalid, stage,
};
use crate::{install_identity, publish};
use iroh::{EndpointAddr, EndpointId, SecretKey, Signature};
use lalia_core::{
    history::PostGrant,
    roster::{self, Account, CurrentNames, Device, Pin, Roster},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    net::SocketAddr,
    path::Path,
};
use zeroize::Zeroizing;

#[path = "alerts.rs"]
pub(super) mod alerts;
#[path = "enrollment.rs"]
mod enrollment;
#[path = "governance.rs"]
mod governance;
#[path = "holder.rs"]
mod holder;
#[path = "labels.rs"]
mod labels;
#[path = "neighbors.rs"]
mod neighbors;
#[path = "pairing.rs"]
mod pairing;
#[path = "recovery.rs"]
mod recovery;
#[path = "rekey.rs"]
pub(super) mod rekey;
#[path = "replacement.rs"]
mod replacement;
#[path = "restore.rs"]
mod restore;
#[path = "root.rs"]
mod root;
#[cfg(target_os = "linux")]
#[path = "sign_in.rs"]
mod sign_in;
#[path = "subscription.rs"]
pub(super) mod subscription;
pub(super) use labels::Labels;

const PROFILE: &str = "network.json";
const SIGN_IN: &str = "network.sign-in";
const REQUEST: &str = "network.request";
const ROOT: &str = "network.root";
const DEVICE: &str = "network.device";
const RECIPIENT: &str = "network.recipient";
const HISTORY: &str = "network.history-key";
const FRESH_FILES: [&str; 6] = [
    "identity",
    DEVICE,
    RECIPIENT,
    "network.archive",
    "network.stream",
    "network.general.stream",
];
const DIRECTORY_LIMIT: u64 = 64 * 1024 * 1024;
// Reserving the entire existing directory budget prevents name gossip
// from consuming space required to publish a removal or rotation.
const PROFILE_LIMIT: u64 = DIRECTORY_LIMIT * 2;

// Absent fields denote a legacy profile. Explicit null is never absence.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile<D = roster::Directory> {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    local_history: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    database_id: Option<Id>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    copy_bytes: Option<u64>,
    pin: Pin,
    directory: D,
    // Local snapshot only, never copied into a membership proof. Publish
    // together so a new root and its first name cannot be torn apart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    names: Vec<(Id, String)>,
    bind: SocketAddr,
    routes: BTreeMap<EndpointId, SocketAddr>,
    // Older peers reject unknown profile fields rather than silently
    // opening a direct socket for a relay-only installation.
    #[serde(default)]
    relay: Relay,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    pin: Pin,
    account: Account,
    contact: Contact,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Invitation {
    directory: roster::Directory,
    contact: Contact,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contact {
    endpoint: EndpointId,
    address: SocketAddr,
    signature: String,
}

impl Contact {
    fn statement(genesis: Id, address: SocketAddr) -> Vec<u8> {
        [
            b"lalia/network/contact\0".as_slice(),
            &genesis,
            address.to_string().as_bytes(),
        ]
        .concat()
    }

    fn sign(identity: &SecretKey, address: SocketAddr, pin: Pin) -> Self {
        let signature = identity.sign(&Self::statement(pin.genesis, address));
        Self {
            endpoint: identity.public(),
            address,
            signature: hex::encode(signature.to_bytes()),
        }
    }

    fn verify(&self, pin: Pin) -> Result<()> {
        if !lalia::invitation::concrete(self.address) {
            return Err("expected a concrete contact address".into());
        }
        let signature = Signature::try_from(hex::decode(&self.signature)?.as_slice())?;
        self.endpoint
            .verify(&Self::statement(pin.genesis, self.address), &signature)?;
        Ok(())
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    read_json(&fs::File::open(path)?)
}

fn read_json<T: DeserializeOwned>(file: &fs::File) -> Result<T> {
    read_bounded(file, DIRECTORY_LIMIT)
}

fn read_bounded<T: DeserializeOwned>(file: &fs::File, limit: u64) -> Result<T> {
    if file.metadata()?.len() > limit {
        return Err("network directory too large".into());
    }
    Ok(serde_json::from_reader(io::BufReader::new(file))?)
}

// A committed profile can coexist with its intent after an interrupted
// publication. Only the installer can settle that state. A dangling link
// is also evidence of unfinished work, not permission to reuse the keys.
pub(crate) fn require_settled_sign_in(dir: &Path) -> Result<()> {
    match dir.join(SIGN_IN).symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => Err("finish network sign-in before opening this device".into()),
    }
}

fn member_profile(dir: &Path) -> Result<Profile> {
    require_settled_sign_in(dir)?;
    match dir.join("peer.json").symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
        Ok(_) => return Err("ambiguous network profile".into()),
    }
    let path = dir.join(PROFILE);
    if !path.symlink_metadata()?.is_file() {
        return Err("expected a regular network profile".into());
    }
    let profile: Profile = read_bounded(&fs::File::open(path)?, PROFILE_LIMIT)?;
    match (profile.local_history.as_deref(), profile.database_id) {
        (None, None) if profile.copy_bytes.is_none() => lalia::network_log::require_legacy(dir)?,
        #[cfg(target_os = "linux")]
        (Some("sqlite"), Some(_))
            if profile
                .copy_bytes
                .is_none_or(|n| n <= super::copies::MAX_BYTES) =>
        {
            lalia::network_log::require_member_or_pair(dir)?
        }
        _ => return Err("invalid or unsupported network history selection".into()),
    }
    Ok(profile)
}

pub(crate) fn require_storage(dir: &Path) -> Result<()> {
    // A network writer must read the full profile under lock anyway.
    // Only a directory without a profile could fall through to pair setup.
    if dir.join(PROFILE).is_file() {
        lalia::network_log::require_member_or_pair(dir)?;
    } else {
        lalia::network_log::require_legacy(dir)?;
    }
    Ok(())
}

fn load_key(dir: &Path, name: &str) -> io::Result<SigningKey> {
    let mut seed = Zeroizing::new([0; 32]);
    let mut file = fs::File::open(dir.join(name))?;
    if file.metadata()?.len() != 32 {
        return Err(invalid("invalid local key length"));
    }
    file.read_exact(&mut *seed)?;
    Ok(SigningKey::from_bytes(&seed))
}

fn new_key(dir: &Path, name: &str) -> io::Result<SigningKey> {
    let seed = Zeroizing::new(rand::random::<[u8; 32]>());
    let path = dir.join(name);
    publish(&path, stage(&path, &seed[..])?)?;
    Ok(SigningKey::from_bytes(&seed))
}

fn sync_dir(_dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(_dir)?.sync_all()?;
    Ok(())
}

fn new_recipient(dir: &Path, name: &str) -> io::Result<lalia::hpke::Secret> {
    let key = lalia::hpke::Secret::generate()?;
    let path = dir.join(name);
    publish(&path, stage(&path, key.as_bytes())?)?;
    Ok(key)
}

pub(super) fn device_recipient(
    dir: &Path,
    roster: &Roster,
    local: EndpointId,
) -> io::Result<lalia::hpke::Secret> {
    let public = roster
        .active(local.as_bytes())
        .and_then(|grant| roster.recipient_key(&grant.device))
        .ok_or_else(|| invalid("no device recipient grant"))?;
    load_recipient(dir, RECIPIENT, public)
}

fn load_recipient(
    dir: &Path,
    file: impl AsRef<Path>,
    expected: Id,
) -> io::Result<lalia::hpke::Secret> {
    let mut bytes = Zeroizing::new([0; 32]);
    let mut file = fs::File::open(dir.join(file))?;
    if file.metadata()?.len() != 32 {
        return Err(invalid("invalid account history key length"));
    }
    file.read_exact(&mut *bytes)?;
    let key = lalia::hpke::Secret::from_bytes(*bytes);
    if key.public() != expected {
        return Err(invalid("wrong account history key"));
    }
    Ok(key)
}

#[derive(Clone)]
pub(super) struct Directory {
    pub(super) database_id: Option<Id>,
    pub(super) copy_bytes: Option<u64>,
    pub(super) roster: Roster,
    pub(super) names: CurrentNames,
    pub(super) relay: Relay,
    bind: SocketAddr,
    routes: BTreeMap<EndpointId, SocketAddr>,
}

impl Directory {
    pub(super) fn acquire(
        dir: &Path,
        local: EndpointId,
    ) -> Result<(Self, ProfileLock, SigningKey)> {
        let (directory, lock, key) = Self::lock_profile(dir, local)?;
        #[cfg(target_os = "linux")]
        if directory.database_id.is_none()
            && lalia::network_log::database::Live::pending(&lock)?.is_some()
        {
            return Err(
                "SQLite setup was interrupted. Run lalia-peer DIR network use-sqlite to finish."
                    .into(),
            );
        }
        Ok((directory, lock, key))
    }

    fn lock_profile(dir: &Path, local: EndpointId) -> Result<(Self, ProfileLock, SigningKey)> {
        let lock = match ProfileLock::acquire(dir) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(super::ProfileBusy.into());
            }
            other => other?,
        };
        let (directory, key) = Self::load(dir, local)?;
        Ok((directory, lock, key))
    }

    fn open(dir: &Path, local: EndpointId) -> Result<(Self, Store, SigningKey)> {
        let (directory, lock, key) = Self::acquire(dir, local)?;
        let log = match directory.database_id {
            None => Store::legacy(lock.open(*local.as_bytes(), directory.roster.controls())?),
            Some(id) => directory.selected(lock, local, &key, id)?,
        };
        Ok((directory, log, key))
    }

    fn selected(
        &self,
        lock: ProfileLock,
        local: EndpointId,
        key: &SigningKey,
        id: Id,
    ) -> Result<Store> {
        #[cfg(target_os = "linux")]
        {
            use lalia::network_log::database::{Live, Scope};
            let scope = Scope::member(&self.roster, *local.as_bytes(), key)?;
            Ok(Store::Sqlite(Box::new(Live::open(
                lock,
                &scope,
                &self.roster,
                id,
            )?)))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (lock, local, key, id);
            Err("unsupported local history".into())
        }
    }

    pub(super) fn journal(
        &self,
        lock: ProfileLock,
        local: EndpointId,
        key: &SigningKey,
    ) -> Result<super::Journal> {
        Ok(match self.database_id {
            None => super::Journal::locked(lock, local, self.roster.controls())?,
            Some(id) => super::Journal::live(self.selected(lock, local, key, id)?),
        })
    }

    pub(super) fn load(dir: &Path, local: EndpointId) -> Result<(Self, SigningKey)> {
        let Profile {
            database_id,
            copy_bytes,
            local_history: _,
            pin,
            directory,
            names,
            bind,
            routes,
            relay,
        }: Profile = member_profile(dir)?;
        let roster = directory.verify(&pin, pin.genesis).map_err(invalid)?;
        let records = names
            .into_iter()
            .map(|(revision, wire)| hex::decode(wire).map(|bytes| (revision, bytes)))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let names = CurrentNames::from_records(
            &roster,
            records
                .iter()
                .map(|(revision, wire)| (*revision, wire.as_slice())),
        )
        .map_err(invalid)?;
        if names.snapshot_records(&roster).count() != records.len() {
            return Err("duplicate current account name".into());
        }
        let key = load_key(dir, DEVICE)?;
        let result = Self {
            database_id,
            copy_bytes,
            roster,
            names,
            relay,
            bind,
            routes,
        };
        // A verified former member may open their own local archive, but
        // never obtain routes or sign new posts using a historical grant.
        let signing = key.verifying_key().to_bytes();
        if !result.roster.historical_grants().iter().any(|g| {
            g.signing_key == signing
                && result.roster.endpoint(&g.device).as_ref() == Some(local.as_bytes())
        }) {
            if result
                .roster
                .recovery_conflict_for_device(local.as_bytes(), &signing)
            {
                return Err(super::RECOVERY_CONFLICT.into());
            }
            return Err("no certified network identity for this device".into());
        }
        Ok((result, key))
    }

    pub(super) fn check_local(&self, local: EndpointId, key: &SigningKey) -> Result<PostGrant> {
        self.require_current()?;
        self.check_identity(local, key)
    }

    // Identity alone does not authorize network operations. Offline
    // recovery checks its independent authority against the target.
    fn check_identity(&self, local: EndpointId, key: &SigningKey) -> Result<PostGrant> {
        if let Some(reason) = self.account_pause(local) {
            return Err(reason.into());
        }
        self.local_grant(local)
            .filter(|g| g.signing_key == key.verifying_key().to_bytes())
            .ok_or_else(|| "no active network grant for this device".into())
    }

    fn require_current(&self) -> Result<()> {
        if self.roster.requires_update() {
            return Err(super::UPDATE.into());
        }
        Ok(())
    }

    pub(super) fn local_grant(&self, endpoint: EndpointId) -> Option<PostGrant> {
        self.roster.active(endpoint.as_bytes())
    }

    pub(super) fn active(&self, endpoint: EndpointId) -> bool {
        self.local_grant(endpoint).is_some()
    }

    pub(super) fn active_account(&self, endpoint: EndpointId) -> Option<Id> {
        self.roster
            .stable_account(&self.local_grant(endpoint)?.account)
    }

    pub(super) fn can_set_self_name(&self, dir: &Path, local: EndpointId) -> bool {
        self.local_grant(local)
            .is_some_and(|grant| root::load(dir, &self.roster, grant.account).is_ok())
    }

    fn public_name(&self, revision: &Id) -> Option<&str> {
        self.names
            .get(&self.roster, revision)
            .map(roster::AccountName::name)
            .or_else(|| self.roster.display_name(revision))
    }

    pub(super) fn with_self_name(
        &self,
        dir: &Path,
        local: EndpointId,
        device: &SigningKey,
        name: &str,
    ) -> Result<CurrentNames> {
        let account = self.check_local(local, device)?.account;
        if !Account::valid_name(name) {
            return Err("Use a visible name up to 128 UTF-8 bytes with single spaces.".into());
        }
        let root = root::load(dir, &self.roster, account)?;
        Ok(self
            .names
            .set(&self.roster, account, &root, name)
            .map_err(invalid)?)
    }

    pub(super) fn account_pause(&self, endpoint: EndpointId) -> Option<&'static str> {
        let account = self.roster.historical_account(endpoint.as_bytes())?;
        if self.roster.recovery_conflicts().any(|id| id == account) {
            Some(super::RECOVERY_CONFLICT)
        } else {
            self.roster
                .account_requires_update(&account)
                .then_some(super::ACCOUNT_UPDATE)
        }
    }

    pub(super) fn genesis(&self) -> Id {
        self.roster.pin().genesis
    }

    pub(super) fn bind(&self) -> SocketAddr {
        self.bind
    }

    fn member_links(&self, relay: &Relay) -> bool {
        // A newer founder rule may constrain which links are permitted.
        // Keep the original receive-only paths, but don't expand them.
        !self.roster.requires_update() && relay.members()
    }

    pub(super) fn targets(&self, local: EndpointId, relay: &Relay) -> Vec<EndpointAddr> {
        use super::network_routes::MAX_LINKS;
        let mut targets: Vec<_> = self
            .routes
            .iter()
            .filter(|(id, _)| self.active(**id))
            .take(MAX_LINKS)
            .map(|(&id, &addr)| relay.target(id, addr))
            .collect();
        if targets.len() <= neighbors::CONTACT_LIMIT && self.member_links(relay) {
            // Select before excluding already exchanged contacts. Their
            // private addresses and number are unknown to the other side.
            targets.extend(
                neighbors::select(self.roster.active_endpoints(), *local.as_bytes())
                    .into_iter()
                    .filter_map(|key| EndpointId::from_bytes(&key).ok())
                    .filter(|id| !self.routes.contains_key(id))
                    .map(|id| relay.via_relay(id)),
            );
        }
        targets
    }

    pub(super) fn removed_targets(
        &self,
        relay: &Relay,
    ) -> impl Iterator<Item = (EndpointAddr, Id)> {
        let members = self.member_links(relay);
        let active: BTreeSet<_> = self.roster.active_endpoints().map(|(_, key)| key).collect();
        self.roster
            .removal_notices()
            .filter_map(move |(key, removal)| {
                if active.contains(&key) {
                    return None;
                }
                let id = EndpointId::from_bytes(&key).ok()?;
                let target = match self.routes.get(&id) {
                    Some(&addr) => relay.target(id, addr),
                    None if members => relay.via_relay(id),
                    None => return None,
                };
                Some((target, removal))
            })
    }

    pub(super) fn authors(&self) -> BTreeMap<Id, EndpointId> {
        self.roster
            .historical_grants()
            .into_iter()
            .filter_map(|g| {
                let key = self.roster.endpoint(&g.device)?;
                Some((g.device, EndpointId::from_bytes(&key).ok()?))
            })
            .collect()
    }

    pub(super) fn members(&self, authors: &BTreeMap<Id, EndpointId>) -> BTreeMap<String, String> {
        authors
            .values()
            .filter_map(|endpoint| {
                let account = self.active_account(*endpoint)?;
                Some((endpoint.to_string(), hex::encode(account)))
            })
            .collect()
    }

    pub(super) fn channel(&self) -> io::Result<Channel> {
        Channel::from_roster(&self.roster).map_err(invalid)
    }

    pub(super) fn controls(&self) -> &[Id] {
        self.roster.relay_order()
    }

    pub(super) fn has_control(&self, id: &Id) -> bool {
        self.roster.has_control(id)
    }

    pub(super) fn proof(&self, id: &Id) -> Option<String> {
        self.roster.control(id).map(hex::encode)
    }

    pub(super) fn merge(&self, record: &str) -> std::result::Result<Self, roster::Error> {
        let proof = hex::decode(record).map_err(|_| roster::Error::InvalidProof)?;
        let roster = self.roster.append(&proof)?;
        Ok(self.with_roster(roster))
    }

    pub(super) fn with_roster(&self, roster: Roster) -> Self {
        Self {
            names: self.names.revalidated(&roster),
            roster,
            ..self.clone()
        }
    }

    pub(super) fn controls_changed(&self, previous: &Self) -> bool {
        self.roster.tip() != previous.roster.tip()
    }

    fn encoded(&self) -> Result<Vec<u8>> {
        self.encoded_with(&self.names)
    }

    fn encoded_with(&self, names: &CurrentNames) -> Result<Vec<u8>> {
        let mut profile = Profile {
            database_id: self.database_id,
            copy_bytes: self.copy_bytes,
            local_history: self.database_id.map(|_| "sqlite".into()),
            pin: self.roster.pin(),
            directory: self.roster.directory(),
            names: names
                .snapshot_records(&self.roster)
                .map(|(revision, wire)| (revision, hex::encode(wire)))
                .collect(),
            bind: self.bind,
            routes: self.routes.clone(),
            relay: self.relay.clone(),
        };
        let bytes = serde_json::to_vec(&profile)?;
        if u64::try_from(bytes.len())? > DIRECTORY_LIMIT {
            profile.names.clear();
            let base = serde_json::to_vec(&profile)?.len();
            if u64::try_from(base)? > DIRECTORY_LIMIT {
                return Err("network directory too large".into());
            }
            if u64::try_from(bytes.len() - base)? > DIRECTORY_LIMIT {
                return Err("network names too large".into());
            }
        }
        Ok(bytes)
    }

    fn install(&self, dir: &Path) -> Result<()> {
        let path = dir.join(PROFILE);
        publish(&path, stage(&path, &self.encoded()?)?)?;
        Ok(())
    }

    fn active_contacts(&self) -> usize {
        self.roster
            .active_endpoints()
            .filter_map(|(_, key)| EndpointId::from_bytes(&key).ok())
            .filter(|id| self.routes.contains_key(id))
            .collect::<BTreeSet<_>>()
            .len()
    }

    fn contacts_full(&self) -> bool {
        self.routes.len() > neighbors::CONTACT_LIMIT
            && self.active_contacts() > neighbors::CONTACT_LIMIT
    }

    pub(super) fn discovery_suspended(&self, targets: impl Iterator<Item = EndpointId>) -> bool {
        self.routes.len() > neighbors::CONTACT_LIMIT
            && targets.filter(|id| self.routes.contains_key(id)).count() > neighbors::CONTACT_LIMIT
            && self
                .relay
                .configured()
                .is_ok_and(|(relay, _)| relay.members())
    }

    fn add_contact(&mut self, contact: &Contact) -> Result<()> {
        if self.routes.len() >= neighbors::CONTACT_LIMIT
            && !self.routes.contains_key(&contact.endpoint)
        {
            let (relay, _) = self.relay.configured()?;
            let limit = if relay.members() {
                neighbors::CONTACT_LIMIT
            } else {
                super::network_routes::MAX_LINKS
            };
            if self.routes.len() >= limit && self.active_contacts() >= limit {
                return Err("Too many active contacts. Check member links in Connection settings or ask another member.".into());
            }
        }
        self.routes.insert(contact.endpoint, contact.address);
        Ok(())
    }

    pub(super) fn save_names(&self, dir: &Path, names: &CurrentNames) -> Result<()> {
        let path = dir.join(PROFILE);
        stage(&path, &self.encoded_with(names)?)?.persist(&path)?;
        sync_dir(dir)?;
        Ok(())
    }

    pub(super) fn publish(&self, dir: &Path, log: &mut Store) -> Result<()> {
        self.save_names(dir, &self.names)?;
        log.adopt(&self.roster)?;
        Ok(())
    }
}

#[test]
fn a_busy_profile_is_not_read_even_when_its_directory_is_malformed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    let local = SecretKey::from_bytes(&[7; 32]).public();
    let lock = ProfileLock::acquire(path)?;
    fs::write(path.join(PROFILE), b"{")?;
    let error = || Directory::open(path, local).err().expect("invalid profile");
    assert!(error().is::<super::ProfileBusy>());
    drop(lock);
    assert!(error().is::<serde_json::Error>());
    Ok(())
}

#[test]
fn a_profile_restart_keeps_a_parked_name_but_not_the_removed_inviters() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    configure_fixture(dir, &["create".into(), "127.0.0.1:4511".into()])?;
    let local = existing_identity(dir)?.public();
    let (mut directory, founder) = Directory::load(dir, local)?;
    let network = directory.roster.network();
    let key = |seed| SigningKey::from_bytes(&[seed; 32]);
    let guest = |seed| {
        Account::certify(
            network,
            &key(seed),
            &[Device {
                incarnation: [seed; 32],
                endpoint: &key(seed + 20),
                signing_key: &key(seed + 40),
            }],
        )
        .map_err(invalid)
    };
    let endpoint = |seed: u8| key(seed + 20).verifying_key().to_bytes();
    let base = directory
        .roster
        .invite(&founder, guest(2)?)
        .map_err(invalid)?;
    let inviter = base.active(&endpoint(2)).unwrap().account;
    let removed = base
        .remove(&load_key(dir, ROOT)?, inviter, &[])
        .map_err(invalid)?;
    let cut = removed.control(&removed.history_frontier()[0]).unwrap();
    directory.roster = base.invite(&key(42), guest(3)?).map_err(invalid)?;
    let invited = directory.roster.active(&endpoint(3)).unwrap().account;
    directory.names = directory
        .names
        .set(&directory.roster, inviter, &key(2), "Host")
        .map_err(invalid)?
        .set(&directory.roster, invited, &key(3), "Guest")
        .map_err(invalid)?;
    let parked = directory.merge(&hex::encode(cut)).map_err(invalid)?;
    parked.save_names(dir, &parked.names)?;
    let (mut reopened, _) = Directory::load(dir, local)?;
    assert_eq!(reopened.names, parked.names);
    assert_eq!(reopened.names.iter(&reopened.roster).count(), 0);
    assert_eq!(reopened.public_name(&inviter), None);
    assert_eq!(reopened.public_name(&invited), None);
    reopened.roster = reopened
        .roster
        .invite(&founder, guest(3)?)
        .map_err(invalid)?;
    assert_eq!(reopened.public_name(&invited), Some("Guest"));
    assert_eq!(reopened.public_name(&inviter), None);

    let path = dir.join(PROFILE);
    let mut profile: Profile = read(&path)?;
    assert_eq!(profile.names.len(), 1);
    assert_eq!(profile.names[0].0, invited);
    profile.names.push(profile.names[0].clone());
    fs::write(&path, serde_json::to_vec(&profile)?)?;
    assert!(Directory::load(dir, local).is_err());
    profile.names.pop();
    profile.names[0].1.push_str("00");
    fs::write(path, serde_json::to_vec(&profile)?)?;
    assert!(Directory::load(dir, local).is_err());
    Ok(())
}

#[test]
fn one_sided_contacts_do_not_displace_selected_devices() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    super::configure_fixture(dir, &["create".into(), "127.0.0.1:4511".into()])?;
    let local = existing_identity(dir)?.public();
    let (mut directory, mut log, inviter) = Directory::open(dir, local)?;
    let pin = directory.roster.pin();
    let mut contacts = BTreeMap::new();
    for i in 0..8 {
        let keys = (0..5)
            .map(|j| {
                let n = 10 + i * 5 + j;
                let identity = SecretKey::from_bytes(&[n; 32]);
                contacts.insert(
                    identity.public(),
                    Contact::sign(&identity, "127.0.0.1:4512".parse().unwrap(), pin),
                );
                (
                    SigningKey::from_bytes(&[n; 32]),
                    SigningKey::from_bytes(&[n + 50; 32]),
                )
            })
            .collect::<Vec<_>>();
        let devices = keys
            .iter()
            .map(|(endpoint, signing_key)| Device {
                incarnation: endpoint.verifying_key().to_bytes(),
                endpoint,
                signing_key,
            })
            .collect::<Vec<_>>();
        let account =
            Account::certify(pin.network, &SigningKey::from_bytes(&[i + 1; 32]), &devices)
                .map_err(invalid)?;
        directory.roster = directory
            .roster
            .invite(&inviter, account)
            .map_err(invalid)?;
    }
    let relay = directory
        .relay
        .selection(&["automatic".into(), "https://relay.example.org/".into()])?;
    directory.relay = relay.clone();
    let targets = |d: &Directory| {
        d.targets(local, &relay)
            .into_iter()
            .map(|a| a.id)
            .collect::<BTreeSet<_>>()
    };
    let selected = targets(&directory);
    assert_eq!(selected.len(), 24);
    let first = *selected.first().unwrap();
    let opposite = directory.targets(first, &relay);
    assert!(opposite.iter().any(|a| a.id == local));
    // A saved route without an active certificate occupies no live slot.
    let inactive = SecretKey::from_bytes(&[201; 32]).public();
    directory.routes.insert(inactive, "127.0.0.1:4513".parse()?);
    directory.add_contact(&contacts[&first])?;
    assert_eq!(targets(&directory), selected);
    let mut rest = contacts.values().filter(|c| c.endpoint != first);
    for contact in rest.by_ref().take(neighbors::CONTACT_LIMIT - 1) {
        directory.add_contact(contact)?;
    }
    assert!(!directory.contacts_full());
    let next = rest.next().unwrap();
    assert!(directory.add_contact(next).is_err());
    assert!(!directory.routes.contains_key(&next.endpoint));
    directory.add_contact(&contacts[&first])?;
    directory.relay = Relay::Disabled {};
    directory.add_contact(next)?;
    assert!(directory.contacts_full());
    // A legacy relay can already have more than 36 exchanged contacts.
    // Keep them and pause additional links until capacity returns.
    directory.relay = relay.clone();
    let full = targets(&directory);
    assert_eq!(full.len(), neighbors::CONTACT_LIMIT + 1);
    assert!(directory.discovery_suspended(full.iter().copied()));
    directory.relay = Relay::Disabled {};
    assert!(!directory.discovery_suspended(full.iter().copied()));
    directory.publish(dir, &mut log)?;
    drop(log);
    let before = fs::read(dir.join(PROFILE))?;
    let mut edit = vec![
        "set-connection".into(),
        connection_revision(local, directory.bind, &directory.relay, false, false)?.into(),
        "automatic".into(),
        "https://relay.example.org/".into(),
    ];
    let result = configure_fixture(dir, &edit);
    assert_eq!(
        result.unwrap_err().to_string(),
        "too many exchanged contacts for additional member links"
    );
    assert_eq!(fs::read(dir.join(PROFILE))?, before);
    edit.push("--no-members".into());
    configure_fixture(dir, &edit)?;
    assert!(Directory::load(dir, local)?.0.relay == directory.relay.selection(&edit[2..])?);
    Ok(())
}

#[test]
fn member_relay_uses_certificates_only_until_pause_or_removal() -> Result<()> {
    use super::configure_fixture as configure;
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("alice");
    let peer = tmp.path().join("bob");
    let pin = tmp.path().join("pin");
    configure(&dir, &["create".into(), "127.0.0.1:4511".into()])?;
    let local = existing_identity(&dir)?.public();
    let (initial, _) = Directory::load(&dir, local)?;
    fs::write(&pin, serde_json::to_vec(&initial.roster.pin())?)?;
    configure(
        &peer,
        &["request".into(), "127.0.0.1:4512".into(), pin.into()],
    )?;
    let remote = existing_identity(&peer)?.public();
    let url = "https://relay.example.org/";
    let relay = initial.relay.selection(&["automatic".into(), url.into()])?;
    let contacts = relay.selection(&["automatic".into(), url.into(), "--no-members".into()])?;
    assert!(initial.targets(local, &relay).is_empty());
    configure(&dir, &["invite".into(), peer.join(REQUEST).into()])?;
    let (mut directory, _) = Directory::load(&dir, local)?;
    let direct = directory.targets(local, &contacts);
    assert_eq!(directory.targets(local, &relay), direct);
    assert_eq!(direct[0].ip_addrs().count(), 1);
    // The same signed directory learned by sync, without an exchanged address.
    directory.routes.clear();
    let via = EndpointAddr::new(remote).with_relay_url(url.parse()?);
    assert!(directory.targets(local, &contacts).is_empty());
    assert_eq!(directory.targets(local, &relay), std::slice::from_ref(&via));
    assert_eq!(
        directory.targets(local, &directory.relay),
        [directory.relay.via_relay(remote)]
    );
    assert!(directory.removed_targets(&relay).next().is_none());
    let paused = super::paused::pause(&dir, &directory)?;
    assert!(paused.targets(local, &relay).is_empty());
    configure(&dir, &["remove".into(), remote.to_string().into()])?;
    let (mut removed, _) = Directory::load(&dir, local)?;
    removed.routes.clear();
    assert!(removed.targets(local, &relay).is_empty());
    assert!(removed.removed_targets(&contacts).next().is_none());
    let cut = removed
        .roster
        .removal_notice(remote.as_bytes())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        removed.removed_targets(&relay).collect::<Vec<_>>(),
        [(via, cut)]
    );
    for public in [false, true] {
        let managed = Relay::Lalia {
            members: true,
            public,
        };
        assert!(removed.targets(local, &managed).is_empty());
        assert_eq!(
            removed.removed_targets(&managed).collect::<Vec<_>>(),
            [(managed.via_relay(remote), cut)]
        );
    }
    Ok(())
}

fn connection_revision(
    local: EndpointId,
    bind: SocketAddr,
    setting: &Relay,
    managed: bool,
    custom_ca: bool,
) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"lalia/network/connection\0");
    hash.update(local.as_bytes());
    hash.update(&serde_json::to_vec(&(bind, setting, managed, custom_ca))?);
    Ok(hash.finalize().to_hex().to_string())
}

fn connection(dir: &Path, edit: Option<(&OsString, &[OsString])>) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (mut directory, mut log, key) = Directory::open(dir, local)?;
    directory.check_identity(local, &key)?;
    let (mut connection, managed) = directory.relay.configured()?;
    let custom_ca = std::env::var_os("LALIA_RELAY_CA").is_some();
    let revision =
        |setting: &Relay| connection_revision(local, directory.bind, setting, managed, custom_ca);
    if let Some((expected, args)) = edit {
        if managed {
            return Err("unset LALIA_RELAY and LALIA_RELAY_ONLY to change saved settings".into());
        }
        if expected.to_str() != Some(&revision(&connection)?) {
            return Err("connection settings changed; review them again".into());
        }
        connection = connection.selection(args)?;
        if !connection.custom() && custom_ca {
            return Err("unset LALIA_RELAY_CA before switching away from a custom URL".into());
        }
        if !directory.relay.members() && connection.members() && directory.contacts_full() {
            return Err("too many exchanged contacts for additional member links".into());
        }
        // Even an unchanged save makes a legacy implicit member choice
        // explicit for readers with the old default.
        directory.relay = connection.clone();
        directory.publish(dir, &mut log)?;
    }
    let mut view = serde_json::json!({
        "connection": connection,
        "bind": directory.bind,
        "managed": managed,
        "custom_ca": custom_ca,
        "revision": revision(&connection)?,
    });
    if directory.contacts_full() {
        view["member_links_full"] = true.into();
    }
    Ok(writeln!(io::stdout().lock(), "{view}")?)
}

// A new device always owns fresh stream positions and a local archive key.
// Pairing, recovery and new accounts provision account keys separately.
fn new_device(dir: &Path, bind: SocketAddr) -> Result<(SecretKey, SigningKey, Id)> {
    if !lalia::invitation::concrete(bind) {
        return Err("specify a concrete local IP address and nonzero port".into());
    }
    let _lock = empty_profile(dir)?;
    create_device_files(dir)
}

fn create_device_files(dir: &Path) -> Result<(SecretKey, SigningKey, Id)> {
    let identity = SecretKey::generate();
    install_identity(dir, &identity)?;
    let device = new_key(dir, DEVICE)?;
    super::Stream::create(dir, &device)?;
    super::seal::Key::create(dir)?;
    super::general::create(dir, &device)?;
    Ok((identity, device, new_recipient(dir, RECIPIENT)?.public()))
}

fn empty_profile(dir: &Path) -> Result<ProfileLock> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    let lock = ProfileLock::acquire(dir)?;
    for entry in fs::read_dir(dir)? {
        // On non-Unix platforms ProfileLock creates its own file.
        if cfg!(unix) || entry?.file_name() != "network.lock" {
            return Err("choose a new empty network profile".into());
        }
    }
    Ok(lock)
}

// Bind a pending operation to the original device, including private
// streams and the local archive key that never appear in public proofs.
fn fingerprint(dir: &Path, domain: &[u8], transcript: &[u8], extra: &[&str]) -> Result<Id> {
    let mut hash = blake3::Hasher::new();
    hash.update(domain);
    hash.update(transcript);
    for name in FRESH_FILES.into_iter().chain(extra.iter().copied()) {
        let path = dir.join(name);
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() != 32 {
            return Err("expected unused device keys and streams".into());
        }
        let mut bytes = Zeroizing::new([0; 32]);
        fs::File::open(path)?.read_exact(&mut *bytes)?;
        hash.update(&*bytes);
    }
    Ok(*hash.finalize().as_bytes())
}

enum Signup {
    Stdin,
    Enroll {
        service: Id,
        nonce: Id,
    },
    #[cfg(test)]
    Fixture,
}

fn provision(
    dir: &Path,
    bind: SocketAddr,
    pin: Option<Pin>,
    options: &[OsString],
    signup: Signup,
) -> Result<()> {
    let name = match options {
        [] => None,
        [flag, value] if flag == "--name" && value != "--recovery" => Some(value.to_str()
            .filter(|name| Account::valid_name(name))
            .ok_or("Use a display name of at most 128 UTF-8 bytes without surrounding spaces or control characters.")?),
        _ => return Err(governance::USAGE.into()),
    };
    let code = match signup {
        Signup::Stdin => Some(recovery::read_code()?),
        Signup::Enroll { .. } => None,
        // Unit fixtures exercise pre-recovery networks with keyless guests.
        #[cfg(test)]
        Signup::Fixture if pin.is_none() => None,
        #[cfg(test)]
        Signup::Fixture => Some(lalia::recovery::Code::generate()?),
    };
    let (identity, device, recipient) = new_device(dir, bind)?;
    let root = new_key(dir, ROOT)?;
    let history = new_recipient(dir, HISTORY)?;
    let network = pin.map_or_else(rand::random, |pin| pin.network);
    let endpoint = SigningKey::from_bytes(&Zeroizing::new(identity.to_bytes()));
    let account = Account::certify_recipients(
        network,
        &root,
        &[Device {
            incarnation: rand::random(),
            endpoint: &endpoint,
            signing_key: &device,
        }],
        name,
        &[recipient],
        history.public(),
    )
    .map_err(invalid)?;
    if let Signup::Enroll { service, nonce } = signup {
        return enrollment::prepare(
            dir,
            &root,
            enrollment::SignupDraft {
                bind,
                pin,
                network,
                account,
                service,
                nonce,
                link: rand::random(),
                history: history.public(),
            },
        );
    }
    let account = match code {
        Some(code) => recovery::pin(account, network, &root, &history, code)?,
        None => account,
    };
    let signup = publication(bind, pin, network, account, &root, &identity)?;
    let (name, document, output) = signup.parts();
    let path = dir.join(name);
    publish(&path, stage(&path, document.as_bytes())?)?;
    writeln!(io::stdout().lock(), "{output}")?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
enum Publication {
    Create { profile: String, pin: String },
    Request(String),
}

impl Publication {
    // Keep the exact wire encoding, even across a restart or upgrade.
    fn parts(&self) -> (&'static str, &str, &str) {
        match self {
            Self::Create { profile, pin } => (PROFILE, profile, pin),
            Self::Request(request) => (REQUEST, request, request),
        }
    }
}

fn publication(
    bind: SocketAddr,
    pin: Option<Pin>,
    network: Id,
    account: Account,
    root: &SigningKey,
    identity: &SecretKey,
) -> Result<Publication> {
    if let Some(pin) = pin {
        let request = Request {
            pin,
            account,
            contact: Contact::sign(identity, bind, pin),
        };
        Ok(Publication::Request(serde_json::to_string(&request)?))
    } else {
        let (pin, directory) =
            roster::Directory::genesis(network, rand::random(), root, account).map_err(invalid)?;
        let roster = directory.verify(&pin, pin.genesis).map_err(invalid)?;
        let directory = Directory {
            database_id: None,
            copy_bytes: None,
            roster,
            names: CurrentNames::default(),
            relay: Relay::default(),
            bind,
            routes: BTreeMap::new(),
        };
        Ok(Publication::Create {
            profile: String::from_utf8(directory.encoded()?)?,
            pin: serde_json::to_string(&pin)?,
        })
    }
}

pub(crate) async fn configure(dir: &Path, args: &[OsString]) -> Result<()> {
    // A signed profile may already be visible while finish-enrollment
    // is delivering its output. Opening a journal would prevent a retry.
    if !matches!(
        args.first().and_then(|op| op.to_str()),
        Some(
            "enrollment-pending"
                | "enrollment-state"
                | "renew-enrollment"
                | "finish-enrollment"
                | "recovery-code"
        )
    ) && dir.join(enrollment::PENDING).try_exists()?
    {
        return Err("finish network enrollment before opening this device".into());
    }
    if let [op, network, endpoint, account] = args
        && op == "open"
    {
        let id = |value: &OsString| -> Result<Id> {
            let mut id = [0; 32];
            hex::decode_to_slice(value.to_str().ok_or("expected profile ID")?, &mut id)?;
            Ok(id)
        };
        return super::open_chat(dir, Some([id(network)?, id(endpoint)?, id(account)?])).await;
    }
    if let [op, binding] = args
        && let Some(action) = match op.to_str() {
            Some("stop-replacement") => Some(alerts::Stop::Device),
            Some("stop-replacement-code") => Some(alerts::Stop::Code),
            Some("send-stop-replacement-code") => Some(alerts::Stop::SendCodeProof),
            _ => None,
        }
    {
        return alerts::stop(
            dir,
            binding.to_str().ok_or("expected a notice binding")?,
            action,
        )
        .await;
    }
    configure_with(dir, args, Signup::Stdin)
}

#[cfg(test)]
pub(crate) fn configure_fixture(dir: &Path, args: &[OsString]) -> Result<()> {
    configure_with(dir, args, Signup::Fixture)
}

fn configure_with(dir: &Path, args: &[OsString], signup: Signup) -> Result<()> {
    let address = |arg: &OsString| -> Result<SocketAddr> {
        Ok(arg.to_str().ok_or("expected IP:PORT")?.parse()?)
    };
    let reviewed_tip = |arg: &OsString| -> Result<Id> {
        let mut expected = [0; 32];
        hex::decode_to_slice(
            arg.to_str().ok_or("expected hex roster tip")?,
            &mut expected,
        )?;
        Ok(expected)
    };
    let attempt = |arg: &OsString| -> Result<u64> {
        Ok(arg.to_str().ok_or("expected attempt number")?.parse()?)
    };
    match args {
        [op] if op == "friends" => {
            let local = existing_identity(dir)?.public();
            // Use the same verified selection as chat, including recovery
            // after an interrupted commit. On a settled SQLite profile this
            // cycles the clean-close marker. No chat maintenance or delivery.
            let (directory, log, key) = Directory::open(dir, local)?;
            directory.check_local(local, &key)?;
            let mut history = History::inspect(&directory, super::Journal::live(log), local)?;
            history.log.writer()?;
            let members = directory.members(&directory.authors());
            let labels = Labels::load(dir, &directory.roster)?;
            let mut view = serde_json::json!({
                "network_id": hex::encode(directory.genesis()),
                "local_endpoint": local.to_string(),
                "network_members": members,
            });
            Labels::decorate(Some(&labels), &directory, &mut view);
            // Chat also names former authors. A saved directory must not.
            if let Some(names) = view["network_names"].as_object_mut() {
                names.retain(|endpoint, _| members.contains_key(endpoint));
            }
            super::direct::Messages::friends(dir, &directory, &history, &key, &members, &mut view);
            #[cfg(target_os = "linux")]
            if let super::Journal::Open(Store::Sqlite(db), _) = history.log {
                db.close()?;
            }
            Ok(writeln!(io::stdout().lock(), "{view}")?)
        }
        #[cfg(target_os = "linux")]
        [op] if op == "use-sqlite" => {
            use lalia::network_log::database::{Live, Scope};
            let local = existing_identity(dir)?.public();
            let (mut directory, lock, key) = Directory::lock_profile(dir, local)?;
            if directory.database_id.is_none() && directory.roster.requires_update() {
                return Err(
                    "Update Lalia before switching history storage. Safe mode is available.".into(),
                );
            }
            let scope = Scope::member(&directory.roster, *local.as_bytes(), &key)?;
            let id = if let Some(id) = directory.database_id {
                id
            } else {
                directory.check_local(local, &key)?;
                let id = Live::prepare(&lock, &scope, &directory.roster)?;
                directory.database_id = Some(id);
                directory.save_names(dir, &directory.names)?;
                id
            };
            Live::open(lock, &scope, &directory.roster, id)?.close()?;
            Ok(())
        }
        #[cfg(target_os = "linux")]
        [op, service, step, location] if op == "sign-in" => sign_in::configure(
            dir,
            enrollment::pin(service)?,
            Path::new(step),
            Path::new(location),
        ),
        [op, endpoint] if op == "disable-holder" => holder::disable(dir, endpoint),
        [op] if op == "connection" => connection(dir, None),
        [op, expected, args @ ..] if op == "set-connection" => {
            connection(dir, Some((expected, args)))
        }
        [op, service, challenge, command, bind, options @ ..] if op == "prepare-enrollment" => {
            let (pin, options) = match (command.to_str(), options) {
                (Some("create"), rest) => (None, rest),
                (Some("request"), [bootstrap, rest @ ..]) => {
                    (Some(read(Path::new(bootstrap))?), rest)
                }
                _ => return Err(governance::USAGE.into()),
            };
            let service = enrollment::pin(service)?;
            let nonce = roster::Enrollment::challenge(service, &read(Path::new(challenge))?)
                .map_err(invalid)?;
            provision(
                dir,
                address(bind)?,
                pin,
                options,
                Signup::Enroll { service, nonce },
            )
        }
        [op] if op == "enrollment-pending" => enrollment::pending(dir, false),
        [op] if op == "enrollment-state" => enrollment::pending(dir, true),
        [op, service, challenge] if op == "renew-enrollment" => {
            enrollment::renew(dir, enrollment::pin(service)?, Path::new(challenge))
        }
        [op, service, receipt] if op == "finish-enrollment" => {
            enrollment::finish(dir, enrollment::pin(service)?, Path::new(receipt))
        }
        [op] if op == "rotate-root" => root::rotate(dir),
        [op] if op == "recovery-code" => recovery::generate(),
        [op] if op == "check-recovery" => recovery::check(dir),
        [op] if op == "unlock-history" => recovery::unlock(dir, recovery::read_code()?),
        [op] if op == "replacement-plan" => replacement::plan(dir),
        [op] if op == "replacement-scope" => replacement::scope(dir),
        [op, n] if op == "prepare-replacement" || op == "replacement-package" => {
            replacement::approve(dir, attempt(n)?, None, op == "replacement-package")
        }
        [op] if op == "replacement-view" => replacement::view(dir, None, None),
        [op, n] if op == "replacement-view" => replacement::view(dir, Some(attempt(n)?), None),
        [op, file] if op == "replacement-delta" => {
            replacement::view(dir, None, Some(Path::new(file)))
        }
        [op, file, n] if op == "replacement-delta" => {
            replacement::view(dir, Some(attempt(n)?), Some(Path::new(file)))
        }
        [op, file] if op == "merge-replacement-view" => {
            replacement::merge_view(dir, Path::new(file))
        }
        [op, evidence] if op == "install-replacement" || op == "install-replacement-status" => {
            replacement::install(dir, Path::new(evidence), op == "install-replacement-status")
        }
        [op, n, evidence] if op == "approve-replacement" || op == "approval-package" => {
            replacement::approve(
                dir,
                attempt(n)?,
                Some(Path::new(evidence)),
                op == "approval-package",
            )
        }
        [op, file] if op == "replacement-status" => {
            replacement::device_request(dir, replacement::Request::Status(Path::new(file)))
        }
        [op, file] if op == "replacement-upload" => {
            replacement::device_request(dir, replacement::Request::Upload(Path::new(file)))
        }
        [op, file, offer, expected] if op == "replacement-upload-code" => restore::code_request(
            Path::new(offer),
            reviewed_tip(expected)?,
            replacement::Request::Upload(Path::new(file)),
        ),
        [op, file] if op == "replacement-notice" => {
            alerts::review(dir, Some(Path::new(file)), false)
        }
        [op, file] if op == "record-replacement-notice" => {
            alerts::review(dir, Some(Path::new(file)), true)
        }
        [op] if op == "replacement-alert" => alerts::review(dir, None, false),
        [op, binding] if op == "saved-replacement-status" => {
            alerts::saved(dir, binding.to_str().ok_or("expected binding")?)
        }
        [op, file, offer, expected] if op == "replacement-status-code" => restore::code_request(
            Path::new(offer),
            reviewed_tip(expected)?,
            replacement::Request::Status(Path::new(file)),
        ),
        [op, evidence] if op == "cancel-replacement" => {
            replacement::device_request(dir, replacement::Request::Cancel(Path::new(evidence)))
        }
        [op, evidence, offer, expected] if op == "cancel-replacement-code" => {
            restore::code_request(
                Path::new(offer),
                reviewed_tip(expected)?,
                replacement::Request::Cancel(Path::new(evidence)),
            )
        }
        [op] if op == "recovery-accounts" => restore::accounts(dir),
        [op, target] if op == "recovery-offer" => restore::offer(dir, target),
        [op, file] if op == "recovery-review" => restore::review(Path::new(file)),
        [op, bind, file, tip, survivors @ ..] if op == "recover" => restore::recover(
            dir,
            address(bind)?,
            Path::new(file),
            reviewed_tip(tip)?,
            survivors,
        ),
        [op] if op == "saved-recovery-reply" => restore::saved_reply(dir),
        [op, file] if op == "review-recovery-reply" || op == "accept-recovery" => {
            restore::receive(dir, Path::new(file), op == "accept-recovery")
        }
        [op] if op == "pair-offer" => pairing::offer(dir),
        [op, bind, offer] if op == "pair-request" => {
            pairing::request(dir, address(bind)?, Path::new(offer))
        }
        [op] if op == "pair-pending" => pairing::pending(dir),
        [op, request] if op == "pair-reveal" => {
            pairing::reply(dir, Path::new(request), pairing::Reply::Reveal)
        }
        [op, reveal] if op == "pair-code" => pairing::show_code(dir, Path::new(reveal)),
        [op, request] if op == "pair-approve" => {
            use std::io::BufRead;
            let mut code = Zeroizing::new(String::new());
            io::stdin().lock().take(15).read_line(&mut code)?;
            let code = code.trim_end_matches(['\r', '\n']);
            pairing::reply(
                dir,
                Path::new(request),
                pairing::Reply::Approve(code.as_ref()),
            )
        }
        [op, request, code] if op == "pair-approve" => {
            pairing::reply(dir, Path::new(request), pairing::Reply::Approve(code))
        }
        [op, approval] if op == "pair-join" => pairing::join(dir, Path::new(approval)),
        [op] if op == "pair-cancel" => pairing::cancel(dir),
        [op, bind, options @ ..] if op == "create" => {
            provision(dir, address(bind)?, None, options, signup)
        }
        [op, bind, bootstrap, options @ ..] if op == "request" => provision(
            dir,
            address(bind)?,
            Some(read(Path::new(bootstrap))?),
            options,
            signup,
        ),
        [op, file] if op == "join" => {
            let local = existing_identity(dir)?.public();
            let request: Request = read(&dir.join(REQUEST))?;
            let invitation: Invitation = read(Path::new(file))?;
            let pin = request.pin;
            request.contact.verify(pin)?;
            invitation.contact.verify(pin)?;
            let inviter = invitation.contact.endpoint;
            let roster = invitation
                .directory
                .verify(&pin, pin.genesis)
                .map_err(invalid)?;
            let directory = Directory {
                database_id: None,
                copy_bytes: None,
                roster,
                names: CurrentNames::default(),
                relay: Relay::default(),
                bind: request.contact.address,
                routes: BTreeMap::from([(inviter, invitation.contact.address)]),
            };
            let grant = directory.check_local(local, &load_key(dir, DEVICE)?)?;
            if grant.account
                != request
                    .account
                    .verify_signup(pin.network)
                    .map_err(invalid)?
            {
                return Err("invitation does not match the recovery-protected request".into());
            }
            if local != request.contact.endpoint || inviter == local || !directory.active(inviter) {
                return Err("invalid network invitation".into());
            }
            directory.install(dir)
        }
        [op, file] if op == "invite" => {
            let identity = existing_identity(dir)?;
            let (mut directory, mut log, key) = Directory::open(dir, identity.public())?;
            directory.check_local(identity.public(), &key)?;
            let request: Request = read(Path::new(file))?;
            let pin = directory.roster.pin();
            if request.pin != pin {
                return Err("request for a different network".into());
            }
            request.contact.verify(pin)?;
            let remote = request.contact.endpoint;
            let account = request
                .account
                .verify_signup(pin.network)
                .map_err(|_| "invalid account request: sign up with a recovery code")?;
            directory.roster = directory
                .roster
                .invite(&key, request.account)
                .map_err(invalid)?;
            if directory
                .local_grant(remote)
                .is_none_or(|g| g.account != account)
            {
                return Err("contact is not certified by the joining account".into());
            }
            directory.add_contact(&request.contact)?;
            directory.publish(dir, &mut log)?;
            let invitation = Invitation {
                contact: Contact::sign(&identity, directory.bind, pin),
                directory: directory.roster.directory().clone(),
            };
            println!("{}", serde_json::to_string(&invitation)?);
            Ok(())
        }
        [op, path]
            if matches!(
                op.to_str(),
                Some("archive" | "restore-archive" | "share-archive" | "read-archive")
            ) =>
        {
            let local = existing_identity(dir)?.public();
            let (directory, log, key) = Directory::open(dir, local)?;
            directory.check_local(local, &key)?;
            let mut history = History::inspect(&directory, super::Journal::live(log), local)?;
            history.log.writer()?;
            let chat = super::general::Chat::open(dir, &directory, &mut history, &key)?;
            let path = Path::new(path);
            if op == "archive" || op == "share-archive" {
                let sharing = (op == "share-archive").then_some((&directory, &key));
                let (count, skipped) = chat.export(&history, path, sharing)?;
                println!("Archived {count} General messages. Skipped {skipped}.");
                if skipped != 0 {
                    return Err(
                        "Saved a partial archive. Some General messages are missing.".into(),
                    );
                }
            } else {
                let count = chat.restore_archive(
                    history,
                    &directory,
                    path,
                    (op == "read-archive").then_some(dir),
                )?;
                println!("Recovered {count} missing General messages.");
            }
            Ok(())
        }
        [op, rest @ ..]
            if matches!(
                op.to_str(),
                Some(
                    "members"
                        | "devices"
                        | "retire-holder"
                        | "authorize-discord"
                        | "revoke-discord"
                        | "enable-files"
                        | "enable-notes"
                        | "enable-calendar"
                        | "enable-reactions"
                        | "enable-replies"
                        | "enable-watch"
                        | "enable-folders"
                        | "enable-channels"
                        | "label"
                        | "unlabel"
                        | "remove"
                        | "revoke-device"
                        | "trust"
                        | "withdraw-trust"
                        | "propose"
                        | "review"
                        | "contribute"
                        | "check-contribution"
                        | "combine"
                )
            ) =>
        {
            let local = existing_identity(dir)?.public();
            let (mut directory, log, key) = Directory::open(dir, local)?;
            let grant = directory.check_local(local, &key)?;
            let mut history = History::inspect(&directory, super::Journal::live(log), local)?;
            governance::run(dir, &mut directory, &mut history, &grant, op, rest)
        }
        _ => Err(governance::USAGE.into()),
    }
}
