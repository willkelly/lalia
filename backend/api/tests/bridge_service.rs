//! The bridge's program and the service at sign-in: doc/design/bridge-service.md.
//! The service is the real rules behind a small server on this computer. Nothing
//! here talks to another one.
use base64::{Engine, engine::general_purpose::STANDARD};
use lalia_api::api::*;
use lalia_node::service::{
    Access, Answer, BridgeLine, Change, ChangeRequest, DOMAIN_CHANGE, Input, Login, Refusal,
    Request, Service,
};
use lalia_node::service_client::ServiceClient;
use lalia_node::{
    DeviceId, MemberId, NetworkId, SignedEnvelope, SigningKey, X25519Secret, mirrored_channel,
    sign_device_enrollment,
};
use ring::signature::Ed25519KeyPair;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(target_os = "linux")]
#[path = "support/house.rs"]
mod house;

const REMOVED: &str = "This bridge was removed. Its messages stay in Lalia.";
const SAYS_REMOVED: &str = "The service says that this bridge was removed.";

fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn id(key: &SigningKey) -> DeviceId {
    DeviceId::from_bytes(key.verifying_key().to_bytes())
}

/// The key of the roster, and the one device of the founder.
const SIGNER: u8 = 99;
const FOUNDER: u8 = 1;

/// What the server does with the next questions.
#[derive(Clone, Debug, PartialEq)]
enum Way {
    Answer,
    /// It works, and the answer is lost.
    Lose,
    /// It is gone.
    Down,
    /// It takes the question and never answers.
    Silent,
    /// These bytes, whatever was asked.
    Say(String),
}

struct Here {
    service: Service,
    way: Way,
    asked: Vec<String>,
    silent: Vec<TcpStream>,
}

impl Here {
    fn step(&mut self, input: Input) -> Result<(), Refusal> {
        if let Answer::Sign(next) = self.service.step(input)? {
            let pair = Ed25519KeyPair::from_seed_unchecked(&[SIGNER; 32]).unwrap();
            let signature = pair.sign(&next.message()).as_ref().try_into().unwrap();
            self.service.signed(next, signature)?;
        }
        Ok(())
    }

    /// As `network.mjs` answers.
    fn answer(&mut self, what: &str, body: &str) -> String {
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        let request = STANDARD.decode(body["request"].as_str().unwrap()).unwrap();
        let request = SignedEnvelope::from_bytes(&request).unwrap();
        let input = match what {
            "read" => Input::Read(request),
            _ => Input::Change(request),
        };
        let refused = self.step(input).err();
        let mut reply = serde_json::Map::new();
        if let Some(refusal) = &refused {
            reply.insert("refused".into(), refusal.word().into());
        }
        if matches!(refused, None | Some(Refusal::Stale)) {
            let newest = self.service.newest().unwrap().as_bytes();
            reply.insert("roster".into(), STANDARD.encode(newest).into());
        }
        serde_json::Value::from(reply).to_string()
    }

    /// Somebody with this key changes the network.
    fn by(&mut self, who: u8, change: Change) {
        let request = ChangeRequest {
            network: network(),
            base: self.version(),
            change,
        };
        let asked = SignedEnvelope::sign(&key(who), DOMAIN_CHANGE, &request).unwrap();
        self.step(Input::Change(asked)).unwrap();
    }

    fn body(&self) -> lalia_node::roster::RosterBody {
        let newest = self.service.newest().unwrap();
        lalia_node::decode_cbor(&newest.payload).unwrap()
    }

    fn version(&self) -> u64 {
        self.body().version
    }

    fn name(&self, discord: u64) -> Option<String> {
        let id = mirrored_channel(network(), discord);
        let mut all = self.body().audiences.into_iter();
        all.find(|a| a.audience_id == id)
            .and_then(|a| a.initial_name)
    }
}

struct Server {
    here: Arc<Mutex<Here>>,
    address: String,
}

impl Server {
    /// A network with its founder and nobody else.
    fn start() -> Self {
        let service = Service::new(network(), id(&key(SIGNER)), None).unwrap();
        let mut here = Here {
            service,
            way: Way::Answer,
            asked: Vec::new(),
            silent: Vec::new(),
        };
        let member = MemberId::from_bytes([4; 32]);
        let encryption = X25519Secret::from_bytes([FOUNDER; 32]).public_key();
        let device = key(FOUNDER);
        let join = Request {
            name: "Ada".into(),
            device: id(&device),
            key: encryption,
            proof: sign_device_enrollment(&device, network(), member, encryption).unwrap(),
        };
        let login = Login {
            member,
            access: Access::Founder,
        };
        here.step(Input::Join(login, join)).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let here = Arc::new(Mutex::new(here));
        let mine = here.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                serve(stream.unwrap(), &mine);
            }
        });
        Self { here, address }
    }

    fn client(&self) -> ServiceClient {
        ServiceClient::new(&self.address, Duration::from_secs(60)).unwrap()
    }

    fn says(&self, body: &str) {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        self.way(Way::Say(head + body));
    }

    fn refuses(&self, word: &str) {
        self.says(&format!("{{\"refused\":\"{word}\"}}"));
    }

    /// It takes questions and never answers. Only then is a short patience used.
    fn silent(&self) -> ServiceClient {
        self.way(Way::Silent);
        ServiceClient::new(&self.address, Duration::from_millis(200)).unwrap()
    }

    fn here(&self) -> std::sync::MutexGuard<'_, Here> {
        self.here.lock().unwrap()
    }

    fn way(&self, way: Way) {
        self.here().way = way;
    }

    /// What was asked since the last look.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.here().asked)
    }

    /// `prepare`, `founder.mjs --bridge` and the line that it answers.
    fn let_in(&self, dir: &str) -> String {
        let line = prepare_bridge(dir).unwrap();
        let Some(BridgeLine::Bridge(device, key)) = BridgeLine::read(&line) else {
            panic!("not a line of a bridge")
        };
        let mut here = self.here();
        here.by(SIGNER, Change::LetBridgeIn { device, key });
        here.service.line().to_string()
    }

    fn remove(&self, bridge: DeviceId) {
        self.here()
            .by(FOUNDER, Change::RemoveDevice { device: bridge });
    }
}

fn serve(stream: TcpStream, here: &Mutex<Here>) {
    let mut input = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    input.read_line(&mut first).unwrap();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).unwrap() <= 2 {
            break;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body).unwrap();
    let mut here = here.lock().unwrap();
    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
    here.asked.push(path.clone());
    let way = here.way.clone();
    let said = match way {
        Way::Down => return,
        Way::Silent => {
            here.silent.push(stream);
            return;
        }
        Way::Say(said) => said,
        Way::Answer | Way::Lose => {
            let what = path.strip_prefix("/network/").unwrap();
            let reply = here.answer(what, std::str::from_utf8(&body).unwrap());
            if way == Way::Lose {
                return;
            }
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
        }
    };
    // This server hangs up after each answer. Unsaid, the next question could
    // take the same connection and get lost with it.
    let said = said.replacen("\r\n", "\r\nConnection: close\r\n", 1);
    // Whoever has read too much of it hangs up.
    (&stream).write_all(said.as_bytes()).ok();
}

fn wished(channel: u64, name: &str, now: Option<&str>) -> Wished {
    Wished {
        channel,
        name: name.into(),
        now: now.map(str::to_owned),
    }
}

fn ask(mirror: &Mirror, wishes: &[Wished]) -> Result<Answered, String> {
    let answered = mirror.channels(wishes, std::future::pending::<()>());
    answered.map(|answered| answered.expect("nothing ended it"))
}

fn joined(server: &Server) -> (tempfile::TempDir, Mirror) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let line = server.let_in(path);
    join_bridge(path, &line, &server.client(), true).unwrap();
    let mirror = open(server, &dir).unwrap();
    server.asked();
    (dir, mirror)
}

fn open(server: &Server, dir: &tempfile::TempDir) -> Result<Mirror, String> {
    let path = dir.path().to_str().unwrap();
    Mirror::open_real(path, server.client(), true).map_err(|e| e.to_string())
}

fn device(mirror: &Mirror) -> DeviceId {
    session_node(mirror.session_id()).unwrap().device_id()
}

fn later(word: &str) -> Answered {
    Answered::Later(word.into())
}

const DONE: Answered = Answered::Asked(Vec::new());

#[test]
fn a_bridge_is_prepared_once_and_joins_what_its_line_names() {
    let server = Server::start();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let service = server.client();
    let network_line = server.here().service.line().to_string();
    let join = |line: &str| join_bridge(path, line, &service, true);
    assert_eq!(
        join(&network_line).unwrap_err(),
        "Run `lalia-bridge prepare` first."
    );
    let line = prepare_bridge(path).unwrap();
    assert_eq!(prepare_bridge(path).unwrap(), line);
    assert_eq!(
        join(&network_line[1..]).unwrap_err(),
        "This is not the whole line that founder.mjs printed."
    );
    assert!(join(&line).is_err(), "it is the line of a bridge");
    assert!(server.asked().is_empty());

    let unknown = join(&network_line).unwrap_err();
    assert!(unknown.starts_with("The service does not know this bridge. "));
    server.let_in(path);
    server.way(Way::Down);
    let host = service.host();
    assert_eq!(
        join(&network_line).unwrap_err(),
        format!("Cannot reach {host}.")
    );
    server.way(Way::Answer);

    // A roster that somebody else signed.
    let other = BridgeLine::Network(network(), id(&key(5))).to_string();
    assert!(join(&other).is_err());
    assert!(open(&server, &dir).is_err(), "it has joined nothing");

    join(&network_line).unwrap();
    join(&network_line).unwrap();
    assert_eq!(prepare_bridge(path).unwrap(), line);
    let mirror = open(&server, &dir).unwrap();
    assert_eq!(mirror.unasked(), None);
    mirror.close().unwrap();
}

#[test]
fn the_folder_of_a_trial_is_never_a_real_bridge() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    found_trial(path, "Ada").unwrap();
    assert!(prepare_bridge(path).is_err());
    let server = Server::start();
    let line = server.here().service.line().to_string();
    assert!(join_bridge(path, &line, &server.client(), true).is_err());
    assert!(server.asked().is_empty());
}

#[test]
fn one_question_makes_and_renames_many_channels() {
    let server = Server::start();
    let (_dir, mirror) = joined(&server);
    let before = server.here().version();
    let first = [wished(1, "one", None), wished(2, "two", None)];
    assert_eq!(ask(&mirror, &first), Ok(DONE));
    assert_eq!(server.asked(), ["/network/change"]);
    assert_eq!(server.here().version(), before + 1);
    assert_eq!(mirror.called(1).unwrap().unwrap(), "one");
    // It is there already, as after a crash.
    assert_eq!(ask(&mirror, &first), Ok(DONE));
    assert_eq!(server.here().version(), before + 1);

    // Somebody in Lalia renames the second one, and the bridge has not heard it.
    let two = mirrored_channel(network(), 2);
    let rename = Change::Rename {
        id: two,
        from: "two".into(),
        to: "fun".into(),
    };
    server.here().by(FOUNDER, rename);
    let both = [wished(1, "uno", Some("one")), wished(2, "due", Some("two"))];
    let named = Left::Named("fun".into());
    assert_eq!(ask(&mirror, &both), Ok(Answered::Asked(vec![(2, named)])));
    assert_eq!(server.here().name(1).unwrap(), "uno");
    assert_eq!(server.here().name(2).unwrap(), "fun");
    assert_eq!(ask(&mirror, &[wished(2, "due", Some("fun"))]), Ok(DONE));
    assert_eq!(mirror.called(2).unwrap().unwrap(), "due");
    mirror.close().unwrap();
}

#[test]
fn a_channel_without_room_or_with_a_taken_id_holds_up_no_other() {
    let server = Server::start();
    let (_dir, mirror) = joined(&server);
    let id = mirrored_channel(network(), 1000);
    let name = "of people".to_owned();
    server.here().by(FOUNDER, Change::Create { id, name });
    let taken = [wished(1000, "x", None), wished(1, "one", None)];
    let left = Answered::Asked(vec![(1000, Left::Taken)]);
    assert_eq!(ask(&mirror, &taken), Ok(left));
    assert_eq!(mirror.called(1000).unwrap(), None);
    assert_eq!(server.here().name(1000).unwrap(), "of people");
    assert_eq!(mirror.called(1).unwrap().unwrap(), "one");

    // The rules take 80, and one is there.
    let all: Vec<_> = (2..82).map(|n| wished(n, "more", None)).collect();
    let left = Answered::Asked(vec![(81, Left::Full)]);
    assert_eq!(ask(&mirror, &all), Ok(left));
    assert_eq!(ask(&mirror, &[wished(80, "80", Some("more"))]), Ok(DONE));
    mirror.close().unwrap();
}

#[test]
fn a_lost_answer_is_asked_again_and_changes_nothing_twice() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    let wish = [wished(1, "one", None)];
    for way in [
        Way::Down,
        Way::Say(
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 2\r\n\r\n{}"
                .into(),
        ),
        Way::Say("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".into()),
        Way::Say("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".into()),
        Way::Say("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".into()),
        Way::Say("HTTP/1.1 200 OK\r\nContent-Length: 19\r\n\r\n{\"refused\":\"stale\"}".into()),
    ] {
        server.way(way.clone());
        assert_eq!(ask(&mirror, &wish), Ok(later("unreachable")), "{way:?}");
        assert_eq!(server.asked(), ["/network/change"], "{way:?}");
        assert_eq!(server.here().name(1), None);
    }
    server.way(Way::Lose);
    assert_eq!(ask(&mirror, &wish), Ok(later("unreachable")));
    assert_eq!(server.here().name(1).unwrap(), "one");
    let version = server.here().version();
    // It can end here, and the next start hears of it.
    mirror.close().unwrap();
    server.way(Way::Answer);
    let mirror = open(&server, &dir).unwrap();
    assert_eq!(mirror.called(1).unwrap().unwrap(), "one");
    assert_eq!(ask(&mirror, &wish), Ok(DONE));
    assert_eq!(server.here().version(), version);
    mirror.close().unwrap();
}

#[test]
fn no_redirect_is_followed_and_no_endless_answer_read() {
    let server = Server::start();
    let (_dir, mirror) = joined(&server);
    let other = Server::start();
    let to = &other.address;
    for status in [
        "301 Moved Permanently",
        "302 Found",
        "307 Temporary Redirect",
    ] {
        let moved = format!(
            "HTTP/1.1 {status}\r\nLocation: {to}/network/change\r\nContent-Length: 0\r\n\r\n"
        );
        server.way(Way::Say(moved));
        let asked = ask(&mirror, &[wished(1, "one", None)]);
        assert_eq!(asked, Ok(later("unreachable")));
    }
    assert!(other.asked().is_empty());
    // A true answer, behind more than any answer has.
    let newest = STANDARD.encode(server.here().service.newest().unwrap().as_bytes());
    let answer = |room: usize| {
        let long = format!("{{\"roster\":\"{newest}\"}}{}", " ".repeat(room));
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", long.len());
        Way::Say(head + &long)
    };
    let full = Ok(Answered::Asked(vec![(1, Left::Full)]));
    server.way(answer(1000));
    assert_eq!(ask(&mirror, &[wished(1, "one", None)]), full);
    server.way(answer(1 << 20));
    let asked = ask(&mirror, &[wished(1, "one", None)]);
    assert_eq!(asked, Ok(later("unreachable")));
    mirror.close().unwrap();
}

#[test]
fn a_silent_service_is_no_answer() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    mirror.close().unwrap();
    let new = tempfile::tempdir().unwrap();
    let path = new.path().to_str().unwrap();
    prepare_bridge(path).unwrap();
    let line = server.here().service.line().to_string();
    let silent = server.silent();
    let refused = join_bridge(path, &line, &silent, true).unwrap_err();
    assert_eq!(refused, format!("Cannot reach {}.", silent.host()));
    let path = dir.path().to_str().unwrap();
    let mirror = Mirror::open_real(path, silent, true).unwrap();
    assert_eq!(mirror.unasked(), Some("unreachable"));
    let asked = ask(&mirror, &[wished(1, "one", None)]);
    assert_eq!(asked, Ok(later("unreachable")));
    mirror.close().unwrap();
}

/// Such a word would be lines of the program.
#[test]
fn a_strange_word_is_not_repeated() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    let long = "a".repeat(41);
    for word in ["x\\nok", "", "Stale", "a b", &long] {
        server.refuses(word);
        let asked = ask(&mirror, &[wished(1, "one", None)]);
        assert_eq!(asked, Ok(later("unknown")), "{word}");
    }
    mirror.close().unwrap();
    server.refuses("x\\nok");
    let mirror = open(&server, &dir).unwrap();
    assert_eq!(mirror.unasked(), Some("unknown"));
    mirror.close().unwrap();
}

/// Whoever answers in place of the service changes nothing and ends nothing.
#[test]
fn a_roster_of_another_signer_is_no_answer() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    let before = server.here().version();
    let mut body = server.here().body();
    body.version += 1;
    let foreign = lalia_node::sign_roster(&key(5), &body).unwrap();
    let text = STANDARD.encode(foreign.as_bytes());
    server.says(&format!("{{\"roster\":\"{text}\"}}"));
    let version = |mirror: &Mirror| {
        let node = session_node(mirror.session_id()).unwrap();
        node.trust().unwrap().roster().version()
    };
    let wish = [wished(1, "one", None)];
    assert_eq!(ask(&mirror, &wish), Ok(later("unreachable")));
    assert_eq!(version(&mirror), before);
    mirror.close().unwrap();
    let mirror = open(&server, &dir).unwrap();
    assert_eq!(mirror.unasked(), Some("unreachable"));
    assert_eq!(version(&mirror), before);
    server.way(Way::Answer);
    assert_eq!(ask(&mirror, &wish), Ok(DONE));
    mirror.close().unwrap();
}

/// The keys came back from the backup, and nothing else did.
#[test]
fn a_bridge_with_only_its_keys_waits_for_its_own_messages() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    assert_eq!(ask(&mirror, &[wished(1, "one", None)]), Ok(DONE));
    let own = device(&mirror);
    mirror.close().unwrap();
    let new = tempfile::tempdir().unwrap();
    std::fs::create_dir(new.path().join("bridge")).unwrap();
    let keys = "bridge/identity.cbor";
    std::fs::copy(dir.path().join(keys), new.path().join(keys)).unwrap();
    let line = |dir: &tempfile::TempDir| prepare_bridge(dir.path().to_str().unwrap()).unwrap();
    assert_eq!(line(&new), line(&dir));
    server.way(Way::Down);
    assert!(open(&server, &new).is_err(), "nothing says what it wrote");
    server.way(Way::Answer);
    let mirror = open(&server, &new).unwrap();
    assert_eq!(device(&mirror), own);
    let not_back = "The bridge does not have its own messages yet.";
    assert_eq!(mirror.may_write().unwrap_err(), not_back);
    let asked = ask(&mirror, &[wished(2, "two", None)]);
    assert_eq!(asked.unwrap_err(), not_back);
    assert_eq!(server.here().name(2), None);
    mirror.close().unwrap();
}

#[test]
fn the_keys_of_a_person_are_no_bridge() {
    let server = Server::start();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let member = MemberId::from_bytes([5; 32]);
    let asked = prepare_sign_in(
        format!("{path}/bridge"),
        "Bob".into(),
        hex::encode(member.as_bytes()),
        hex::encode(network().as_bytes()),
        hex::encode(id(&key(SIGNER)).as_bytes()),
    );
    let join = lalia_node::decode_cbor(&asked.unwrap().unwrap()).unwrap();
    let login = Login {
        member,
        access: Access::Role,
    };
    server.here().step(Input::Join(login, join)).unwrap();
    let line = server.here().service.line().to_string();
    let refused = join_bridge(path, &line, &server.client(), true).unwrap_err();
    let wanted = "The keys in this folder are not those of a bridge. Take another folder.";
    assert_eq!(refused, wanted);
    assert!(open(&server, &dir).is_err(), "it has joined nothing");
}

#[test]
fn the_devices_of_people_have_names_and_codes() {
    let server = Server::start();
    let (_dir, mirror) = joined(&server);
    let founder = lalia_node::roster::device_code(id(&key(FOUNDER)));
    assert_eq!(mirror.devices(), Ok(vec![("Ada".into(), founder)]));
    mirror.close().unwrap();
}

/// The old service, put back after the bridge came in.
#[test]
fn an_older_service_never_ends_the_bridge() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    assert_eq!(ask(&mirror, &[wished(1, "one", None)]), Ok(DONE));
    for word in [
        "wrong",
        "device_unknown",
        "not_allowed",
        "outdated",
        "new_word",
    ] {
        server.refuses(word);
        assert_eq!(ask(&mirror, &[wished(2, "two", None)]), Ok(later(word)));
        mirror.may_write().unwrap();
    }
    mirror.close().unwrap();
    server.refuses("device_unknown");
    let mirror = open(&server, &dir).unwrap();
    assert_eq!(mirror.unasked(), Some("device_unknown"));
    mirror.may_write().unwrap();
    mirror.close().unwrap();
    server.way(Way::Down);
    let mirror = open(&server, &dir).unwrap();
    assert_eq!(mirror.unasked(), Some("unreachable"));
    assert_eq!(mirror.called(1).unwrap().unwrap(), "one");
    mirror.close().unwrap();
}

/// The word of the service is not signed, so each start asks again.
#[test]
fn the_bare_word_ends_a_run_and_a_signed_removal_every_one() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    let bridge = device(&mirror);
    let word = "HTTP/1.1 200 OK\r\nContent-Length: 28\r\n\r\n{\"refused\":\"device_removed\"}";
    server.way(Way::Say(word.into()));
    let asked = ask(&mirror, &[wished(1, "one", None)]);
    assert_eq!(asked.unwrap_err(), SAYS_REMOVED);
    mirror.close().unwrap();
    assert_eq!(open(&server, &dir).err().unwrap(), SAYS_REMOVED);
    server.way(Way::Answer);
    let mirror = open(&server, &dir).unwrap();
    assert_eq!(ask(&mirror, &[wished(1, "one", None)]), Ok(DONE));

    server.remove(bridge);
    let asked = ask(&mirror, &[wished(2, "two", None)]);
    assert_eq!(asked.unwrap_err(), SAYS_REMOVED);
    // A person has the signed one.
    let signed = server.here().service.newest().unwrap().as_bytes().to_vec();
    take_roster(mirror.session_id(), signed).unwrap();
    let asked = ask(&mirror, &[wished(2, "two", None)]);
    assert_eq!(asked.unwrap_err(), REMOVED);
    mirror.close().unwrap();
    server.way(Way::Down);
    assert_eq!(open(&server, &dir).err().unwrap(), REMOVED);
}

#[test]
fn news_come_once_for_each_roster_and_never_ask() {
    let server = Server::start();
    let (_dir, mirror) = joined(&server);
    let (tell, news) = std::sync::mpsc::channel();
    mirror.spawn(mirror.watch(move |new| drop(tell.send(new))).unwrap());
    let wish = [wished(1, "one", None)];
    assert_eq!(ask(&mirror, &wish), Ok(DONE));
    assert_eq!(news.recv().unwrap(), News::Roster);
    assert_eq!(ask(&mirror, &wish), Ok(DONE));
    assert_eq!(server.asked(), ["/network/change"; 2]);
    mirror.close().unwrap();
    // That ends the watch, and the second question was no news.
    assert_eq!(news.iter().collect::<Vec<_>>(), []);
}

// Its `main` is not for the tests.
#[allow(dead_code)]
#[path = "../src/bin/lalia-bridge.rs"]
mod program;

/// Asks one after the other, as the bridge does, and ends after the last. The
/// answers are without the news between them. The end does not wait for the
/// answer to `last`.
fn says(mirror: &Mirror, asks: &[&str], last: &str) -> (Vec<String>, Result<(), String>) {
    let (input, mut to) = std::io::pipe().unwrap();
    let (from, mut out) = std::io::pipe().unwrap();
    std::thread::scope(|scope| {
        let served = scope.spawn(move || program::serve(mirror, BufReader::new(input), &mut out));
        let lines = BufReader::new(from).lines().map(Result::unwrap);
        let mut lines = lines.filter(|line| line != "roster");
        let mut said = Vec::new();
        for ask in asks {
            // It may have ended with an error, which is what the test looks at.
            writeln!(to, "{ask}").ok();
            for line in lines.by_ref() {
                let done = line == "ok";
                said.push(line);
                if done {
                    break;
                }
            }
        }
        write!(to, "{last}").ok();
        drop(to);
        said.extend(lines);
        (said, served.join().unwrap())
    })
}

#[test]
fn the_program_says_which_channels_are_not_as_wished() {
    let server = Server::start();
    let (dir, mirror) = joined(&server);
    let id = mirrored_channel(network(), 1000);
    let name = "of people".to_owned();
    server.here().by(FOUNDER, Change::Create { id, name });
    let hex = |text: &str| hex::encode(text);
    let [one, two, uno] = ["one", "two", "uno"].map(hex);
    let asks = [
        &format!("channels 3\n1 {one} -\n1000 {two} -\n2 {two} -"),
        "called 1",
        "called 1000",
        &format!("channels 1\n1 {uno} {two}"),
    ];
    let (said, served) = says(&mirror, &asks, "");
    served.unwrap();
    let named = format!("name {one}");
    let other = format!("name 1 {one}");
    let all = ["taken 1000", "ok", &named, "ok", "ok", &other, "ok"];
    assert_eq!(said, all);

    // A name that nobody could give holds up no other.
    let odd = hex("a\nb");
    let odd = format!("channels 3\n4 {odd} -\n1 {odd} {one}\n5 {two} -");
    let (said, served) = says(&mirror, &[&odd], "");
    served.unwrap();
    assert_eq!(said, ["odd 4", "odd 1", "ok"]);
    assert_eq!(server.here().name(1).unwrap(), "one");
    assert_eq!(server.here().name(5).unwrap(), "two");
    let half = format!("channels 2\n1 {one} -\n");
    let (said, served) = says(&mirror, &[], &half);
    assert_eq!((said, served.is_err()), (vec![], true));
    mirror.close().unwrap();

    server.way(Way::Down);
    let mirror = open(&server, &dir).unwrap();
    let wish = format!("channels 1\n3 {two} -");
    let (said, served) = says(&mirror, &[&wish], "");
    served.unwrap();
    assert_eq!(said, ["start unreachable", "later unreachable", "ok"]);
    // The end waits for no service.
    server.way(Way::Silent);
    let (said, served) = says(&mirror, &[], &format!("{wish}\n"));
    served.unwrap();
    assert_eq!(said, ["start unreachable"]);
    mirror.close().unwrap();
}
