//! Ways into a profile, checked against the tables "Opening a profile" and
//! "Joining stopped after" in the 3h design. A command either runs in the
//! real `lalia-profile` process or calls the function behind it. Sessions
//! stay offline until the end, where every profile must join and chat.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use hegel::{TestCase, generators as gs};
use lalia_api::api::*;
use lalia_node::roster::RosterError;
use lalia_node::sync::profile::{Member, Reach, Writer};
use lalia_node::{
    AudienceId, DeviceId, MemberId, NetworkId, RosterActor, RosterBody, SignedEnvelope, SigningKey,
    TypedRosterRequest, X25519Secret, decode_cbor, encode_cbor, propose_roster_request,
    sign_roster,
};
use minicbor::{Decode, Encode, bytes::ByteVec};

const PROFILES: usize = 3;
const DATABASE: &str = "lalia.sqlite3";
const LOCK: &str = "lalia.sqlite3.writer";

/// The saved keys, read only to prepare states that the API cannot leave.
#[derive(Decode)]
#[cbor(map)]
struct Keys {
    #[n(0)]
    signing: [u8; 32],
    #[n(1)]
    encryption: [u8; 32],
    #[n(4)]
    binding: Option<Binding>,
    #[n(5)]
    signer: Option<[u8; 32]>,
}

#[derive(Decode)]
#[cbor(map)]
struct Binding {
    #[n(0)]
    network: NetworkId,
    #[n(1)]
    service: DeviceId,
}

/// What a crash right after saving the identity leaves of the store.
#[derive(Clone, Copy, Debug)]
enum Stop {
    NoFile,
    EmptyFile,
    NoRoster,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Trouble {
    Damaged,
    Old,
    IdentityLost,
}

/// One roster version and whom it lists: devices, and readers of General.
struct Version {
    bytes: Vec<u8>,
    devices: BTreeSet<usize>,
    readers: BTreeSet<usize>,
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

struct Profile {
    dir: PathBuf,
    saved: Saved,
    /// The newest version offered to the store.
    roster: Option<usize>,
    /// A request repeats exactly for the same network.
    requests: BTreeMap<usize, JoinRequest>,
    session: Option<SessionOpenDto>,
    trouble: Option<(Trouble, Vec<u8>)>,
}

#[derive(Clone, Copy, Debug)]
struct Offer {
    network: usize,
    version: usize,
    form: Form,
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
    Prepare(&'a str, Offer),
    Join(Offer),
    Admit(usize, usize),
}

impl Input<'_> {
    fn verb(self) -> &'static str {
        match self {
            Self::Create(_) => "create",
            Self::Open => "open",
            Self::Prepare(..) => "prepare",
            Self::Join(_) => "join",
            Self::Admit(..) => "admit",
        }
    }
}

enum Output {
    Session(SessionOpenDto),
    Request(JoinRequest),
    Join(Join),
    /// The process that opened it has already closed it.
    Closed,
}

struct World {
    _root: tempfile::TempDir,
    profiles: Vec<Profile>,
    networks: Vec<Network>,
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
    decode_cbor(&bytes).unwrap()
}

/// SQLite may make and recover its own side files. Everything else is ours.
fn files(dir: &Path) -> Option<BTreeMap<String, Vec<u8>>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut found = BTreeMap::new();
    for entry in entries {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let bytes = std::fs::read(entry.path()).unwrap();
        if name == LOCK {
            assert!(bytes.is_empty());
        } else if !name.ends_with("-shm") && !(name.ends_with("-wal") && bytes.is_empty()) {
            found.insert(name, bytes);
        }
    }
    Some(found)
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
                ));
            assert!(opened.is_err(), "opened without a roster");
            assert!(database.exists());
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
                requests: BTreeMap::new(),
                session: None,
                trouble: None,
            })
            .collect();
        Self {
            _root: root,
            profiles,
            networks: Vec::new(),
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
        match me.trouble {
            Some((Trouble::Damaged, _)) => return Some(ApiError::InvalidIdentity),
            Some((Trouble::Old, _)) => {
                return Some(ApiError::IncompatibleStore("legacy join identity".into()));
            }
            Some((Trouble::IdentityLost, _)) => {
                return Some(ApiError::IncompatibleStore(
                    "store without an identity".into(),
                ));
            }
            None => {}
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
            (Saved::Founder(_), _) | (Saved::Joined(_), Some(_)) => None,
            (Saved::Joined(_), None) | (Saved::Prepared | Saved::Nothing, _) => {
                Some(ApiError::ProfileNotJoined)
            }
        };
        match input {
            Input::Create(_) => match me.saved {
                Saved::Nothing | Saved::Founder(_) => None,
                Saved::Prepared | Saved::Joined(_) => Some(ApiError::ProfileNotFounder),
            },
            Input::Open => closed,
            Input::Prepare(_, offer) => other(offer),
            Input::Join(_) if me.saved == Saved::Nothing => Some(ApiError::ProfileNotPrepared),
            Input::Join(offer) => other(offer).or_else(|| {
                if offer.form == Form::Forged {
                    return Some(rejected(RosterError::WrongSigner));
                }
                let listed = &self.networks[offer.network].versions[offer.version].devices;
                (me.roster.is_none() && !listed.contains(&p)).then_some(ApiError::ProfileNotJoined)
            }),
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
            Input::Join(offer) => {
                Output::Session(open_joined_session(dir, self.join(offer), true)?)
            }
            Input::Admit(who, network) => {
                let session = open_local_session(dir, true)?;
                let request = self.profiles[who].requests[&network].clone();
                let result = admit_member_device(session.session_id, request);
                close_session(session.session_id).unwrap();
                Output::Join(result?)
            }
        })
    }

    /// The same input in a second process, as the owner types it.
    fn run(&self, p: usize, input: Input) -> Result<Output, String> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lalia-profile"));
        let mut args = |verb: &str, rest: &[&str]| {
            command.arg(verb).arg(&self.profiles[p].dir).args(rest);
        };
        match input {
            Input::Create(name) => args("create", &[name]),
            // The app is the only opener, and it cannot run here.
            Input::Open => unreachable!("no command for opening"),
            Input::Prepare(name, offer) => args("prepare", &[name, &text(&self.join(offer))]),
            Input::Join(offer) => args("join", &[&text(&self.join(offer))]),
            Input::Admit(who, network) => {
                args("admit", &[&text(&self.profiles[who].requests[&network])]);
            }
        }
        let output = command.output().unwrap();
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
            Input::Open | Input::Join(_) => {
                assert!(output.stdout.is_empty());
                Output::Closed
            }
        })
    }

    /// Give one input, compare the answer and the files with the tables.
    fn give(&mut self, p: usize, input: Input, process: bool) -> bool {
        let dir = self.profiles[p].dir.clone();
        let expected = self.refusal(p, input);
        let before = files(&dir);
        let result = if process {
            self.run(p, input)
        } else {
            // Typed here, so that the text below cannot hide a wrong reason.
            let result = self.call(p, input);
            assert_eq!(result.as_ref().err(), expected.as_ref());
            result.map_err(|e| e.to_string())
        };
        let refused = expected.is_some();
        assert_eq!(
            result.as_ref().err().cloned(),
            expected.as_ref().map(ToString::to_string)
        );
        // An admission that is refused has opened the profile first.
        let opened = matches!(input, Input::Admit(..))
            && matches!(
                expected,
                Some(ApiError::NoRosterSigner | ApiError::Rejected(_))
            );
        if refused && !opened {
            let after = files(&dir);
            if expected == Some(rejected(RosterError::LimitExceeded)) {
                assert_eq!(after.is_some(), before.is_some(), "touched before the name");
            }
            if self.profiles[p].session.is_none() {
                assert_eq!(after.unwrap_or_default(), before.unwrap_or_default());
            }
        }
        let Ok(output) = result else {
            if opened {
                let me = &mut self.profiles[p];
                me.roster = me.roster.or(Some(0));
            }
            return false;
        };
        self.accepted(p, input, output);
        true
    }

    fn accepted(&mut self, p: usize, input: Input, output: Output) {
        match input {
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
        }
        match output {
            Output::Session(session) => {
                self.profiles[p].session = Some(session);
                self.check_open(p);
            }
            Output::Join(join) => self.check_join(p, &join),
            Output::Request(_) | Output::Closed => {}
        }
    }

    fn found(&mut self, p: usize, output: &Output) {
        let join = match output {
            Output::Session(session) => export_join(session.session_id).unwrap(),
            Output::Join(join) => join.clone(),
            Output::Request(_) | Output::Closed => panic!("no network"),
        };
        self.profiles[p].saved = Saved::Founder(self.networks.len());
        self.networks.push(Network {
            id: join.network_id_hex,
            service: join.service_signer_hex,
            general: join.default_chat_id_hex,
            versions: vec![Version {
                bytes: join.roster_cbor,
                devices: [p].into(),
                readers: [p].into(),
            }],
        });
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
            ""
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

    /// Lose the store of a profile that has just saved its network.
    fn stop(&mut self, p: usize, at: Stop) {
        self.close(p);
        stop(&self.profiles[p].dir, at);
        self.profiles[p].roster = None;
    }

    fn trouble(&mut self, p: usize, kind: Trouble) -> bool {
        let me = &mut self.profiles[p];
        let identity = me.dir.join("identity.cbor");
        let old = me.dir.join("join_identity.cbor");
        let possible = match kind {
            Trouble::Damaged => me.saved != Saved::Nothing,
            Trouble::Old => me.dir.exists(),
            Trouble::IdentityLost => me.dir.join(DATABASE).exists(),
        };
        if me.session.is_some() || me.trouble.is_some() || !possible {
            return false;
        }
        let saved = std::fs::read(&identity).unwrap_or_default();
        match kind {
            Trouble::Damaged => {
                let mut bytes = saved.clone();
                bytes[saved.len() / 2] ^= 1;
                std::fs::write(identity, bytes).unwrap();
            }
            Trouble::Old => std::fs::write(old, b"old").unwrap(),
            Trouble::IdentityLost => std::fs::remove_file(identity).unwrap(),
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
            Some((Trouble::Damaged | Trouble::IdentityLost, saved)) => {
                std::fs::write(me.dir.join("identity.cbor"), saved).unwrap();
            }
        }
    }

    /// The admin takes everyone else out of General. There is no command for
    /// this yet, so sign it here and offer it to the founder's own profile.
    fn take_access(&mut self, p: usize) -> bool {
        let me = &self.profiles[p];
        let (Saved::Founder(n), Some(_), None, None) =
            (me.saved, me.roster, &me.session, &me.trouble)
        else {
            return false;
        };
        let network = &self.networks[n];
        let last = network.versions.last().unwrap();
        if last.readers.len() == 1 {
            return false;
        }
        let envelope = SignedEnvelope::from_bytes(&last.bytes).unwrap();
        let body: RosterBody = decode_cbor(&envelope.payload).unwrap();
        let general: [u8; 32] = hex::decode(&network.general).unwrap().try_into().unwrap();
        let founder: MemberId = body.members[0].member_id;
        let next = propose_roster_request(
            &body,
            RosterActor::Member(founder),
            TypedRosterRequest::SetChannelMembers {
                audience_id: AudienceId::from_bytes(general),
                members: vec![founder],
            },
        )
        .unwrap();
        let signer = SigningKey::from_bytes(&keys(&me.dir).signer.unwrap());
        let next = Version {
            bytes: sign_roster(&signer, &next).unwrap().as_bytes().to_vec(),
            devices: last.devices.clone(),
            readers: [p].into(),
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
        }
    }

    /// The step that brings this device closer to a session, and where.
    fn next(&self, p: usize) -> Option<(usize, Input<'static>)> {
        let me = &self.profiles[p];
        if self.networks.is_empty() {
            return Some((p, Input::Create("first")));
        }
        Some(match me.saved {
            Saved::Nothing => (
                p,
                Input::Prepare("next", self.newest(self.networks.len() - 1)),
            ),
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
        // The founder reads General already. The joiner may have to wait.
        let [mut at_a, mut at_b] = [a, b].map(|id| {
            let mut frames = App::open(id);
            while frames.next().unwrap().channels.default_chat_id_hex != general {}
            frames
        });
        for (from, to, frames) in [(a, b, &mut at_b), (b, a, &mut at_a)] {
            let window = WindowRequestDto {
                chat_id_hex: general.clone(),
                feature: FeatureDto::Chat,
                item: None,
                limit: 50,
            };
            show_windows(to, 1, vec![window]).unwrap();
            let said = format!("from {from}");
            do_send_post(from, general.clone(), said.clone(), said.clone(), None, 1).unwrap();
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

fn pick(tc: &TestCase, len: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(len - 1))
}

#[hegel::test(test_cases = 150, show_statistics = true)]
fn every_history_can_still_join(tc: TestCase) {
    let mut w = World::new();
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
            Offer {
                version: newest.version.saturating_sub(pick(&tc, 3)),
                form: [
                    Form::Good,
                    Form::Good,
                    Form::Good,
                    Form::Good,
                    Form::Forged,
                    Form::Cut,
                ][pick(&tc, 6)],
                ..newest
            }
        });
        // Half of the time do what the owner would do next for this device.
        // Random inputs alone seldom get as far as a join.
        let next = tc.draw(gs::booleans()).then(|| w.next(p)).flatten();
        let input = match (pick(&tc, 12), offer) {
            _ if let Some((at, input)) = next => {
                p = at;
                w.close(p);
                input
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
                continue;
            }
            (10, _) => {
                let kind = [Trouble::Damaged, Trouble::Old, Trouble::IdentityLost][pick(&tc, 3)];
                w.close(p);
                if w.trouble(p, kind) {
                    tc.event(format!("{kind:?}"));
                } else {
                    w.repair(p);
                }
                continue;
            }
            (11, Some(offer)) => {
                let founder = w.founder(offer.network);
                w.close(founder);
                if w.take_access(founder) {
                    tc.event("access taken");
                }
                continue;
            }
            _ => continue,
        };
        let process = process && !matches!(input, Input::Open);
        let before = w.profiles[p].saved;
        let label = input.verb();
        let refusal = w.refusal(p, input);
        let had_roster = w.profiles[p].roster.is_some();
        match refusal {
            Some(reason) => tc.event(format!("{label}, {before:?}, {}", kind(&reason))),
            None => tc.event(format!(
                "{label}, {before:?}, accepted, roster {had_roster}"
            )),
        }
        let accepted = w.give(p, input, process);
        // Only the first commit can be cut off with nothing in the store.
        if let Some(at) = at
            && accepted
            && !had_roster
            && matches!(input, Input::Create(_) | Input::Join(_))
        {
            tc.event(format!("{label} stopped, {at:?}"));
            w.stop(p, at);
        }
    }
    w.settle();
}

/// The variant without its data, which differs in every run.
fn kind(reason: &ApiError) -> String {
    let text = if let ApiError::Rejected(why) = reason {
        format!("{why:?}")
    } else {
        format!("{reason:?}")
    };
    text.split('(').next().unwrap_or_default().to_owned()
}

/// `tool/desktop-pack.py` refuses a library that holds this mark, because the
/// hooks for tests can end the app. This program holds the hooks too.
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
