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
    bind_port: bool,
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
    fn offline(&self) -> SessionOpenDto {
        App::open_house(self.dir.path().join("house"), network(), id(&key(SIGNER))).unwrap()
    }

    fn new() -> Self {
        Self::with_port(None)
    }

    fn with_port(port: Option<u16>) -> Self {
        let server = Server::start();
        let dir = tempfile::Builder::new().prefix("house-").tempdir().unwrap();
        for name in SHARES {
            let root = dir.path().join(name);
            fs::create_dir(&root).unwrap();
            fs::write(root.join("sample.bin"), name).unwrap();
            fs::set_permissions(root, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let bind_port = port.is_some();
        let port = port.unwrap_or(41001);
        let line = server.here().service.line();
        let header = format!("network={line}\nport={port}\nservice={}\n", server.address);
        let trial = Self {
            server,
            dir,
            header,
            bind_port,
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
        self.action("run")
    }

    fn action(&self, action: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lalia-bridge"));
        command
            .args(["house", action])
            .arg(self.dir.path())
            .arg(self.dir.path().join("config"));
        command.env_remove("LALIA_V2_PEER_PORTS");
        // Only the bind history needs a particular port. Giving back
        // a port before the child binds lets another trial take it.
        if self.bind_port {
            command.env_remove("LALIA_TEST_HOUSE_ANY_PORT");
        } else {
            command.env("LALIA_TEST_HOUSE_ANY_PORT", "1");
        }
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
        self.join("peer", 3)
    }

    fn join(&self, name: &str, number: u8) -> SessionOpenDto {
        let member = MemberId::from_bytes([number; 32]);
        let dir = self.dir.path().join(name).to_str().unwrap().to_owned();
        let signer = hex::encode(id(&key(SIGNER)).as_bytes());
        let network_hex = hex::encode(network().as_bytes());
        let ask = prepare_sign_in(
            dir.clone(),
            name.into(),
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
        Self::spawn(cmd, Stdio::null())
    }

    fn spawn(mut cmd: Command, input: Stdio) -> Running {
        let mut child = cmd
            .stdin(input)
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
    use lalia_node::STORE_FORM;
    use minicbor::bytes::ByteVec;

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    let trial = Trial::with_port(Some(port));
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
        ("port", original.replace(&format!("port={port}"), "port=0")),
        ("use keep=5TB", format!("{original}keep=5TB\nkeep=1GB")),
        (
            "share line 2",
            original.replace("/Movies", "/missing/Movies"),
        ),
    ] {
        fs::write(&config, text).unwrap();
        trial.waits(key);
    }
    for value in [
        "",
        "5",
        "TB",
        "1.5TB",
        "1TiB",
        "5 TB",
        "-1GB",
        "+1GB",
        "2gb",
        "10000000TB",
        "18446745TB",
    ] {
        fs::write(&config, format!("{original}keep={value}")).unwrap();
        trial.waits("use keep=5TB or another whole number followed by GB or TB");
    }
    assert!(!path.join("house").exists());
    fs::write(&config, &original).unwrap();
    let missing = trial.action("list").output().unwrap();
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert!(!path.join("house").exists());
    trial.approve();
    let home = path.join("house");
    let identity = home.join("identity.cbor");
    let database = home.join("lalia.sqlite3");
    let refused = |form, keeping| {
        #[derive(minicbor::Decode)]
        #[cbor(map)]
        struct Header {
            #[n(7)]
            form: u32,
            #[n(8)]
            keep: Option<bool>,
        }
        let saved = fs::read(&identity).unwrap();
        let (bytes, _): (ByteVec, [u8; 32]) = lalia_node::decode_cbor(&saved).unwrap();
        let header = minicbor::decode::<Header>(&bytes).unwrap();
        assert_eq!(header.form, form);
        assert_eq!(header.keep, (form > 8 && keeping).then_some(true));
        assert_eq!(
            open_local_session(home.to_str().unwrap().to_owned(), true).err(),
            Some(ApiError::Other("This folder belongs to House.".into()))
        );
        assert_eq!(fs::read(&identity).unwrap(), saved);
    };
    refused(STORE_FORM, false);
    let prepared = fs::read(&identity).unwrap();
    let occupied = |held: UdpSocket| {
        let mut blocked = trial.start(None);
        // Waiting would print a line and keep stdout open.
        assert!(blocked.lines.next().is_none());
        assert_eq!(blocked.child.wait().unwrap().code(), Some(1));
        assert_eq!(
            blocked.error().trim(),
            "House: cannot bind the configured UDP port."
        );
        drop(held);
    };
    // Interrupt the first open after saving the identity, before SQLite.
    fs::write(&config, format!("{original}keep=5TB")).unwrap();
    occupied(socket);
    assert_eq!(trial.server.asked(), ["/network/read"]);
    let opted = STORE_FORM.max(8);
    refused(opted, true);
    assert!(!database.exists());
    // Recreate the interrupted identity of the first retaining House.
    // Form 8 has no key 8 and must survive a start without the line.
    let (bytes, _): (ByteVec, [u8; 32]) = lalia_node::decode_cbor(&prepared).unwrap();
    let mut old = Vec::from(bytes);
    let tail = minicbor::to_vec(STORE_FORM).unwrap();
    assert!(old.ends_with(&tail));
    old.truncate(old.len() - tail.len());
    assert_eq!(old.last(), Some(&7));
    old.push(8);
    let checksum = lalia_node::blake3_hash(&old);
    let legacy = lalia_node::encode_cbor(&(ByteVec::from(old), checksum)).unwrap();
    if opted == 8 {
        assert_eq!(fs::read(&identity).unwrap(), legacy);
    }
    fs::write(&identity, legacy).unwrap();
    refused(8, true);
    // Even without the line, complete the interrupted upgrade.
    fs::write(&config, &original).unwrap();
    let mut running = trial.start(None);
    running.until("House: joined");
    running.stop("-TERM");
    assert_eq!(trial.server.asked(), ["/network/read"]);
    refused(opted, true);
    let tables = |name: &str, expected: i64| {
        let db = rusqlite::Connection::open_with_flags(
            path.join(name).join("lalia.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let version: u32 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, STORE_FORM);
        let sql = "SELECT count(*) FROM sqlite_schema WHERE type='table'
                   AND name IN ('house_sources','house_pins','house_scan')";
        let count: i64 = db.query_row(sql, [], |r| r.get(0)).unwrap();
        assert_eq!(count, expected);
    };
    tables("house", 3);
    close_session(trial.peer().session_id).unwrap();
    tables("peer", 0);
    let line = trial.server.here().service.line().to_string();
    let other = BridgeLine::Network(network(), id(&key(5))).to_string();
    fs::write(&config, original.replace(&line, &other)).unwrap();
    trial.waits("network or profile does not match");
    let wrong = trial.action("list").output().unwrap();
    assert!(!wrong.status.success());
    assert!(wrong.stdout.is_empty());
    assert!(
        String::from_utf8(wrong.stderr)
            .unwrap()
            .contains("network or profile does not match")
    );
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
    assert_eq!(
        UdpSocket::bind(format!("127.0.0.1:{port}"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AddrInUse
    );
    active.stop("-TERM");
    occupied(UdpSocket::bind(format!("127.0.0.1:{port}")).unwrap());
    let mut restarted = trial.start(None);
    restarted.until("House: reopened");
    restarted.stop("-TERM");
    tables("house", 3);
    // A future identity with its checksum intact must remain untouched.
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

fn attachment(byte: u8) -> Vec<u8> {
    if byte == 0 {
        return vec![0; 70001];
    }
    // Recover one full chunk and a different last byte.
    let mut live = vec![1; 1 << 20];
    live.push(2);
    live
}

/// Neither request has the original sender online. After withdrawal
/// ask for the bytes by the same hash, then check the other live offer.
fn offers(trial: &Trial, chat: &str, first: &str) {
    use iroh_blobs::get::request::get_blob;
    use iroh_blobs::protocol::ERR_PERMISSION;
    use lalia_node::link_io::Transport;

    let reader = trial.join("reader", 5);
    let reader_dir = trial.dir.path().join("reader");
    let reopen = || open_local_session(reader_dir.to_str().unwrap().into(), true).unwrap();
    close_session(reader.session_id).unwrap();
    let metadata = || rusqlite::Connection::open(reader_dir.join("lalia.sqlite3")).unwrap();
    metadata()
        .execute_batch(
            "CREATE TRIGGER refuse_hello BEFORE INSERT ON meta WHEN NEW.k GLOB 'hello:*'
         BEGIN SELECT RAISE(ABORT,'cannot save the meeting'); END;",
        )
        .unwrap();
    let house = trial.offline();
    let local = house.session_id;
    take_roster(local, trial.roster()).unwrap();
    let giver = session_node(local).unwrap();
    // A declaration that could not be written is visible now. The next
    // meeting compares against disk and saves it even if it is the same.
    let declared = |session| {
        App::open(session)
            .next()
            .unwrap()
            .channels
            .network_names
            .into_iter()
            .filter(|d| d.keeps_files)
            .map(|d| d.device_hex)
            .collect::<Vec<_>>()
    };
    let house_id = hex::encode(giver.device_id().as_bytes());
    let reader = reopen();
    assert!(declared(reader.session_id).is_empty());
    connect_sessions(local, reader.session_id).unwrap();
    wait(
        session_node(reader.session_id)
            .unwrap()
            .files_linked(giver.device_id()),
    )
    .unwrap();
    assert_eq!(declared(reader.session_id), std::slice::from_ref(&house_id));
    close_session(reader.session_id).unwrap();
    metadata()
        .execute_batch("DROP TRIGGER refuse_hello")
        .unwrap();
    let reader = reopen();
    assert!(declared(reader.session_id).is_empty());
    assert!(
        giver
            .endpoint()
            .bound_sockets()
            .iter()
            .all(|s| s.ip().is_loopback())
    );
    let asker = session_node(reader.session_id).unwrap();
    connect_sessions(local, reader.session_id).unwrap();
    let get = async |byte: u8| {
        giver.files_loaded().await.unwrap();
        giver.files_linked(asker.device_id()).await.unwrap();
        let conn = asker.endpoint().files(giver.device_id()).await.unwrap();
        get_blob(conn, iroh_blobs::Hash::new(attachment(byte))).await
    };
    let before = wait(get(0)).unwrap();
    assert!(before[..] == [0; 70001]);
    let dir = trial.dir.path().join("peer");
    let sender = open_local_session(dir.to_str().unwrap().into(), true)
        .unwrap()
        .session_id;
    let other = hex::encode_upper(session_node(sender).unwrap().device_id().as_bytes());
    take_roster(sender, trial.roster()).unwrap();
    let mut members = vec![house.member_id_hex];
    let mut private = Vec::new();
    for (name, byte) in [("direct", 2), ("group", 3)] {
        let dm = do_create_dm(sender, members.clone()).unwrap().dm_id_hex;
        let path = trial.dir.path().join(format!("{name}.bin"));
        fs::write(&path, vec![byte; 70001]).unwrap();
        let file = choose_file(sender, dm.clone(), path.to_str().unwrap().into(), false)
            .unwrap()
            .unwrap();
        let files = looked(sender, vec![file]).unwrap();
        let sent = do_send_post(
            sender,
            dm.clone(),
            name.into(),
            name.into(),
            name.into(),
            None,
            files,
        )
        .unwrap();
        private.push((dm, sent.item.unwrap()));
        members.push(reader.member_id_hex.clone());
    }
    do_withdraw_post(sender, chat.into(), "take back".into(), first.into(), false).unwrap();
    let mut state = giver.watch_state();
    connect_sessions(sender, local).unwrap();
    let request = WindowRequestDto {
        chat_id_hex: chat.into(),
        feature: FeatureDto::Chat,
        item: Some(first.into()),
        limit: 10,
        at: None,
    };
    loop {
        state.borrow_and_update();
        let page = read_window(local, &request).unwrap();
        if rows(&page)
            .iter()
            .any(|r| r.id == first && r.status == RowStatusDto::Deleted)
        {
            break;
        }
        wait(state.changed()).unwrap();
    }
    // Prove both private messages actually made it to House.
    for (dm, item) in private {
        let window = WindowRequestDto {
            chat_id_hex: dm,
            item: None,
            ..request.clone()
        };
        loop {
            state.borrow_and_update();
            let page = read_window(local, &window).unwrap();
            if let Some(row) = rows(&page).iter().find(|r| r.id == item) {
                assert_eq!(row.body.chat.as_ref().unwrap().files.len(), 1);
                break;
            }
            wait(state.changed()).unwrap();
        }
    }
    close_session(sender).unwrap();
    wait(giver.files_rest()).unwrap();
    let refused = wait(get(0)).expect_err("a pin alone grants no offer");
    assert_eq!(refused.iroh_error_code(), Some(ERR_PERMISSION));
    let live = wait(get(1)).unwrap();
    assert!(live[..] == attachment(1));

    // Repost the withdrawn bytes only in the second channel. The pin
    // saves room, but only receiving them here authorizes an offer.
    let second = mirrored_channel(network(), 1);
    let channel = hex::encode(second.as_bytes());
    let sender = open_local_session(dir.to_str().unwrap().into(), true)
        .unwrap()
        .session_id;
    let path = trial.dir.path().join("before.bin");
    let file = choose_file(
        sender,
        channel.clone(),
        path.to_str().unwrap().into(),
        false,
    )
    .unwrap()
    .unwrap();
    let files = looked(sender, vec![file]).unwrap();
    do_send_post(
        sender,
        channel,
        "repost".into(),
        "repost".into(),
        "repost".into(),
        None,
        files,
    )
    .unwrap();
    giver.let_come(Some(0));
    let mut requests = giver.file_requests();
    connect_sessions(sender, local).unwrap();
    wait(async {
        let row = || {
            giver
                .file_table()
                .unwrap()
                .into_iter()
                .find(|r| r.key.chat == second && r.file.size == 70001)
                .unwrap()
        };
        let check = async {
            requests.changed().await.unwrap();
            let (_, hash, at) = requests.borrow_and_update().unwrap();
            assert_eq!((hash, at), (row().file.hash, 0));
            assert_eq!(row().bytes, lalia_node::Bytes::Local);
            assert!(row().stored);
            let mut changed = giver.watch_files();
            giver.let_come(None);
            while row().bytes != lalia_node::Bytes::Here {
                changed.changed().await.unwrap();
            }
        };
        tokio::select! {
            done = giver.keep_house(1_118_578, || {}) => panic!("keeping stopped: {done:?}"),
            () = check => {}
        }
    });
    close_session(sender).unwrap();
    wait(giver.files_rest()).unwrap();
    assert!(wait(get(0)).unwrap()[..] == [0; 70001]);
    let stored = wait(giver.stored_files()).unwrap().unwrap();
    for bytes in [before, live] {
        let hash = iroh_blobs::Hash::new(bytes);
        assert!(stored.iter().any(|h| h.as_bytes() == hash.as_bytes()));
    }
    drop(asker);
    close_session(reader.session_id).unwrap();
    close_session(local).unwrap();
    // An ordinary member with the same saved declaration is not House.
    let db = metadata();
    assert_eq!(
        db.execute(
            "INSERT INTO meta(k,v) SELECT 'hello:'||?1,v FROM meta WHERE k='hello:'||upper(?2)",
            [&other, &house_id],
        )
        .unwrap(),
        1
    );
    drop(db);
    let reader = reopen();
    assert_eq!(declared(reader.session_id), [house_id]);
    close_session(reader.session_id).unwrap();
    let db = rusqlite::Connection::open_with_flags(
        trial.dir.path().join("house/lalia.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM house_sources", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 3, "only channel attachments can be queued");
    let bytes: i64 = db
        .query_row("SELECT sum(size) FROM house_pins", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bytes, 1_118_578);
}

fn recover(trial: &Trial, hash: &str) {
    use iroh_blobs::store::fs::options::Options;
    use lalia_node::AudienceId;
    use std::os::unix::fs::symlink;
    let dir = trial.dir.path();
    let folder = dir.join("exports");
    fs::create_dir(&folder).unwrap();
    let target = folder.join("before.bin");
    let save = |to: &str| {
        trial
            .action("save")
            .arg(hash)
            .arg(dir.join(to))
            .output()
            .unwrap()
    };
    // The disk-space checks needed an empty mount. Publish a real share
    // before taking its disk away and changing the configuration.
    let tv = dir.join("TV");
    fs::set_permissions(&tv, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(tv.join("sample.bin"), attachment(0)).unwrap();
    fs::set_permissions(&tv, fs::Permissions::from_mode(0o555)).unwrap();
    let mut running = trial.start(None);
    running.until("House: TV: published 0/1 files, 0/70001 bytes, mean 0.00 MB/s");
    running.stop("-TERM");
    drop(trial.server.asked());
    fs::rename(dir.join("TV"), dir.join("away")).unwrap();
    let db = rusqlite::Connection::open_with_flags(
        dir.join("house/lalia.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    // This connection sees every commit by another connection, even one
    // that merely rewrites a pin, a receipt or the state of a share.
    let revision = || {
        db.query_row::<i64, _, _>("PRAGMA data_version", [], |r| r.get(0))
            .unwrap()
    };
    let before = revision();
    let root: String = db
        .query_row("SELECT root FROM shares WHERE share<>x''", [], |r| r.get(0))
        .unwrap();
    assert_eq!(std::path::Path::new(&root), tv);
    let list = trial.action("list").output().unwrap();
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    let names = String::from_utf8(list.stdout).unwrap();
    assert_eq!(names.lines().count(), 3, "{names}");
    let mut aliases = names.lines().filter(|line| line.starts_with(hash));
    assert_eq!(aliases.clone().count(), 2);
    assert!(
        aliases
            .clone()
            .any(|line| line.contains("\twithdrawn\tkept "))
    );
    assert!(aliases.any(|line| line.contains("\tlive\tkept ")));
    let live = attachment(1);
    let live_hash = hex::encode(iroh_blobs::Hash::new(&live).as_bytes());
    assert!(names.contains(&format!("{live_hash}\t1048577\t\"while away.bin\"\t")));
    let longer = trial
        .action("save")
        .arg(live_hash)
        .arg(&folder)
        .output()
        .unwrap();
    assert!(
        longer.status.success(),
        "{}",
        String::from_utf8_lossy(&longer.stderr)
    );
    let saved = folder.join("while away.bin");
    assert_eq!(fs::read(&saved).unwrap(), live);
    fs::remove_file(saved).unwrap();
    assert_eq!(revision(), before);
    // Deny access to General. The other channel must supply its own
    // receipt, even though the pin and General's full receipt remain.
    let database = || rusqlite::Connection::open(dir.join("house/lalia.sqlite3")).unwrap();
    let first = general(network());
    let second = mirrored_channel(network(), 1);
    let bytes = iroh_blobs::Hash::new(vec![0; 70001]);
    let remove = |chat: AudienceId| {
        assert_eq!(
            database()
                .execute("DELETE FROM chat_access WHERE chat=?1", [chat.as_bytes()])
                .unwrap(),
            1
        );
    };
    let restore = |chat: AudienceId| {
        database()
            .execute(
                "INSERT INTO chat_access(chat) VALUES(?1)",
                [chat.as_bytes()],
            )
            .unwrap();
    };
    let receipt = |chat: AudienceId, size: i64| {
        assert_eq!(
            database()
                .execute(
                    "UPDATE file_bytes SET reached=?1 WHERE chat=?2 AND hash=?3",
                    rusqlite::params![size, chat.as_bytes(), bytes.as_bytes()],
                )
                .unwrap(),
            1
        );
    };
    // Record the hash as after the stability check. Without a full
    // receipt only General can name this mount, even with its disk away.
    assert_eq!(
        database()
            .execute(
                "UPDATE shared_files SET hash=?1 WHERE path='sample.bin'",
                [bytes.as_bytes()],
            )
            .unwrap(),
        1
    );
    receipt(first, 70000);
    receipt(second, 70000);
    let both = trial.action("list").output().unwrap();
    assert!(both.status.success());
    let lines = String::from_utf8(both.stdout).unwrap();
    let path = tv.join("sample.bin");
    assert!(lines.contains(&format!("\twithdrawn\texternal: {path:?}")));
    assert!(lines.contains("\tlive\tno copy"));
    receipt(first, 70001);
    remove(first);
    let one = trial.action("list").output().unwrap();
    assert!(one.status.success());
    let lines = String::from_utf8(one.stdout).unwrap();
    assert_eq!(lines.lines().count(), 1);
    assert!(lines.contains("\tlive\tno copy"));
    assert!(!save("exports").status.success());
    receipt(second, 70001);
    // Even a raw alias with a separator and a newline is just one name.
    let name = |name: &str| {
        assert_eq!(
            database()
                .execute(
                    "UPDATE house_sources SET name=?1 WHERE chat=?2",
                    rusqlite::params![name, second.as_bytes()],
                )
                .unwrap(),
            1
        );
    };
    name("../escaped\n.bin");
    let before = revision();
    let one = trial.action("list").output().unwrap();
    assert!(one.status.success());
    let lines = String::from_utf8(one.stdout).unwrap();
    assert_eq!(lines.lines().count(), 1);
    assert!(lines.contains("\"../escaped\\n.bin\""));
    assert!(save("exports").status.success());
    let clean = folder.join("_._escaped.bin");
    assert_eq!(fs::read(&clean).unwrap(), attachment(0));
    fs::remove_file(clean).unwrap();
    assert_eq!(revision(), before);
    name("before.bin");
    remove(second);
    let none = trial.action("list").output().unwrap();
    assert!(none.status.success());
    assert!(none.stdout.is_empty());
    assert!(!save("exports").status.success());
    restore(first);
    // Leave only the withdrawn reference readable during recovery.
    // All three are writable: one published, one pending, one configured.
    fs::create_dir(dir.join("TV")).unwrap();
    let pending = dir.join("pending");
    fs::create_dir(&pending).unwrap();
    database()
        .execute(
            "INSERT INTO shares(chat,share,root,looked) VALUES(?1,x'',?2,0)",
            rusqlite::params![first.as_bytes(), pending.to_str().unwrap()],
        )
        .unwrap();
    let before = revision();
    fs::set_permissions(dir.join("Movies"), fs::Permissions::from_mode(0o755)).unwrap();
    trial.configure(&["Movies"]);
    symlink(&folder, dir.join("linked")).unwrap();
    for to in [
        "linked",
        "peer",
        "house/lalia.sqlite3-files",
        "TV",
        "pending",
        "Movies",
    ] {
        assert!(!save(to).status.success(), "{to}");
    }
    fs::remove_dir(dir.join("TV")).unwrap();
    trial.configure(&["TV"]);
    let original = dir.join("before.bin");
    symlink(&original, &target).unwrap();
    assert!(!save("exports").status.success());
    assert!(target.is_symlink());
    fs::remove_file(&target).unwrap();
    let stored = Options::new(&dir.join("house/lalia.sqlite3-files"))
        .path
        .data_path(&bytes);
    let good = fs::read(&stored).unwrap();
    assert_eq!(good, [0; 70001]);
    fs::remove_file(&stored).unwrap();
    assert!(!save("exports").status.success());
    assert!(folder.read_dir().unwrap().next().is_none());
    fs::write(&stored, vec![7; 70001]).unwrap();
    assert!(!save("exports").status.success());
    assert!(folder.read_dir().unwrap().next().is_none());
    fs::write(&stored, &good).unwrap();
    let saved = save("exports");
    assert!(
        saved.status.success(),
        "{}",
        String::from_utf8_lossy(&saved.stderr)
    );
    assert_eq!(fs::read(&target).unwrap(), good);
    assert_eq!(target.metadata().unwrap().permissions().mode() & 0o177, 0);
    fs::write(&target, "mine").unwrap();
    assert!(!save("exports").status.success());
    assert_eq!(fs::read(target).unwrap(), b"mine");
    assert_eq!(fs::read(original).unwrap(), good);
    assert_eq!(fs::read(stored).unwrap(), good);
    assert_eq!(revision(), before);
    database()
        .execute("DELETE FROM shares WHERE share=x''", [])
        .unwrap();
    restore(second);
    fs::rename(dir.join("away"), dir.join("TV")).unwrap();
    assert!(trial.server.asked().is_empty());
}

#[test]
fn catches_up_after_restart_and_keeps_signed_removal() {
    let trial = Trial::new();
    trial.configure(&["TV"]);
    let tv = trial.dir.path().join("TV");
    fs::set_permissions(&tv, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(tv.join("sample.bin")).unwrap();
    fs::set_permissions(&tv, fs::Permissions::from_mode(0o555)).unwrap();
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
    let keeping =
        |n: &lalia_node::sync::Node| n.channels(&[], |_| Default::default()).unwrap().keeping;
    assert!(keeping(&node).is_empty());
    let sockets = node.endpoint().bound_sockets();
    let port = sockets.iter().find(|s| s.is_ipv4()).unwrap().port();
    let chat = peer.default_chat_id_hex.clone();
    let caught = "House: active; channels caught up with a peer: 2/2";
    let posts = ["before", "while away"];
    let mut sent = Vec::new();
    let config = trial.dir.path().join("config");
    let original = fs::read_to_string(&config).unwrap();
    assert!(!trial.action("list").output().unwrap().status.success());
    for (i, text) in posts.iter().enumerate() {
        let path = trial.dir.path().join(format!("{text}.bin"));
        fs::write(&path, attachment(u8::try_from(i).unwrap())).unwrap();
        let file = choose_file(
            peer.session_id,
            chat.clone(),
            path.to_str().unwrap().to_owned(),
            false,
        )
        .unwrap()
        .unwrap();
        let files = looked(peer.session_id, vec![file]).unwrap();
        let answer = do_send_post(
            peer.session_id,
            chat.clone(),
            text.to_string(),
            text.to_string(),
            text.to_string(),
            None,
            files,
        )
        .unwrap();
        sent.push(answer.item.unwrap());
        if i == 1 {
            // Catch one older attachment from the initial scan and one
            // that arrives from the ordinary peer after the restart.
            fs::write(&config, format!("{original}keep=1GB\n")).unwrap();
            let mut alone = trial.start(None);
            alone.until("House: channel files kept: 0 (0 bytes); waiting: 1 (70001 bytes); damaged, no source: 0 (0 bytes); skipped: 0 bridge (0 bytes), 0 on mounts (0 bytes), 0 over limit, 0 withdrawn, 0 conflicting sizes");
            assert!(!trial.action("list").output().unwrap().status.success());
            alone.stop("-TERM");
            let gaps = trial.action("list").output().unwrap();
            assert!(
                gaps.status.success(),
                "{}",
                String::from_utf8_lossy(&gaps.stderr)
            );
            assert!(
                String::from_utf8(gaps.stdout)
                    .unwrap()
                    .contains("\tlive\tno copy")
            );
            // A persisted request must wait for the inventory and the
            // operator's budget. Once enabled, try both sides of the
            // space check without requiring a real disk to fill.
            for limit in [0, 1_000_000_000] {
                let session = trial.offline().session_id;
                let local = session_node(session).unwrap();
                wait(async {
                    use lalia_node::sync::files::FileState;
                    local.files_ready().await.unwrap();
                    local.set_free_room(Some(70000)).await.unwrap();
                    let (send, told) = tokio::sync::oneshot::channel();
                    let keep = local.keep_house(limit, || {
                        send.send(()).unwrap();
                    });
                    tokio::select! {
                        done = keep => panic!("keeping stopped: {done:?}"),
                        news = told => news.unwrap(),
                    }
                    let counts = local.house_progress().await.unwrap();
                    assert_eq!((counts.waiting, counts.remaining), (1, 70001));
                    let state = || {
                        local
                            .files(&[general(network())])
                            .into_iter()
                            .find(|(row, _)| row.file.size == 70001)
                            .unwrap()
                            .1
                    };
                    local.files_rest().await.unwrap();
                    if limit == 0 {
                        assert!(!matches!(state(), FileState::NoRoom(_)));
                    } else {
                        let mut changed = local.watch_files();
                        loop {
                            changed.borrow_and_update();
                            if let FileState::NoRoom(short) = state() {
                                assert_eq!(short.missing, 1);
                                break;
                            }
                            changed.changed().await.unwrap();
                        }
                        assert_eq!(
                            local.house_pause().as_deref(),
                            Some("waiting for disk space; minimum shortfall in bytes: 1")
                        );
                        local.set_free_room(Some(70001)).await.unwrap();
                        while matches!(state(), FileState::NoRoom(_)) {
                            changed.changed().await.unwrap();
                        }
                        assert_eq!(local.house_pause(), None);
                        // No byte can arrive between observing the request
                        // and taking away the last byte of free space.
                        local.let_come(Some(0));
                        let mut requests = local.file_requests();
                        connect_sessions(session, peer.session_id).unwrap();
                        requests.changed().await.unwrap();
                        let (peer, _, at) = requests.borrow_and_update().unwrap();
                        assert_eq!((peer, at), (node.device_id(), 0));
                        assert!(matches!(state(), FileState::Fetching { .. }));
                        local.set_free_room(Some(70000)).await.unwrap();
                        local.files_rest().await.unwrap();
                        assert!(matches!(state(), FileState::NoRoom(short) if short.missing == 1));
                        assert_eq!(local.house_transfers().downloaded, 0);

                        // Now there is room but a write actually fails.
                        // A later restart must reconcile any durable bytes.
                        local.fail_next_file_write("disk full".into());
                        local.set_free_room(Some(70001)).await.unwrap();
                        requests.changed().await.unwrap();
                        local.let_come(None);
                        while !matches!(state(), FileState::StoreFault(_)) {
                            changed.changed().await.unwrap();
                        }
                        assert_eq!(
                            local.house_pause().as_deref(),
                            Some("downloads paused: disk full")
                        );
                        assert_eq!(local.house_transfers().downloaded, 70001);
                    }
                });
                drop(local);
                close_session(session).unwrap();
            }
        }
        let mut active = trial.start(Some(port));
        active.until(caught);
        if i == 1 {
            let complete = "House: channel files kept: 2 (1.12 MB); waiting: 0 (0 bytes); damaged, no source: 0 (0 bytes); skipped: 0 bridge (0 bytes), 0 on mounts (0 bytes), 0 over limit, 0 withdrawn, 0 conflicting sizes";
            if !active.log.iter().any(|line| line == complete) {
                active.until(complete);
            }
        }
        active.stop(["-TERM", "-INT"][i]);
        assert_eq!(
            keeping(&node),
            if i == 0 {
                Default::default()
            } else {
                [device].into()
            }
        );
        let session = trial.offline();
        {
            let local = session_node(session.session_id).unwrap();
            wait(local.files_ready()).unwrap();
            let table = local.file_table().unwrap();
            let attachments: Vec<_> = table
                .iter()
                .filter(|r| matches!(r.file.size, 70001 | 1_048_577))
                .collect();
            assert_eq!(attachments.len(), 2 * i);
            assert!(
                attachments
                    .iter()
                    .all(|r| r.bytes == lalia_node::Bytes::Here && r.stored)
            );
        }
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
    fs::write(&config, original).unwrap();
    drop(node);
    close_session(peer.session_id).unwrap();
    offers(&trial, &chat, &sent[0]);
    let hash = hex::encode(iroh_blobs::Hash::new(vec![0; 70001]).as_bytes());
    recover(&trial, &hash);
    let dir = trial.dir.path().join("peer");
    let metadata = || rusqlite::Connection::open(dir.join("lalia.sqlite3")).unwrap();
    let hint: Vec<u8> = metadata()
        .query_row(
            "SELECT v FROM meta WHERE k='hello:'||hex(?1)",
            [device.as_bytes()],
            |r| r.get(0),
        )
        .unwrap();
    let peer = open_local_session(dir.to_str().unwrap().into(), true).unwrap();
    let node = session_node(peer.session_id).unwrap();
    assert_eq!(keeping(&node), [device].into(), "remembered offline");
    let sockets = node.endpoint().bound_sockets();
    let port = sockets.iter().find(|s| s.is_ipv4()).unwrap().port();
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
    assert_eq!(keeping(&node), [device].into(), "paused, still keeping");
    assert_eq!(node.contact(device), lalia_proto::link::State::Linked);
    trial.server.here().by(FOUNDER, Change::Remove { member });
    take_roster(peer.session_id, trial.roster()).unwrap();
    assert!(keeping(&node).is_empty());
    active.until("House: active; channels caught up with a peer: 0/3");
    assert_ne!(node.contact(device), lalia_proto::link::State::Linked);
    do_send_post(
        peer.session_id,
        chat.clone(),
        "removed".into(),
        "removed".into(),
        "removed".into(),
        None,
        vec![],
    )
    .unwrap();
    active.stop("-TERM");
    close_session(peer.session_id).unwrap();
    let db = metadata();
    let remembered = |db: &rusqlite::Connection| {
        db.prepare("SELECT 1 FROM meta WHERE k='hello:'||hex(?1)")
            .unwrap()
            .exists([device.as_bytes()])
            .unwrap()
    };
    assert!(!remembered(&db));
    // An older reader can accept that same removal and leave the hint.
    db.execute(
        "INSERT INTO meta(k,v) VALUES('hello:'||hex(?1),?2)",
        rusqlite::params![device.as_bytes(), hint],
    )
    .unwrap();
    assert!(remembered(&db));
    drop(db);
    let restarted = open_local_session(dir.to_str().unwrap().into(), true).unwrap();
    assert!(keeping(&session_node(restarted.session_id).unwrap()).is_empty());
    close_session(restarted.session_id).unwrap();
    assert!(!remembered(&metadata()));
    let offline = trial.offline().session_id;
    let request = WindowRequestDto {
        chat_id_hex: chat,
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    let after = read_window(offline, &request).unwrap();
    let kept = rows(&after);
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].id, sent[0]);
    assert_eq!(kept[0].status, RowStatusDto::Deleted);
    assert_eq!(kept[1].id, sent[1]);
    assert_eq!(kept[1].body.chat.as_ref().unwrap().text, posts[1]);
    close_session(offline).unwrap();
    trial.server.way(Way::Answer);
    trial.waits("reports removal");
    // A bare refusal stops this run. A signed removal also survives restart.
    trial.server.says(&format!(
        r#"{{"roster":"{}"}}"#,
        STANDARD.encode(trial.roster())
    ));
    // Kill the real House between the signed removal and store shutdown.
    // A recovery command that missed the WAL would see the old permission.
    let mut cmd = trial.command();
    cmd.env("LALIA_TEST_HOUSE_BEFORE_CLOSE", "1");
    let mut crashing = Trial::spawn(cmd, Stdio::piped());
    crashing.until("House: signed removal before close");
    crashing.child.kill().unwrap();
    assert!(!crashing.child.wait().unwrap().success());
    let home = trial.dir.path().join("house");
    assert!(home.join("lalia.sqlite3-wal").metadata().unwrap().len() > 32);
    let db = home.join("lalia.sqlite3");
    let old = trial.dir.path().join("without-wal");
    fs::copy(&db, &old).unwrap();
    let saved = |path| {
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row::<Vec<u8>, _, _>("SELECT v FROM meta WHERE k='latest_roster_env'", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    assert_ne!(saved(old), trial.roster());
    let list = trial.action("list").output().unwrap();
    assert!(!list.status.success());
    assert!(list.stdout.is_empty());
    assert!(
        String::from_utf8(list.stderr)
            .unwrap()
            .contains("active ordinary member")
    );
    let save = trial
        .action("save")
        .arg(&hash)
        .arg(trial.dir.path())
        .output()
        .unwrap();
    assert!(!save.status.success());
    assert!(
        String::from_utf8(save.stderr)
            .unwrap()
            .contains("active ordinary member")
    );
    assert_eq!(saved(db), trial.roster());
    let mut active = trial.start(None);
    active.until("House: removed from the network.");
    let reopened = trial.offline().session_id;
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
    let list = trial.action("list").output().unwrap();
    assert!(!list.status.success());
    assert!(list.stdout.is_empty());
    let save = trial
        .action("save")
        .arg(hash)
        .arg(trial.dir.path())
        .output()
        .unwrap();
    assert!(!save.status.success());
    assert!(
        String::from_utf8(save.stderr)
            .unwrap()
            .contains("active ordinary member")
    );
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
    let local = trial.offline();
    close_session(local.session_id).unwrap();
    active.stop("-TERM");
    drop(node);
    close_session(peer.session_id).unwrap();
}

#[test]
fn a_restart_skips_an_omitted_share_once_and_publishes_a_new_one() {
    use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
    use iroh_blobs::store::{fs::FsStore, mem::MemStore};

    let trial = Trial::new();
    trial.configure(&["Calibre Library"]);
    trial.approve();
    let config = trial.dir.path().join("config");
    let original = fs::read_to_string(&config).unwrap();
    let db = trial.dir.path().join("house/lalia.sqlite3");
    let mut plain = trial.start(None);
    plain.until("House: joined");
    let log = plain.stop("-TERM");
    assert!(!log.iter().any(|line| line.contains("channel file limit")));
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        assert_eq!(conn.query_row::<i64, _, _>(
            "SELECT count(*) FROM sqlite_schema WHERE name IN ('house_sources','house_pins','house_scan')",
            [], |r| r.get(0)).unwrap(), 0);
    }
    // The previous program left bytes without receipts. Count only the
    // pieces actually here, even when there is a hole before the last one.
    let run = tokio::runtime::Runtime::new().unwrap();
    let path = trial.dir.path().join("house/lalia.sqlite3-files");
    let (whole, partial) = run.block_on(async {
        let store = FsStore::load(&path).await.unwrap();
        let tag = store
            .blobs()
            .add_bytes(vec![3; 70001])
            .temp_tag()
            .await
            .unwrap();
        let whole = tag.hash();
        drop(tag);
        let source = MemStore::new();
        let partial = source.blobs().add_bytes(vec![5; 65543]).await.unwrap().hash;
        let pieces = ChunkRanges::bytes(0..16384) | ChunkRanges::bytes(65536..65543);
        let bytes = source
            .blobs()
            .export_bao(partial, pieces.clone())
            .bao_to_vec()
            .await
            .unwrap();
        store
            .blobs()
            .import_bao_bytes(partial, pieces, bytes)
            .await
            .unwrap();
        store.sync_db().await.unwrap();
        store.shutdown().await.unwrap();
        (whole, partial)
    });
    fs::write(&config, format!("{original}keep=5TB")).unwrap();
    let mut first = trial.start(None);
    first.until("House: channel file limit: 5000000000000 bytes");
    first.until("House: Calibre Library: reading");
    first.stop("-TERM");

    // A later stop can leave a superseded list awaiting collection.
    // Only the first inventory protects unexplained bytes.
    let litter = run.block_on(async {
        let store = FsStore::load(path).await.unwrap();
        let tag = store
            .blobs()
            .add_bytes(vec![7; 70002])
            .temp_tag()
            .await
            .unwrap();
        let hash = tag.hash();
        drop(tag);
        store.sync_db().await.unwrap();
        store.shutdown().await.unwrap();
        hash
    });
    let session = trial.offline().session_id;
    let node = session_node(session).unwrap();
    run.block_on(node.files_ready()).unwrap();
    let held = run.block_on(node.stored_files()).unwrap().unwrap();
    assert!(!held.iter().any(|h| h.as_bytes() == litter.as_bytes()));
    for hash in [whole, partial] {
        assert!(
            held.iter().any(|h| h.as_bytes() == hash.as_bytes()),
            "lost {hash}"
        );
    }
    assert!(node.file_table().unwrap().iter().all(|r| {
        let hash = r.file.hash.as_bytes();
        hash != whole.as_bytes() && hash != partial.as_bytes()
    }));
    drop(node);
    close_session(session).unwrap();
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let charge: (i64, i64) = conn
            .query_row("SELECT count(*),sum(size) FROM house_pins", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(charge, (2, 70001 + 16391));
    }

    fs::write(&config, format!("{original}keep=0GB")).unwrap();
    let mut paused = trial.start(None);
    paused.until("House: channel file limit: 0 bytes");
    paused.stop("-TERM");
    trial.configure(&["Movies"]);
    let mut restarted = trial.start(None);
    restarted.until("House: channel file limit: 0 bytes");
    // The initial list appears before the 60-second file stability check.
    restarted.until("House: Movies: published 0/1 files, 0/6 bytes, mean 0.00 MB/s");
    let log = restarted.stop("-TERM");
    assert!(
        log.iter().any(|line| line.starts_with(
            "House: on disk: complete files: 1 (70001 bytes), partial files: 1 (16391 bytes), "
        )),
        "{log:?}"
    );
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
    let id = trial.offline().session_id;
    // The receipt confirms storage. House can still have saved work to
    // install the sender's key and admit the message, even in a Ready chat.
    let house = session_node(id).unwrap();
    let mut progress = house.watch_progress().unwrap();
    while !house.jobs(0).unwrap().is_empty() {
        assert!(house.stalled_work().is_empty());
        wait(progress.changed()).unwrap();
    }
    drop(house);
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
    assert_eq!(window.status.state, StateDto::Ready);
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
