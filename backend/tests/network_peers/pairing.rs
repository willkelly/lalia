//! Multiple installations of one account. Only the original installation has
//! exchanged contacts with the independent member.
use super::{Peer, Profile, SAFE, current_peer, peer_socket};
use lalia::hpke::Secret;
use lalia_core::{
    GENERAL_CHAT as GENERAL, LOCAL,
    history::{Id, PostGrant},
    roster::{Directory, Pin, Roster},
    signed::SigningKey,
};
use serde_json::{Value, json};
use std::{fs, net::UdpSocket, path::Path, sync::Barrier, thread};

#[path = "recovery.rs"]
mod recovery;
#[path = "root.rs"]
mod root;

fn network<'a>(dir: &Path, binary: &'a Path) -> ([Profile<'a>; 3], UdpSocket) {
    let profiles = ["old", "new", "third"].map(|name| Profile {
        binary,
        dir: dir.join(name),
    });
    let [old, _, third] = &profiles;
    let [a, b, c] = [(); 3].map(|_| peer_socket());
    let file = dir.join("exchange.json");
    let path = file.to_str().unwrap();
    let pin = old.network(&[
        "create",
        &a.local_addr().unwrap().to_string(),
        "--name",
        "Avery",
    ]);
    fs::write(&file, pin).unwrap();
    let request = third.network(&["request", &c.local_addr().unwrap().to_string(), path]);
    fs::write(&file, request).unwrap();
    fs::write(&file, old.network(&["invite", path])).unwrap();
    third.network(&["join", path]);
    (profiles, b)
}

pub(super) fn roster(profile: &Profile) -> Roster {
    #[derive(serde::Deserialize)]
    struct Saved {
        pin: Pin,
        directory: Directory,
    }
    let bytes = fs::read(profile.dir.join("network.json")).unwrap();
    let Saved { pin, directory } = serde_json::from_slice(&bytes).unwrap();
    directory.verify(&pin, pin.genesis).unwrap()
}

pub(super) fn secret(profile: &Profile, name: &str) -> Id {
    let path = profile.dir.join(name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
    fs::read(path).unwrap().try_into().unwrap()
}

fn endpoint(profile: &Profile) -> iroh::EndpointId {
    iroh::SecretKey::from_bytes(&secret(profile, "identity")).public()
}

fn history_file(index: usize, public: Id) -> String {
    if index == 0 {
        "network.history-key".into()
    } else {
        format!("network.history-keys/{}", hex::encode(public))
    }
}

pub(super) fn grant(roster: &Roster, profile: &Profile) -> PostGrant {
    let grant = roster.active(endpoint(profile).as_bytes()).unwrap();
    assert!(roster.permits_general(&grant));
    let signer = SigningKey::from_bytes(&secret(profile, "network.device"));
    assert_eq!(grant.signing_key, signer.verifying_key().to_bytes());
    let recipient = Secret::from_bytes(secret(profile, "network.recipient"));
    assert_eq!(
        roster.recipient_key(&grant.device),
        Some(recipient.public())
    );
    let generations = roster.history_generations(&grant.account);
    let current = *generations.last().unwrap();
    assert_eq!(roster.history_key(&grant.account), Some(current));
    let history = secret(profile, &history_file(generations.len() - 1, current));
    assert_eq!(Secret::from_bytes(history).public(), current);
    grant
}

fn exchange(profile: &Profile, args: &[&str]) -> Value {
    let output = String::from_utf8(profile.network(args)).unwrap();
    assert_eq!(output.lines().count(), 1);
    let value: Value = serde_json::from_str(&output).unwrap();
    assert!(value.is_object());
    assert!(value.get("code").is_none());
    value
}

fn file(profile: &Profile, value: &Value) -> String {
    let path = profile.dir.with_extension("json");
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    path.to_str().unwrap().to_owned()
}

fn uninstalled(profile: &Profile) {
    for name in ["network.json", "network.root", "network.history-key"] {
        assert!(!profile.dir.join(name).try_exists().unwrap(), "{name}");
    }
}

fn request(new: &Profile, port: UdpSocket, offer: &Value) -> Value {
    assert!(offer.get("nonce").is_none());
    let addr = port.local_addr().unwrap().to_string();
    let request = exchange(new, &["pair-request", &addr, &file(new, offer)]);
    assert_eq!(request["offer"], *offer);
    assert_eq!(request["contact"]["endpoint"], endpoint(new).to_string());
    assert_eq!(request["contact"]["address"], addr);
    assert_eq!(exchange(new, &["pair-pending"]), request);
    uninstalled(new);
    request
}

fn reveal(old: &Profile, request: &Value) -> Value {
    let reveal = exchange(old, &["pair-reveal", &file(old, request)]);
    let nonce = &reveal["nonce"];
    assert!(!nonce.is_null());
    assert!(!request.to_string().contains(&nonce.to_string()));
    reveal
}

fn code(new: &Profile, reveal: &Value) -> String {
    let output = String::from_utf8(new.network(&["pair-code", &file(new, reveal)])).unwrap();
    let code = output.strip_suffix('\n').unwrap();
    assert_eq!(code.len(), 12);
    assert!(code.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
    code.to_owned()
}

fn wrong_code(correct: &str) -> String {
    format!("{:012x}", u64::from_str_radix(correct, 16).unwrap() ^ 1)
}

fn joined(new: &Profile) {
    assert!(!new.dir.join("network.pair-request").try_exists().unwrap());
    assert!(!new.dir.join("network.root").try_exists().unwrap());
    reject(new, &["pair-pending"]);
}

pub(super) fn paired<'a>(dir: &Path, binary: &'a Path) -> [Profile<'a>; 3] {
    let (profiles, port) = network(dir, binary);
    let [old, new, _] = &profiles;
    pair(old, new, port);
    profiles
}

fn pair(old: &Profile, new: &Profile, port: UdpSocket) {
    let initial = roster(old);
    let before = grant(&initial, old);
    let generations = initial.history_generations(&before.account);
    let offer = exchange(old, &["pair-offer"]);
    let request = request(new, port, &offer);
    let reveal = reveal(old, &request);
    let code = code(new, &reveal);
    let approval = exchange(old, &["pair-approve", &file(old, &request), &code]);
    uninstalled(new);
    new.network(&["pair-join", &file(new, &approval)]);
    joined(new);

    // The account, admission and existing writer must survive the addition.
    for profile in [old, new] {
        let view = roster(profile);
        assert_eq!(view.revisions().count(), 2);
        assert_eq!(view.history_generations(&before.account), generations);
        assert_eq!(grant(&view, old), before);
        let added = grant(&view, new);
        assert_eq!(added.account, before.account);
        assert_eq!(added.membership, before.membership);
        assert_ne!(added.device, before.device);
    }

    // Check both byte encodings used in the public exchange, including the
    // embedded offer. Neither installation's private keys belong there.
    let public = json!([request, reveal, approval]).to_string();
    let hidden = |key: Id| {
        assert!(!public.contains(&hex::encode(key)));
        assert!(!public.contains(&json!(key).to_string()));
    };
    let history = approval["history"].as_array().unwrap();
    assert_eq!(history.len(), generations.len());
    for (i, key) in generations.into_iter().enumerate() {
        let path = history_file(i, key);
        let bytes = secret(old, &path);
        assert_eq!(secret(new, &path), bytes);
        assert_eq!(Secret::from_bytes(bytes).public(), key);
        assert_eq!(history[i]["public"], json!(key));
        let wrapped = history[i]["wrapped"].as_str().unwrap();
        assert_eq!(hex::decode(wrapped).unwrap().len(), 80);
        hidden(bytes);
    }
    hidden(secret(old, "network.root"));
    for name in [
        "identity",
        "network.device",
        "network.recipient",
        "network.archive",
    ] {
        let [a, b] = [old, new].map(|p| secret(p, name));
        assert_ne!(a, b, "{name}");
        hidden(a);
        hidden(b);
    }
}

#[test]
#[ignore = "run through tool/test-member-relay.py with two private TLS relays"]
fn managed_member_relays() {
    use std::{env, process::Command, time::Duration};

    let driver = env::var_os("LALIA_TEST_RELAY_DRIVER").unwrap();
    let binary = current_peer();
    let root = tempfile::tempdir().unwrap();
    let [alice, bob, carol] = super::chain(root.path(), &binary, ["Alice", "Bob", "Carol"]);
    let [a, c] = [&alice, &carol].map(|p| endpoint(p).to_string());
    thread::scope(|scope| {
        // Learn Carol's membership over direct UDP. Neither member has the
        // other's address, and the only exchanged contact then stays offline.
        let mut first = alice.start(scope);
        let middle = bob.start(scope);
        first.until(|s| s["network_member_count"] == 3);
        assert!(first.view["routes"].get(&c).is_none());
        first.stop();
        middle.stop();

        let start = |profile: &Profile, role| {
            let mut command = Command::new(&driver);
            command
                .current_dir(&profile.dir)
                .env("LALIA_TEST_RELAY_ROLE", role)
                .args([
                    "--ignored",
                    "--exact",
                    "network::relay::private_relays::driver",
                    "--quiet",
                    "--nocapture",
                ]);
            let mut peer = Peer::spawn(scope, command);
            // Consume libtest's terse banner before the driver's JSON Lines.
            for line in ["", "running 1 test"] {
                assert_eq!(
                    peer.updates.recv_timeout(Duration::from_secs(60)).unwrap(),
                    line
                );
            }
            peer.send(json!({"op":"snapshot"}));
            peer
        };
        let mut backup = start(&carol, "fallback");
        backup.until(|s| s["network_public_relays"] == true);
        let mut normal = start(&alice, "operator");
        let post = submit(&mut normal, GENERAL, "fallback", "Across two relay homes");
        delivered(&mut backup, std::slice::from_ref(&post));
        delivered(&mut normal, &[post]);
        assert_eq!(backup.view["network_public_relays"], true);
        assert!(normal.view.get("network_public_relays").is_none());
        assert_eq!(backup.view["routes"][&a]["path"], "relay");
        assert_eq!(normal.view["routes"][&c]["path"], "relay");
        normal.stop();
        backup.stop();
    });
}

#[tokio::test]
#[ignore = "run through tool/test-member-relay.py with two private TLS relays"]
async fn asymmetric_member_relays() {
    use iroh::{
        Endpoint, EndpointAddr, RelayConfig, RelayMode, RelayUrl, SecretKey, endpoint::presets,
        tls::CaTlsConfig,
    };
    use lalia::network_routes::{self, Event, Routes};
    use rustls::pki_types::CertificateDer;

    let ca = fs::read(std::env::var_os("LALIA_TEST_RELAY_CA").unwrap()).unwrap();
    let first: RelayUrl = "https://127.0.0.1:48443/".parse().unwrap();
    let second: RelayUrl = "https://127.0.0.1:48444/".parse().unwrap();
    let bind = |secret, url| {
        Endpoint::builder(presets::Minimal)
            .secret_key(secret)
            .clear_ip_transports()
            .relay_mode(RelayMode::Custom(RelayConfig::new(url, None).into()))
            .ca_tls_config(CaTlsConfig::custom_roots([CertificateDer::from(
                ca.clone(),
            )]))
            .alpns(network_routes::alpns())
            .bind()
    };
    // The operator side must be able to initiate both chat and READY.
    // No address lookup, common home, or direct IP path can rescue either.
    for (lower, removed) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut keys = [43, 44].map(|n| SecretKey::from_bytes(&[n; 32]));
        keys.sort_by_key(SecretKey::public);
        if !lower {
            keys.reverse();
        }
        let [left, right] = keys;
        let a = bind(left, first.clone()).await.unwrap();
        let b = bind(right, second.clone()).await.unwrap();
        tokio::join!(a.online(), b.online());
        let mut operator = Routes::start_with_fallback(
            a.clone(),
            vec![EndpointAddr::new(b.id()).with_relay_url(first.clone())],
            [17; 32],
            1,
            std::slice::from_ref(&second),
        )
        .unwrap();
        let mut fallback = Routes::start(b.clone(), vec![], [17; 32], 1).unwrap();
        let target = vec![EndpointAddr::new(a.id()).with_relay_url(second.clone())];
        if removed {
            // The fallback side knows the operator peer was removed. It can
            // answer a request (including a READY callback), never dial first.
            fallback.set_removed(target).unwrap();
        } else {
            fallback.set(target).unwrap();
        }
        let (left, right) = tokio::join!(operator.next(), fallback.next());
        let Some(Event::Online { connection, .. }) = left else {
            panic!("asymmetric relays failed to connect");
        };
        match &right {
            Some(Event::Online { connection, .. }) if !removed => {
                assert_eq!(connection.remote_id(), a.id());
                assert!(
                    connection
                        .paths()
                        .iter()
                        .any(|p| p.is_selected() && p.is_relay())
                );
            }
            Some(Event::Removed { endpoint, .. }) if removed => assert_eq!(*endpoint, a.id()),
            _ => panic!("wrong admission on public fallback"),
        }
        assert_eq!(connection.remote_id(), b.id());
        assert!(
            connection
                .paths()
                .iter()
                .any(|p| p.is_selected() && p.is_relay())
        );
        assert_eq!(a.addr().relay_urls().next(), Some(&first));
        assert_eq!(b.addr().relay_urls().next(), Some(&second));
        drop(right);
        if removed {
            connection.closed().await;
        }
        drop((operator, fallback));
        tokio::join!(a.close(), b.close());
    }
}

#[test]
#[ignore = "run through tool/test-member-relay.py with a private TLS relay"]
fn live_member_relay() {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
        sync::mpsc,
        time::Duration,
    };
    let binary = super::current_peer();
    let ca = std::env::var_os("LALIA_TEST_RELAY_CA").unwrap();
    let url = "https://127.0.0.1:48443/";
    let configure = |profile: &Profile, mode: &str, flag: Option<&str>| {
        let view = exchange(profile, &["connection"]);
        let mut args = vec![
            "set-connection",
            view["revision"].as_str().unwrap(),
            mode,
            url,
        ];
        args.extend(flag);
        profile.network(&args);
    };
    for pause in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let [root, laptop, friend] = paired(tmp.path(), &binary);
        let [a, b, c] = [&root, &laptop, &friend].map(|p| endpoint(p).to_string());
        // First prove the friend is reachable on the relay using the
        // original exchanged contact. Then take that device off the relay.
        configure(&laptop, "relay-only", None);
        configure(&friend, "automatic", Some("--no-members"));
        configure(&root, "relay-only", Some("--no-members"));
        thread::scope(|scope| {
            let start = |p: &Profile| {
                let mut command = p.command();
                command.env("LALIA_RELAY_CA", &ca);
                p.start_with(scope, command)
            };
            let mut command = friend.command();
            command
                .env("LALIA_RELAY_CA", &ca)
                .env("LALIA_TRACE_RELAY_IGNORE", &b)
                .stderr(Stdio::piped());
            let mut bridge = friend.start_with(scope, command);
            let stderr = bridge.child.stderr.take().unwrap();
            let (tx, ignored) = mpsc::channel();
            scope.spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    if line.unwrap() == "Ignored relay request for the selected endpoint" {
                        let _ = tx.send(());
                    }
                }
            });
            let mut owner = start(&root);
            bridge.until(|s| s["network_names"][&b].is_object());
            let post = submit(&mut owner, GENERAL, "before", "Only via the original");
            delivered(&mut bridge, std::slice::from_ref(&post));
            bridge.connected(&[(&a, None)]);
            // Both peers know each other. The friend opted out.
            // Require positive evidence from the friend's listener, not
            // a connection timeout or a snapshot before the first dial.
            let other = start(&laptop);
            ignored
                .recv_timeout(Duration::from_secs(60))
                .expect("no ignored laptop dial");
            bridge.send(json!({"op":"snapshot"}));
            bridge.connected(&[(&a, None)]);
            other.stop();
            bridge.send(json!({"op":"snapshot"}));
            bridge.connected(&[(&a, None)]);
            owner.stop();
            bridge.stop();
            let view = exchange(&root, &["connection"]);
            root.network(&[
                "set-connection",
                view["revision"].as_str().unwrap(),
                "direct",
            ]);
            configure(&friend, "automatic", Some("--members"));
            let mut other = start(&laptop);
            let mut bridge = start(&friend);
            delivered(&mut other, &[post]);
            bridge.until(|s| s["routes"][&b]["path"].is_string());
            other.until(|s| s["routes"][&c]["path"].is_string());
            assert_eq!(other.view["routes"][&c]["path"], "relay");
            assert_eq!(bridge.view["routes"][&b]["path"], "relay");
            if pause {
                super::controls::publish(&root, true);
            } else {
                root.network(&["revoke-device", &b]);
            }
            let owner = root.start(scope);
            bridge.until(|s| s["routes"].get(&b).is_none());
            assert!(super::online(&bridge.view, &a));
            if pause {
                assert_eq!(bridge.view["network_receive_only"], true);
                other.until(|s| !super::online(s, &c));
            } else {
                // Only the discovered link can deliver this final proof.
                other.check_removed();
            }
            owner.stop();
            other.stop();
            bridge.stop();
        });
    }
}

#[test]
fn pending_pairing_rejects_setup_and_can_resume() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, _], port) = network(root.path(), &binary);
    let offer = exchange(&old, &["pair-offer"]);
    assert_eq!(exchange(&old, &["pair-offer"]), offer);
    let wanted = request(&new, port, &offer);
    let setup = new.command().arg("setup").output().unwrap();
    assert!(!setup.status.success());
    assert!(setup.stdout.is_empty());
    assert!(!new.dir.join("peer.json").try_exists().unwrap());
    uninstalled(&new);

    let pending = exchange(&new, &["pair-pending"]);
    assert_eq!(pending, wanted);
    let path = file(&old, &pending);
    reject(&old, &["pair-approve", &path, "000000000000"]);
    let first = reveal(&old, &pending);
    assert_eq!(exchange(&old, &["pair-offer"]), offer);
    assert_eq!(reveal(&old, &pending), first);
    let confirmation = code(&new, &first);
    assert_eq!(code(&new, &first), confirmation);
    assert_eq!(exchange(&new, &["pair-pending"]), wanted);
    let approval = exchange(&old, &["pair-approve", &path, &confirmation]);
    reject(&old, &["pair-approve", &path, &wrong_code(&confirmation)]);

    // Resume a join interrupted after publishing the key but before network.json.
    fs::copy(
        old.dir.join("network.history-key"),
        new.dir.join("network.history-key"),
    )
    .unwrap();
    new.network(&["pair-join", &file(&new, &approval)]);
    joined(&new);
    let view = roster(&new);
    assert_eq!(grant(&view, &new).account, grant(&view, &old).account);
}

#[test]
fn a_paired_device_opens_a_pre_pairing_share_offline() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, _], port) = network(root.path(), &binary);
    let share = root.path().join("share");
    let path = share.to_str().unwrap();
    thread::scope(|scope| {
        let mut a = old.start(scope);
        let post = submit(
            &mut a,
            GENERAL,
            "1",
            "Archived before the new device existed",
        );
        a.stop();
        old.network(&["share-archive", path]);
        pair(&old, &new, port);
        let b = new.start(scope);
        assert_eq!(b.view["rows"], json!([]));
        b.stop();
        assert_eq!(
            new.network(&["read-archive", path]),
            b"Recovered 1 missing General messages.\n"
        );
        let b = new.start(scope);
        assert_eq!(b.view["online"], false);
        history(&b, &[post]);
        b.stop();
    });
}

struct Post {
    chat: &'static str,
    id: &'static str,
    text: &'static str,
    author: String,
    event: String,
}

fn submit(peer: &mut Peer, chat: &'static str, id: &'static str, text: &'static str) -> Post {
    peer.send(json!({"op":"submit", "chat":chat, "id":id, "text":text}));
    let rows = peer.view["rows"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|r| r["chat"] == chat && r["id"] == id)
        .unwrap();
    assert_eq!(row["text"], text);
    Post {
        chat,
        id,
        text,
        author: peer.view["local_endpoint"].as_str().unwrap().to_owned(),
        event: row["event_id"].as_str().unwrap().to_owned(),
    }
}

#[track_caller]
fn history(peer: &Peer, posts: &[Post]) {
    let rows = peer.view["rows"].as_array().unwrap();
    assert_eq!(rows.len(), posts.len(), "{rows:?}");
    for post in posts {
        let row = rows.iter().find(|r| r["event_id"] == post.event).unwrap();
        assert_eq!(row["chat"], post.chat);
        assert_eq!(row["text"], post.text);
        assert!(row.get("disputed").is_none());
        if peer.view["local_endpoint"] == post.author {
            assert_eq!(row["author"], LOCAL);
            assert_eq!(row["id"], post.id);
            assert_eq!(row["status"], "sent");
        } else {
            assert_eq!(row["author"], post.author);
            assert_eq!(row["id"], format!("{}:{}", post.author, post.id));
            assert_eq!(row["status"], "received");
        }
    }
}

#[track_caller]
fn delivered(peer: &mut Peer, posts: &[Post]) {
    peer.until(|s| {
        let rows = s["rows"].as_array().unwrap();
        rows.len() >= posts.len()
            && rows
                .iter()
                .all(|r| r.get("gap").is_none() && r["status"] != "queued")
    });
    history(peer, posts);
}

#[test]
fn paired_writers_catch_up_and_relay_both_chats_across_restarts() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, third], port) = network(root.path(), &binary);
    let initial = roster(&third);
    let original = grant(&initial, &old);
    let stable = hex::encode(initial.stable_account(&original.account).unwrap());
    thread::scope(|scope| {
        let mut a = old.start(scope);
        let mut posts = vec![
            submit(&mut a, GENERAL, "1", "General before pairing"),
            submit(&mut a, SAFE, "2", "Safe before pairing"),
        ];
        a.stop();
        pair(&old, &new, port);
        let [aid, bid, cid] = [&old, &new, &third].map(|p| endpoint(p).to_string());
        let names = |peer: &Peer| {
            for endpoint in [&aid, &bid] {
                let name = &peer.view["network_names"][endpoint];
                assert_eq!(name["self_name"], "Avery");
                assert_eq!(name["account"], stable);
            }
        };
        let mut b = new.start(scope);
        assert_eq!(b.view["rows"], json!([]));
        let mut a = old.start(scope);
        b.connected(&[(&aid, None)]);
        delivered(&mut b, &posts);
        delivered(&mut a, &posts);

        // The third member joined before the second device was certified.
        // It must learn that proof from the relay, without adding a route.
        let mut c = third.start(scope);
        a.connected(&[(&bid, None), (&cid, None)]);
        delivered(&mut c, &posts);
        for (chat, id) in [(GENERAL, "3"), (SAFE, "4")] {
            posts.push(submit(&mut b, chat, id, "From the new installation"));
            delivered(&mut c, &posts);
            posts.push(submit(
                &mut c,
                chat,
                id,
                "Reply through the original installation",
            ));
            delivered(&mut b, &posts);

            // Reuse a client ID concurrently on both devices of one account.
            // Neither submission waits for the other's acknowledgement.
            let start = Barrier::new(2);
            let [left, right] = thread::scope(|writers| {
                let left = writers.spawn(|| {
                    start.wait();
                    submit(&mut a, chat, "same", "Original device")
                });
                start.wait();
                let right = submit(&mut b, chat, "same", "Added device");
                [left.join().unwrap(), right]
            });
            assert_ne!(left.event, right.event);
            posts.extend([left, right]);
            for peer in [&mut a, &mut b, &mut c] {
                delivered(peer, &posts);
            }
        }
        b.connected(&[(&aid, None)]);
        c.connected(&[(&aid, None)]);
        names(&c);
        // Two installations of Avery's account and one unnamed member.
        for peer in [&a, &b, &c] {
            assert_eq!(peer.view["network_member_count"], 2);
            let devices = peer.view["network_members"].as_object().unwrap();
            assert_eq!(devices.len(), 3);
            assert_eq!(devices[&aid], devices[&bid]);
            assert_ne!(devices[&aid], devices[&cid]);
        }
        a.stop();
        b.stop();
        c.stop();

        let view = roster(&third);
        assert_eq!(view.revisions().count(), 2);
        assert_eq!(grant(&view, &old), original);
        let added = grant(&view, &new);
        assert_eq!(added.account, original.account);
        assert_ne!(added.device, original.device);
        assert_ne!(grant(&view, &third).account, original.account);
        // No peer can repair another's journal during these checks.
        for profile in [&old, &new, &third] {
            let peer = profile.start(scope);
            history(&peer, &posts);
            if peer.view["local_endpoint"] == cid {
                names(&peer);
            }
            peer.stop();
        }
    });
}

#[track_caller]
pub(super) fn reject(profile: &Profile, args: &[&str]) {
    let result = profile
        .command()
        .arg("network")
        .args(args)
        .output()
        .unwrap();
    assert!(
        !result.status.success(),
        "{:?} network {args:?}",
        profile.dir
    );
    assert!(result.stdout.is_empty());
}

#[test]
fn a_damaged_private_head_prevents_publishing_a_first_pairing() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, _], port) = network(root.path(), &binary);
    let offer = exchange(&old, &["pair-offer"]);
    let wanted = request(&new, port, &offer);
    let correct = code(&new, &reveal(&old, &wanted));
    let path = file(&old, &wanted);
    let before = fs::read(old.dir.join("network.json")).unwrap();
    let head = old.dir.join("network.direct-head");
    fs::write(&head, b"damaged").unwrap();
    reject(&old, &["pair-approve", &path, &correct]);
    assert_eq!(fs::read(head).unwrap(), b"damaged");
    assert_eq!(fs::read(old.dir.join("network.json")).unwrap(), before);
}

#[test]
fn a_wrong_code_consumes_the_locked_offer() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, _], port) = network(root.path(), &binary);
    let before = fs::read(old.dir.join("network.json")).unwrap();
    let offer = exchange(&old, &["pair-offer"]);
    let wanted = request(&new, port, &offer);
    let correct = code(&new, &reveal(&old, &wanted));
    let path = file(&old, &wanted);
    reject(&old, &["pair-approve", &path, &wrong_code(&correct)]);
    reject(&old, &["pair-approve", &path, &correct]);
    reject(&old, &["pair-reveal", &path]);
    old.network(&["pair-cancel"]);
    assert_ne!(exchange(&old, &["pair-offer"]), offer);
    reject(&old, &["pair-reveal", &path]);
    assert_eq!(fs::read(old.dir.join("network.json")).unwrap(), before);
}

#[test]
fn cancelling_pairing_allows_a_fresh_request_but_not_replay() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, _], port) = network(root.path(), &binary);
    let before = grant(&roster(&old), &old);
    let offer = exchange(&old, &["pair-offer"]);
    let first = request(&new, port.try_clone().unwrap(), &offer);
    let opened = reveal(&old, &first);
    let confirmation = code(&new, &opened);
    let path = file(&old, &first);
    old.network(&["pair-cancel"]);
    reject(&old, &["pair-reveal", &path]);
    reject(&old, &["pair-approve", &path, &confirmation]);
    assert_eq!(grant(&roster(&old), &old), before);

    let unrelated = new.dir.join("notes");
    fs::write(&unrelated, b"keep me").unwrap();
    // The driver cannot tell an interrupted installation from unrelated
    // data. Refuse to delete any keys until the profile is unambiguous.
    reject(&new, &["pair-cancel"]);
    assert_eq!(exchange(&new, &["pair-pending"]), first);
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep me");
    fs::remove_file(unrelated).unwrap();
    new.network(&["pair-cancel"]);
    reject(&new, &["pair-pending"]);
    reject(&new, &["pair-code", &file(&new, &opened)]);
    uninstalled(&new);

    let fresh = exchange(&old, &["pair-offer"]);
    assert_ne!(fresh, offer);
    reject(&old, &["pair-reveal", &path]);
    reject(&old, &["pair-approve", &path, &confirmation]);
    let second = request(&new, port, &fresh);
    let valid = reveal(&old, &second);
    // Substitute just the nonce, retaining any other evidence for this request.
    let mut bad = valid.clone();
    bad["nonce"] = opened["nonce"].clone();
    reject(&new, &["pair-code", &file(&new, &bad)]);
    assert_eq!(exchange(&new, &["pair-pending"]), second);
    let confirmation = code(&new, &valid);
    let approval = exchange(&old, &["pair-approve", &file(&old, &second), &confirmation]);
    new.network(&["pair-join", &file(&new, &approval)]);
    joined(&new);
    assert_eq!(grant(&roster(&new), &new).account, before.account);
}

#[test]
fn revoking_a_paired_device_rotates_history_for_survivors_and_later_pairings() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [removed_port, later_port] = [(); 2].map(|_| peer_socket());
    let ([old, survivor, third], port) = network(root.path(), &binary);
    let [removed, later] = ["removed", "later"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    pair(&old, &survivor, port);
    let prior = exchange(&old, &["devices"]);
    pair(&old, &removed, removed_port);
    let initial = roster(&old);
    let owner = grant(&initial, &old);
    let account = owner.account;
    let kept = grant(&initial, &survivor);
    let unrelated = grant(&initial, &third);
    assert_ne!(unrelated.account, account);
    let first = initial.history_key(&account).unwrap();
    assert_eq!(initial.history_generations(&account), [first]);

    let review = exchange(&old, &["devices"]);
    assert_eq!(review["tip"], hex::encode(initial.tip()));
    assert_eq!(review["local"], endpoint(&old).to_string());
    assert_eq!(review["can_revoke"], true);
    let devices = review["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 3);
    for profile in [&old, &removed, &survivor] {
        let id = endpoint(profile);
        assert!(devices.contains(&json!({
            "endpoint": id.to_string(),
            "device": hex::encode(grant(&initial, profile).device),
            "signup": id == endpoint(&old),
            "revocable": id != endpoint(&old),
        })));
    }
    assert_eq!(exchange(&removed, &["devices"])["can_revoke"], false);
    // Another pairing landed while the user was reviewing a removal.
    // The selected device is still active, but the set of survivors changed.
    reject(
        &old,
        &[
            "revoke-device",
            &endpoint(&survivor).to_string(),
            prior["tip"].as_str().unwrap(),
        ],
    );
    assert_eq!(roster(&old).tip(), initial.tip());

    // The founder can remove members, but this command is account-local.
    // The second paired device knows the first but holds no account root.
    for (actor, target) in [(&old, &third), (&old, &old), (&removed, &survivor)] {
        let before = roster(actor);
        assert!(before.active(endpoint(target).as_bytes()).is_some());
        reject(actor, &["revoke-device", &endpoint(target).to_string()]);
        assert_eq!(roster(actor).tip(), before.tip());
    }

    let shares = ["before", "between", "after"].map(|name| root.path().join(name));
    let [before, between, after] = shares.each_ref().map(|path| path.to_str().unwrap());
    thread::scope(|scope| {
        let mut a = old.start(scope);
        let mut b = removed.start(scope);
        let mut posts = vec![submit(&mut a, GENERAL, "1", "Before revocation")];
        delivered(&mut b, &posts);
        delivered(&mut a, &posts);
        b.stop();
        a.stop();
        old.network(&["share-archive", before]);

        old.network(&[
            "revoke-device",
            &endpoint(&removed).to_string(),
            review["tip"].as_str().unwrap(),
        ]);
        let rotated = roster(&old);
        assert!(rotated.active(endpoint(&removed).as_bytes()).is_none());
        assert_eq!(grant(&rotated, &old), owner);
        assert_eq!(grant(&rotated, &third), unrelated);
        let second = rotated.history_key(&account).unwrap();
        assert_ne!(first, second);
        assert_eq!(rotated.history_generations(&account), [first, second]);
        let path = history_file(1, second);
        assert!(!survivor.dir.join(&path).try_exists().unwrap());

        let mut a = old.start(scope);
        let mut b = removed.start(scope);
        b.check_removed();
        history(&b, &posts);
        posts.push(submit(&mut a, GENERAL, "2", "After the first revocation"));
        let mut c = survivor.start(scope);
        delivered(&mut c, &posts);
        delivered(&mut a, &posts);
        b.send(json!({"op":"snapshot"}));
        history(&b, &posts[..1]);
        b.stop();
        c.stop();
        a.stop();
        let synced = roster(&survivor);
        assert_eq!(synced.tip(), rotated.tip());
        assert_eq!(grant(&synced, &survivor), kept);
        assert!(secret(&survivor, &path) == secret(&old, &path));
        old.network(&["share-archive", between]);
        reject(&removed, &["read-archive", between]);
        let mut b = removed.start(scope);
        b.check_read_only("membership");
        history(&b, &posts[..1]);
        b.stop();
        assert!(!removed.dir.join(&path).try_exists().unwrap());
        check_rotated_share(&survivor, &path, between);

        // A second rotation distinguishes all generations from just the
        // initial and current keys. Each successive share adds one message.
        old.network(&["revoke-device", &endpoint(&survivor).to_string()]);
        let latest = roster(&old);
        let last = latest.history_key(&account).unwrap();
        assert!(![first, second].contains(&last));
        assert_eq!(latest.history_generations(&account), [first, second, last]);
        let mut a = old.start(scope);
        posts.push(submit(&mut a, GENERAL, "3", "After both revocations"));
        a.stop();
        old.network(&["share-archive", after]);
        pair(&old, &later, later_port);
        for (i, source) in [before, between, after].into_iter().enumerate() {
            assert_eq!(
                later.network(&["read-archive", source]),
                b"Recovered 1 missing General messages.\n"
            );
            let peer = later.start(scope);
            assert_eq!(peer.view["online"], false);
            history(&peer, &posts[..=i]);
            peer.stop();
        }
    });
}

// Start with an empty journal and the survivor's active grant. Omit
// network.recipient so the roster cannot reprovision the rotated key.
fn check_rotated_share(survivor: &Profile, path: &str, share: &str) {
    let copy = Profile {
        binary: survivor.binary,
        dir: survivor.dir.with_extension("copy"),
    };
    fs::create_dir(&copy.dir).unwrap();
    for name in [
        "identity",
        "network.json",
        "network.device",
        "network.archive",
        "network.stream",
        "network.general.stream",
        "network.history-key",
    ] {
        fs::copy(survivor.dir.join(name), copy.dir.join(name)).unwrap();
    }
    let read = ["read-archive", share];
    fs::create_dir(copy.dir.join("network.history-keys")).unwrap();
    let slot = copy.dir.join(path);
    reject(&copy, &read);
    fs::copy(copy.dir.join("network.history-key"), &slot).unwrap();
    reject(&copy, &read);
    fs::copy(survivor.dir.join(path), &slot).unwrap();
    assert_eq!(
        copy.network(&read),
        b"Recovered 2 missing General messages.\n"
    );
}

#[test]
fn pairing_binds_the_confirmed_request_account_and_history_recipient() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, third], port) = network(root.path(), &binary);
    let other = Profile {
        binary: &binary,
        dir: root.path().join("other"),
    };
    let other_port = peer_socket();
    let offer = exchange(&old, &["pair-offer"]);
    let wanted = request(&new, port, &offer);
    let different = request(&other, other_port, &offer);
    let opened = reveal(&old, &wanted);
    let confirmation = code(&new, &opened);
    let refuse = |owner: &Profile, request: &Value| {
        let path = owner.dir.join("network.json");
        let before = fs::read(&path).unwrap();
        reject(
            owner,
            &["pair-approve", &file(owner, request), &confirmation],
        );
        assert_eq!(fs::read(path).unwrap(), before);
    };
    // Reprinting the offer must not unlock it for another valid request.
    assert_eq!(exchange(&old, &["pair-offer"]), offer);
    reject(&old, &["pair-reveal", &file(&old, &different)]);
    refuse(&old, &different);
    let mut redirected = wanted.clone();
    redirected["contact"]["address"] = different["contact"]["address"].clone();
    refuse(&old, &redirected);
    // A different account root in the *same* pinned network.
    reject(&third, &["pair-reveal", &file(&third, &wanted)]);
    refuse(&third, &wanted);

    assert_eq!(reveal(&old, &wanted), opened);
    let approve = || exchange(&old, &["pair-approve", &file(&old, &wanted), &confirmation]);
    let approval = approve();
    let accepted = roster(&old);
    assert!(accepted.active(endpoint(&other).as_bytes()).is_none());
    refuse(&old, &redirected);
    // Reconfirm after losing stdout. No second certificate or control.
    let replacement = approve();
    assert_eq!(roster(&old).tip(), accepted.tip());
    assert_eq!(
        roster(&old).historical_grants(),
        accepted.historical_grants()
    );
    assert_ne!(exchange(&old, &["pair-offer"]), offer);
    refuse(&old, &wanted);
    reject(&old, &["pair-reveal", &file(&old, &wanted)]);
    reject(&other, &["pair-join", &file(&other, &approval)]);
    uninstalled(&other);

    let response = new.dir.with_extension("answer");
    let join = ["pair-join", response.to_str().unwrap()];
    reject(&new, &join);
    uninstalled(&new);
    let mut missing = approval.clone();
    missing["history"] = json!([]);
    let mut damaged = approval.clone();
    let wrapped = &mut damaged["history"][0]["wrapped"];
    let mut bytes = hex::decode(wrapped.as_str().unwrap()).unwrap();
    assert_eq!(bytes.len(), 80);
    bytes[79] ^= 1;
    *wrapped = json!(hex::encode(bytes));
    let mut wrong_key = approval.clone();
    wrong_key["history"][0]["public"] =
        json!(Secret::from_bytes(secret(&third, "network.history-key")).public());
    for bad in [missing, damaged, wrong_key] {
        fs::write(&response, serde_json::to_vec(&bad).unwrap()).unwrap();
        reject(&new, &join);
        uninstalled(&new);
        assert_eq!(exchange(&new, &["pair-pending"]), wanted);
    }

    // Even an intact approval needs this installation's pending request
    // and its original recipient secret.
    fs::write(&response, serde_json::to_vec(&replacement).unwrap()).unwrap();
    let pending = new.dir.join("network.pair-request");
    let saved = fs::read(&pending).unwrap();
    fs::remove_file(&pending).unwrap();
    reject(&new, &join);
    uninstalled(&new);
    fs::copy(other.dir.join("network.pair-request"), &pending).unwrap();
    reject(&new, &join);
    uninstalled(&new);
    fs::write(&pending, saved).unwrap();
    let key = new.dir.join("network.recipient");
    let original = secret(&new, "network.recipient");
    fs::write(&key, secret(&other, "network.recipient")).unwrap();
    reject(&new, &join);
    uninstalled(&new);
    fs::write(&key, original).unwrap();
    new.network(&join);
    joined(&new);
    let installed = grant(&roster(&new), &new);
    reject(&new, &join);
    assert_eq!(grant(&roster(&new), &new), installed);
}

#[test]
fn direct_text_mirrors_to_a_later_device_without_a_recipient_receipt() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([old, new, third], port) = network(root.path(), &binary);
    let roster = roster(&old);
    let to = format!(
        "@{}",
        hex::encode(
            roster
                .stable_account(&grant(&roster, &third).account)
                .unwrap()
        )
    );
    thread::scope(|scope| {
        let mut author = old.start(scope);
        author.send(json!({"op":"submit","chat":to,"id":"1","text":"private"}));
        let event = author.view["rows"][0]["event_id"].clone();
        author.stop();
        pair(&old, &new, port);
        let mut author = old.start(scope);
        let mut mirror = new.start(scope);
        mirror.until(|s| s["rows"][0]["event_id"] == event);
        let row = &mirror.view["rows"][0];
        assert_eq!(row["chat"], to);
        assert_eq!(row["author"], endpoint(&old).to_string());
        assert_eq!(row["already_displayed"], true);
        assert_eq!(row["status"], "received");
        mirror.stop();
        author.send(json!({"op":"snapshot"}));
        assert_eq!(author.view["rows"][0]["status"], "queued");
        author.stop();
        let mut author = old.start(scope);
        assert_eq!(author.view["rows"][0]["status"], "queued");
        let mut reader = third.start(scope);
        reader.until(|s| s["rows"][0]["event_id"] == event);
        author.until(|s| s["rows"][0]["status"] == "sent");
        reader.stop();
        author.stop();
    });
}
