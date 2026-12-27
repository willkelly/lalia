//! The real House command, the local service above and an ordinary peer.
//! Only test-support permits loopback and stand-ins for read-only mounts.
use super::*;
use lalia_node::service::{HouseLine, general};
use std::fs;
use std::net::UdpSocket;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, ChildStdout, Command, Stdio};

const SHARES: [&str; 3] = ["Calibre Library", "Movies", "TV"];

struct Trial {
    server: Server,
    dir: tempfile::TempDir,
    header: String,
}

impl Drop for Trial {
    fn drop(&mut self) {
        for name in SHARES.into_iter().chain(["away"]) {
            let path = self.dir.path().join(name);
            if path.exists() {
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }
}

impl Trial {
    fn new() -> Self {
        let server = Server::start();
        let dir = tempfile::Builder::new().prefix("house-").tempdir().unwrap();
        for name in SHARES {
            let root = dir.path().join(name);
            fs::create_dir(&root).unwrap();
            fs::write(root.join("sample.bin"), name).unwrap();
            fs::set_permissions(root, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let port = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let line = server.here().service.line();
        let header = format!("network={line}\nport={port}\nservice={}\n", server.address);
        let trial = Self {
            server,
            dir,
            header,
        };
        trial.configure(&SHARES);
        trial
    }

    fn configure(&self, shares: &[&str]) {
        let path = self.dir.path();
        let mut config = self.header.clone();
        for name in shares {
            config.push_str(&format!("share={}/{name}\n", path.display()));
        }
        fs::write(path.join("config"), config).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lalia-bridge"));
        command
            .args(["house", "run"])
            .arg(self.dir.path())
            .arg(self.dir.path().join("config"));
        command.env_remove("LALIA_V2_PEER_PORTS");
        command
    }

    fn approval(&self) -> String {
        let mut child = self.start(None);
        let state = child.lines.next().unwrap().unwrap();
        assert!(state.starts_with("House: waiting for approval."), "{state}");
        let line = child.lines.next().unwrap().unwrap();
        assert!(HouseLine::read(&line).is_some());
        child.stop("-TERM");
        line
    }

    fn approve(&self) -> (MemberId, DeviceId) {
        let line = self.approval();
        assert!(self.server.asked().is_empty());
        assert_eq!(line, self.approval());
        assert_eq!(self.server.asked(), ["/network/read"]);
        let change = HouseLine::read(&line).unwrap().change(network()).unwrap();
        let Change::LetHouseIn { device, .. } = change else {
            panic!()
        };
        self.server.here().by(SIGNER, change);
        self.server.way(Way::Lose);
        let mut lost = self.start(None);
        let reason = lost.lines.next().unwrap().unwrap();
        assert!(
            reason.starts_with("House: no answer about approval."),
            "{reason}"
        );
        assert_eq!(lost.lines.next().unwrap().unwrap(), line);
        lost.stop("-INT");
        assert_eq!(self.server.asked(), ["/network/read"]);
        self.server.way(Way::Answer);
        (HouseLine::member(network(), device), device)
    }

    fn admit(&self) -> (MemberId, DeviceId) {
        let who = self.approve();
        let mut running = self.start(None);
        running.until("House: joined");
        running.stop("-TERM");
        assert_eq!(self.server.asked(), ["/network/read"]);
        who
    }

    fn roster(&self) -> Vec<u8> {
        self.server
            .here()
            .service
            .newest()
            .unwrap()
            .as_bytes()
            .to_vec()
    }

    fn peer(&self) -> SessionOpenDto {
        let member = MemberId::from_bytes([3; 32]);
        let dir = self.dir.path().join("peer").to_str().unwrap().to_owned();
        let signer = hex::encode(id(&key(SIGNER)).as_bytes());
        let network_hex = hex::encode(network().as_bytes());
        let ask = prepare_sign_in(
            dir.clone(),
            "Peer".into(),
            hex::encode(member.as_bytes()),
            network_hex.clone(),
            signer.clone(),
        )
        .unwrap()
        .unwrap();
        let login = Login {
            member,
            access: Access::Role,
        };
        let request = lalia_node::decode_cbor(&ask).unwrap();
        self.server
            .here()
            .step(Input::Join(login, request))
            .unwrap();
        let join = Join {
            network_id_hex: network_hex,
            service_signer_hex: signer,
            default_chat_id_hex: hex::encode(general(network()).as_bytes()),
            roster_cbor: self.roster(),
        };
        open_joined_session(dir, join, true).unwrap()
    }

    fn start(&self, peer: Option<u16>) -> Running {
        let mut cmd = self.command();
        if let Some(port) = peer {
            cmd.env("LALIA_V2_PEER_PORTS", port.to_string());
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Running {
            child,
            lines,
            log: Vec::new(),
        }
    }

    fn waits(&self, reason: &str) {
        let mut waiting = self.start(None);
        let line = waiting.lines.next().unwrap().unwrap();
        assert!(line.contains(reason), "{line}");
        assert!(!line.contains("network-"));
        waiting.stop("-TERM");
    }
}

struct Running {
    child: Child,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    log: Vec<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
            self.child.wait().unwrap();
        }
    }
}

impl Running {
    fn until(&mut self, expected: &str) {
        for line in self.lines.by_ref() {
            let line = line.unwrap();
            eprintln!("{line}");
            let found = line == expected;
            self.log.push(line);
            if found {
                return;
            }
        }
        panic!("missing {expected}: {}", self.error());
    }

    fn error(&mut self) -> String {
        std::io::read_to_string(self.child.stderr.take().unwrap()).unwrap()
    }

    fn stop(mut self, signal: &str) -> Vec<String> {
        let start = std::time::Instant::now();
        assert!(
            Command::new("kill")
                .args([signal, &self.child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        self.until("House: stopped cleanly");
        assert!(self.child.wait().unwrap().success());
        assert!(self.lines.next().is_none());
        assert_eq!(self.error(), "");
        eprintln!("{signal} to exit: {:?}", start.elapsed());
        std::mem::take(&mut self.log)
    }
}

#[test]
fn only_the_prepared_ordinary_member_can_join() {
    let trial = Trial::new();
    let path = trial.dir.path();
    let config = path.join("config");
    let original = fs::read_to_string(&config).unwrap();
    for (key, text) in [
        ("unknown", format!("{original}unknown=value")),
        (
            "unknown config key movies",
            format!("{original}movies=/old"),
        ),
        ("unknown config key tv", format!("{original}tv=/old")),
        ("network", original.replace("network=", "network=bad")),
        ("port", format!("{original}port=0")),
        (
            "share line 2",
            original.replace("/Movies", "/missing/Movies"),
        ),
    ] {
        fs::write(&config, text).unwrap();
        trial.waits(key);
    }
    assert!(!path.join("house").exists());
    fs::write(&config, &original).unwrap();
    trial.admit();
    let line = trial.server.here().service.line().to_string();
    let other = BridgeLine::Network(network(), id(&key(5))).to_string();
    fs::write(&config, original.replace(&line, &other)).unwrap();
    trial.waits("network or profile does not match");
    fs::write(&config, &original).unwrap();
    fs::rename(path.join("TV"), path.join("away")).unwrap();
    trial.waits("share line 3");
    fs::rename(path.join("away"), path.join("TV")).unwrap();
    for why in ["device_removed", "person_removed"] {
        trial.server.refuses(why);
        trial.waits("reports removal");
    }
    trial.server.way(Way::Answer);
    let mut active = trial.start(None);
    active.until("House: Calibre Library: reading");
    let port = original
        .lines()
        .find_map(|s| s.strip_prefix("port="))
        .unwrap();
    assert_eq!(
        UdpSocket::bind(format!("127.0.0.1:{port}"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AddrInUse
    );
    active.stop("-TERM");
    let held = UdpSocket::bind(format!("127.0.0.1:{port}")).unwrap();
    let mut blocked = trial.start(None);
    // Waiting would print a line and keep stdout open.
    assert!(blocked.lines.next().is_none());
    assert_eq!(blocked.child.wait().unwrap().code(), Some(1));
    assert_eq!(
        blocked.error().trim(),
        "House: cannot bind the configured UDP port."
    );
    drop(held);
    let mut restarted = trial.start(None);
    restarted.until("House: reopened");
    restarted.stop("-TERM");
    // A future identity with its checksum intact must remain untouched.
    use minicbor::bytes::ByteVec;
    let identity = path.join("house/identity.cbor");
    let original = fs::read(&identity).unwrap();
    let (encoded, _): (ByteVec, [u8; 32]) = lalia_node::decode_cbor(&original).unwrap();
    let mut bytes = Vec::from(encoded);
    bytes[0] += 1;
    bytes.extend([0x18, 200, 0x82, 1, 2]);
    let checksum = lalia_node::blake3_hash(&bytes);
    let future = lalia_node::encode_cbor(&(ByteVec::from(bytes), checksum)).unwrap();
    fs::write(&identity, &future).unwrap();
    trial.waits("newer Lalia");
    assert_eq!(fs::read(&identity).unwrap(), future);
    fs::write(&identity, original).unwrap();
    fs::remove_file(path.join("house/lalia.sqlite3")).unwrap();
    trial.waits("lost database");
}

#[test]
fn catches_up_after_restart_and_keeps_signed_removal() {
    let trial = Trial::new();
    let (member, device) = trial.admit();
    for (n, name) in [(1, "second"), (2, "old")] {
        let id = mirrored_channel(network(), n);
        trial.server.here().by(
            FOUNDER,
            Change::Create {
                id,
                name: name.into(),
            },
        );
    }
    trial.server.here().by(
        FOUNDER,
        Change::Archive {
            id: mirrored_channel(network(), 2),
            archived: true,
        },
    );
    let peer = trial.peer();
    let node = session_node(peer.session_id).unwrap();
    let sockets = node.endpoint().bound_sockets();
    let port = sockets.iter().find(|s| s.is_ipv4()).unwrap().port();
    let chat = peer.default_chat_id_hex.clone();
    let home = trial.dir.path().join("house").to_str().unwrap().to_owned();
    let caught = "House: active; channels caught up with a peer: 2/2";
    let posts = ["before", "while away"];
    for (i, text) in posts.iter().enumerate() {
        do_send_post(
            peer.session_id,
            chat.clone(),
            text.to_string(),
            text.to_string(),
            None,
            vec![],
        )
        .unwrap();
        let mut active = trial.start(Some(port));
        active.until(caught);
        active.stop(["-TERM", "-INT"][i]);
        let session = open_local_session(home.clone(), true).unwrap();
        assert_eq!(session.member_id_hex, hex::encode(member.as_bytes()));
        let request = WindowRequestDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 10,
            at: None,
        };
        let window = read_window(session.session_id, &request).unwrap();
        let texts = rows(&window)
            .iter()
            .map(|r| r.body.chat.as_ref().unwrap().text.as_str());
        assert_eq!(texts.collect::<Vec<_>>(), posts[..=i]);
        close_session(session.session_id).unwrap();
    }
    trial.server.way(Way::Down);
    let mut active = trial.start(Some(port));
    active.until(caught);
    trial.server.here().by(
        FOUNDER,
        Change::Create {
            id: mirrored_channel(network(), 3),
            name: "third".into(),
        },
    );
    take_roster(peer.session_id, trial.roster()).unwrap();
    active.until("House: active; channels caught up with a peer: 3/3");
    assert_eq!(node.contact(device), lalia_proto::link::State::Linked);
    trial.server.here().by(FOUNDER, Change::Remove { member });
    take_roster(peer.session_id, trial.roster()).unwrap();
    active.until("House: active; channels caught up with a peer: 0/3");
    assert_ne!(node.contact(device), lalia_proto::link::State::Linked);
    do_send_post(
        peer.session_id,
        chat.clone(),
        "removed".into(),
        "removed".into(),
        None,
        vec![],
    )
    .unwrap();
    active.stop("-TERM");
    close_session(peer.session_id).unwrap();
    let offline = open_local_session(home.clone(), true).unwrap().session_id;
    let request = WindowRequestDto {
        chat_id_hex: chat,
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    let after = read_window(offline, &request).unwrap();
    let texts = rows(&after)
        .iter()
        .map(|r| r.body.chat.as_ref().unwrap().text.as_str());
    assert_eq!(texts.collect::<Vec<_>>(), posts);
    close_session(offline).unwrap();
    trial.server.way(Way::Answer);
    trial.waits("reports removal");
    // A bare refusal stops this run. A signed removal also survives restart.
    trial.server.says(&format!(
        r#"{{"roster":"{}"}}"#,
        STANDARD.encode(trial.roster())
    ));
    let mut active = trial.start(None);
    active.until("House: removed from the network.");
    let reopened = open_local_session(home, true).unwrap().session_id;
    assert!(rows(&read_window(reopened, &request).unwrap()).is_empty());
    assert!(
        !session_node(reopened)
            .unwrap()
            .trust()
            .unwrap()
            .roster()
            .is_member_active(member)
    );
    close_session(reopened).unwrap();
    active.stop("-INT");
    trial.server.way(Way::Down);
    trial.waits("removed from the network");
}

#[test]
fn a_live_removal_releases_the_writer_before_waiting_for_stop() {
    let trial = Trial::new();
    let (member, _) = trial.admit();
    let peer = trial.peer();
    let node = session_node(peer.session_id).unwrap();
    let sockets = node.endpoint().bound_sockets();
    let port = sockets.iter().find(|s| s.is_ipv4()).unwrap().port();
    let mut active = trial.start(Some(port));
    active.until("House: active; channels caught up with a peer: 1/1");
    trial.server.here().by(FOUNDER, Change::Remove { member });
    take_roster(peer.session_id, trial.roster()).unwrap();
    active.until("House: the service reports removal.");
    let home = trial.dir.path().join("house").to_str().unwrap().to_owned();
    let local = open_local_session(home, true).unwrap();
    close_session(local.session_id).unwrap();
    active.stop("-TERM");
    drop(node);
    close_session(peer.session_id).unwrap();
}

#[test]
fn a_restart_skips_an_omitted_share_once_and_publishes_a_new_one() {
    let trial = Trial::new();
    trial.configure(&["Calibre Library"]);
    trial.approve();
    let mut first = trial.start(None);
    first.until("House: Calibre Library: reading");
    first.stop("-TERM");

    trial.configure(&["Movies"]);
    let mut restarted = trial.start(None);
    // The initial list appears before the 60-second file stability check.
    restarted.until("House: Movies: published 0/1 files, 0/6 bytes, mean 0.00 MB/s");
    let log = restarted.stop("-TERM");
    let books = log
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with("House: Calibre Library:"))
        .collect::<Vec<_>>();
    assert_eq!(
        books,
        [
            "House: Calibre Library: no longer in the settings; not read again, but people can \
          still get its files. Remove its folder from the installation text too to end that."
        ]
    );
}

#[test]
fn refused_movies_leave_tv_and_messages_online() {
    let trial = Trial::new();
    // Use a non-alphabetical order. An empty second share lets TV start
    // without waiting a minute for any files in Calibre Library to settle.
    trial.configure(&["Movies", "Calibre Library", "TV"]);
    let books = trial.dir.path().join("Calibre Library");
    fs::set_permissions(&books, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(books.join("sample.bin")).unwrap();
    fs::set_permissions(&books, fs::Permissions::from_mode(0o555)).unwrap();
    trial.approve();
    let movies = trial.dir.path().join("Movies");
    fs::set_permissions(&movies, fs::Permissions::from_mode(0o755)).unwrap();
    for i in 0..20_000 {
        fs::write(movies.join(format!("{i}.bin")), []).unwrap();
    }
    fs::set_permissions(&movies, fs::Permissions::from_mode(0o555)).unwrap();
    let peer = trial.peer();
    let node = session_node(peer.session_id).unwrap();
    let sockets = node.endpoint().bound_sockets();
    let port = sockets.iter().find(|s| s.is_ipv4()).unwrap().port();
    let mut active = trial.start(Some(port));
    active.until("House: TV: published 0/1 files, 0/2 bytes, mean 0.00 MB/s");
    let shares = active
        .log
        .iter()
        .map(String::as_str)
        .filter(|line| line.ends_with(": checking") || line.contains(": This folder "))
        .collect::<Vec<_>>();
    assert_eq!(
        shares,
        [
            "House: Movies: checking",
            "House: Movies: This folder has more than 20,000 files. Share a folder inside it.",
            "House: Calibre Library: checking",
            "House: Calibre Library: This folder is empty, or nothing in it can be shared.",
            "House: TV: checking",
        ]
    );
    let chat = peer.default_chat_id_hex;
    let answer = do_send_post(
        peer.session_id,
        chat.clone(),
        "after".into(),
        "after refusal".into(),
        None,
        vec![],
    )
    .unwrap();
    assert!(answer.refusal.is_none());
    let mut frames = App::open(peer.session_id);
    loop {
        let frame = frames.next().unwrap();
        if frame
            .channels
            .channels
            .iter()
            .any(|c| c.id_hex == chat && c.unconfirmed == 0)
        {
            break;
        }
    }
    active.stop("-TERM");
    drop(frames);
    drop(node);
    close_session(peer.session_id).unwrap();
    let home = trial.dir.path().join("house").to_str().unwrap().to_owned();
    let id = open_local_session(home, true).unwrap().session_id;
    let window = read_window(
        id,
        &WindowRequestDto {
            chat_id_hex: chat,
            feature: FeatureDto::Chat,
            item: None,
            limit: 10,
            at: None,
        },
    )
    .unwrap();
    let messages = rows(&window);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].body.chat.as_ref().unwrap().text,
        "after refusal"
    );
    close_session(id).unwrap();
}

#[test]
fn a_running_job_exits_on_store_damage() {
    let trial = Trial::new();
    trial.admit();
    let peer = trial.peer();
    let node = session_node(peer.session_id).unwrap();
    let sockets = node.endpoint().bound_sockets();
    let port = sockets.iter().find(|s| s.is_ipv4()).unwrap().port();
    let mut active = trial.start(Some(port));
    active.until("House: active; channels caught up with a peer: 1/1");
    // As in upgrade.rs: the next access to the table encounters real SQLite
    // damage. An arriving message needs both the sender keys and entries.
    let db = rusqlite::Connection::open(trial.dir.path().join("house/lalia.sqlite3")).unwrap();
    db.execute_batch(
        "PRAGMA writable_schema=ON;
         UPDATE sqlite_schema SET rootpage=1000000 WHERE name='sender_keys_store';
         PRAGMA schema_version=1000000;",
    )
    .unwrap();
    drop(db);
    do_send_post(
        peer.session_id,
        peer.default_chat_id_hex,
        "after".into(),
        "after".into(),
        None,
        vec![],
    )
    .unwrap();
    assert_eq!(active.child.wait().unwrap().code(), Some(1));
    assert_eq!(
        active.error().trim(),
        "the messages or keys in the database are damaged"
    );
    close_session(peer.session_id).unwrap();
}
