//! Offline invitation commands and the JSON Lines handoff to the paired driver.
use std::{
    fs,
    io::{ErrorKind, Write},
    net::UdpSocket,
    path::Path,
    process::{Command, Output, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use iroh::SecretKey;
use serde_json::{Value, json};

#[track_caller]
fn cli(dir: &Path, args: &[&str], reply: &str, success: bool) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lalia-peer"))
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(error) = child.stdin.take().unwrap().write_all(reply.as_bytes()) {
        // Self-pairing and occupied profiles are refused before the prompt.
        assert!(!success && error.kind() == ErrorKind::BrokenPipe, "{error}");
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    output
}

fn init(dir: &Path) -> SecretKey {
    cli(dir, &[], "", true);
    SecretKey::from_bytes(&fs::read(dir.join("identity")).unwrap().try_into().unwrap())
}

fn stdout(dir: &Path, args: &[&str]) -> String {
    String::from_utf8(cli(dir, args, "", true).stdout)
        .unwrap()
        .trim()
        .to_owned()
}

fn error(dir: &Path, args: &[&str]) -> String {
    let output = cli(dir, args, "", false);
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

fn config(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("peer.json")).unwrap()).unwrap()
}

fn loopback() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").unwrap()
}

fn signed(key: &SecretKey, policy: Value) -> String {
    let msg = format!(
        "lalia:invite/{}/{}",
        key.public(),
        hex::encode(policy.to_string())
    );
    format!("{msg}.{}", hex::encode(key.sign(msg.as_bytes()).to_bytes()))
}

#[track_caller]
fn inspect_error(dir: &Path, link: &str, kind: &str) -> String {
    let output = cli(dir, &["invite", "inspect", "--json", link], "", false);
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["error_kind"], kind, "{error}");
    assert!(error.get("sender").is_none());
    assert!(!output.stderr.is_empty());
    error["error"].as_str().unwrap().to_owned()
}

#[test]
fn two_fresh_profiles_pair_only_after_both_trust_decisions() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    let alice = init(&a);
    let bob = init(&b);
    let sender = alice.public().to_string();
    let recipient = bob.public().to_string();
    let origin = "https://auth.example.org";
    let chats = json!([{"id":"#team","name":"Team","kind":"channel"}]);
    let socket = loopback();
    let bind_a: &str = &socket.local_addr().unwrap().to_string();
    let bind_b: &str = &loopback().local_addr().unwrap().to_string();
    drop(socket);
    let policy = json!({"addresses":[bind_a],"registration_origin":origin,"chats":chats});
    let link = stdout(&a, &["invite", "create", &policy.to_string()]);
    assert!(link.starts_with("lalia:invite/"));
    assert!(!link.contains(&hex::encode(alice.to_bytes())));
    assert!(!a.join("peer.json").exists());

    let view = stdout(&b, &["invite", "inspect", &link]);
    let inspection: Value =
        serde_json::from_str(&stdout(&b, &["invite", "inspect", "--json", &link])).unwrap();
    let expires = inspection["expires"].as_u64().unwrap();
    assert_eq!(
        inspection,
        json!({
            "link_hash":blake3::hash(link.as_bytes()).to_hex().as_str(),
            "sender":sender,"registration_origin":origin,"expires":expires,"expired":false,
            "addresses":[bind_a],"relay":null,"chats":chats
        })
    );
    for expected in [
        &sender,
        origin,
        bind_a,
        "#team",
        "UTC",
        &format!("Expires: {expires}"),
    ] {
        assert!(view.contains(expected), "{view}");
    }
    let mismatch = error(&b, &["invite", "accept", &link, &recipient, bind_b]);
    assert!(mismatch.contains("expected sender endpoint"));
    for private in [&sender, origin, bind_a, "#team", "To accept"] {
        assert!(!mismatch.contains(private), "{mismatch}");
    }
    let accept = ["invite", "accept", &link, &sender, bind_b];
    let yes = format!("{origin}\n");
    cli(&a, &accept, &yes, false);
    assert!(!a.join("peer.json").exists());
    cli(&b, &["invite", "accept", &link, &sender], &yes, false);
    cli(
        &b,
        &["invite", "accept", &link, &sender, "0.0.0.0:0"],
        &yes,
        false,
    );
    assert!(error(&b, &["invite", "accept", &link, &sender, "bad"]).contains("LOCAL_BIND"));
    assert!(error(&b, &["invite", "accept", &link, bind_b]).contains("sender endpoint"));
    let history = b.join(format!("{}-{}.json", bob.public(), alice.public()));
    fs::write(&history, "old history").unwrap();
    cli(&b, &accept, &yes, false);
    assert_eq!(fs::read_to_string(&history).unwrap(), "old history");
    fs::remove_file(history).unwrap();
    for reply in ["", "https://other.example.org\n", "none\n"] {
        let output = cli(&b, &accept, reply, false);
        let prompt = String::from_utf8(output.stderr).unwrap();
        for field in [
            &sender,
            origin,
            bind_a,
            "#team",
            &format!("Expires: {expires}"),
        ] {
            assert!(prompt.contains(field), "{prompt}");
        }
        assert!(!b.join("peer.json").exists());
    }
    cli(&b, &accept, &yes, true);
    let original = fs::read(b.join("peer.json")).unwrap();
    cli(
        &b,
        &["invite", "accept", &link, &sender, "127.0.0.1:48103"],
        &yes,
        false,
    );
    assert_eq!(fs::read(b.join("peer.json")).unwrap(), original);

    let reply = stdout(&b, &["invite", "create"]);
    cli(
        &a,
        &["invite", "accept", &reply, &recipient, bind_a],
        &yes,
        true,
    );
    for (profile, local, remote, bind, address) in [
        (&a, &alice, &bob, bind_a, bind_b),
        (&b, &bob, &alice, bind_b, bind_a),
    ] {
        let saved = config(profile);
        assert_eq!(saved["remote"], remote.public().to_string());
        assert_eq!(saved["bind"], bind);
        assert_eq!(saved["addresses"], json!([address]));
        assert_eq!(saved["registration_origin"], origin);
        assert_eq!(saved["chats"], chats);
        assert!(saved.get("trust_recorder").is_none() && saved.get("recorder").is_none());
        assert_eq!(
            fs::read(profile.join("identity")).unwrap(),
            local.to_bytes()
        );
        assert_eq!(fs::read_dir(profile).unwrap().count(), 2);
    }
}

#[test]
fn relay_only_export_shares_neither_recorder_settings_nor_the_other_endpoint() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let alice = init(a.path());
    let bob = init(b.path());
    let relay = "https://relay.example.org/";
    let profile = json!({
        "remote":bob.public(),"relay":relay,"bind":"127.0.0.1:1234",
        "recorder":true,"trust_recorder":true
    });
    fs::write(a.path().join("peer.json"), profile.to_string()).unwrap();
    let link = stdout(a.path(), &["invite", "create"]);
    let view = stdout(b.path(), &["invite", "inspect", &link]);
    assert!(view.contains(relay) && view.contains("Registration origin: none"));
    assert!(view.contains("Channel: #dev (default)"));
    assert!(!view.contains(&bob.public().to_string()));
    let sender = alice.public().to_string();
    let accept = ["invite", "accept", &link, &sender];
    assert!(error(b.path(), &["invite", "accept", &link]).contains("EXPECTED_SENDER"));
    cli(b.path(), &accept, "\n", false);
    cli(b.path(), &accept, "none\n", true);
    let saved = config(b.path());
    assert_eq!(saved["relay"], relay);
    assert!(saved["bind"].is_null() && saved["addresses"] == json!([]));
    assert!(saved.get("trust_recorder").is_none() && saved.get("recorder").is_none());
    assert_eq!(config(a.path()), profile);

    let mut nested = profile;
    nested["chats"] = json!([{"id":"#dev","name":"Dev","kind":"channel","recorder":true}]);
    fs::write(a.path().join("peer.json"), nested.to_string()).unwrap();
    assert!(error(a.path(), &["invite", "create"]).contains("unknown field"));
}

#[test]
fn expired_legacy_or_distant_links_never_prompt_or_write() {
    let dir = tempfile::tempdir().unwrap();
    init(dir.path());
    let key = SecretKey::generate();
    let sender = key.public().to_string();
    let legacy = signed(&key, json!({"relay":"https://relay.example.org/"}));
    assert!(inspect_error(dir.path(), &legacy, "missing_expiry").contains("missing signed expiry"));
    let far = json!({"relay":"https://relay.example.org/","expires":u64::MAX});
    assert!(error(dir.path(), &["invite", "create", &far.to_string()]).contains("30 days"));
    let distant = signed(&key, far);
    assert!(inspect_error(dir.path(), &distant, "expiry_too_far").contains("30 days"));
    let expired = signed(
        &key,
        json!({"relay":"https://relay.example.org/","expires":1}),
    );
    let view: Value = serde_json::from_str(&stdout(
        dir.path(),
        &["invite", "inspect", "--json", &expired],
    ))
    .unwrap();
    assert_eq!(
        view,
        json!({
            "link_hash":blake3::hash(expired.as_bytes()).to_hex().as_str(),
            "sender":sender, "expires":1,"expired":true,"relay":"https://relay.example.org/",
            "registration_origin":null,"chats":null,"addresses":[]
        })
    );
    for link in [&expired, &legacy, &distant] {
        let output = cli(
            dir.path(),
            &["invite", "accept", link, &sender],
            "none\n",
            false,
        );
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert!(
            diagnostic.contains("expir") && !diagnostic.contains("To accept"),
            "{diagnostic}"
        );
        if link == &expired {
            assert!(diagnostic.contains("deadline: 1970-01-01 00:00:01 UTC"));
            assert!(diagnostic.contains("local clock: ") && diagnostic.matches("UTC").count() == 2);
        }
    }
    assert!(!dir.path().join("peer.json").exists());
}

#[test]
fn diagnostics_distinguish_bad_input_without_echoing_hostile_fields() {
    let dir = tempfile::tempdir().unwrap();
    init(dir.path());
    for (policy, reason) in [
        ("{", "policy JSON"),
        (r#"{"relay":"http://relay.example.org/"}"#, "HTTPS"),
        (
            r#"{"addresses":["127.0.0.1:1","127.0.0.1:1"]}"#,
            "duplicate",
        ),
        (
            r#"{"relay":"https://relay.example.org/","expires":1}"#,
            "expired",
        ),
        (
            r#"{"addresses":["127.0.0.1:1"],"chats":[{"id":"a","name":"A","kind":"channel","recorder":true}]}"#,
            "unknown field",
        ),
        (r#"{"\u001b[31m\n\u202e":true}"#, "unknown field"),
    ] {
        let message = error(dir.path(), &["invite", "create", policy]);
        assert!(message.contains(reason), "{message}");
        assert!(!message.contains(['\x1b', '\u{202e}']) && message.lines().count() == 1);
    }
    let huge = "x".repeat(32 * 1024 + 1);
    assert!(error(dir.path(), &["invite", "create", &huge]).contains("32 KiB"));
    assert!(inspect_error(dir.path(), "not-a-link", "invalid_link").contains("lalia:invite/"));
    assert!(inspect_error(dir.path(), &huge, "invalid_link").contains("32 KiB"));
    let bad = signed(
        &SecretKey::generate(),
        json!({"expires":1,"bind":"127.0.0.1:1"}),
    );
    assert!(inspect_error(dir.path(), &bad, "invalid_policy").contains("unknown field"));
    let tampered = format!("{}.{}", bad.split_once('.').unwrap().0, "00".repeat(64));
    assert!(inspect_error(dir.path(), &tampered, "invalid_signature").contains("signature"));
    assert!(error(dir.path(), &["invite", "inspect", "lalia:invite/abcd"]).contains("signature"));
}

#[test]
fn explicit_confirmation_binds_sender_origin_and_exact_reviewed_link() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("recipient");
    let key = SecretKey::generate();
    let sender = key.public().to_string();
    let origin = "https://auth.example.org";
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 86400;
    let make = |port| {
        signed(
            &key,
            json!({
                "addresses":[format!("[::ffff:127.0.0.1]:{port}")],
                "registration_origin":origin,"expires":expires
            }),
        )
    };
    let link = make(48101);
    let view: Value =
        serde_json::from_str(&stdout(&dir, &["invite", "inspect", "--json", &link])).unwrap();
    assert_eq!(view["addresses"], json!(["127.0.0.1:48101"]));
    assert!(view["chats"].is_null());
    assert!(!dir.exists());
    let bind = loopback().local_addr().unwrap();
    let mapped = format!("[::ffff:127.0.0.1]:{}", bind.port());
    let hash = view["link_hash"].as_str().unwrap();
    let confirm = |link: &str, expected: &str, trusted: &str, success| {
        let output = cli(
            &dir,
            &[
                "invite",
                "accept",
                link,
                expected,
                &mapped,
                "--confirm",
                trusted,
                hash,
            ],
            "",
            success,
        );
        assert!(
            !String::from_utf8(output.stderr)
                .unwrap()
                .contains("To accept")
        );
    };
    confirm(&link, &sender, origin, false);
    assert!(!dir.exists());
    let local = init(&dir);
    confirm(&link, &local.public().to_string(), origin, false);
    confirm(&link, &sender, "none", false);
    confirm(&link, &sender, "https://auth.example.org/", false);
    confirm(&make(48103), &sender, origin, false);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    confirm(&link, &sender, origin, true);
    assert_eq!(
        config(&dir),
        json!({
            "remote":sender,"bind":bind,"addresses":["127.0.0.1:48101"],
            "registration_origin":origin,"address":null,"relay":null,"chats":null
        })
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    confirm(&link, &sender, origin, false);
}

#[test]
fn explicit_absence_is_required_for_a_link_without_registration() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let sender = init(a.path()).public().to_string();
    init(b.path());
    let link = stdout(
        a.path(),
        &[
            "invite",
            "create",
            r#"{"relay":"https://relay.example.org/"}"#,
        ],
    );
    let hash = blake3::hash(link.as_bytes()).to_hex();
    let accept = |trusted: &str, success| {
        cli(
            b.path(),
            &[
                "invite",
                "accept",
                &link,
                &sender,
                "--confirm",
                trusted,
                &hash,
            ],
            "",
            success,
        );
    };
    accept("https://auth.example.org", false);
    accept("", false);
    assert!(!b.path().join("peer.json").exists());
    accept("none", true);
    let saved = config(b.path());
    assert!(saved["registration_origin"].is_null() && saved["bind"].is_null());
}

fn json_lines(dir: &Path, args: &[&str], commands: &[Value]) -> Vec<Value> {
    // A single write also exercises read-ahead across the transition.
    let input: String = commands.iter().map(|cmd| format!("{cmd}\n")).collect();
    let output = cli(dir, args, &input, true);
    assert!(
        !String::from_utf8(output.stderr)
            .unwrap()
            .contains("lalia:invite/")
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let views: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(views.len(), commands.len(), "{views:?}");
    for (index, (view, cmd)) in views.iter().zip(commands).enumerate() {
        assert_eq!(view["rev"], index + 1);
        assert_eq!(view["seq"], cmd["seq"]);
        assert_eq!(view["simulated"], false);
        assert_eq!(view["online"], false);
        assert!(view["chats"].is_array() && view["rows"].is_array() && view["docs"].is_array());
        let created = cmd["op"] == "invite_create" && view["error"].is_null();
        assert_eq!(view.get("invite_created").is_some(), created);
        assert_eq!(
            view.to_string().matches("lalia:invite/").count(),
            usize::from(created)
        );
    }
    views
}

fn setup(dir: &Path, commands: &[Value]) -> Vec<Value> {
    json_lines(dir, &["setup"], commands)
}

#[test]
fn creation_matches_the_cli_and_only_replies_to_the_requester() {
    let dir = tempfile::tempdir().unwrap();
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 86400;
    let policy = json!({"addresses":["[::ffff:127.0.0.1]:48101"],"expires":expires,
        "registration_origin":"https://auth.example.org",
        "chats":[{"id":"#team","name":"Team","kind":"channel"}]});
    let create = json!({"op":"invite_create","seq":1,"policy":policy});
    let export = json!({"op":"invite_create","seq":2,"policy":null});
    let invalid =
        json!({"op":"invite_create","seq":3,"policy":{"relay":"http://untrusted.example.org"}});
    let snapshot = json!({"op":"snapshot","seq":4});
    let commands = [create, export, invalid, snapshot];
    let first = setup(dir.path(), &commands);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let expected = stdout(dir.path(), &["invite", "create", &policy.to_string()]);
    assert_eq!(
        first[0]["invite_created"],
        json!({"link":expected,"expires":expires})
    );
    assert_eq!(first[1]["error_kind"], "policy_required");
    assert_eq!(first[2]["error_kind"], "invalid_policy");
    assert!(!first[2].to_string().contains("untrusted"));

    let remote = loopback();
    let bind = loopback().local_addr().unwrap();
    let profile = json!({"remote":SecretKey::generate().public(),"bind":bind,
        "address":remote.local_addr().unwrap(),"recorder":true,"trust_recorder":true,
        "chats":policy["chats"],"registration_origin":policy["registration_origin"]});
    fs::write(dir.path().join("peer.json"), profile.to_string()).unwrap();
    let paired = json_lines(dir.path(), &[], &commands);
    assert_eq!(paired[0]["invite_created"], first[0]["invite_created"]);
    assert_eq!(paired[2]["error_kind"], "invalid_policy");
    assert!(paired.iter().all(|v| v.get("setup").is_none()));
    let created = &paired[1]["invite_created"];
    let reply = json!({"addresses":[bind],"expires":created["expires"],
        "chats":policy["chats"],"registration_origin":policy["registration_origin"]});
    assert_eq!(
        created["link"],
        stdout(dir.path(), &["invite", "create", &reply.to_string()])
    );
    assert_eq!(config(dir.path()), profile);
}

#[test]
fn setup_correlates_review_and_accept_then_reads_buffered_paired_commands() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let dir = b.path().join("fresh");
    let sender = init(a.path()).public();
    let remote = loopback();
    let policy = json!({"addresses":[remote.local_addr().unwrap()],"registration_origin":"https://auth.example.org"});
    let link = stdout(a.path(), &["invite", "create", &policy.to_string()]);
    let public: Value =
        serde_json::from_str(&stdout(&dir, &["invite", "inspect", "--json", &link])).unwrap();
    let inspect = json!({"op":"invite_inspect","seq":3,"link":link});
    let bind = loopback().local_addr().unwrap();
    let accept = json!({"op":"invite_accept","seq":5,"link_hash":public["link_hash"],
        "expected_sender":sender,"trusted_origin":"https://auth.example.org","bind":bind});
    let snapshot = json!({"op":"snapshot","seq":7});
    let views = setup(
        &dir,
        &[
            json!({"op":"snapshot","seq":1,"limit":100}),
            json!({"op":"submit","seq":2,"text":"not paired"}),
            inspect,
            json!({"op":"invite_accept","seq":4,"link_hash":public["link_hash"],
            "expected_sender":sender,"trusted_origin":null,"bind":bind}),
            accept.clone(),
            json!({"op":"submit","seq":6,"id":"one","chat":"#dev","text":"after pairing"}),
            snapshot.clone(),
            json!({"op":"invite_create","seq":8,"policy":null}),
        ],
    );
    let key = SecretKey::from_bytes(&fs::read(dir.join("identity")).unwrap().try_into().unwrap());
    assert!(
        !json!(views)
            .to_string()
            .contains(&hex::encode(key.to_bytes()))
    );
    assert_eq!(
        views[0]["setup"],
        json!({"endpoint":key.public(),"state":"unpaired","reviewed":null})
    );
    assert_eq!(views[1]["error_kind"], "invalid_command");
    assert_eq!(views[2]["setup"]["invite"], public);
    assert_eq!(views[2]["setup"]["reviewed"], public["link_hash"]);
    assert_eq!(views[3]["error_kind"], "origin_mismatch");
    assert_eq!(views[3]["setup"]["reviewed"], public["link_hash"]);
    assert_eq!(
        views[4]["setup"],
        json!({"endpoint":key.public(),"state":"accepted","reviewed":null})
    );
    assert!(views[4]["error"].is_null());
    for view in &views[5..] {
        assert!(view.get("setup").is_none());
        assert_eq!(view["rows"][0]["text"], "after pairing");
        assert_eq!(view["account"]["origin"], "https://auth.example.org");
    }
    assert_eq!(config(&dir)["bind"], bind.to_string());
    assert!(views[7]["invite_created"]["link"].is_string());
    let restarted = setup(&dir, &[snapshot, accept]);
    assert!(restarted[0].get("setup").is_none());
    assert_eq!(restarted[0]["rows"][0]["text"], "after pairing");
    assert_eq!(restarted[1]["error_kind"], "already_paired");
}

#[test]
fn eof_discards_the_review_but_keeps_the_generated_identity() {
    let dir = tempfile::tempdir().unwrap();
    let key = SecretKey::generate();
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 86400;
    let link = signed(
        &key,
        json!({"relay":"https://relay.example.org/","expires":expiry}),
    );
    let initial = setup(
        dir.path(),
        &[json!({"op":"invite_inspect","seq":1,"link":link})],
    );
    let reviewed = &initial[0]["setup"];
    let restarted = setup(
        dir.path(),
        &[json!({
            "op":"invite_accept","seq":2,"link_hash":reviewed["invite"]["link_hash"],
            "expected_sender":key.public(),"trusted_origin":null,"bind":null
        })],
    );
    assert_eq!(restarted[0]["error_kind"], "link_changed");
    assert_eq!(restarted[0]["setup"]["endpoint"], reviewed["endpoint"]);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let plain = cli(dir.path(), &[], "", true);
    assert!(plain.stdout.is_empty());
}

#[test]
fn blocked_bind_refuses_both_accept_paths_and_keeps_the_review_for_retry() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let sender = init(a.path()).public();
    let link = stdout(
        a.path(),
        &["invite", "create", r#"{"addresses":["127.0.0.1:48101"]}"#],
    );
    let occupied = loopback();
    let addr = occupied.local_addr().unwrap();
    let hash = blake3::hash(link.as_bytes()).to_hex();
    let inspect = json!({"op":"invite_inspect","seq":1,"link":link});
    let blocked = json!({"op":"invite_accept","seq":2,"link_hash":hash.as_str(),
        "expected_sender":sender,"trusted_origin":null,"bind":addr});
    let views = setup(b.path(), &[inspect.clone(), blocked.clone()]);
    assert_eq!(views[1]["error_kind"], "bind_unavailable");
    assert_eq!(views[1]["setup"]["state"], "unpaired");
    assert_eq!(views[1]["setup"]["reviewed"], hash.as_str());
    assert_eq!(fs::read_dir(b.path()).unwrap().count(), 1);
    assert!(
        error(
            b.path(),
            &[
                "invite",
                "accept",
                &link,
                &sender.to_string(),
                &addr.to_string(),
                "--confirm",
                "none",
                &hash
            ]
        )
        .contains("cannot bind")
    );
    assert!(!b.path().join("peer.json").exists());

    let mut retry = blocked.clone();
    retry["seq"] = json!(4);
    retry["bind"] = json!(loopback().local_addr().unwrap());
    let views = setup(
        b.path(),
        &[
            inspect,
            blocked,
            json!({"op":"submit","seq":3}),
            retry.clone(),
        ],
    );
    assert_eq!(views[1]["error_kind"], "bind_unavailable");
    assert_eq!(views[2]["error_kind"], "invalid_command");
    assert_eq!(views[2]["setup"]["reviewed"], hash.as_str());
    assert_eq!(views[3]["setup"]["state"], "accepted");
    assert_eq!(config(b.path())["bind"], retry["bind"]);
    assert_eq!(config(b.path())["remote"], sender.to_string());
}
