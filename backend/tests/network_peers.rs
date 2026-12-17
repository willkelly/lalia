//! Exercise the public CLI and JSON Lines interface over an Alice—Bob—Carol
//! network. Alice and Carol never exchange addresses or invite each other.
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    net::UdpSocket,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use lalia::recovery::Code;
use serde_json::{Value, json};

#[path = "network_peers/burst.rs"]
mod burst;
#[path = "network_peers/calendar.rs"]
mod calendar;
#[path = "network_peers/commands.rs"]
mod commands;
#[path = "network_peers/controls.rs"]
mod controls;
#[path = "network_peers/direct.rs"]
mod direct;
#[path = "network_peers/discord.rs"]
mod discord;
#[path = "network_peers/files.rs"]
mod files;
#[path = "network_peers/holders.rs"]
mod holders;
#[path = "network_peers/local_history.rs"]
mod local_history;
#[path = "network_peers/notes.rs"]
mod notes;
#[path = "network_peers/ordinary.rs"]
mod ordinary;
#[path = "network_peers/pairing.rs"]
mod pairing;

const SAFE: &str = "#safe-mode";

#[test]
fn help_does_not_create_a_profile() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["--help", "-h"] {
        let output = Command::new(current_peer())
            .current_dir(dir.path())
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stdout.starts_with(b"usage: lalia-peer "));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

type Post<'a> = (&'a str, &'a str, &'a str);

struct Profile<'a> {
    binary: &'a Path,
    dir: PathBuf,
}

// The CLI signs a concrete contact before the peer starts, and each
// restart must bind that same address. A free port on 127.0.0.1 can be
// reassigned to another fixture while the owner is offline. Give each
// contact its own loopback IP in the Linux test network namespace.
fn peer_socket() -> UdpSocket {
    #[cfg(target_os = "linux")]
    let ip = {
        use std::sync::atomic::{AtomicU16, Ordering};
        static NEXT: AtomicU16 = AtomicU16::new(1);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        assert_ne!(n, 0, "out of test loopback addresses");
        let [hi, lo] = n.to_be_bytes();
        [127, 1, hi, lo]
    };
    #[cfg(not(target_os = "linux"))]
    let ip = [127, 0, 0, 1];
    UdpSocket::bind((std::net::Ipv4Addr::from(ip), 0)).unwrap()
}

/// Invite each member through its immediate predecessor only.
fn chain<'a, const N: usize>(dir: &Path, binary: &'a Path, names: [&str; N]) -> [Profile<'a>; N] {
    chain_with(dir, binary, names, |_| {})
}

fn chain_with<'a, const N: usize>(
    dir: &Path,
    binary: &'a Path,
    names: [&str; N],
    provisioned: impl Fn(&Profile<'_>),
) -> [Profile<'a>; N] {
    let profiles = names.map(|name| Profile {
        binary,
        dir: dir.join(name),
    });
    let ports = [(); N].map(|_| peer_socket());
    let addresses = ports
        .each_ref()
        .map(|s| s.local_addr().unwrap().to_string());
    let pin = profiles[0].network(&["create", &addresses[0], "--name", names[0]]);
    provisioned(&profiles[0]);
    let file = dir.join("exchange.json");
    let path = file.to_str().unwrap();
    for i in 1..N {
        fs::write(&file, &pin).unwrap();
        fs::write(
            &file,
            profiles[i].network(&["request", &addresses[i], path, "--name", names[i]]),
        )
        .unwrap();
        fs::write(&file, profiles[i - 1].network(&["invite", path])).unwrap();
        profiles[i].network(&["join", path]);
        provisioned(&profiles[i]);
    }
    profiles
}

impl Profile<'_> {
    // A fresh chat has already committed private block state before the
    // first post. Fail the append without losing that verified prefix.
    fn block_journal(&self) -> impl FnOnce() {
        let journal = self.dir.join("network.journal");
        let saved = self.dir.join("saved-journal");
        fs::rename(&journal, &saved).unwrap();
        fs::create_dir(&journal).unwrap();
        move || {
            fs::remove_dir(&journal).unwrap();
            fs::rename(saved, journal).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    fn select_sqlite(&self) {
        self.network(&["use-sqlite"]);
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(self.binary);
        cmd.arg(&self.dir);
        cmd
    }

    fn network(&self, args: &[&str]) -> Vec<u8> {
        let mut command = self.command();
        if matches!(args, ["create" | "request", ..]) {
            let (input, mut writer) = io::pipe().unwrap();
            let code = Code::generate().unwrap().encode();
            writeln!(writer, "{}", code.as_str()).unwrap();
            command.stdin(input);
        }
        let result = command.arg("network").args(args).output().unwrap();
        assert!(
            result.status.success(),
            "{:?} network {args:?}: {}",
            self.dir,
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    fn start<'a>(&self, scope: &'a thread::Scope<'a, '_>) -> Peer {
        // These fixtures exercise an explicit chain of exchanged contacts.
        // The incompatible build is from this same tree and also defaults
        // to member discovery. Historical readers predate the direct flag.
        // Relay tests use start_with to exercise other startup policies.
        let mut command = self.command();
        if self.binary == current_peer()
            || env::var_os("LALIA_NEXT_PEER").as_deref() == Some(self.binary.as_os_str())
        {
            command.env("LALIA_RELAY", "direct");
        }
        self.start_with(scope, command)
    }

    fn start_with<'a>(&self, scope: &'a thread::Scope<'a, '_>, command: Command) -> Peer {
        let mut peer = Peer::spawn(scope, command);
        peer.send(json!({"op":"snapshot"}));
        peer
    }
}

impl Peer {
    fn spawn<'a>(scope: &'a thread::Scope<'a, '_>, mut command: Command) -> Peer {
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, updates) = mpsc::channel();
        let mut peer = Peer {
            child,
            updates,
            seq: 0,
            view: Value::Null,
        };
        let stdout = peer.child.stdout.take().unwrap();
        scope.spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        peer
    }
}

struct Peer {
    child: Child,
    updates: mpsc::Receiver<String>,
    seq: u64,
    view: Value,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn online(view: &Value, endpoint: &str) -> bool {
    view["routes"][endpoint]["status"] == "online"
}

impl Peer {
    fn stop(mut self) {
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
    }

    #[track_caller]
    fn until(&mut self, ready: impl Fn(&Value) -> bool) {
        // Only a watchdog for a missing push. Never infer success from silence.
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.view.is_null() || !ready(&self.view) {
            let line = self
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| panic!("{e}; last snapshot: {}", self.view));
            let next: Value = serde_json::from_str(&line).unwrap();
            if !next["error"].is_null() {
                assert_eq!(next["seq"], self.seq);
                assert!(
                    next["error"] == next["network_read_only"]
                        || next["error"] == next["file_error"],
                    "{next}"
                );
            }
            assert!(next.get("remote_endpoint").is_none(), "{next}");
            assert!(next.get("safe_mode").is_none(), "{next}");
            assert!(next.get("update_needed").is_none(), "{next}");
            if !self.view.is_null() {
                assert_eq!(next["local_endpoint"], self.view["local_endpoint"]);
                assert_eq!(next["network_id"], self.view["network_id"]);
            }
            let routes = next["routes"].as_object().unwrap();
            assert_eq!(
                next["online"],
                routes.values().any(|r| r["status"] == "online"),
                "{next}"
            );
            self.view = next;
        }
    }

    #[track_caller]
    fn send(&mut self, mut action: Value) {
        self.seq += 1;
        let seq = self.seq;
        action["seq"] = seq.into();
        writeln!(self.child.stdin.as_mut().unwrap(), "{action}").unwrap();
        self.until(|s| s["seq"] == seq);
        assert!(self.view["error"].is_null(), "{}", self.view);
    }

    fn check_removed(&mut self) {
        self.until(|s| s["network_read_only"].is_string());
        self.check_read_only("membership");
    }

    fn check_read_only(&mut self, expected: &str) {
        let reason = self.view["network_read_only"].clone();
        assert!(reason.as_str().unwrap().contains(expected), "{reason}");
        assert_eq!(self.view["routes"], json!({}));
        assert!(self.view.get("network_safe_send").is_none());
        self.reject_post(SAFE);
    }

    fn reject_post(&mut self, chat: &str) {
        let reason = self.view["network_read_only"].clone();
        assert!(reason.is_string());
        self.seq += 1;
        let seq = self.seq;
        let command =
            json!({"op":"submit","chat":chat,"id":"4","text":"No longer relayed","seq":seq});
        writeln!(self.child.stdin.as_mut().unwrap(), "{command}").unwrap();
        self.until(|s| s["seq"] == seq);
        assert_eq!(self.view["error"], reason);
    }

    #[track_caller]
    fn submit<'a>(&mut self, posts: &mut Vec<Post<'a>>, post: Post<'a>) {
        let (author, id, text) = post;
        assert_eq!(self.view["local_endpoint"], author);
        self.send(json!({"op":"submit","chat":SAFE,"id":id,"text":text}));
        posts.push(post);
        self.history(posts);
    }

    #[track_caller]
    fn connected(&mut self, links: &[(&str, Option<&str>)]) {
        self.until(|s| links.iter().all(|(id, _)| online(s, id)));
        let routes = self.view["routes"].as_object().unwrap();
        assert_eq!(routes.len(), links.len(), "{routes:?}");
        for &(id, update) in links {
            let route = &routes[id];
            assert_eq!(route["safe_mode"], json!(update.map(|_| "text_only")));
            assert_eq!(route["update_needed"], json!(update));
        }
    }

    #[track_caller]
    fn history(&mut self, posts: &[Post<'_>]) {
        // Inventory can arrive newest first. A gap is not a delivered post.
        self.until(|s| {
            let rows = s["rows"].as_array().unwrap();
            rows.len() >= posts.len() && rows.iter().all(|r| r.get("gap").is_none())
        });
        let rows = self.view["rows"].as_array().unwrap();
        assert_eq!(rows.len(), posts.len(), "{rows:?}");
        for (row, &(author, id, text)) in rows.iter().zip(posts) {
            assert_eq!(row["chat"], SAFE);
            assert_eq!(row["text"], text, "{rows:?}");
            if self.view["local_endpoint"] == author {
                assert_eq!(row["author"], "will");
                assert_eq!(row["id"], id);
            } else {
                assert_eq!(row["author"], author, "{row}");
                assert_eq!(row["id"], format!("{author}:{id}"));
                assert_eq!(row["status"], "received");
            }
        }
    }
}

// The removed peer's snapshot precedes the final receipt. Wait for the
// sender's atomic commit before restarting either process.
#[cfg(target_os = "linux")]
fn receipt_watch(profile: &Profile<'_>) -> impl FnOnce() {
    use rustix::fs::inotify;
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&fd, &profile.dir, inotify::WatchFlags::MOVED_TO).unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = [std::mem::MaybeUninit::uninit(); 1024];
        let mut events = inotify::Reader::new(fd, &mut bytes);
        while let Ok(event) = events.next() {
            if event.file_name() == Some(c"network.notices") {
                let _ = tx.send(());
                break;
            }
            if event.events().contains(inotify::ReadFlags::IGNORED) {
                break;
            }
        }
    });
    move || {
        rx.recv_timeout(Duration::from_secs(60))
            .expect("missing removal receipt")
    }
}

#[test]
fn unreadable_removal_receipts_warn_without_displacing_display_warnings() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let alice = Profile {
        binary: &binary,
        dir: root.path().to_owned(),
    };
    let port = peer_socket();
    alice.network(&["create", &port.local_addr().unwrap().to_string()]);
    drop(port);
    let receipts = alice.dir.join("network.notices");
    fs::write(&receipts, b"truncated").unwrap();
    fs::write(alice.dir.join("network.display"), b"damaged").unwrap();
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        assert!(a.view["network_warning"].as_str().unwrap().contains("saw"));
        a.send(json!({"op":"submit","chat":SAFE,"id":"1","text":"Still writable"}));
        let event = &a.view["rows"][0]["event_id"];
        a.send(json!({"op":"displayed","chat":SAFE,"event_id":event}));
        let warning = a.view["network_warning"].as_str().unwrap();
        assert!(warning.contains("removal") && warning.contains("Check"));
        assert!(a.view["network_read_only"].is_null());
        a.stop();
    });
    assert_eq!(fs::read(receipts).unwrap(), b"truncated");
}

#[test]
fn offline_removal_preserves_old_receipts_and_clears_save_warnings() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol, dave] = ["alice", "bob", "carol", "dave"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    let ports = [(); 4].map(|_| peer_socket());
    let [a_addr, b_addr, c_addr, d_addr] = ports
        .each_ref()
        .map(|s| s.local_addr().unwrap().to_string());
    let file = root.path().join("exchange.json");
    let path = file.to_str().unwrap();
    let pin = alice.network(&["create", &a_addr]);
    for (peer, addr) in [(&bob, b_addr), (&carol, c_addr), (&dave, d_addr)] {
        fs::write(&file, &pin).unwrap();
        fs::write(&file, peer.network(&["request", &addr, path])).unwrap();
        fs::write(&file, alice.network(&["invite", path])).unwrap();
        peer.network(&["join", path]);
    }
    drop(ports);
    thread::scope(|scope| {
        for peer in [&bob, &carol, &dave] {
            let p = peer.start(scope);
            alice.network(&["remove", p.view["local_endpoint"].as_str().unwrap()]);
            p.stop();
        }
        let receipts = alice.dir.join("network.notices");
        // Even aligned files must contain strictly increasing tags.
        let malformed = [42; 64];
        fs::write(&receipts, malformed).unwrap();
        let a = alice.start(scope);
        assert!(
            a.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("removal")
        );
        let mut b = bob.start(scope);
        b.check_removed();
        a.stop();
        b.stop();
        assert_eq!(fs::read(&receipts).unwrap(), malformed);

        // Older tags need not match today's contacts or effective removals.
        // Start at the old limit (genesis, three invitations, three removals).
        let old = [1, 2, 3, 4, 5, 6, 7].map(|n| [n; 32]);
        fs::write(&receipts, old.as_flattened()).unwrap();
        let mut a = alice.start(scope);
        assert!(a.view["network_warning"].is_null());
        // Fail the atomic replacement only after a clean startup.
        fs::remove_file(&receipts).unwrap();
        fs::create_dir(&receipts).unwrap();
        let mut c = carol.start(scope);
        c.check_removed();
        a.until(|s| s["network_warning"].is_string());
        let warning = a.view["network_warning"].as_str().unwrap();
        assert!(warning.contains("save") && warning.contains("space"));
        assert!(a.view["seq"].is_null());
        assert!(a.view["network_read_only"].is_null());
        a.send(json!({"op":"submit","chat":SAFE,"id":"1","text":"Still writable"}));
        assert!(a.view["network_warning"].is_string());
        c.stop();

        fs::remove_dir(&receipts).unwrap();
        let mut d = dave.start(scope);
        d.check_removed();
        a.until(|s| s["network_warning"].is_null());
        assert!(a.view["seq"].is_null());
        a.stop();
        d.stop();

        // The successful write includes both deliveries and every old tag.
        let saved = fs::read(&receipts).unwrap();
        let (tags, tail) = saved.as_chunks::<32>();
        assert!(tail.is_empty());
        assert_eq!(tags.len(), old.len() + 2);
        assert!(old.iter().all(|tag| tags.contains(tag)));
        let a = alice.start(scope);
        assert!(a.view["network_warning"].is_null());
        a.stop();
    });
}

#[test]
fn an_offline_member_can_learn_of_removal_from_the_inviter_alone() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let profile = |name: &str| Profile {
        binary: &binary,
        dir: root.path().join(name),
    };
    let alice = profile("alice");
    let bob = profile("bob");
    let ports = [(); 2].map(|_| peer_socket());
    let [a_addr, b_addr] = ports
        .each_ref()
        .map(|s| s.local_addr().unwrap().to_string());
    let file = root.path().join("exchange.json");
    let path = file.to_str().unwrap();
    let pin = alice.network(&["create", &a_addr]);
    fs::write(&file, &pin).unwrap();
    fs::write(&file, bob.network(&["request", &b_addr, path])).unwrap();
    fs::write(&file, alice.network(&["invite", path])).unwrap();
    bob.network(&["join", path]);
    drop(ports);
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        let mut local = vec![];
        b.submit(&mut local, (&bid, "1", "Bob's local copy"));
        b.stop();
        #[cfg(target_os = "linux")]
        let other = {
            // Same identity and network, but Alice will remove Bob after
            // inviting Carol here, committing to a different control set.
            let other = profile("other");
            fs::create_dir(&other.dir).unwrap();
            for entry in fs::read_dir(&alice.dir).unwrap() {
                let entry = entry.unwrap();
                fs::copy(entry.path(), other.dir.join(entry.file_name())).unwrap();
            }
            other
        };
        alice.network(&["remove", &bid]);
        let mut a = alice.start(scope);
        let aid = a.view["local_endpoint"].as_str().unwrap().to_owned();
        let target =
            iroh::EndpointAddr::new(aid.parse().unwrap()).with_ip_addr(a_addr.parse().unwrap());
        let genesis = hex::decode(a.view["network_id"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let mut private = vec![];
        a.submit(&mut private, (&aid, "1", "After removal"));
        assert_eq!(a.view["routes"], json!({}));
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            tokio::time::timeout(
                Duration::from_secs(60),
                refuse_removal(&bob, &b_addr, target.clone(), genesis, || {}),
            )
            .await
            .expect("failed notice did not close");
        });
        #[cfg(target_os = "linux")]
        let committed = receipt_watch(&alice);
        let mut b = bob.start(scope);
        b.check_removed();
        b.history(&local);
        #[cfg(target_os = "linux")]
        committed();
        a.send(json!({"op":"snapshot"}));
        a.history(&private);
        assert_eq!(a.view["routes"], json!({}));
        a.stop();
        b.stop();
        #[cfg(target_os = "linux")]
        {
            // An unrelated invitation changes the roster tip. Sharing the
            // old address ensures TLS succeeds even if Bob is no longer
            // admitted, so exclusion is an explicit close, never a timeout.
            let carol = profile("carol");
            fs::write(&file, pin).unwrap();
            fs::write(&file, carol.network(&["request", &b_addr, path])).unwrap();
            alice.network(&["invite", path]);
            other.network(&["invite", path]);
            other.network(&["remove", &bid]);
            let receipts = alice.dir.join("network.notices");
            fs::copy(&receipts, other.dir.join("network.notices")).unwrap();
            let probe = |alice: &Profile<'_>, admitted| {
                let a = alice.start(scope);
                tokio::runtime::Runtime::new().unwrap().block_on(async {
                    let peer = test_endpoint(&bob, &b_addr).await;
                    let alpn = if peer.id() < target.id {
                        lalia::transport::ALPN
                    } else {
                        b"lalia/ready"
                    };
                    let link = peer.connect(target.clone(), alpn).await.unwrap();
                    let proof = link.accept_uni().await;
                    if admitted {
                        assert_eq!(proof.unwrap().read_to_end(32).await.unwrap().len(), 32);
                    } else {
                        assert!(matches!(
                            proof,
                            Err(iroh::endpoint::ConnectionError::ApplicationClosed(_))
                        ));
                    }
                    peer.close().await;
                });
                a.stop();
            };
            probe(&alice, false);
            probe(&other, true);
            let mut damaged = fs::read(&receipts).unwrap();
            damaged.push(0);
            fs::write(receipts, damaged).unwrap();
            probe(&alice, true);
        }
    });
}

#[test]
fn renaming_during_a_removal_notice_keeps_the_proof_on_the_same_connection() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob, carol] = chain(root.path(), &binary, ["Alice", "Bob", "Carol"]);
    let [b_addr, c_addr] = [&bob, &carol].map(|profile| {
        let settings: Value = serde_json::from_slice(&profile.network(&["connection"])).unwrap();
        settings["bind"].as_str().unwrap().to_owned()
    });
    thread::scope(|scope| {
        let c = carol.start(scope);
        let cid = c.view["local_endpoint"].as_str().unwrap().to_owned();
        c.stop();
        let mut b = bob.start(scope);
        let mut a = alice.start(scope);
        a.until(|s| s["network_member_count"] == 3);
        a.stop();
        alice.network(&["remove", &cid]);
        let mut a = alice.start(scope);
        b.until(|s| s["network_member_count"] == 2);
        let aid = a.view["local_endpoint"].as_str().unwrap().to_owned();
        let bid = b.view["local_endpoint"].as_str().unwrap().to_owned();
        let target =
            iroh::EndpointAddr::new(bid.parse().unwrap()).with_ip_addr(b_addr.parse().unwrap());
        let genesis = hex::decode(b.view["network_id"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            // Carol has the inventory, but hasn't requested the proof.
            // Bob both learns a remote claim and publishes his own.
            refuse_removal(&carol, &c_addr, target, genesis, || {
                a.send(json!({"op":"set_self_name","name":"Al"}));
                b.until(|s| s["network_names"][&aid]["self_name"] == "Al");
                b.send(json!({"op":"set_self_name","name":"Bo"}));
                a.until(|s| s["network_names"][&bid]["self_name"] == "Bo");
                assert!(b.view["routes"].get(&cid).is_none());
            })
            .await;
        });
        // A refused notice must remain available on reconnect.
        let mut c = carol.start(scope);
        c.check_removed();
        assert_eq!(c.view["network_names"][&aid]["self_name"], "Alice");
        assert_eq!(c.view["network_names"][&bid]["self_name"], "Bob");
        c.stop();
        b.stop();
        a.stop();
    });
}

async fn refuse_removal(
    bob: &Profile<'_>,
    addr: &str,
    target: iroh::EndpointAddr,
    genesis: [u8; 32],
    before_request: impl FnOnce(),
) {
    use lalia::{
        Ack,
        network_routes::{Event, Routes},
        transport,
    };
    let peer = test_endpoint(bob, addr).await;
    let mut routes = Routes::start(
        peer.clone(),
        vec![target],
        genesis,
        transport::CHAT_GENERATION,
    )
    .unwrap();
    let Some(Event::Online { connection, .. }) = routes.next().await else {
        panic!("missing removal route");
    };
    transport::answer(
        &connection,
        |page: Value| async move {
            let removal = page["controls"].as_array().unwrap().last().unwrap();
            before_request();
            json!({"want":[removal]})
        },
        || panic!("missing control inventory"),
    )
    .await
    .unwrap();
    transport::accept_message(&connection, |proof: Value| async move {
        assert!(proof["control"].is_string());
        Ack::Deferred {
            reason: "out of space".into(),
        }
    })
    .await
    .unwrap();
    connection.closed().await;
    drop(routes);
    peer.close().await;
}

async fn test_endpoint(profile: &Profile<'_>, addr: &str) -> iroh::Endpoint {
    let seed = fs::read(profile.dir.join("identity")).unwrap();
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .clear_ip_transports()
        .bind_addr(addr)
        .unwrap()
        .secret_key(iroh::SecretKey::from_bytes(
            seed.as_slice().try_into().unwrap(),
        ))
        .alpns(lalia::network_routes::alpns())
        .bind()
        .await
        .unwrap()
}

#[test]
fn an_expired_pending_packet_is_cleaned_up_on_start_without_blocking_sends() {
    use lalia_core::{
        Envelope,
        history::{PostGrant, channel::Channel},
        roster::Pin,
        signed::SigningKey,
    };
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let alice = Profile {
        binary: &binary,
        dir: root.path().to_owned(),
    };
    let port = peer_socket();
    let pin: Pin = serde_json::from_slice(
        &alice.network(&["create", &port.local_addr().unwrap().to_string()]),
    )
    .unwrap();
    drop(port);
    thread::scope(|scope| {
        let peer = alice.start(scope);
        let id = peer.view["local_endpoint"].as_str().unwrap().to_owned();
        let local = id.parse::<iroh::EndpointId>().unwrap();
        let genesis = hex::decode(peer.view["network_id"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        peer.stop();

        // Stale sidecars from older clients must not hold back cleanup.
        let clock = alice.dir.join("network.clock");
        assert!(!clock.exists());
        fs::write(&clock, b"damaged").unwrap();
        let log = || lalia::network_log::Log::open(&alice.dir, *local.as_bytes(), &[genesis]);
        // A malformed packet would be discarded independently of its age.
        let key = SigningKey::from_bytes(&[1; 32]);
        let grant = PostGrant {
            signing_key: key.verifying_key().to_bytes(),
            account: [2; 32],
            membership: [3; 32],
            device: [4; 32],
        };
        let channel =
            Channel::new(pin.network, pin.safe_conversation, vec![grant.clone()]).unwrap();
        let packet = channel
            .compose(
                &grant,
                &key,
                &Envelope {
                    id: "waiting".into(),
                    chat: SAFE.into(),
                    text: "pending".into(),
                    ts: Some(1),
                    reply: None,
                    extensions: Default::default(),
                },
            )
            .unwrap();
        let old = [&[2][..], &1i64.to_be_bytes(), &packet.bytes().unwrap()].concat();
        log().unwrap().append(&old).unwrap();
        let pending = alice.start(scope);
        assert!(pending.view["network_read_only"].is_null());
        assert!(pending.view["network_warning"].is_null());
        pending.stop();
        assert_eq!(fs::read(&clock).unwrap(), b"damaged");
        log()
            .unwrap()
            .replay(|record| {
                assert_ne!(record, old);
                Ok(())
            })
            .unwrap();

        let mut posts = vec![];
        let mut peer = alice.start(scope);
        peer.submit(&mut posts, (&id, "early", "before restart"));
        let first = peer.view["rows"][0]["event_id"].clone();
        assert!(peer.view["rows"][0]["ts"].as_i64().unwrap() > 1_000_000_000_000);
        peer.stop();
        let mut peer = alice.start(scope);
        peer.history(&posts);
        peer.send(json!({"op":"submit","chat":SAFE,"id":"early","text":"before restart"}));
        peer.history(&posts);
        assert_eq!(peer.view["rows"][0]["event_id"], first);
        assert!(peer.view["network_read_only"].is_null());
        let checkpoint = fs::read(alice.dir.join("network.stream")).unwrap();
        let time = i64::from_be_bytes(checkpoint[1..9].try_into().unwrap());
        assert_eq!(Some(time), peer.view["rows"][0]["ts"].as_i64());
        assert!(
            !checkpoint
                .windows(b"before restart".len())
                .any(|w| w == b"before restart")
        );
        assert!(log().is_err(), "lost the journal lock");
        peer.history(&posts);
        peer.submit(&mut posts, (&id, "1", "after restart"));
        peer.stop();
        let mut reopened = alice.start(scope);
        reopened.history(&posts);
        reopened.stop();
    });
}

#[test]
fn an_unsent_message_older_than_the_replay_guard_survives_restart() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let alice = Profile {
        binary: &binary,
        dir: root.path().to_owned(),
    };
    let port = peer_socket();
    alice.network(&["create", &port.local_addr().unwrap().to_string()]);
    drop(port);
    thread::scope(|scope| {
        let mut peer = alice.start(scope);
        let id = peer.view["local_endpoint"].as_str().unwrap().to_owned();
        let local = id.parse::<iroh::EndpointId>().unwrap();
        let genesis = hex::decode(peer.view["network_id"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let mut posts = vec![];
        peer.submit(&mut posts, (&id, "1", "already displayed"));
        peer.stop();
        // Simulate a cold boot with an old local receipt. Never change
        // the original signed bytes or use the author date as a floor.
        let mut log =
            lalia::network_log::Log::open(&alice.dir, *local.as_bytes(), &[genesis]).unwrap();
        let mut records = vec![];
        log.replay(|packet| {
            let mut record = packet.to_vec();
            if record[0] == 0 {
                record[1..9].copy_from_slice(&1i64.to_be_bytes());
            }
            records.push(record);
            Ok(())
        })
        .unwrap();
        log.replace(records).unwrap();
        drop(log);
        let mut peer = alice.start(scope);
        peer.history(&posts);
        // Nothing would be deleted: the only copy is still queued.
        assert!(peer.view["network_warning"].is_null());
        assert_eq!(peer.view["rows"][0]["status"], "queued");
        peer.submit(&mut posts, (&id, "2", "still offline"));
        peer.history(&posts);
        peer.stop();
        let mut peer = alice.start(scope);
        peer.history(&posts);
        assert_eq!(peer.view["rows"][0]["status"], "queued");
        peer.stop();
    });
}

#[test]
fn offline_sends_gain_a_durable_receipt_after_reconnecting() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let profile = |name: &str| Profile {
        binary: &binary,
        dir: root.path().join(name),
    };
    let alice = profile("alice");
    let bob = profile("bob");
    let ports = [(); 2].map(|_| peer_socket());
    let [alice_addr, b] = ports
        .each_ref()
        .map(|s| s.local_addr().unwrap().to_string());
    let file = root.path().join("exchange");
    let path = file.to_str().unwrap();
    fs::write(&file, alice.network(&["create", &alice_addr])).unwrap();
    fs::write(&file, bob.network(&["request", &b, path])).unwrap();
    fs::write(&file, alice.network(&["invite", path])).unwrap();
    bob.network(&["join", path]);
    drop(ports);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let id = a.view["local_endpoint"].as_str().unwrap().to_owned();
        assert!(a.view["network_warning"].is_null());
        let mut posts = vec![];
        a.submit(&mut posts, (&id, "1", "sent while offline"));
        assert_eq!(a.view["rows"][0]["status"], "queued");
        let pending = ["network.journal", "network.head"]
            .map(|name| (name, fs::read(alice.dir.join(name)).unwrap()));
        let mut b = bob.start(scope);
        a.until(|s| s["rows"][0]["status"] == "sent");
        b.history(&posts);
        b.stop();
        a.stop();
        // Restore Alice immediately before the receipt. Bob already
        // has this body, so he won't request another copy.
        for (name, bytes) in pending {
            fs::write(alice.dir.join(name), bytes).unwrap();
        }
        let mut a = alice.start(scope);
        assert!(a.view["network_warning"].is_null());
        assert!(a.view["network_read_only"].is_null());
        assert_eq!(a.view["rows"][0]["status"], "queued");
        let mut b = bob.start(scope);
        a.until(|s| s["rows"][0]["status"] == "sent");
        b.history(&posts);
        a.submit(&mut posts, (&id, "2", "after reconnect"));
        b.history(&posts);
        a.until(|s| s["rows"][1]["status"] == "sent");
        b.stop();
        a.stop();
        let mut a = alice.start(scope);
        a.history(&posts);
        for row in a.view["rows"].as_array().unwrap() {
            assert_eq!(row["status"], "sent");
        }
        a.stop();
    });
}

#[test]
fn signing_position_survives_a_failed_append_and_stale_or_lost_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let alice = Profile {
        binary: &binary,
        dir: root.path().to_owned(),
    };
    let port = peer_socket();
    alice.network(&["create", &port.local_addr().unwrap().to_string()]);
    drop(port);
    let stream = alice.dir.join("network.stream");
    let empty = fs::read(&stream).unwrap();
    thread::scope(|scope| {
        let mut writer = alice.start(scope);
        // The stream rename succeeds; the following journal append cannot.
        let restore = alice.block_journal();
        writer.seq += 1;
        let seq = writer.seq;
        let post = json!({"op":"submit","chat":SAFE,"id":"1","text":"interrupted","seq":seq});
        writeln!(writer.child.stdin.as_mut().unwrap(), "{post}").unwrap();
        writer.until(|s| s["seq"] == seq);
        assert!(writer.view["network_read_only"].is_string());
        assert!(writer.view["error"].is_string());
        assert_eq!(writer.view["rows"], json!([]));
        writer.stop();
        restore();
        let signed = fs::read(&stream).unwrap();
        assert_ne!(signed, empty);
        let mut writer = alice.start(scope);
        writer.send(post);
        // Retrying the draft fills the already signed position, not a
        // second record with the same client ID and a new timestamp.
        assert_eq!(fs::read(&stream).unwrap(), signed);
        let original = writer.view["rows"][0]["event_id"].clone();
        assert!(original.is_string());
        assert_eq!(writer.view["rows"][0]["text"], "interrupted");
        writer.stop();
        for (i, checkpoint) in [Some(empty.as_slice()), Some(&b"bad"[..]), None]
            .into_iter()
            .enumerate()
        {
            let latest = fs::read(&stream).unwrap();
            if let Some(bytes) = checkpoint {
                fs::write(&stream, bytes).unwrap();
            } else {
                fs::remove_file(&stream).unwrap();
            }
            let mut writer = alice.start(scope);
            assert!(writer.view["network_read_only"].is_null());
            assert_eq!(fs::read(&stream).unwrap(), latest);
            writer.send(json!({"op":"submit","chat":SAFE,"id":(i+2).to_string(),"text":"next"}));
            assert_eq!(writer.view["rows"].as_array().unwrap().len(), i + 2);
            assert_eq!(writer.view["rows"][0]["event_id"], original);
            assert!(
                writer.view["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row.get("disputed").is_none())
            );
            writer.stop();
        }
    });
}

#[test]
fn damaged_history_repairs_without_discarding_later_messages_or_unknown_records() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let alice = Profile {
        binary: &binary,
        dir: root.path().to_owned(),
    };
    let port = peer_socket();
    alice.network(&["create", &port.local_addr().unwrap().to_string()]);
    drop(port);
    thread::scope(|scope| {
        let mut peer = alice.start(scope);
        let id = peer.view["local_endpoint"].as_str().unwrap().to_owned();
        let mut posts = vec![];
        for (client, text) in [("1", "first"), ("2", "middle"), ("3", "last")] {
            peer.submit(&mut posts, (&id, client, text));
        }
        let local = id.parse::<iroh::EndpointId>().unwrap();
        let genesis = hex::decode(peer.view["network_id"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        peer.stop();
        let log = || lalia::network_log::Log::open(&alice.dir, *local.as_bytes(), &[genesis]);
        let extension = b"\x90future\x00record";
        log().unwrap().append(extension).unwrap();
        let path = alice.dir.join("network.journal");
        let mut bytes = fs::read(&path).unwrap();
        let middle = bytes.windows(6).position(|w| w == b"middle").unwrap();
        bytes[middle] ^= 1;
        fs::write(&path, &bytes).unwrap();
        let mut recovered = alice.start(scope);
        assert!(recovered.view["network_read_only"].is_null());
        assert!(recovered.view["network_warning"].is_string());
        assert!(log().is_err(), "repair lost the profile lock");
        let rows = recovered.view["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["text"], "first");
        assert_eq!(rows[1]["gap"], "missing");
        assert_eq!(rows[2]["text"], "last");
        recovered.send(json!({"op":"submit","chat":SAFE,"id":"4","text":"continued"}));
        assert_eq!(recovered.view["rows"][3]["text"], "continued");
        recovered.stop();
        let archived = fs::read_dir(&alice.dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("network.damaged-")
            })
            .expect("preserved original journal");
        assert_eq!(fs::read(archived.join("network.journal")).unwrap(), bytes);
        let mut kept = 0;
        log()
            .unwrap()
            .replay(|record| {
                if record == extension {
                    kept += 1;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(kept, 1);
        let reopened = alice.start(scope);
        assert!(reopened.view["network_read_only"].is_null());
        assert!(reopened.view["network_warning"].is_null());
        assert_eq!(reopened.view["rows"][3]["text"], "continued");
        reopened.stop();
    });
}

fn exercise(current: &Path, next: Option<&Path>) {
    let root = tempfile::tempdir().unwrap();
    let profile = |name: &str, binary| {
        let dir = root.path().join(name);
        fs::create_dir(&dir).unwrap();
        Profile { binary, dir }
    };
    let alice = profile("alice", current);
    let bob = profile("bob", current);
    let carol = profile("carol", next.unwrap_or(current));
    let ports = [(); 3].map(|_| peer_socket());
    let [a_addr, b_addr, c_addr] = ports
        .each_ref()
        .map(|s| s.local_addr().unwrap().to_string());
    let bootstrap = root.path().join("bootstrap.json");
    let request = root.path().join("request.json");
    let invitation = root.path().join("invitation.json");
    fs::write(&bootstrap, alice.network(&["create", &a_addr])).unwrap();
    for (inviter, guest, addr) in [(&alice, &bob, b_addr), (&bob, &carol, c_addr)] {
        let proof = guest.network(&[
            "request",
            &addr,
            bootstrap.to_str().unwrap(),
            "--name",
            "Sam",
        ]);
        fs::write(&request, proof).unwrap();
        let offer = inviter.network(&["invite", request.to_str().unwrap()]);
        fs::write(&invitation, offer).unwrap();
        guest.network(&["join", invitation.to_str().unwrap()]);
    }
    drop(ports);

    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        let network = a.view["network_id"].as_str().unwrap().to_owned();
        let [aid, bid, cid] = [&a, &b, &c].map(|p| {
            assert_eq!(p.view["network_id"], network);
            p.view["local_endpoint"].as_str().unwrap().to_owned()
        });
        let (aid, bid, cid) = (aid.as_str(), bid.as_str(), cid.as_str());
        a.connected(&[(bid, None)]);
        b.connected(&[(aid, None), (cid, next.map(|_| "local"))]);
        c.connected(&[(bid, next.map(|_| "remote"))]);

        // Reuse a client ID across authors. Each submission observes its
        // predecessor, so even after replay the entire order is specified.
        let mut posts = vec![];
        a.submit(&mut posts, (aid, "1", "Hello Carol"));
        c.history(&posts);
        c.submit(&mut posts, (cid, "1", "Hello Alice"));
        a.history(&posts);
        b.history(&posts);
        // The relay and the remote author are namesakes. The latter
        // has no direct route here and was learned after startup.
        assert_eq!(a.view["network_member_count"], 3);
        for id in [bid, cid] {
            assert_eq!(a.view["network_names"][id]["self_name"], "Sam");
            assert_eq!(
                a.view["network_names"][id]["account"]
                    .as_str()
                    .unwrap()
                    .len(),
                64
            );
        }
        let names = a.view["network_names"].clone();
        assert_ne!(names[bid]["account"], names[cid]["account"]);

        // A lost local response can cause a resubmission with no original
        // timestamp. Never sign a second event for the same client post.
        let original = c.view["rows"][1]["event_id"].clone();
        c.send(json!({"op":"submit","chat":SAFE,"id":"1","text":"Hello Alice"}));
        c.history(&posts);
        assert_eq!(c.view["rows"][1]["event_id"], original);
        c.stop();
        // Recover the author's own body from Bob, not Carol's journal.
        // The independently persisted writer position contains no text.
        let anchor = fs::read(carol.dir.join("network.stream")).unwrap();
        assert!(
            !anchor
                .windows(b"Hello Alice".len())
                .any(|s| s == b"Hello Alice")
        );
        fs::remove_file(carol.dir.join("network.head")).unwrap();
        fs::remove_file(carol.dir.join("network.journal")).unwrap();
        b.until(|s| !online(s, cid) && online(s, aid));
        a.submit(&mut posts, (aid, "2", "While Carol was away"));
        b.history(&posts);
        b.submit(&mut posts, (bid, "1", "I can pass that on"));
        a.history(&posts);
        a.stop();
        // One torn packet in an otherwise intact log. Alice must first
        // recover locally, then obtain the original from Bob over Iroh.
        let journal = alice.dir.join("network.journal");
        let mut damaged = fs::read(&journal).unwrap();
        let body = b"Hello Alice";
        let offset = damaged.windows(body.len()).position(|w| w == body).unwrap();
        damaged[offset] ^= 1;
        fs::write(&journal, damaged).unwrap();
        b.stop();

        // Even the relay has restarted. Only Bob can supply Alice's post.
        let mut b = bob.start(scope);
        b.history(&posts);
        let mut c = carol.start(scope);
        c.history(&posts);
        assert_eq!(c.view["rows"][1]["event_id"], original);
        c.submit(&mut posts, (cid, "2", "Caught up"));
        b.history(&posts);
        let mut a = alice.start(scope);
        assert!(a.view["network_warning"].is_string());
        a.history(&posts);
        assert_eq!(a.view["rows"][1]["event_id"], original);
        for peer in [&mut a, &mut b, &mut c] {
            assert_eq!(peer.view["network_id"], network);
            peer.send(json!({"op":"snapshot"}));
            peer.history(&posts);
        }
        a.stop();
        b.stop();
        c.stop();

        alice.network(&["remove", cid]);
        alice.network(&["label", cid, "Choir"]);
        // Bob hasn't seen the removal yet. Prove the post reached him,
        // then require him to withdraw just that post on learning the cut.
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        c.connected(&[(bid, next.map(|_| "remote"))]);
        let mut stale = posts.clone();
        c.submit(&mut stale, (cid, "3", "Outside the cut"));
        b.history(&stale);
        #[cfg(target_os = "linux")]
        let committed = receipt_watch(&bob);
        let mut a = alice.start(scope);
        b.until(|s| {
            online(s, aid) && !online(s, cid) && s["rows"].as_array().unwrap().len() == posts.len()
        });
        b.history(&posts);
        a.connected(&[(bid, None)]);
        a.history(&posts);
        assert_eq!(
            a.view["network_names"][cid],
            json!({"local_label":"Choir", "account":names[cid]["account"]})
        );
        assert_eq!(a.view["network_names"][bid], names[bid]);
        assert_eq!(b.view["network_names"][cid], names[cid]);
        c.check_removed();
        for peer in [&a, &b, &c] {
            assert_eq!(peer.view["network_member_count"], 2);
        }
        c.history(&stale);
        #[cfg(target_os = "linux")]
        committed();
        c.stop();
        // Keep even Carol's out-of-cut local copy. Restarting does not
        // reactivate her links, including while the relay stays online.
        fs::write(carol.dir.join("network.display"), b"damaged").unwrap();
        let mut c = carol.start(scope);
        assert!(c.view["network_warning"].is_string());
        c.check_removed();
        a.submit(&mut posts, (aid, "3", "Bob, are you there?"));
        b.history(&posts);
        b.submit(&mut posts, (bid, "2", "Yes"));
        a.history(&posts);
        assert!(!online(&b.view, cid));
        c.send(json!({"op":"snapshot"}));
        c.history(&stale);
        assert_eq!(c.view["online"], false);
        a.stop();
        b.stop();
        c.stop();
    });
}

fn current_peer() -> PathBuf {
    // The release gate supplies the installed peer, including its final RUNPATH.
    env::var_os("LALIA_PEER")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_lalia-peer")))
}

#[test]
fn relay_member_default_follows_live_admission_and_is_reversible() {
    let binary = current_peer();
    let root = tempfile::tempdir().unwrap();
    let [a, b, c] = chain(root.path(), &binary, ["Alice", "Bob", "Carol"]);
    // No relay needed: Bob can send the certificate by direct UDP, but
    // Alice must never learn a UDP address for Carol from that proof.
    let url = "https://127.0.0.1:8443/";
    let edit = |args: &[&str]| {
        let row: Value = serde_json::from_slice(&a.network(&["connection"])).unwrap();
        let mut command = vec!["set-connection", row["revision"].as_str().unwrap()];
        command.extend_from_slice(args);
        a.network(&command);
    };
    edit(&["automatic", url]);
    thread::scope(|scope| {
        let mut alice = a.start_with(scope, a.command());
        let carol = c.start(scope);
        let remote = carol.view["local_endpoint"].as_str().unwrap().to_owned();
        let local = alice.view["local_endpoint"].as_str().unwrap().to_owned();
        assert!(carol.view["routes"].get(local).is_none());
        assert!(alice.view["routes"].get(&remote).is_none());
        carol.stop();
        let bob = b.start(scope);
        alice.until(|s| s["network_member_count"] == 3);
        assert_eq!(alice.view["routes"][&remote]["status"], "offline");
        alice.stop();
        bob.stop();
        edit(&["automatic", url, "--no-members"]);
        let alice = a.start_with(scope, a.command());
        assert_eq!(alice.view["network_member_count"], 3);
        assert!(alice.view["routes"].get(remote).is_none());
        assert_eq!(alice.view["routes"].as_object().unwrap().len(), 1);
        alice.stop();
    });
}

#[test]
fn relay_preferences_are_local_and_cannot_be_downgraded_by_a_stale_edit_or_launcher() {
    let binary = current_peer();
    let root = tempfile::tempdir().unwrap();
    let [a, b] = chain(root.path(), &binary, ["Alice", "Bob"]);
    let path = a.dir.join("network.json");
    let initial = fs::read(&path).unwrap();
    let read = |peer: &Profile| -> Value {
        serde_json::from_slice(&peer.network(&["connection"])).unwrap()
    };
    let default = read(&a);
    assert_eq!(
        default["connection"],
        json!({"mode":"lalia","members":true})
    );
    let bind = default["bind"].as_str().unwrap();
    // Required before releasing this format change (doc/linux-playback.md).
    // The historical build isn't part of a standalone source archive.
    let previous = env::var_os("LALIA_PRE_RELAY_PEER");
    let check_previous = |direct: bool| {
        if let Some(binary) = &previous {
            let output = Command::new(binary)
                .arg(&a.dir)
                .args(["network", "devices"])
                .output()
                .unwrap();
            assert_eq!(output.status.success(), direct);
            if !direct {
                let reason = String::from_utf8_lossy(&output.stderr);
                assert!(reason.contains("unknown field") && reason.contains("relay"));
            }
        }
    };
    check_previous(false);
    // Before relay settings existed, profiles omitted the field entirely.
    let mut legacy: Value = serde_json::from_slice(&initial).unwrap();
    assert_eq!(legacy["relay"], default["connection"]);
    legacy.as_object_mut().unwrap().remove("relay");
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    check_previous(true);
    assert_eq!(read(&a), default);
    fs::write(&path, &initial).unwrap();
    let expected = default["revision"].as_str().unwrap();
    let url = "https://127.0.0.1:8443/";
    let launch = |only: &str| {
        let output = a
            .command()
            .env("LALIA_RELAY", url)
            .env("LALIA_RELAY_ONLY", only)
            .args(["network", "connection"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let view: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(view["managed"], true);
        view
    };
    let managed = launch("0");
    assert_eq!(
        managed["connection"],
        json!({"mode":"automatic","url":url,"members":true})
    );
    assert_eq!(
        launch("1")["connection"],
        json!({"mode":"relay-only","url":url,"members":true})
    );
    let declined = a
        .command()
        .env("LALIA_RELAY", url)
        .args([
            "network",
            "set-connection",
            managed["revision"].as_str().unwrap(),
            "direct",
        ])
        .output()
        .unwrap();
    assert!(!declined.status.success());
    assert_eq!(fs::read(&path).unwrap(), initial);

    let set = |rev: &str, args: &[&str]| {
        a.command()
            .args(["network", "set-connection", rev])
            .args(args)
            .output()
            .unwrap()
    };
    for bad in [
        "http://relay.test/",
        "https://127.1",
        "https://a@relay.test/",
        "https://relay.test/?secret",
    ] {
        let output = set(expected, &["relay-only", bad]);
        assert!(!output.status.success() && output.stdout.is_empty());
    }
    assert_eq!(fs::read(&path).unwrap(), initial);
    thread::scope(|scope| {
        let running = a.start(scope);
        assert_eq!(
            UdpSocket::bind(bind).unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );
        assert!(!set(expected, &["relay-only", url]).status.success());
        running.stop();
    });
    let saved = set(expected, &["relay-only", url]);
    assert!(saved.status.success());
    let only = read(&a);
    assert_eq!(
        only,
        serde_json::from_slice::<Value>(&saved.stdout).unwrap()
    );
    assert_eq!(
        only["connection"],
        json!({"mode":"relay-only","url":url,"members":true})
    );
    assert_eq!(launch("1")["connection"], only["connection"]);
    // Upgrade an old profile with no member preference. Saving the same
    // relay must make the choice unambiguous even to an older reader.
    let mut legacy: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(legacy["relay"], only["connection"]);
    legacy["relay"].as_object_mut().unwrap().remove("members");
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(read(&a), only);
    assert!(
        set(only["revision"].as_str().unwrap(), &["relay-only", url])
            .status
            .success()
    );
    let upgraded: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(upgraded["relay"], only["connection"]);
    check_previous(false);
    thread::scope(|scope| {
        // No launcher variables. A silent fallback to direct would take
        // the UDP port, as it did on the first launch.
        let running = a.start_with(scope, a.command());
        assert!(running.view["network_read_only"].is_null());
        let _unused = UdpSocket::bind(bind).unwrap();
        running.stop();
    });
    assert_eq!(read(&b)["connection"], default["connection"]);
    assert!(!set(expected, &["direct"]).status.success());
    let conflict = a
        .command()
        .env("LALIA_RELAY", url)
        .env("LALIA_RELAY_ONLY", "0")
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("saved relay disagree"));
    assert_eq!(read(&a), only);
    let previous_revision = only["revision"].as_str().unwrap();
    for bad in [
        &["direct", "--members"][..],
        &["direct", "--no-members"],
        &["lalia", url],
        &["lalia", "--members", "--no-members"],
        &["relay-only", url, "--member"],
        &["relay-only", url, "--members", "--no-members"],
    ] {
        assert!(!set(previous_revision, bad).status.success());
    }
    assert!(
        set(previous_revision, &["relay-only", url, "--no-members"])
            .status
            .success()
    );
    let off = read(&a);
    assert_eq!(
        off["connection"],
        json!({"mode":"relay-only","url":url,"members":false})
    );
    assert_eq!(launch("1")["connection"], off["connection"]);
    assert!(
        !set(previous_revision, &["relay-only", url])
            .status
            .success()
    );
    let off_revision = off["revision"].as_str().unwrap();
    assert!(set(off_revision, &["relay-only", url]).status.success());
    assert_eq!(read(&a), off);
    assert!(
        set(off_revision, &["relay-only", url, "--members"])
            .status
            .success()
    );
    assert_eq!(read(&a), only);
    assert!(
        set(only["revision"].as_str().unwrap(), &["direct"])
            .status
            .success()
    );
    let direct = read(&a);
    assert_eq!(direct["connection"], json!({"mode":"direct"}));
    check_previous(false);
    assert!(
        set(
            direct["revision"].as_str().unwrap(),
            &["lalia", "--no-members"]
        )
        .status
        .success()
    );
    let off = read(&a);
    assert_eq!(off["connection"], json!({"mode":"lalia","members":false}));
    assert_eq!(launch("0")["connection"]["members"], false);
    assert!(
        set(off["revision"].as_str().unwrap(), &["lalia", "--members"])
            .status
            .success()
    );
    assert_eq!(read(&a), default);
    assert_eq!(fs::read(&path).unwrap(), initial);
    check_previous(false);
}

#[test]
fn removal_approvals_survive_a_new_post_and_unequal_local_histories() {
    let binary = current_peer();
    let root = tempfile::tempdir().unwrap();
    let [founder, alice, bob, carol, target] =
        ["founder", "alice", "bob", "carol", "target"].map(|name| {
            let dir = root.path().join(name);
            fs::create_dir(&dir).unwrap();
            Profile {
                binary: &binary,
                dir,
            }
        });
    let ports = [(); 5].map(|_| peer_socket());
    let addr = |i: usize| ports[i].local_addr().unwrap().to_string();
    let file = |name: &str, bytes| {
        let path = root.path().join(name);
        fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let pin = file("pin", founder.network(&["create", &addr(0)]));
    let mut invitation = String::new();
    let mut ids = Vec::new();
    let guests = [&alice, &bob, &carol, &target];
    for (i, guest) in guests.iter().enumerate() {
        let request = guest.network(&["request", &addr(i + 1), &pin]);
        let contact: Value = serde_json::from_slice(&request).unwrap();
        let endpoint = contact["contact"]["endpoint"].as_str().unwrap();
        invitation = file(
            "offer",
            founder.network(&["invite", &file("request", request)]),
        );
        if i < 3 {
            founder.network(&["trust", endpoint]);
        }
        ids.push(endpoint.to_owned());
    }
    for guest in guests {
        guest.network(&["join", &invitation]);
    }
    drop(ports);
    thread::scope(|scope| {
        let mut hub = founder.start(scope);
        let mut author = target.start(scope);
        let mut reviewer = alice.start(scope);
        let mut other = bob.start(scope);
        let mut posts = Vec::new();
        author.submit(&mut posts, (&ids[3], "1", "text stays out of votes"));
        reviewer.history(&posts);
        other.history(&posts);
        reviewer.stop();
        other.stop();
        // The proposer has never received a post.
        let propose = ["propose", "remove", &ids[3], &ids[0], &ids[1], &ids[2]];
        let original = carol.network(&propose);
        assert_eq!(original, alice.network(&propose));
        let proposal = file("proposal", original);
        let review =
            |profile: &Profile| String::from_utf8(profile.network(&["review", &proposal])).unwrap();
        let first = review(&alice);
        assert!(first.contains("Positions 1–1 with covered local bodies: 1; gaps: 0"));
        let digest = first.split_whitespace().last().unwrap();
        assert!(review(&bob).contains(digest));
        let empty = review(&carol);
        assert!(empty.contains("No message chains included"));
        assert!(empty.contains(digest));
        author.submit(&mut posts, (&ids[3], "2", "posted during review"));
        let mut reviewer = alice.start(scope);
        reviewer.history(&posts);
        reviewer.stop();
        let sign = |trustee: &Profile, name| {
            file(
                name,
                trustee.network(&["contribute", &proposal, "--approve", digest]),
            )
        };
        // Alice uses the original digest, signing her new head. Bob
        // signs the first post and Carol signs an empty list.
        let a = sign(&alice, "a");
        let b = sign(&bob, "b");
        let c = sign(&carol, "c");
        let check = |profile: &Profile, vote: &str| {
            let checked =
                String::from_utf8(profile.network(&["check-contribution", &proposal, vote]))
                    .unwrap();
            assert!(checked.contains(digest));
            checked
        };
        assert!(check(&bob, &a).contains("Positions 1–2 with covered local bodies: 1; gaps: 1"));
        let lower = check(&alice, &b);
        assert!(lower.contains("Positions 1–1 with covered local bodies: 1; gaps: 0"));
        assert!(lower.contains("Local posts outside these chains: 1"));
        let empty = check(&alice, &c);
        assert!(empty.contains("No message chains included"));
        assert!(empty.contains("Local posts outside these chains: 2"));
        assert!(review(&alice).contains(digest));
        let mut forged: Value = serde_json::from_slice(&fs::read(&a).unwrap()).unwrap();
        assert_eq!(forged["heads"].as_array().unwrap().len(), 1);
        assert!(!forged.to_string().contains(&hex::encode(posts[1].2)));
        // Even a valid signed head from the same device cannot replace
        // the one this trustee signed.
        let earlier: Value = serde_json::from_slice(&fs::read(&b).unwrap()).unwrap();
        forged["heads"] = earlier["heads"].clone();
        let wrong = file("wrong", serde_json::to_vec(&forged).unwrap());
        let rejected = carol
            .command()
            .args(["network", "check-contribution", &proposal, &wrong])
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert!(rejected.stdout.is_empty());

        // The combiner's later post cannot advance the maximum signed
        // position, or prevent the decision from taking effect.
        author.submit(&mut posts, (&ids[3], "3", "after the votes"));
        hub.history(&posts);
        author.stop();
        hub.stop();
        founder.network(&["combine", &proposal, &a, &b, &c]);
        let mut reopened = founder.start(scope);
        reopened.history(&posts[..2]);
        reopened.stop();
    });
}

#[test]
fn relayed_history_survives_restart_and_membership_changes() {
    let current = current_peer();
    exercise(&current, None);
    if let Some(next) = env::var_os("LALIA_NEXT_PEER") {
        exercise(&current, Some(Path::new(&next)));
    }
}
