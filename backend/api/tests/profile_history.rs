//! Ways into a profile, checked against the tables "Opening a profile" and
//! "Joining stopped after" in the 3h design. A command either runs in the
//! real `lalia-profile` process or calls the function behind it. Sessions
//! stay offline until the end, where every profile must join and chat.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_api::api::*;
use lalia_node::roster::{Role, RosterError};
use lalia_node::sync::profile::{ChannelRefusal, Member, Opening, Reach, Writer};
use lalia_node::{
    AudienceId, AudienceRecord, DeviceId, MemberId, NetworkId, RosterActor, RosterBody, STORE_FORM,
    SignedEnvelope, SigningKey, TypedRosterRequest, X25519Secret, blake3_hash, decode_cbor,
    encode_cbor, propose_roster_request, sign_roster,
};
use minicbor::{Decode, Encode, bytes::ByteVec};

const PROFILES: usize = 3;
const DATABASE: &str = "lalia.sqlite3";
const LOCK: &str = "lalia.sqlite3.writer";
/// Names the folder with what a lost database left.
const LOST: &str = "lost-database";
/// What the service says with its roster: 2026-12-24.
const SERVICE_TIME: u64 = 1_798_070_400_000;

/// The saved keys, read only to prepare states that the API cannot leave.
#[derive(Encode, Decode)]
#[cbor(map)]
struct Keys {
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
    signer: Option<[u8; 32]>,
    #[n(6)]
    opened: Option<bool>,
    #[n(7)]
    form: Option<u32>,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Binding {
    #[n(0)]
    network: NetworkId,
    #[n(1)]
    service: DeviceId,
    #[n(2)]
    general: Option<AudienceId>,
}

/// What is left of the store after a crash right after saving the identity,
/// or after its file was lost.
#[derive(Clone, Copy, Debug)]
enum Stop {
    NoFile,
    EmptyFile,
    NoRoster,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Trouble {
    Damaged,
    /// The identity has a key that only a later version knows.
    Newer,
    /// The number of its form is one that only a later version knows.
    HigherForm,
    /// An older version wrote it.
    Unconverted,
    /// The identity has today's number, and the database an older one. The
    /// new one lies beside it.
    HalfConverted,
    /// The same without a new one, which no version leaves.
    WrongForm,
    Old,
    IdentityLost,
    /// The saved roster, or the book of sender keys, does not decode.
    Roster,
    KeyBook,
    /// The file is not even a database.
    NoDatabase,
    /// A database without the roster that it had.
    NoRoster,
    /// A database that does not say whose it is.
    NoMode,
}

impl Trouble {
    /// The person has to decide.
    fn asks(self) -> bool {
        matches!(
            self,
            Self::Roster
                | Self::KeyBook
                | Self::NoDatabase
                | Self::NoRoster
                | Self::WrongForm
                | Self::NoMode
        )
    }

    /// Any look at the database finds it, not only an opening.
    fn at_once(self) -> bool {
        self.asks() && !matches!(self, Self::Roster | Self::KeyBook)
    }
}

/// One roster version and whom it lists: devices, and readers of General.
/// Every listed device reads every other channel, and `channels` has them all.
struct Version {
    bytes: Vec<u8>,
    devices: BTreeSet<usize>,
    readers: BTreeSet<usize>,
    channels: BTreeMap<String, Channel>,
}

#[derive(Clone, Debug, PartialEq)]
struct Channel {
    name: String,
    archived: bool,
}

#[derive(Clone, Copy, Debug)]
enum Change<'a> {
    Create {
        action: &'a str,
        name: &'a str,
    },
    Rename {
        id: &'a str,
        from: &'a str,
        to: &'a str,
    },
    Archive {
        id: &'a str,
        on: bool,
    },
}

struct Network {
    id: String,
    service: String,
    general: String,
    versions: Vec<Version>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Saved {
    Nothing,
    Founder(usize),
    Prepared,
    Joined(usize),
}

/// A database file without its WAL, and what must be in it.
#[derive(Clone)]
struct Store {
    bytes: Vec<u8>,
    roster: usize,
    posts: Vec<(String, String)>,
}

struct Profile {
    dir: PathBuf,
    saved: Saved,
    /// The newest version offered to the store.
    roster: Option<usize>,
    /// The store has had a roster, now or before its file was lost.
    opened: bool,
    /// What a lost database left is still beside its place.
    beside: bool,
    /// A start has found the loss, and no database has opened since.
    seen: bool,
    /// All that lost databases left behind. Nobody may delete it.
    remains: Vec<Vec<u8>>,
    /// What the person wrote, as far as it is in the present database: the
    /// chat and the text.
    posts: Vec<(String, String)>,
    /// A copy that the person made of the closed database.
    copy: Option<Store>,
    /// A request repeats exactly for the same network.
    requests: BTreeMap<usize, JoinRequest>,
    session: Option<SessionOpenDto>,
    trouble: Option<(Trouble, Vec<u8>)>,
}

impl Profile {
    fn lost(&self) -> bool {
        self.roster.is_none() && (self.opened || self.beside)
    }

    fn asks(&self) -> bool {
        self.trouble.as_ref().is_some_and(|(kind, _)| kind.asks())
    }
}

#[derive(Clone, Copy, Debug)]
struct Offer {
    network: usize,
    version: usize,
    form: Form,
    /// What the clock of the service said. A command has no service.
    time: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Form {
    Good,
    /// Names a signer that did not sign the roster.
    Forged,
    /// The end of the roster is missing.
    Cut,
}

#[derive(Clone, Copy)]
enum Input<'a> {
    Create(&'a str),
    Open,
    /// The person goes on without the damaged database.
    GoOn,
    Prepare(&'a str, Offer),
    Join(Offer),
    Admit(usize, usize),
    Channel(Change<'a>),
}

impl Input<'_> {
    fn verb(self) -> &'static str {
        match self {
            Self::Create(_) => "create",
            Self::Open => "open",
            Self::GoOn => "go on",
            Self::Prepare(..) => "prepare",
            Self::Join(_) => "join",
            Self::Admit(..) => "admit",
            Self::Channel(Change::Create { .. }) => "create channel",
            Self::Channel(Change::Rename { .. }) => "rename channel",
            Self::Channel(Change::Archive { .. }) => "archive channel",
        }
    }
}

enum Output {
    Session(SessionOpenDto),
    Request(JoinRequest),
    Join(Join),
    /// The channel that was asked for, and the roster after it.
    Channel(String, Join),
    /// The process that opened it has already closed it.
    Closed,
}

/// What an admin does with the others.
#[derive(Clone, Copy, Debug)]
enum People {
    /// Everyone else leaves General.
    TakeAccess,
    /// Has the right to change channels, but not the key.
    SecondAdmin,
    /// Somebody who is no member any more when the next channel is made.
    ComeAndGo,
}

fn body(roster: &[u8]) -> RosterBody {
    let envelope = SignedEnvelope::from_bytes(roster).unwrap();
    decode_cbor(&envelope.payload).unwrap()
}

struct World {
    _root: tempfile::TempDir,
    profiles: Vec<Profile>,
    networks: Vec<Network>,
    /// Which channel an action made.
    made: BTreeMap<(usize, String), String>,
}

fn text(value: &impl Encode<()>) -> String {
    hex::encode(encode_cbor(value).unwrap())
}

fn value<T: for<'a> Decode<'a, ()>>(line: &[u8]) -> T {
    let line = std::str::from_utf8(line).unwrap();
    decode_cbor(&hex::decode(line.trim_end()).unwrap()).unwrap()
}

fn rejected(reason: RosterError) -> ApiError {
    ApiError::Rejected(reason)
}

fn keys(dir: &Path) -> Keys {
    let raw = std::fs::read(dir.join("identity.cbor")).unwrap();
    let (bytes, _): (ByteVec, [u8; 32]) = decode_cbor(&raw).unwrap();
    let keys: Keys = decode_cbor(&bytes).unwrap();
    // An ordinary profile must still round-trip without a House opt-in.
    assert_eq!(encode_cbor(&keys).unwrap(), bytes.as_slice());
    keys
}

/// SQLite may make and recover its own side files. Everything else is ours.
fn files(dir: &Path) -> Option<BTreeMap<String, Vec<u8>>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut found = BTreeMap::new();
    // One folder of its own for each loss that left something.
    let entries = entries.flat_map(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            let inside = std::fs::read_dir(path).unwrap();
            inside.map(|entry| entry.unwrap().path()).collect()
        } else {
            vec![path]
        }
    });
    for entry in entries {
        let name = entry
            .strip_prefix(dir)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let size = || match entry.metadata() {
            Ok(meta) => meta.len(),
            Err(e) => panic!("{entry:?}: {e}"),
        };
        if name == LOCK {
            // Windows refuses reads through a writer's lock.
            assert_eq!(size(), 0, "{entry:?}");
            continue;
        }
        let bytes = match std::fs::read(&entry) {
            Ok(bytes) => bytes,
            // Windows enforces SQLite's byte locks on the open WAL index,
            // which has at least one 32 KiB page.
            // A readable -shm can hold the remains planted by leave_beside.
            #[cfg(windows)]
            Err(e) if name == "lalia.sqlite3-shm" && e.raw_os_error() == Some(33) => {
                let len = size();
                assert!(len >= 32_768, "{entry:?}: only {len} bytes: {e}");
                continue;
            }
            Err(e) => panic!("{entry:?}: {e}"),
        };
        if bytes.starts_with(b"remains")
            || !name.ends_with("-shm") && !(name.ends_with("-wal") && bytes.is_empty())
        {
            found.insert(name, bytes);
        }
    }
    Some(found)
}

/// The profile is closed. Compare every byte, including SQLite's side files.
fn everything(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(everything(&path));
        } else {
            let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            found.insert(path, bytes);
        }
    }
    found
}

/// The saved identity as a later version writes it: `keys` more, the first
/// unknown, then `more` as it is. The checksum is right for all of it.
fn newer(saved: &[u8], keys: u8, more: &[u8]) -> Vec<u8> {
    let (bytes, _): (ByteVec, [u8; 32]) = decode_cbor(saved).unwrap();
    let mut bytes = Vec::from(bytes);
    // The count in the head of the map, then the key 200 with a list in it.
    bytes[0] += keys;
    bytes.extend([0x18, 200, 0x82, 1, 2]);
    bytes.extend(more);
    let checksum = blake3_hash(&bytes);
    encode_cbor(&(ByteVec::from(bytes), checksum)).unwrap()
}

/// The crash came before the identity was marked as opened.
fn unmark(dir: &Path) {
    rewrite(dir, |keys| keys.opened = None);
}

fn rewrite(dir: &Path, change: impl FnOnce(&mut Keys)) {
    let mut keys = keys(dir);
    change(&mut keys);
    let bytes = encode_cbor(&keys).unwrap();
    let checksum = blake3_hash(&bytes);
    let file = encode_cbor(&(ByteVec::from(bytes), checksum)).unwrap();
    std::fs::write(dir.join("identity.cbor"), file).unwrap();
}

/// A clean close leaves no WAL, so the database file is the whole store.
fn stop(dir: &Path, at: Stop) {
    for suffix in ["", "-wal", "-shm"] {
        let path = dir.join(format!("{DATABASE}{suffix}"));
        if path.exists() {
            std::fs::remove_file(path).unwrap();
        }
    }
    let database = dir.join(DATABASE);
    match at {
        Stop::NoFile => {}
        Stop::EmptyFile => std::fs::write(database, []).unwrap(),
        Stop::NoRoster => {
            let keys = keys(dir);
            let binding = keys.binding.unwrap();
            let member = Member {
                network: binding.network,
                service: binding.service,
                signing: SigningKey::from_bytes(&keys.signing),
                encryption: X25519Secret::from_bytes(keys.encryption),
            };
            let writer = Writer::acquire(&database).unwrap();
            let opened = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(member.open(
                    writer,
                    Reach::Local {
                        port: None,
                        peers: Vec::new(),
                    },
                    None,
                    std::sync::Arc::new(lalia_node::SystemClock),
                    std::sync::Arc::new(lalia_screen::NoScreen),
                    Opening::Peer,
                ));
            assert!(opened.is_err(), "opened without a roster");
            assert!(database.exists());
        }
    }
}

/// A red case leaves its sessions open, and each keeps seven files. After
/// enough replays that ended in "too many open files" and hid the finding.
impl Drop for World {
    fn drop(&mut self) {
        for me in &mut self.profiles {
            if let Some(session) = me.session.take() {
                let closed = close_session(session.session_id);
                assert!(closed.is_ok() || std::thread::panicking(), "{closed:?}");
            }
        }
    }
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let profiles = (0..PROFILES)
            .map(|i| Profile {
                dir: root.path().join(format!("p{i}")),
                saved: Saved::Nothing,
                roster: None,
                opened: false,
                beside: false,
                seen: false,
                remains: Vec::new(),
                posts: Vec::new(),
                copy: None,
                requests: BTreeMap::new(),
                session: None,
                trouble: None,
            })
            .collect();
        Self {
            _root: root,
            profiles,
            networks: Vec::new(),
            made: BTreeMap::new(),
        }
    }

    fn join(&self, offer: Offer) -> Join {
        let network = &self.networks[offer.network];
        let version = &network.versions[offer.version];
        Join {
            network_id_hex: network.id.clone(),
            service_signer_hex: if offer.form == Form::Forged {
                "11".repeat(32)
            } else {
                network.service.clone()
            },
            default_chat_id_hex: network.general.clone(),
            roster_cbor: match offer.form {
                Form::Good | Form::Forged => version.bytes.clone(),
                Form::Cut => version.bytes[..version.bytes.len() / 2].to_vec(),
            },
        }
    }

    /// The table "In the roster" of `membership.md`. An accepted change gives
    /// the channel as it is then, and its ID unless this makes it.
    fn change(&self, p: usize, change: Change) -> Result<(Option<String>, Channel), ApiError> {
        let refused = |reason| Err(ApiError::Channel(reason));
        let network = &self.networks[self.network(p)];
        let channels = &network.versions.last().unwrap().channels;
        if let Change::Archive { id, .. } = change
            && id == network.general
        {
            return refused(ChannelRefusal::General);
        }
        if !matches!(self.profiles[p].saved, Saved::Founder(_)) {
            return Err(ApiError::NoRosterSigner);
        }
        if let Change::Create { name, .. } | Change::Rename { to: name, .. } = change
            && (name.trim().is_empty()
                || name.len() > 400
                || name.contains(['\n', '\t', '\u{7f}', '\u{202e}']))
        {
            return refused(ChannelRefusal::Name);
        }
        let id = match change {
            Change::Create { action, name } => match self.made.get(&(p, action.to_owned())) {
                Some(id) => id.as_str(),
                None => {
                    let name = name.to_owned();
                    return Ok((
                        None,
                        Channel {
                            name,
                            archived: false,
                        },
                    ));
                }
            },
            Change::Rename { id, .. } | Change::Archive { id, .. } => id,
        };
        let Some(now) = channels.get(id) else {
            return refused(ChannelRefusal::NotFound);
        };
        let mut next = now.clone();
        match change {
            Change::Create { name, .. } if now.name != name => {
                return refused(ChannelRefusal::Made(now.name.clone()));
            }
            Change::Create { .. } => {}
            Change::Rename { from, to, .. } if now.name != from && now.name != to => {
                return refused(ChannelRefusal::Renamed(now.name.clone()));
            }
            Change::Rename { to, .. } => next.name = to.to_owned(),
            Change::Archive { on, .. } => next.archived = on,
        }
        Ok((Some(id.to_owned()), next))
    }

    /// The tables. `None` means that the input is accepted.
    fn refusal(&self, p: usize, input: Input) -> Option<ApiError> {
        let me = &self.profiles[p];
        if let Input::Create(name) | Input::Prepare(name, _) = input
            && name.len() > 128
        {
            return Some(rejected(RosterError::LimitExceeded));
        }
        if me.session.is_some() {
            return Some(ApiError::ProfileInUse);
        }
        let founder = matches!(me.saved, Saved::Founder(_));
        let damaged = ApiError::Damaged { way_back: !founder };
        match me.trouble {
            Some((Trouble::Damaged | Trouble::IdentityLost, _)) => {
                return Some(ApiError::InvalidIdentity);
            }
            Some((Trouble::Newer | Trouble::HigherForm, _)) => return Some(ApiError::NewerProfile),
            Some((Trouble::Unconverted, _)) => {
                return Some(ApiError::IncompatibleStore(
                    "this store has to be converted".into(),
                ));
            }
            Some((Trouble::HalfConverted, _)) => {
                return Some(ApiError::IncompatibleStore(format!(
                    "the store has the form 0 and not {STORE_FORM}: its conversion did not finish"
                )));
            }
            Some((Trouble::Old, _)) => {
                return Some(ApiError::IncompatibleStore("legacy join identity".into()));
            }
            Some((kind, _)) if kind.at_once() && !matches!(input, Input::GoOn) => {
                return Some(damaged);
            }
            Some(_) | None => {}
        }
        let other = |offer: Offer| match me.saved {
            _ if offer.form == Form::Cut => {
                let error = SignedEnvelope::from_bytes(&self.join(offer).roster_cbor);
                Some(error.unwrap_err().into())
            }
            Saved::Founder(n) | Saved::Joined(n) if n != offer.network => {
                Some(rejected(RosterError::WrongNetwork))
            }
            Saved::Founder(_) | Saved::Joined(_) if offer.form == Form::Forged => {
                Some(rejected(RosterError::WrongSigner))
            }
            Saved::Founder(_) | Saved::Joined(_) | Saved::Prepared | Saved::Nothing => None,
        };
        let closed = match (me.saved, me.roster) {
            _ if me.asks() => Some(damaged),
            _ if me.lost() => Some(ApiError::DatabaseLost),
            (Saved::Founder(_), _) | (Saved::Joined(_), Some(_)) => None,
            (Saved::Joined(_), None) | (Saved::Prepared | Saved::Nothing, _) => {
                Some(ApiError::ProfileNotJoined)
            }
        };
        match input {
            Input::Create(_) => match me.saved {
                Saved::Nothing => None,
                Saved::Founder(_) => closed,
                Saved::Prepared | Saved::Joined(_) => Some(ApiError::ProfileNotFounder),
            },
            Input::Open => closed,
            Input::GoOn if founder => closed,
            Input::GoOn => Some(ApiError::DatabaseLost),
            Input::Prepare(_, offer) => other(offer),
            Input::Join(_) if me.saved == Saved::Nothing => Some(ApiError::ProfileNotPrepared),
            Input::Join(offer) => other(offer).or_else(|| {
                if me.trouble.is_some() {
                    return closed;
                }
                if offer.form == Form::Forged {
                    return Some(rejected(RosterError::WrongSigner));
                }
                let listed = &self.networks[offer.network].versions[offer.version].devices;
                if me.roster.is_none() && !listed.contains(&p) {
                    return Some(ApiError::ProfileNotJoined);
                }
                (me.lost() && offer.time.is_none()).then_some(ApiError::NoServiceTime)
            }),
            Input::Channel(change) => closed.or_else(|| self.change(p, change).err()),
            Input::Admit(who, network) => closed.or_else(|| match me.saved {
                Saved::Founder(n) if n == network => None,
                Saved::Founder(_) => {
                    let request = &self.profiles[who].requests[&network];
                    let device = hex::decode(&request.device_id_hex).unwrap();
                    Some(rejected(RosterError::InvalidEnrollmentProof(
                        DeviceId::from_bytes(device.try_into().unwrap()),
                    )))
                }
                Saved::Joined(_) | Saved::Prepared | Saved::Nothing => {
                    Some(ApiError::NoRosterSigner)
                }
            }),
        }
    }

    fn call(&self, p: usize, input: Input) -> Result<Output, ApiError> {
        let dir = self.profiles[p].dir.to_str().unwrap().to_owned();
        Ok(match input {
            Input::Create(name) => Output::Session(create_profile(dir, name.into(), true)?),
            Input::Open => Output::Session(open_local_session(dir, true)?),
            Input::Prepare(name, offer) => {
                Output::Request(prepare_join(dir, name.into(), None, self.join(offer))?)
            }
            Input::GoOn => {
                let asks = StartStateDto::DatabaseUnreadable;
                let founder = StartStateDto::FounderUnreadable;
                let state = start_session(dir.clone(), true)?.state;
                assert!([asks, founder].contains(&state), "{state:?}");
                let after = go_on_without_database(dir)?;
                assert!(after.session.is_none());
                return Err(match after.state {
                    StartStateDto::DatabaseLost if state == asks => ApiError::DatabaseLost,
                    StartStateDto::FounderUnreadable if state == founder => {
                        ApiError::Damaged { way_back: false }
                    }
                    StartStateDto::Open
                    | StartStateDto::NotJoined
                    | StartStateDto::DatabaseLost
                    | StartStateDto::DatabaseUnreadable
                    | StartStateDto::FounderUnreadable
                    | StartStateDto::IdentityUnreadable => {
                        panic!("{state:?}, then {:?}", after.state)
                    }
                });
            }
            Input::Join(offer) => {
                let join = self.join(offer);
                Output::Session(open_signed_in_session(dir, join, offer.time, true)?)
            }
            Input::Admit(who, network) => {
                let session = open_local_session(dir, true)?;
                let request = self.profiles[who].requests[&network].clone();
                let result = admit_member_device(session.session_id, request);
                close_session(session.session_id).unwrap();
                Output::Join(result?)
            }
            Input::Channel(change) => {
                let id = open_local_session(dir, true)?.session_id;
                let before = export_join(id).unwrap().roster_cbor;
                let answer = match change {
                    Change::Create { action, name } => {
                        do_create_channel(id, action.into(), name.into())
                    }
                    Change::Rename { id: chat, from, to } => {
                        do_rename_channel(id, chat.into(), from.into(), to.into())
                    }
                    Change::Archive { id: chat, on } => do_archive_channel(id, chat.into(), on),
                }
                .unwrap();
                assert_eq!(answer.request, None, "this network has no service");
                let answer = answer.answer;
                let join = export_join(id).unwrap();
                close_session(id).unwrap();
                if answer.refusal.is_some() {
                    assert_eq!(join.roster_cbor, before, "refused, but signed");
                    let expected = self.change(p, change).unwrap_err();
                    let used = matches!(expected, ApiError::Channel(ChannelRefusal::Made(_)));
                    assert_eq!(answer.item.is_some(), used, "is the action used up?");
                    let kind = if used {
                        RefusalKindDto::Conflict
                    } else {
                        RefusalKindDto::Feature
                    };
                    assert_eq!(answer.refusal, Some(kind));
                    if expected == ApiError::NoRosterSigner {
                        assert!(answer.reason.starts_with("Only the person"));
                    } else {
                        assert_eq!(answer.reason, expected.to_string());
                    }
                    return Err(expected);
                }
                Output::Channel(answer.item.unwrap(), join)
            }
        })
    }

    /// The same input in a second process, as the owner types it.
    fn command(&self, p: usize, input: Input) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lalia-profile"));
        let mut args = |verb: &str, rest: &[&str]| {
            command.arg(verb).arg(&self.profiles[p].dir).args(rest);
        };
        match input {
            Input::Create(name) => args("create", &[name]),
            // Only the app does these, and it cannot run here.
            Input::Open | Input::GoOn | Input::Channel(_) => {
                unreachable!("no command for this")
            }
            Input::Join(offer) if offer.time.is_some() => {
                // The app does this one too, so this very program stands for it.
                command = Command::new(std::env::current_exe().unwrap());
                command.args(["--exact", "signed_in", "--ignored", "--nocapture"]);
                command.env("SIGNED_IN", &self.profiles[p].dir);
                command.env("SIGNED_IN_JOIN", text(&self.join(offer)));
            }
            Input::Prepare(name, offer) => args("prepare", &[name, &text(&self.join(offer))]),
            Input::Join(offer) => args("join", &[&text(&self.join(offer))]),
            Input::Admit(who, network) => {
                args("admit", &[&text(&self.profiles[who].requests[&network])]);
            }
        }
        command
    }

    fn run(&self, p: usize, input: Input) -> Result<Output, String> {
        let output = self.command(p, input).output().unwrap();
        if !output.status.success() {
            assert!(output.stdout.is_empty());
            return Err(String::from_utf8(output.stderr).unwrap().trim_end().into());
        }
        assert!(output.stderr.is_empty(), "{output:?}");
        let keys = keys(&self.profiles[p].dir);
        let line = String::from_utf8_lossy(&output.stdout);
        for secret in [keys.signing, keys.encryption]
            .into_iter()
            .chain(keys.signer)
        {
            assert!(!line.contains(&hex::encode(secret)), "printed a secret key");
        }
        Ok(match input {
            Input::Create(_) | Input::Admit(..) => Output::Join(value(&output.stdout)),
            Input::Prepare(..) => Output::Request(value(&output.stdout)),
            Input::Open | Input::GoOn | Input::Channel(_) | Input::Join(_) => {
                assert!(output.stdout.is_empty());
                Output::Closed
            }
        })
    }

    /// The first try ends after it saved the identity and before it made the
    /// database, because its port is taken.
    fn cut_off(&mut self, p: usize, input: Input) {
        let taken = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port().to_string();
        let mut command = self.command(p, input);
        let output = command.env("LALIA_V2_PORT", port).output().unwrap();
        assert!(!output.status.success(), "opened on a taken port");
        let me = &mut self.profiles[p];
        assert!(files(&me.dir).unwrap().contains_key("identity.cbor"));
        if let Input::Join(offer) = input {
            if me.saved == Saved::Prepared {
                me.saved = Saved::Joined(offer.network);
            }
            me.opened |= me.lost();
            me.beside = false;
            // Only a founder whose database was not lost opens here.
            self.give(p, Input::Open, false);
            self.close(p);
        }
    }

    /// Give one input, compare the answer and the files with the tables.
    fn give(&mut self, p: usize, input: Input, process: bool) -> bool {
        let dir = self.profiles[p].dir.clone();
        let expected = self.refusal(p, input);
        let before = files(&dir);
        let asked = self.profiles[p].asks();
        if asked && expected == Some(ApiError::DatabaseLost) {
            // All of it stays, with what only its WAL has.
            let kept = [DATABASE.to_owned(), format!("{DATABASE}-wal")];
            let kept = kept.iter().filter_map(|name| before.as_ref()?.get(name));
            self.profiles[p].remains.extend(kept.cloned());
        }
        let newer = expected == Some(ApiError::NewerProfile);
        let whole = newer.then(|| everything(&dir));
        if newer {
            // The sign-in may not go on to another folder either.
            let hex = || hex::encode([1; 32]);
            let folder = dir.to_str().unwrap().to_owned();
            let signed_in = prepare_sign_in(folder, "ada".into(), hex(), hex(), hex());
            assert_eq!(signed_in, Err(ApiError::NewerProfile));
        }
        // Only the app signs in, and never from the command line.
        let signs_in = matches!(input, Input::Join(offer) if offer.time.is_some());
        let result = if process && !signs_in {
            self.run(p, input)
        } else {
            // Typed here, so that the text below cannot hide a wrong reason.
            let result = self.call(p, input);
            assert_eq!(result.as_ref().err(), expected.as_ref());
            result.map_err(|e| e.to_string())
        };
        if let Some(whole) = whole {
            assert_eq!(everything(&dir), whole, "a newer profile was touched");
        }
        let refused = expected.is_some();
        assert_eq!(
            result.as_ref().err().cloned(),
            expected.as_ref().map(ToString::to_string)
        );
        // These open the profile before they are refused.
        let opened = matches!(input, Input::Admit(..) | Input::Channel(_))
            && matches!(
                expected,
                Some(ApiError::NoRosterSigner | ApiError::Rejected(_) | ApiError::Channel(_))
            );
        if refused && !opened {
            let after = files(&dir);
            if expected == Some(rejected(RosterError::LimitExceeded)) {
                assert_eq!(after.is_some(), before.is_some(), "touched before the name");
            }
            if expected == Some(ApiError::DatabaseLost) {
                if asked {
                    let me = &mut self.profiles[p];
                    me.trouble = None;
                    me.roster = None;
                }
                self.set_aside(p, before.unwrap(), after.unwrap());
            } else if self.profiles[p].session.is_none() {
                assert_eq!(after.unwrap_or_default(), before.unwrap_or_default());
            }
        }
        let after = files(&dir).unwrap_or_default();
        for left in &self.profiles[p].remains {
            assert!(after.values().any(|bytes| bytes == left), "deleted remains");
        }
        let Ok(output) = result else {
            if opened {
                let me = &mut self.profiles[p];
                me.roster = me.roster.or(Some(0));
                me.opened = true;
            }
            return false;
        };
        self.accepted(p, input, output);
        if process && signs_in {
            self.close(p);
        }
        true
    }

    /// A start that finds the database lost moves what is left into a folder
    /// and names it in a file. Every byte of it stays.
    fn set_aside(
        &mut self,
        p: usize,
        mut before: BTreeMap<String, Vec<u8>>,
        mut after: BTreeMap<String, Vec<u8>>,
    ) {
        let me = &mut self.profiles[p];
        for suffix in ["", "-wal", "-shm", "-journal"] {
            assert!(!after.contains_key(&format!("{DATABASE}{suffix}")));
        }
        assert_eq!(after.get("identity.cbor"), before.get("identity.cbor"));
        let mark = after.remove(LOST);
        before.remove(LOST);
        // A later start finds the folder by what the file says.
        let folder = match String::from_utf8(mark.expect("nothing says that it is lost")) {
            Ok(text) => text.replace('\n', "/"),
            Err(_) => "backup-undated/".into(),
        };
        for name in after.keys().filter(|name| !before.contains_key(*name)) {
            assert!(name.starts_with(&folder), "{name}");
        }
        let [before, after] = [before, after].map(|files| {
            let mut all: Vec<_> = files.into_values().collect();
            all.sort();
            all
        });
        assert_eq!(after, before);
        me.opened = true;
        me.beside = false;
        me.seen = true;
        // What only the WAL had is in the folder now, and not shown.
        me.posts.clear();
    }

    fn accepted(&mut self, p: usize, input: Input, output: Output) {
        if !matches!(input, Input::Prepare(..)) {
            let form = keys(&self.profiles[p].dir).form;
            assert_eq!(form, Some(STORE_FORM), "an older version could open it");
            assert!(!self.profiles[p].dir.join(LOST).exists());
            self.profiles[p].opened = true;
            self.profiles[p].beside = false;
            self.profiles[p].seen = false;
        }
        match input {
            Input::GoOn => unreachable!("it never opens a session"),
            Input::Create(_) | Input::Open => {
                let founded = self.profiles[p].saved == Saved::Nothing;
                self.profiles[p].roster = self.profiles[p].roster.or(Some(0));
                if founded {
                    self.found(p, &output);
                }
            }
            Input::Prepare(name, offer) => {
                let Output::Request(request) = &output else {
                    panic!("no request")
                };
                let me = &mut self.profiles[p];
                if me.saved == Saved::Nothing {
                    assert_eq!(request.member_name, name);
                    me.saved = Saved::Prepared;
                }
                // The keys stay the same for every network, the proof does not.
                for (&network, old) in &me.requests {
                    assert_eq!(old.member_id_hex, request.member_id_hex);
                    assert_eq!(old.member_name, request.member_name);
                    assert_eq!(old.device_id_hex, request.device_id_hex);
                    assert_eq!(old.enc_pub_hex, request.enc_pub_hex);
                    assert_eq!(
                        old.enrollment_proof_hex == request.enrollment_proof_hex,
                        network == offer.network
                    );
                }
                me.requests.insert(offer.network, request.clone());
            }
            Input::Join(offer) => {
                let me = &mut self.profiles[p];
                if me.saved == Saved::Prepared {
                    me.saved = Saved::Joined(offer.network);
                }
                me.roster = me.roster.max(Some(offer.version));
            }
            Input::Admit(who, n) => {
                let Output::Join(join) = &output else {
                    panic!("no join")
                };
                self.admitted(who, n, join);
                let me = &mut self.profiles[p];
                me.roster = Some(self.networks[n].versions.len() - 1);
            }
            Input::Channel(change) => {
                let Output::Channel(id, join) = &output else {
                    panic!("no channel")
                };
                self.changed(p, change, id, join);
            }
        }
        match output {
            Output::Session(session) => {
                self.profiles[p].session = Some(session);
                self.check_open(p);
            }
            Output::Join(join) | Output::Channel(_, join) => self.check_join(p, &join),
            Output::Request(_) | Output::Closed => {}
        }
    }

    fn found(&mut self, p: usize, output: &Output) {
        let join = match output {
            Output::Session(session) => export_join(session.session_id).unwrap(),
            Output::Join(join) => join.clone(),
            Output::Request(_) | Output::Channel(..) | Output::Closed => panic!("no network"),
        };
        self.profiles[p].saved = Saved::Founder(self.networks.len());
        let general = Channel {
            name: "General".into(),
            archived: false,
        };
        self.networks.push(Network {
            id: join.network_id_hex,
            service: join.service_signer_hex,
            general: join.default_chat_id_hex.clone(),
            versions: vec![Version {
                bytes: join.roster_cbor,
                devices: [p].into(),
                readers: [p].into(),
                channels: [(join.default_chat_id_hex, general)].into(),
            }],
        });
    }

    fn changed(&mut self, p: usize, change: Change, id: &String, join: &Join) {
        let (known, now) = self.change(p, change).unwrap();
        if let Some(known) = known {
            assert_eq!(known, *id);
        }
        if let Change::Create { action, .. } = change {
            self.made.insert((p, action.to_owned()), id.clone());
        }
        let n = self.network(p);
        let versions = &mut self.networks[n].versions;
        let last = versions.last().unwrap();
        if last.channels.get(id) == Some(&now) {
            assert_eq!(join.roster_cbor, last.bytes, "changed twice");
        } else {
            assert_ne!(join.roster_cbor, last.bytes);
            if !last.channels.contains_key(id) {
                let body = body(&join.roster_cbor);
                let active = body.members.iter().filter(|m| m.active);
                let mut active: Vec<_> = active.map(|m| m.member_id).collect();
                let is_new = |a: &&AudienceRecord| hex::encode(a.audience_id.as_bytes()) == *id;
                let made = body.audiences.iter().find(is_new).unwrap();
                let mut members = made.members.clone();
                active.sort();
                members.sort();
                assert_eq!(members, active, "a new channel is for every member");
            }
            let mut channels = last.channels.clone();
            channels.insert(id.clone(), now);
            let next = Version {
                bytes: join.roster_cbor.clone(),
                devices: last.devices.clone(),
                readers: last.readers.clone(),
                channels,
            };
            versions.push(next);
        }
        self.profiles[p].roster = Some(versions.len() - 1);
    }

    fn admitted(&mut self, who: usize, n: usize, join: &Join) {
        let network = &mut self.networks[n];
        let last = network.versions.last().unwrap();
        if last.devices.contains(&who) && last.readers.contains(&who) {
            assert_eq!(join.roster_cbor, last.bytes, "admitted twice");
            return;
        }
        assert_ne!(join.roster_cbor, last.bytes);
        let mut next = Version {
            bytes: join.roster_cbor.clone(),
            devices: last.devices.clone(),
            readers: last.readers.clone(),
            channels: last.channels.clone(),
        };
        next.devices.insert(who);
        next.readers.insert(who);
        network.versions.push(next);
    }

    fn network(&self, p: usize) -> usize {
        match self.profiles[p].saved {
            Saved::Founder(n) | Saved::Joined(n) => n,
            Saved::Prepared | Saved::Nothing => panic!("not in a network"),
        }
    }

    fn check_join(&self, p: usize, join: &Join) {
        let network = &self.networks[self.network(p)];
        let version = &network.versions[self.profiles[p].roster.unwrap()];
        assert_eq!(join.network_id_hex, network.id);
        assert_eq!(join.service_signer_hex, network.service);
        assert_eq!(join.roster_cbor, version.bytes, "not the stored bytes");
        assert_eq!(join.default_chat_id_hex, self.default_chat(p));
    }

    fn default_chat(&self, p: usize) -> &str {
        let network = &self.networks[self.network(p)];
        let version = &network.versions[self.profiles[p].roster.unwrap()];
        if version.readers.contains(&p) {
            &network.general
        } else {
            let mut others = version.channels.keys().filter(|&id| *id != network.general);
            others.next().map_or("", String::as_str)
        }
    }

    fn check_open(&self, p: usize) {
        let me = &self.profiles[p];
        let session = me.session.as_ref().unwrap();
        assert_eq!(session.default_chat_id_hex, self.default_chat(p));
        for request in me.requests.values() {
            assert_eq!(session.member_id_hex, request.member_id_hex);
            assert_eq!(session.device_id_hex, request.device_id_hex);
        }
        self.check_join(p, &export_join(session.session_id).unwrap());
    }

    fn close(&mut self, p: usize) {
        if let Some(session) = self.profiles[p].session.take() {
            close_session(session.session_id).unwrap();
        }
    }

    /// The database as it is while Lalia is closed.
    fn stored(&mut self, p: usize) -> Store {
        self.close(p);
        let me = &self.profiles[p];
        Store {
            bytes: std::fs::read(me.dir.join(DATABASE)).unwrap(),
            roster: me.roster.unwrap(),
            posts: me.posts.clone(),
        }
    }

    /// Lose the store of a profile. With `first`, a crash came before it had
    /// a roster for the first time.
    fn stop(&mut self, p: usize, at: Stop, first: bool) {
        self.close(p);
        if matches!(at, Stop::NoRoster) && !first {
            // The file is there, and the identity knows that it had a roster.
            let saved = std::fs::read(self.profiles[p].dir.join(DATABASE)).unwrap();
            stop(&self.profiles[p].dir, at);
            self.profiles[p].trouble = Some((Trouble::NoRoster, saved));
            return;
        }
        stop(&self.profiles[p].dir, at);
        if first {
            unmark(&self.profiles[p].dir);
            self.profiles[p].opened = false;
        }
        self.profiles[p].roster = None;
        self.profiles[p].posts.clear();
    }

    /// The database is lost, but not this file of it.
    fn leave_beside(&mut self, p: usize, suffix: &str) {
        let me = &mut self.profiles[p];
        me.beside = true;
        let left = format!("remains {}", me.remains.len()).into_bytes();
        std::fs::write(me.dir.join(format!("{DATABASE}{suffix}")), &left).unwrap();
        me.remains.push(left);
    }

    /// The device loses power after the person wrote something, and then its
    /// database. The real WAL stays. Gives the file that is lost, without and
    /// with that WAL.
    fn crash(&mut self, p: usize, at: Stop, first: bool) -> [Store; 2] {
        let moved = self.stored(p);
        let database = self.profiles[p].dir.join(DATABASE);
        assert!(self.give(p, Input::Open, false));
        self.check_posts(p);
        let me = &mut self.profiles[p];
        let session = me.session.as_ref().unwrap();
        let (id, chat) = (session.session_id, session.default_chat_id_hex.clone());
        if !chat.is_empty() {
            App::open(id).next().unwrap();
            let said = format!("before crash {} of {p}", me.remains.len());
            let answer = do_send_post(
                id,
                chat.clone(),
                said.clone(),
                said.clone(),
                said.clone(),
                None,
                vec![],
            )
            .unwrap();
            assert_eq!(answer.refusal, None, "{}", answer.reason);
            me.posts.push((chat, said));
        }
        let wal = me.dir.join(format!("{DATABASE}-wal"));
        let left = std::fs::read(&wal).unwrap();
        // In the middle of a checkpoint the file would need its WAL.
        assert_eq!(std::fs::read(&database).unwrap(), moved.bytes);
        let whole = Store {
            posts: me.posts.clone(),
            ..moved.clone()
        };
        // Without the mark only a WAL tells that there was a database.
        self.stop(p, at, first && !left.is_empty());
        let me = &mut self.profiles[p];
        if !left.is_empty() {
            std::fs::write(wal, &left).unwrap();
            me.remains.push(left);
            me.beside = true;
        }
        [moved, whole]
    }

    /// The person puts a database back, or before that starts Lalia, which
    /// then finds the loss.
    fn put_back(&mut self, p: usize, store: Store, with_wal: bool, started: bool) {
        if started {
            assert!(!self.give(p, Input::Open, false));
        }
        let me = &mut self.profiles[p];
        me.trouble = None;
        std::fs::write(me.dir.join(DATABASE), &store.bytes).unwrap();
        if me.seen && matches!(me.saved, Saved::Joined(_)) {
            me.remains.push(store.bytes);
            me.posts.clear();
            self.join_again(p);
            return;
        }
        me.roster = Some(store.roster);
        if with_wal {
            me.remains.pop();
            me.beside = false;
        }
        me.posts = store.posts;
        assert!(self.give(p, Input::Open, false));
        self.check_posts(p);
        self.close(p);
        // A founder must not go on from an older roster. Today nothing but
        // the newest one keeps it from that.
        if let Saved::Founder(n) = self.profiles[p].saved {
            assert!(self.give(p, Input::Join(self.newest(n)), false));
            self.close(p);
        }
    }

    /// What somebody put back after a start had found the loss does not open.
    /// Only a join makes a database that does. This one stops before it
    /// removes the mark, and nobody can tell its database from a copy, so the
    /// person joins once more. The folder then holds two databases.
    fn join_again(&mut self, p: usize) {
        assert!(!self.give(p, Input::Open, false), "a copy was trusted");
        let mark = self.profiles[p].dir.join(LOST);
        let saved = std::fs::read(&mark).unwrap();
        let join = Input::Join(self.newest(self.network(p)));
        if self.refusal(p, join).is_some() {
            return;
        }
        assert!(self.give(p, join, false));
        self.close(p);
        std::fs::write(mark, saved).unwrap();
        let me = &mut self.profiles[p];
        me.remains
            .push(std::fs::read(me.dir.join(DATABASE)).unwrap());
        me.roster = None;
        assert!(!self.give(p, Input::Open, false), "an old mark was ignored");
        assert!(self.give(p, join, false));
        self.close(p);
        assert!(self.give(p, Input::Open, false));
        self.close(p);
    }

    /// The chat shows what the database had, no more and no less.
    fn check_posts(&self, p: usize) {
        let me = &self.profiles[p];
        let session = me.session.as_ref().unwrap();
        let chat = &session.default_chat_id_hex;
        if chat.is_empty() {
            return;
        }
        let window = WindowRequestDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Chat,
            item: None,
            at: None,
            limit: 50,
        };
        show_windows(session.session_id, 1, vec![window], vec![]).unwrap();
        let mut frames = App::open(session.session_id);
        let shown = loop {
            let frame = frames.next().unwrap();
            if let Some(window) = frame
                .windows
                .iter()
                .find(|w| w.status.state == StateDto::Ready)
            {
                let texts = rows(window).iter();
                let texts = texts.map(|r| r.body.chat.as_ref().unwrap().text.clone());
                break texts.collect::<BTreeSet<_>>();
            }
        };
        let written = me.posts.iter().filter(|(c, _)| c == chat);
        assert_eq!(shown, written.map(|(_, text)| text.clone()).collect());
    }

    fn trouble(&mut self, p: usize, kind: Trouble) -> bool {
        let me = &mut self.profiles[p];
        let identity = me.dir.join("identity.cbor");
        let old = me.dir.join("join_identity.cbor");
        let possible = match kind {
            Trouble::Damaged | Trouble::Newer | Trouble::HigherForm => me.saved != Saved::Nothing,
            Trouble::Unconverted if me.saved == Saved::Prepared && me.trouble.is_none() => {
                // Without a database there is nothing to convert.
                rewrite(&me.dir, |keys| keys.form = None);
                false
            }
            Trouble::Old => me.dir.exists(),
            // Also if only the remains of the database are left.
            Trouble::IdentityLost => files(&me.dir)
                .is_some_and(|f| f.keys().any(|n| n.starts_with(DATABASE) || n == LOST)),
            Trouble::Roster
            | Trouble::KeyBook
            | Trouble::NoDatabase
            | Trouble::NoRoster
            | Trouble::NoMode
            | Trouble::WrongForm
            | Trouble::Unconverted
            | Trouble::HalfConverted => me.roster.is_some(),
        };
        if me.session.is_some() || me.trouble.is_some() || !possible {
            return false;
        }
        let database = me.dir.join(DATABASE);
        let saved = match kind {
            Trouble::Roster
            | Trouble::KeyBook
            | Trouble::NoDatabase
            | Trouble::NoRoster
            | Trouble::NoMode
            | Trouble::WrongForm
            | Trouble::HalfConverted => std::fs::read(&database).unwrap(),
            Trouble::Damaged
            | Trouble::Newer
            | Trouble::HigherForm
            | Trouble::Unconverted
            | Trouble::Old
            | Trouble::IdentityLost => std::fs::read(&identity).unwrap_or_default(),
        };
        // The damage stays in the WAL, so that a changed WAL shows too.
        let spoil = |sql| {
            let db = rusqlite::Connection::open(&database).unwrap();
            let keep = rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE;
            db.set_db_config(keep, true).unwrap();
            assert_eq!(db.execute(sql, []).unwrap(), 1);
        };
        match kind {
            Trouble::Damaged => {
                let mut bytes = saved.clone();
                bytes[saved.len() / 2] ^= 1;
                std::fs::write(identity, bytes).unwrap();
            }
            Trouble::Newer => {
                // Damaged as well: it goes on after its end, or has two names.
                for (keys, more) in [(1, &[0][..]), (2, &[3, 0x61, b'x'])] {
                    std::fs::write(&identity, newer(&saved, keys, more)).unwrap();
                    let before = everything(&me.dir);
                    let dir = me.dir.to_str().unwrap().to_owned();
                    let opened = open_local_session(dir, true).map(|s| s.session_id);
                    assert_eq!(opened, Err(ApiError::InvalidIdentity), "{more:?}");
                    assert_eq!(everything(&me.dir), before);
                }
                std::fs::write(identity, newer(&saved, 1, &[])).unwrap();
            }
            Trouble::HigherForm => rewrite(&me.dir, |keys| keys.form = Some(STORE_FORM + 1)),
            Trouble::Unconverted => rewrite(&me.dir, |keys| keys.form = None),
            Trouble::HalfConverted | Trouble::WrongForm => {
                let db = rusqlite::Connection::open(&database).unwrap();
                db.pragma_update(None, "user_version", 0).unwrap();
                if kind == Trouble::HalfConverted {
                    std::fs::write(me.dir.join("lalia.new"), b"new").unwrap();
                }
            }
            Trouble::Old => std::fs::write(old, b"old").unwrap(),
            Trouble::IdentityLost => std::fs::remove_file(identity).unwrap(),
            Trouble::Roster => spoil("UPDATE meta SET v=x'ff' WHERE k='latest_roster_env'"),
            Trouble::KeyBook => spoil("REPLACE INTO sender_keys_store VALUES (1, x'ff')"),
            Trouble::NoDatabase => std::fs::write(&database, [0x5a; 8192]).unwrap(),
            Trouble::NoRoster => spoil("DELETE FROM meta WHERE k='latest_roster_env'"),
            Trouble::NoMode => spoil("DELETE FROM meta WHERE k='store_mode'"),
        }
        me.trouble = Some((kind, saved));
        true
    }

    fn repair(&mut self, p: usize) {
        let me = &mut self.profiles[p];
        match me.trouble.take() {
            None => {}
            Some((Trouble::Old, _)) => {
                std::fs::remove_file(me.dir.join("join_identity.cbor")).unwrap();
            }
            Some((
                Trouble::Damaged
                | Trouble::Newer
                | Trouble::HigherForm
                | Trouble::Unconverted
                | Trouble::IdentityLost,
                saved,
            )) => {
                std::fs::write(me.dir.join("identity.cbor"), saved).unwrap();
            }
            Some((
                Trouble::Roster
                | Trouble::KeyBook
                | Trouble::NoDatabase
                | Trouble::NoRoster
                | Trouble::NoMode
                | Trouble::WrongForm
                | Trouble::HalfConverted,
                saved,
            )) => {
                std::fs::remove_file(me.dir.join("lalia.new")).ok();
                std::fs::write(me.dir.join(DATABASE), saved).unwrap();
                for suffix in ["-wal", "-shm"] {
                    let left = me.dir.join(format!("{DATABASE}{suffix}"));
                    if left.exists() {
                        std::fs::remove_file(left).unwrap();
                    }
                }
            }
        }
    }

    /// There is no command for this yet, so sign it here and offer it to the
    /// founder's own profile. False if there is nothing to do.
    fn people(&mut self, p: usize, change: People) -> bool {
        let me = &self.profiles[p];
        let (Saved::Founder(n), Some(_), None, None) =
            (me.saved, me.roster, &me.session, &me.trouble)
        else {
            return false;
        };
        let network = &self.networks[n];
        let last = network.versions.last().unwrap();
        let body = body(&last.bytes);
        let founder = body.members[0].member_id;
        let bytes = |hex: &str| -> [u8; 32] { hex::decode(hex).unwrap().try_into().unwrap() };
        let mut readers = last.readers.clone();
        let requests = match change {
            People::TakeAccess => {
                if readers.len() == 1 {
                    return false;
                }
                readers = [p].into();
                vec![TypedRosterRequest::SetChannelMembers {
                    audience_id: AudienceId::from_bytes(bytes(&network.general)),
                    members: vec![founder],
                }]
            }
            People::SecondAdmin => {
                let Some(&who) = last.devices.iter().find(|&&who| who != p) else {
                    return false;
                };
                let id = bytes(&self.profiles[who].requests[&n].member_id_hex);
                let member_id = MemberId::from_bytes(id);
                let role = Role::Admin;
                if body
                    .members
                    .iter()
                    .any(|m| (m.member_id, m.role) == (member_id, role))
                {
                    return false;
                }
                vec![TypedRosterRequest::SetRole { member_id, role }]
            }
            People::ComeAndGo => {
                let member_id = MemberId::from_bytes([0xee; 32]);
                if body.members.iter().any(|m| m.member_id == member_id) {
                    return false;
                }
                let display_name = Some("gone".into());
                vec![
                    TypedRosterRequest::AddMember {
                        member_id,
                        display_name,
                    },
                    TypedRosterRequest::RemoveMember { member_id },
                ]
            }
        };
        let next = requests.into_iter().fold(body, |body, request| {
            propose_roster_request(&body, RosterActor::Member(founder), request).unwrap()
        });
        let signer = SigningKey::from_bytes(&keys(&me.dir).signer.unwrap());
        let next = Version {
            bytes: sign_roster(&signer, &next).unwrap().as_bytes().to_vec(),
            devices: last.devices.clone(),
            readers,
            channels: last.channels.clone(),
        };
        self.networks[n].versions.push(next);
        let offer = self.newest(n);
        assert!(self.give(p, Input::Join(offer), false));
        self.close(p);
        true
    }

    fn newest(&self, network: usize) -> Offer {
        Offer {
            network,
            version: self.networks[network].versions.len() - 1,
            form: Form::Good,
            time: Some(SERVICE_TIME),
        }
    }

    /// The step that brings this device closer to a session, and where.
    fn next(&self, p: usize) -> Option<(usize, Input<'static>)> {
        let me = &self.profiles[p];
        if self.networks.is_empty() {
            return Some((p, Input::Create("first")));
        }
        if me.asks() && !matches!(me.saved, Saved::Founder(_)) {
            return Some((p, Input::GoOn));
        }
        Some(match me.saved {
            Saved::Nothing => (
                p,
                Input::Prepare("next", self.newest(self.networks.len() - 1)),
            ),
            Saved::Founder(n) if me.lost() => (p, Input::Join(self.newest(n))),
            Saved::Founder(_) => (p, Input::Open),
            Saved::Joined(_) if me.roster.is_some() => (p, Input::Open),
            Saved::Prepared | Saved::Joined(_) => {
                let (&n, _) = me.requests.first_key_value()?;
                if self.networks[n].versions.last()?.devices.contains(&p) {
                    (p, Input::Join(self.newest(n)))
                } else {
                    (self.founder(n), Input::Admit(p, n))
                }
            }
        })
    }

    fn founder(&self, network: usize) -> usize {
        (0..PROFILES)
            .find(|&p| self.profiles[p].saved == Saved::Founder(network))
            .unwrap()
    }

    /// From here no input may be refused.
    fn settle(&mut self) {
        for p in 0..PROFILES {
            self.close(p);
            self.repair(p);
        }
        if self.networks.is_empty() {
            assert!(self.give(0, Input::Create("first"), true));
        }
        // First every founder, since only they can admit the others.
        for p in 0..PROFILES {
            if matches!(self.profiles[p].saved, Saved::Founder(_))
                && let Some((at, join @ Input::Join(_))) = self.next(p)
            {
                assert!(self.give(at, join, true));
            }
        }
        for p in 0..PROFILES {
            let (n, roster) = match self.profiles[p].saved {
                Saved::Founder(_) => continue,
                Saved::Joined(n) => (n, self.profiles[p].roster),
                Saved::Prepared | Saved::Nothing => (0, None),
            };
            if roster.is_none() {
                let first = Offer {
                    version: 0,
                    ..self.newest(n)
                };
                assert!(self.give(p, Input::Prepare("late", first), true));
                assert!(self.give(self.founder(n), Input::Admit(p, n), true));
                assert!(self.give(p, Input::Join(self.newest(n)), true));
            }
        }
        for p in 0..PROFILES {
            assert!(self.give(p, Input::Open, false));
            self.check_posts(p);
        }
        for p in 0..PROFILES {
            if let Saved::Joined(n) = self.profiles[p].saved {
                self.chat(p, self.founder(n));
            }
        }
        for p in 0..PROFILES {
            self.close(p);
        }
    }

    /// Both can write, and the other sees it. A device without access to
    /// General first gets it while its session is open.
    fn chat(&mut self, joiner: usize, founder: usize) {
        let session = |p: usize| self.profiles[p].session.as_ref().unwrap().session_id;
        let (a, b) = (session(joiner), session(founder));
        let n = self.network(joiner);
        let general = self.networks[n].general.clone();
        connect_sessions(a, b).unwrap();
        if !self.networks[n]
            .versions
            .last()
            .unwrap()
            .readers
            .contains(&joiner)
        {
            let first = Offer {
                version: 0,
                ..self.newest(n)
            };
            // The profile is open, so take the request it gave before.
            assert_eq!(
                self.refusal(joiner, Input::Prepare("", first)),
                Some(ApiError::ProfileInUse)
            );
            let request = self.profiles[joiner].requests[&n].clone();
            let join = admit_member_device(b, request).unwrap();
            self.admitted(joiner, n, &join);
        }
        let newest = self.networks[n].versions.last().unwrap();
        let channels = &newest.channels;
        // The founder reads General already. The joiner may have to wait. What
        // it shows can look right before that, from a roster older than one
        // that took General away and is still on its way.
        let [mut at_a, mut at_b] = [a, b].map(|id| {
            let mut frames = App::open(id);
            loop {
                let view = frames.next().unwrap().channels;
                assert_eq!(view.can_manage_channels, id == b);
                assert_eq!(view.can_rename_channels, id == b);
                let reads = view.default_chat_id_hex == general;
                let listed: BTreeMap<_, _> = view
                    .channels
                    .into_iter()
                    .filter(|c| c.kind == "channel")
                    .map(|c| {
                        let (name, archived) = (c.name, c.archived);
                        (c.id_hex, Channel { name, archived })
                    })
                    .collect();
                let current = export_join(id).unwrap().roster_cbor == newest.bytes;
                if current && reads && listed == *channels {
                    break frames;
                }
            }
        });
        let chats: Vec<_> = channels.keys().collect();
        let windows: Vec<_> = chats
            .iter()
            .map(|&chat| WindowRequestDto {
                chat_id_hex: chat.clone(),
                feature: FeatureDto::Chat,
                item: None,
                limit: 50,
                at: None,
            })
            .collect();
        for id in [a, b] {
            // `check_posts` has sent number 1, and the app ignores a number again.
            show_windows(id, 2, windows.clone(), vec![]).unwrap();
        }
        // Also in an archived one: whoever writes there may not know it yet.
        for chat in chats {
            for (from, frames) in [(a, &mut at_b), (b, &mut at_a)] {
                let said = format!("from {from} in {chat}");
                let answer = do_send_post(
                    from,
                    chat.clone(),
                    said.clone(),
                    said.clone(),
                    said.clone(),
                    None,
                    Vec::new(),
                )
                .unwrap();
                assert_eq!(answer.refusal, None, "{}", answer.reason);
                loop {
                    let frame = frames.next().unwrap();
                    let mut rows = frame.windows.iter().flat_map(rows);
                    if let Some(row) = rows.find(|r| r.body.chat.as_ref().unwrap().text == said) {
                        // Only the message of another member counts as unread.
                        assert_eq!(row.unread > 0, !row.mine, "{row:?}");
                        break;
                    }
                }
            }
        }
    }
}

fn pick(tc: &TestCase, len: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(len - 1))
}

#[test]
fn every_history_can_still_join() {
    Hegel::new(history)
        .settings(Settings::new().test_cases(150).show_statistics(true))
        .run();
}

/// Only what is left beside its place tells that there was a database, and a
/// join moves that away. If it is cut off then, the mark has to tell of the
/// loss, so it comes before the new database. The histories above draw this too,
/// but not each time.
#[test]
fn a_join_that_is_cut_off_still_tells_of_the_loss_that_it_found() {
    let mut w = World::new();
    assert!(w.give(0, Input::Create("first"), false));
    while w.profiles[1].roster.is_none() {
        let (p, input) = w.next(1).unwrap();
        w.close(p);
        assert!(w.give(p, input, false));
    }
    w.stop(1, Stop::NoFile, true);
    w.leave_beside(1, "-wal");
    let (p, join) = w.next(1).unwrap();
    assert!(p == 1 && matches!(join, Input::Join(_)));
    assert_eq!(w.refusal(1, join), None);
    let me = &w.profiles[1];
    assert!(me.beside && !me.opened, "something else tells of the loss");
    // The start after it is told of the loss.
    w.cut_off(1, join);
    w.settle();
}

fn history(tc: TestCase) {
    let mut w = World::new();
    let mut joins = None;
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(40)) {
        let mut p = pick(&tc, PROFILES);
        let at = [
            None,
            Some(Stop::NoFile),
            Some(Stop::EmptyFile),
            Some(Stop::NoRoster),
        ][pick(&tc, 4)];
        let process = tc.draw(gs::booleans());
        // 128 bytes are the limit, whatever they spell.
        let name = [("ann", ""), ("", ""), ("é", ""), ("é", "x")][pick(&tc, 4)];
        let name = name.0.repeat(if name.0 == "é" { 64 } else { 1 }) + name.1;
        let requests: Vec<_> = (0..PROFILES)
            .flat_map(|who| w.profiles[who].requests.keys().map(move |&n| (who, n)))
            .collect();
        let offer = (!w.networks.is_empty()).then(|| {
            let network = pick(&tc, w.networks.len());
            // Usually the newest, since only that one can list a new device.
            let newest = w.newest(network);
            let me = &w.profiles[p];
            // A founder that lost its store would go on from an older roster.
            let lost = me.saved == Saved::Founder(network) && me.roster.is_none();
            let back = pick(&tc, 3);
            Offer {
                version: newest.version.saturating_sub(if lost { 0 } else { back }),
                form: [
                    Form::Good,
                    Form::Good,
                    Form::Good,
                    Form::Good,
                    Form::Forged,
                    Form::Cut,
                ][pick(&tc, 6)],
                time: newest.time.filter(|_| pick(&tc, 4) > 0),
                ..newest
            }
        });
        // Half of the time do what the owner would do next for this device.
        // Random inputs alone seldom get as far as a join.
        let next = tc.draw(gs::booleans()).then(|| w.next(p)).flatten();
        // Only what is left tells of this loss, and a join is the first to
        // see it. Cut off, it has to leave the mark in place of that.
        let first_sight = joins.take();
        let next = first_sight.map_or(next, |p| w.next(p));
        // The founder mostly, as only that device may change channels.
        let changer = match w.networks.len() {
            0 => p,
            n if pick(&tc, 4) > 0 => w.founder(pick(&tc, n)),
            _ => p,
        };
        let good = [
            ("one", 1),
            ("#1 @home", 1),
            ("GENERAL ", 1),
            ("Native-1", 1),
            ("é", 200),
        ];
        let bad = [
            ("é", 201),
            (" ", 1),
            ("a\nb", 1),
            ("a\tb", 1),
            ("a\u{7f}", 1),
            ("a\u{202e}b", 1),
        ];
        let mut names = good.map(|(name, times)| name.repeat(times)).to_vec();
        let ids = ["00".repeat(32)];
        let mut present = None;
        if let Saved::Founder(n) | Saved::Joined(n) = w.profiles[changer].saved {
            let network = &w.networks[n];
            // Mostly one that is there, by the name that the person sees.
            let channels = &network.versions.last().unwrap().channels;
            if !channels.is_empty() && pick(&tc, 6) > 0 {
                let (id, channel) = channels.iter().nth(pick(&tc, channels.len())).unwrap();
                present = Some((id.clone(), channel.clone()));
            }
            names.extend(channels.values().map(|c| c.name.clone()));
        }
        let other = &ids[pick(&tc, ids.len())];
        let id = present.as_ref().map_or(other, |(id, _)| id);
        let [mut from, mut to] = [(); 2].map(|()| &names[pick(&tc, names.len())]);
        // Otherwise the person may not have seen the newest name.
        if let Some((_, channel)) = &present
            && tc.draw(gs::booleans())
        {
            from = &channel.name;
        }
        let (unit, times) = bad[pick(&tc, bad.len())];
        let bad = unit.repeat(times);
        if pick(&tc, 6) == 0 {
            to = &bad;
        }
        let change = match (pick(&tc, 6), &present) {
            (0, _) | (1..=3, None) => Change::Create {
                action: ["a1", "a2", "a3"][pick(&tc, 3)],
                name: to,
            },
            (1..=3, Some(_)) | (4, None) => Change::Rename { id, from, to },
            _ => Change::Archive {
                id,
                // Mostly a change, seldom what it is already.
                on: match &present {
                    Some((_, channel)) if pick(&tc, 4) > 0 => !channel.archived,
                    _ => tc.draw(gs::booleans()),
                },
            },
        };
        let input = match (pick(&tc, 22), offer) {
            _ if let Some((at, input)) = next => {
                p = at;
                w.close(p);
                input
            }
            (12..=17, Some(_)) if w.profiles[changer].roster.is_some() => {
                p = changer;
                w.close(p);
                Input::Channel(change)
            }
            (0, _) => Input::Create(&name),
            (1, _) => Input::Open,
            (2..=4, Some(offer)) => Input::Prepare(&name, offer),
            (5 | 6, _) if !requests.is_empty() => {
                let (who, n) = requests[pick(&tc, requests.len())];
                Input::Admit(who, n)
            }
            (7 | 8, Some(offer)) => Input::Join(offer),
            (9, _) => {
                w.close(p);
                if w.profiles[p].roster.is_some() && w.profiles[p].trouble.is_none() {
                    tc.event("copied");
                    w.profiles[p].copy = Some(w.stored(p));
                }
                continue;
            }
            (10, _) => {
                let kind = [
                    Trouble::Damaged,
                    Trouble::Newer,
                    Trouble::Old,
                    Trouble::IdentityLost,
                    Trouble::Roster,
                    Trouble::KeyBook,
                    Trouble::HigherForm,
                    Trouble::Unconverted,
                    Trouble::HalfConverted,
                    Trouble::NoDatabase,
                    Trouble::NoRoster,
                    Trouble::NoMode,
                    Trouble::WrongForm,
                ][pick(&tc, 13)];
                w.close(p);
                if w.trouble(p, kind) {
                    tc.event(format!("{kind:?}"));
                } else {
                    w.repair(p);
                }
                continue;
            }
            (18.., _) if at.is_none() => {
                let kinds = [
                    Trouble::Roster,
                    Trouble::KeyBook,
                    Trouble::NoDatabase,
                    Trouble::NoRoster,
                    Trouble::NoMode,
                    Trouble::WrongForm,
                ];
                let kind = kinds[pick(&tc, 6)];
                w.close(p);
                if w.trouble(p, kind) {
                    tc.event(format!("{kind:?}, {:?}", w.profiles[p].saved));
                }
                continue;
            }
            // Often, because a lost database has many forms.
            (18.., _) => {
                let me = &w.profiles[p];
                if let Some(at) = at
                    && me.roster.is_some()
                    && me.trouble.is_none()
                {
                    tc.event(format!("lost, {:?}, {at:?}", me.saved));
                    let beside = !matches!(at, Stop::NoRoster) && tc.draw(gs::booleans());
                    // As a profile from before the mark: only the remains tell.
                    let first = beside && pick(&tc, 3) > 0;
                    let crash = beside && tc.draw(gs::booleans());
                    let [moved, whole] = if crash {
                        let left = w.crash(p, at, first);
                        let marked = w.profiles[p].opened;
                        tc.event(format!("crash, {at:?}, marked {marked}"));
                        left
                    } else {
                        let moved = w.stored(p);
                        w.stop(p, at, first);
                        [moved.clone(), moved]
                    };
                    if beside && !crash {
                        tc.event(format!("remains, {at:?}, marked {}", !first));
                        // Mostly the WAL. Only that one tells of a database if an
                        // empty one is still there.
                        let suffixes = ["-wal", "-wal", "-wal", "-shm", "-journal"];
                        let kinds = if first && matches!(at, Stop::EmptyFile) {
                            3
                        } else {
                            5
                        };
                        let suffix = suffixes[pick(&tc, kinds)];
                        w.leave_beside(p, suffix);
                    }
                    // Otherwise the person may put a database back.
                    if first && pick(&tc, 3) > 0 {
                        joins = Some(p);
                        continue;
                    }
                    let me = &w.profiles[p];
                    let (store, with_wal) = match pick(&tc, 6) {
                        0 | 1 => (me.copy.clone().unwrap_or(moved), false),
                        2 => (moved, false),
                        3 | 4 if crash => (whole, me.beside),
                        _ => continue,
                    };
                    // A WAL that is not its own would make the database unreadable.
                    let started = !with_wal && (me.beside || tc.draw(gs::booleans()));
                    let older = store.roster < w.newest(w.network(p)).version;
                    let seen = me.seen || started;
                    tc.event(format!(
                        "put back, {:?}, crash {crash}, with its WAL {with_wal}, older {older}, seen {seen}",
                        w.profiles[p].saved
                    ));
                    w.put_back(p, store, with_wal, started);
                }
                continue;
            }
            (11, Some(offer)) => {
                let founder = w.founder(offer.network);
                w.close(founder);
                let change =
                    [People::TakeAccess, People::SecondAdmin, People::ComeAndGo][pick(&tc, 3)];
                if w.people(founder, change) {
                    tc.event(format!("{change:?}"));
                }
                continue;
            }
            _ => continue,
        };
        let mark = w.profiles[p].dir.join(LOST);
        if mark.exists() && pick(&tc, 3) == 0 {
            tc.event("damaged mark");
            std::fs::write(mark, b"\xff").unwrap();
        }
        let process = process && !matches!(input, Input::Open | Input::GoOn | Input::Channel(_));
        let mut input = input;
        if let Input::Join(offer) = &mut input
            && process
            && first_sight.is_none()
        {
            // Whoever types the command has no answer of the service. Those
            // that must get through are the app's.
            offer.time = None;
        }
        let before = w.profiles[p].saved;
        let label = input.verb();
        let refusal = w.refusal(p, input);
        let had_roster = w.profiles[p].roster.is_some();
        // On a lost database, a join saves the mark before anything else.
        let marked = w.profiles[p].opened || w.profiles[p].lost();
        match &refusal {
            Some(reason) => tc.event(format!("{label}, {before:?}, {}", kind(reason))),
            None => tc.event(format!(
                "{label}, {before:?}, accepted, roster {had_roster}"
            )),
        }
        if refusal.is_none()
            && !had_roster
            && matches!(input, Input::Create(_) | Input::Join(_))
            && (first_sight.is_some() || pick(&tc, if w.profiles[p].lost() { 2 } else { 3 }) == 0)
        {
            tc.event(format!("{label} cut off, lost {}", w.profiles[p].lost()));
            w.cut_off(p, input);
        }
        let accepted = w.give(p, input, process);
        // Only the first commit can be cut off with nothing in the store.
        if let Some(at) = at
            && accepted
            && !had_roster
            && matches!(input, Input::Create(_) | Input::Join(_))
        {
            tc.event(format!("{label} stopped, {at:?}"));
            w.stop(p, at, !marked);
        }
    }
    w.settle();
}

/// The variant without its data, which differs in every run.
fn kind(reason: &ApiError) -> String {
    let text = if let ApiError::Rejected(why) = reason {
        format!("{why:?}")
    } else if let ApiError::Channel(why) = reason {
        format!("{why:?}")
    } else {
        format!("{reason:?}")
    };
    text.split('(').next().unwrap_or_default().to_owned()
}

/// Not a test: the process that a history cuts off while the app joins.
#[test]
#[ignore = "started by the histories"]
fn signed_in() {
    let dir = std::env::var("SIGNED_IN").unwrap();
    let join = value(std::env::var("SIGNED_IN_JOIN").unwrap().as_bytes());
    let joined = open_signed_in_session(dir, join, Some(SERVICE_TIME), true).unwrap();
    close_session(joined.session_id).unwrap();
}

/// `tool/hook_check.py` refuses a program that holds this mark, because the hooks
/// for tests can end the app. This program holds the hooks too.
#[test]
fn a_build_with_the_hooks_for_tests_has_the_mark() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../core/src/fault.rs");
    let source = std::fs::read_to_string(source).unwrap();
    let (_, rest) = source.split_once("const TEST_SUPPORT: &str = \"").unwrap();
    let (mark, _) = rest.split_once('"').unwrap();
    let program = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let mark = mark.as_bytes();
    assert!(program.windows(mark.len()).any(|part| part == mark));
}
