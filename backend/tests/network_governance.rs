//! Only public command output crosses between these independent profiles.
use lalia::recovery::Code;
use lalia_core::{
    Envelope, SAFE_CHAT,
    history::{PostGrant, channel::Channel},
    roster::{Account, Contribution, Decision, Device, Directory, Pin, Proposal, Roster},
    safe::Wire,
    signed::{self, SigningKey},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    process::{Command, Output},
};

const TRUSTEES: [&str; 3] = ["alice", "bob", "carol"];
const COMBINE: &[&str] = &["combine", "proposal", "c", "a", "b"];

struct Network {
    root: tempfile::TempDir,
    trustees: [String; 3],
    target: String,
}

impl Network {
    fn new() -> Self {
        let mut net = Self {
            root: tempfile::tempdir().unwrap(),
            trustees: Default::default(),
            target: String::new(),
        };
        net.save("pin", net.ok("founder", &["create", "127.0.0.1:4560"]));
        for (i, name) in TRUSTEES.into_iter().chain(["target"]).enumerate() {
            let addr = format!("127.0.0.1:{}", 4561 + i);
            let request = net.ok(name, &["request", &addr, "pin"]);
            let json: Value = serde_json::from_str(&request).unwrap();
            let endpoint = json["contact"]["endpoint"].as_str().unwrap().to_owned();
            net.save("request", request);
            net.save("invitation", net.ok("founder", &["invite", "request"]));
            if name == "target" {
                net.target = endpoint;
            } else {
                net.ok("founder", &["trust", &endpoint]);
                net.trustees[i] = endpoint;
            }
        }
        // The final invitation contains all four admissions and the three
        // grants. Everyone can start with the same snapshot without sockets.
        for name in TRUSTEES.into_iter().chain(["target"]) {
            net.ok(name, &["join", "invitation"]);
        }
        net
    }

    fn save(&self, file: &str, data: impl AsRef<[u8]>) {
        fs::write(self.root.path().join(file), data).unwrap();
    }

    fn read(&self, file: &str) -> Vec<u8> {
        fs::read(self.root.path().join(file)).unwrap()
    }

    #[track_caller]
    fn run(&self, profile: &str, args: &[&str], success: bool) -> Output {
        let peer = std::env::var_os("LALIA_PEER")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_lalia-peer").into());
        let mut command = Command::new(peer);
        if matches!(args, ["create" | "request", ..]) {
            let (input, mut writer) = io::pipe().unwrap();
            let code = Code::generate().unwrap().encode();
            writeln!(writer, "{}", code.as_str()).unwrap();
            command.stdin(input);
        }
        let output = command
            .current_dir(self.root.path())
            .args([profile, "network"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            success,
            "{profile} {args:?}: {output:?}"
        );
        if !success {
            assert!(output.stdout.is_empty(), "{output:?}");
            assert!(!output.stderr.is_empty());
        }
        output
    }

    #[track_caller]
    fn ok(&self, profile: &str, args: &[&str]) -> String {
        String::from_utf8(self.run(profile, args, true).stdout).unwrap()
    }

    #[track_caller]
    fn with_label_warning(&self, profile: &str, args: &[&str]) -> String {
        let output = self.run(profile, args, true);
        let warning = String::from_utf8(output.stderr).unwrap();
        assert!(
            warning.contains("Warning: could not read network.labels"),
            "{warning}"
        );
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains("network.labels"));
        text
    }

    #[track_caller]
    fn reject(&self, profile: &str, args: &[&str]) -> String {
        String::from_utf8(self.run(profile, args, false).stderr).unwrap()
    }

    fn propose(&self, action: &str) -> String {
        let [a, b, c] = &self.trustees;
        self.ok("alice", &["propose", action, &self.target, b, a, c])
    }

    fn approve(&self, profile: &str, file: &str, digest: &str) {
        let vote = self.ok(profile, &["contribute", "proposal", "--approve", digest]);
        // The public format rejects extra fields, including any key material.
        serde_json::from_str::<Contribution>(&vote).unwrap();
        self.save(file, vote);
    }

    fn invite(&self, name: &str, n: u8) -> (Roster, PostGrant, SigningKey) {
        let pin: Pin = serde_json::from_slice(&self.read("pin")).unwrap();
        let endpoint = SigningKey::from_bytes(&[n; 32]);
        let identity = iroh::SecretKey::from_bytes(&endpoint.to_bytes());
        let author = SigningKey::from_bytes(&[n + 10; 32]);
        let root = SigningKey::from_bytes(&[37; 32]);
        let public = |seed| lalia::hpke::Secret::from_bytes([seed; 32]).public();
        let account = Account::certify_recipients(
            pin.network,
            &root,
            &[Device {
                incarnation: [n; 32],
                endpoint: &endpoint,
                signing_key: &author,
            }],
            Some("Sam"),
            &[public(n + 20)],
            public(n + 30),
        )
        .unwrap()
        .pin_recovery(
            pin.network,
            &root,
            &SigningKey::from_bytes(&[n + 40; 32]),
            public(n + 50),
            [n; 80],
        )
        .unwrap();
        let address = format!("127.0.0.1:{}", 4700 + u16::from(n));
        let statement = [
            b"lalia/network/contact\0".as_slice(),
            &pin.genesis,
            address.as_bytes(),
        ]
        .concat();
        let signature = hex::encode(identity.sign(&statement).to_bytes());
        self.save(
            "request",
            json!({"pin":pin,"account":account,"contact":{
                "endpoint":identity.public(), "address":address, "signature":signature,
            }})
            .to_string(),
        );
        let invitation: Value =
            serde_json::from_str(&self.ok(name, &["invite", "request"])).unwrap();
        let directory: Directory = serde_json::from_value(invitation["directory"].clone()).unwrap();
        let roster = directory.verify(&pin, pin.genesis).unwrap();
        let grant = roster.active(identity.public().as_bytes()).unwrap();
        (roster, grant, author)
    }

    fn alice_log(&self, roster: &Roster) -> lalia::network_log::Log {
        let alice = self.trustees[0].parse::<iroh::EndpointId>().unwrap();
        lalia::network_log::Log::open(
            &self.root.path().join("alice"),
            *alice.as_bytes(),
            roster.controls(),
        )
        .unwrap()
    }

    // Large signed extensions fill the proof with a few dozen independent
    // tips. Message bodies wouldn't count towards the proof budget.
    fn large_forks(&self, profile: &str, count: u8) -> String {
        use signed::Value::{Array, Bytes, Map, Null, Text, Unsigned};

        let (roster, grant, author) = self.invite(profile, 2);
        let pin = roster.pin();
        let time = i64::try_from(std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()).unwrap();
        let forks = (0..count).map(|n| {
            let fields = [
                Bytes(pin.network.to_vec()),
                Bytes(pin.safe_conversation.to_vec()),
                Bytes(grant.membership.to_vec()),
                Bytes(grant.account.to_vec()),
                Bytes(grant.device.to_vec()),
                Unsigned(1),
                Null,
                Array(vec![]),
                Unsigned(1),
                Bytes(time.to_be_bytes().to_vec()),
                Bytes(vec![n; 32]),
                Array(vec![]),
                Map(vec![("payload".into(), Bytes(vec![7; 30 * 1024]))]),
            ];
            let record = signed::sign("safeEvent", &fields, &[&author]).unwrap();
            let frame = Array(vec![
                Text("lalia/safe".into()),
                Bytes(record),
                Array(vec![]),
            ]);
            let packet = signed::encode(&frame).unwrap();
            [&[0u8][..], &time.to_be_bytes(), &packet].concat()
        });
        let mut log = if profile == "alice" {
            self.alice_log(&roster)
        } else {
            let founder = roster
                .grants()
                .into_iter()
                .find(|g| g.membership == pin.genesis)
                .unwrap();
            lalia::network_log::Log::open(
                &self.root.path().join(profile),
                roster.endpoint(&founder.device).unwrap(),
                roster.controls(),
            )
            .unwrap()
        };
        log.replace(forks).unwrap();
        hex::encode(roster.endpoint(&grant.device).unwrap())
    }
}

fn digest(review: &str) -> &str {
    let id = review
        .lines()
        .last()
        .unwrap()
        .strip_prefix("Statement digest: ")
        .unwrap();
    assert_eq!(hex::decode(id).unwrap().len(), 32);
    id
}

fn chain_end(position: u64, message: [u8; 32]) -> String {
    let id = hex::encode(message);
    format!(
        "Message chain ends at position {position}: {}\n      Full message ID: {id}",
        &id[..8]
    )
}

#[test]
fn removal_uses_the_signed_public_name_seen_at_each_vote() {
    let net = Network::new();
    let pin: Pin = serde_json::from_slice(&net.read("pin")).unwrap();
    let read = |profile: &str| {
        serde_json::from_slice::<Value>(&net.read(&format!("{profile}/network.json"))).unwrap()
    };
    let roster = |profile| {
        let directory: Directory =
            serde_json::from_value(read(profile)["directory"].take()).unwrap();
        directory.verify(&pin, pin.genesis).unwrap()
    };
    let before = roster("target");
    let endpoint = net.target.parse::<iroh::EndpointId>().unwrap();
    let account = before.active(endpoint.as_bytes()).unwrap().account;
    let key = SigningKey::from_bytes(&net.read("target/network.root").try_into().unwrap());
    let mut names = lalia_core::roster::CurrentNames::default();
    // Model disconnected installations by giving each one a different
    // signed snapshot. No other installation gets the owner's root.
    let mut learn = |profile: &str, text: &str| {
        names = names.set(&before, account, &key, text).unwrap();
        let record = names.get(&before, &account).unwrap();
        let mut saved = read(profile);
        saved["names"] = json!([[account, hex::encode(record.wire())]]);
        net.save(
            &format!("{profile}/network.json"),
            serde_json::to_vec(&saved).unwrap(),
        );
    };
    learn("alice", "First");
    net.ok("alice", &["label", &net.target, "My private label"]);
    net.save("proposal", net.propose("remove"));
    let review = net.ok("alice", &["review", "proposal"]);
    assert!(review.contains("\"First\""), "{review}");
    let approved = digest(&review);
    learn("alice", "At signing");
    net.approve("alice", "a", approved);
    learn("bob", "Newest witness");
    net.approve("bob", "b", approved);
    net.approve("carol", "c", approved);
    let checked = net.ok("carol", &["check-contribution", "proposal", "a"]);
    assert!(checked.contains("\"At signing\""), "{checked}");
    assert!(!checked.contains("My private label"));
    learn("carol", "After voting");
    net.ok("carol", COMBINE);
    assert_eq!(
        roster("carol").display_name(&account),
        Some("Newest witness")
    );
    assert!(read("carol")["names"].is_null());
    let members = net.ok("carol", &["members"]);
    assert!(members.contains("\"Newest witness\""));
    assert!(!members.contains("After voting"));

    learn("founder", "Founder witness");
    net.ok("founder", &["label", &net.target, "Another private label"]);
    let preview = net.ok("founder", &["remove", &net.target, "--preview"]);
    assert!(preview.contains("\"Founder witness\""), "{preview}");
    net.ok("founder", &["remove", &net.target]);
    assert_eq!(
        roster("founder").display_name(&account),
        Some("Founder witness")
    );
}

#[test]
fn damaged_labels_leave_unnamed_accounts_identifiable_and_edits_strict() {
    let net = Network::new();
    net.save("proposal", net.propose("trust"));
    net.save("alice/network.labels", "damaged");
    net.reject("alice", &["members"]);
    net.reject("alice", &["label", &net.target, "Sam"]);
    net.reject("alice", &["unlabel", &net.target]);
    let preview = net.with_label_warning("alice", &["remove", &net.target, "--preview"]);
    assert!(preview.contains("No message chains included"));
    let review = net.with_label_warning("alice", &["review", "proposal"]);
    for report in [&preview, &review] {
        assert!(report.contains(&net.target));
        assert!(report.contains(&format!("author code: {}", &net.target[..8])));
        assert!(!report.contains("calls themselves"));
        assert!(!report.contains("local label:"));
    }
    let vote = net.run(
        "alice",
        &["contribute", "proposal", "--approve", digest(&review)],
        true,
    );
    assert!(vote.stderr.is_empty(), "{vote:?}");
    net.save("vote", vote.stdout);
    net.ok("bob", &["check-contribution", "proposal", "vote"]);
    assert_eq!(net.read("alice/network.labels"), b"damaged");
}

#[test]
fn the_founder_must_accept_even_one_omitted_run_before_removal() {
    let net = Network::new();
    let target = net.large_forks("founder", 67);
    net.ok("founder", &["label", &target, "Choir"]);
    let warning = net.reject("founder", &["remove", &target]);
    assert!(warning.contains("local label: \"Choir\""), "{warning}");

    net.save("founder/network.labels", "damaged");
    let before = net.read("founder/network.json");
    let head = net.read("founder/network.head");
    let error = net.reject("founder", &["remove", &target]);
    let preview = net.with_label_warning("founder", &["remove", &target, "--preview"]);
    assert_eq!(
        preview.matches("Message chain ends at position 1:").count(),
        66
    );
    assert!(preview.contains("calls themselves \"Sam\""));
    let omission = preview
        .lines()
        .find(|line| line.contains("did not fit"))
        .unwrap();
    assert!(error.contains(omission));
    assert!(error.contains("Warning: could not read network.labels"));
    assert!(error.contains("calls themselves \"Sam\""));
    assert!(error.contains("--preview"));
    assert!(error.contains("--accept-omissions"));
    net.reject(
        "founder",
        &["remove", &target, "--preview", "--accept-omissions"],
    );
    assert_eq!(net.read("founder/network.json"), before);
    assert_eq!(net.read("founder/network.head"), head);

    assert!(
        net.with_label_warning("founder", &["remove", &target, "--accept-omissions"])
            .is_empty()
    );
    assert_eq!(net.read("founder/network.labels"), b"damaged");
    let profile: Value = serde_json::from_slice(&net.read("founder/network.json")).unwrap();
    let directory: Directory = serde_json::from_value(profile["directory"].clone()).unwrap();
    let pin: Pin = serde_json::from_slice(&net.read("pin")).unwrap();
    let removed = directory.verify(&pin, pin.genesis).unwrap();
    let endpoint = target.parse::<iroh::EndpointId>().unwrap();
    assert!(removed.removal_notice(endpoint.as_bytes()).is_some());
}

#[test]
fn a_trustees_share_can_overflow_while_the_founders_proof_is_exact() {
    let net = Network::new();
    let target = net.large_forks("alice", 24);
    let [a, b, c] = &net.trustees;
    net.save(
        "proposal",
        net.ok("alice", &["propose", "remove", &target, a, b, c]),
    );
    let review = net.ok("alice", &["review", "proposal"]);
    net.save("alice/network.labels", "damaged");
    assert_eq!(
        net.with_label_warning("alice", &["review", "proposal"]),
        review
    );
    let signed = net.with_label_warning(
        "alice",
        &["contribute", "proposal", "--approve", digest(&review)],
    );
    let vote: Contribution = serde_json::from_str(&signed).unwrap();
    assert!((1..24).contains(&vote.heads.len()));
    net.save("vote", signed);
    let checked = net.with_label_warning("alice", &["check-contribution", "proposal", "vote"]);
    for report in [&review, &checked] {
        assert!(report.contains("calls themselves \"Sam\""));
        assert!(report.contains(&format!(
            "endpoint: {target}\n  author code: {}",
            &target[..8]
        )));
    }
    assert_eq!(digest(&checked), digest(&review));
    assert_eq!(net.read("alice/network.labels"), b"damaged");

    let target = net.large_forks("founder", 24);
    net.reject("founder", &["trust", &target, "--accept-omissions"]);
    net.save("founder/network.labels", "damaged");
    let removal = net.run("founder", &["remove", &target], true);
    assert!(removal.stderr.is_empty(), "{removal:?}");
}

#[test]
fn a_removal_preview_neither_compacts_history_nor_opens_the_writer() {
    let net = Network::new();
    let (roster, grant, author) = net.invite("alice", 2);
    let target = format!("revision:{}", hex::encode(grant.account));
    let [a, b, c] = &net.trustees;
    net.save(
        "proposal",
        net.ok("alice", &["propose", "remove", &target, a, b, c]),
    );
    let packet = Channel::from_roster(&roster)
        .unwrap()
        .compose(
            &grant,
            &author,
            &Envelope {
                id: "past".into(),
                text: "Expired locally".into(),
                chat: SAFE_CHAT.into(),
                ts: Some(1),
                reply: None,
                extensions: Default::default(),
            },
        )
        .unwrap();
    net.alice_log(&roster)
        .append(&[&[0u8][..], &1i64.to_be_bytes(), &packet.bytes().unwrap()].concat())
        .unwrap();
    let head = net.read("alice/network.head");
    let checkpoint = net.root.path().join("alice/network.general.stream");
    fs::remove_file(&checkpoint).unwrap();
    fs::create_dir(&checkpoint).unwrap();
    let preview = net.ok("alice", &["remove", &target, "--preview"]);
    assert!(preview.contains("Safe mode, device"));
    assert!(preview.contains("Message chain ends at position 1:"));
    let review = net.ok("alice", &["review", "proposal"]);
    assert!(review.contains("Local General history"));
    assert!(review.contains("Covered local posts: 1 (positions: 1; bodies: 0)"));
    assert_eq!(net.read("alice/network.head"), head);
    // A missing decryption key is different: review may not silently
    // assume the archive contains no posts.
    fs::remove_file(net.root.path().join("alice/network.archive")).unwrap();
    net.reject("alice", &["review", "proposal"]);
    net.reject(
        "alice",
        &["contribute", "proposal", "--approve", digest(&review)],
    );
}

#[test]
fn a_vote_reaches_a_sibling_only_when_the_missing_link_arrives() {
    let net = Network::new();
    let (roster, grant, author) = net.invite("alice", 2);
    let target = format!("revision:{}", hex::encode(grant.account));
    let [a, b, c] = &net.trustees;
    net.save(
        "proposal",
        net.ok("alice", &["propose", "remove", &target, a, b, c]),
    );
    net.ok("alice", &["label", &target, "Choir"]);

    let time = i64::try_from(std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()).unwrap();
    let mut writer = Channel::from_roster(&roster).unwrap();
    let compose = |writer: &Channel, id: &str| {
        writer
            .compose(
                &grant,
                &author,
                &Envelope {
                    id: id.into(),
                    text: "private".into(),
                    chat: SAFE_CHAT.into(),
                    ts: Some(time),
                    reply: None,
                    extensions: Default::default(),
                },
            )
            .unwrap()
    };
    let install = |writer: &mut Channel, packet: &Wire| {
        let post = writer
            .stage_roster(&roster, packet, time, false)
            .unwrap()
            .unwrap();
        let id = post.id();
        post.install();
        id
    };
    let first = compose(&writer, "one");
    install(&mut writer, &first);
    let left = compose(&writer, "left");
    let right = compose(&writer, "right");
    let left_id = install(&mut writer, &left);
    let third = compose(&writer, "three");
    let third_id = install(&mut writer, &third);
    let fourth = compose(&writer, "four");
    let fourth_id = install(&mut writer, &fourth);
    let right_id = install(&mut writer, &right);

    let receive = |packet: &Wire| {
        net.alice_log(&roster)
            .append(&[&[0u8][..], &time.to_be_bytes(), &packet.bytes().unwrap()].concat())
            .unwrap();
    };
    receive(&first);
    receive(&right);
    receive(&fourth);
    let review = || net.ok("alice", &["review", "proposal"]);
    net.approve("alice", "vote", digest(&review()));
    receive(&left);
    let preview = review();
    let check = || net.ok("alice", &["check-contribution", "proposal", "vote"]);
    let before = check();
    for report in [&preview, &before] {
        assert!(report.contains("local label: \"Choir\""));
        for (seq, id) in [(2, right_id), (4, fourth_id)] {
            assert!(report.contains(&chain_end(seq, id)));
        }
        assert!(report.contains("Positions 1–4 with covered local bodies: 3; gaps: 1"));
    }
    // The preview has two tips at position 2 sharing the same first post.
    // The earlier vote cannot reach the left one across the gap at 3.
    assert!(preview.contains(&chain_end(2, left_id)));
    assert!(preview.contains("Covered local posts: 4 (positions: 3; bodies: 4)"));
    assert!(!before.contains(&hex::encode(left_id)));
    assert!(before.contains("Covered local posts: 3 (positions: 3; bodies: 3)"));
    assert!(before.contains("Local posts outside these chains: 1 (positions: 1)"));

    receive(&writer.header(&third_id).unwrap());
    let after = check();
    assert!(after.contains("Covered local posts: 5 (positions: 4; bodies: 4)"));
    assert!(after.contains("Positions 1–4 with covered local bodies: 3; gaps: 1"));
    assert!(!after.contains("Local posts outside these chains"));
}

#[test]
fn trustees_count_only_posts_under_admissions_in_the_proposal_across_revisions() {
    let net = Network::new();
    let pin: Pin = serde_json::from_slice(&net.read("pin")).unwrap();
    // Two independently invited devices claim the same account root.
    // Use independent invitations so neither inviter has seen the dispute.
    let (first, grant, author) = net.invite("alice", 2);
    let (second, rival, _) = net.invite("bob", 3);
    let (third, alternate, _) = net.invite("carol", 2);
    assert_eq!(grant.device, alternate.device);
    assert_ne!(grant.membership, alternate.membership);
    let [a, b, c] = &net.trustees;
    let original = format!("revision:{}", hex::encode(grant.account));
    net.save(
        "partial",
        net.ok("carol", &["propose", "remove", &original, a, b, c]),
    );
    let both = first.merge(third.directory()).unwrap();
    let joined = both.merge(second.directory()).unwrap();
    for name in TRUSTEES {
        let path = format!("{name}/network.json");
        let mut profile: Value = serde_json::from_slice(&net.read(&path)).unwrap();
        profile["directory"] = serde_json::to_value(joined.directory()).unwrap();
        net.save(&path, serde_json::to_vec(&profile).unwrap());
    }
    let partial = net.ok("alice", &["review", "partial"]);
    // Carol's snapshot covers position 2 but not the admission behind
    // positions 1 and 3 on the very same device.
    let time = i64::try_from(std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()).unwrap();
    let mut channel = Channel::from_roster(&both).unwrap();
    let mut journal = net.alice_log(&joined);
    for (id, admission) in [("one", &grant), ("two", &alternate), ("three", &grant)] {
        let message = Envelope {
            id: id.into(),
            text: "a post on the first revision".into(),
            chat: SAFE_CHAT.into(),
            ts: Some(time),
            reply: None,
            extensions: Default::default(),
        };
        let packet = channel.compose(admission, &author, &message).unwrap();
        journal
            .append(&[&[0u8][..], &time.to_be_bytes(), &packet.bytes().unwrap()].concat())
            .unwrap();
        channel
            .stage_roster(&both, &packet, time, false)
            .unwrap()
            .unwrap()
            .install();
    }
    drop(journal);
    let head = channel.signing_anchor(grant.device).unwrap().unwrap();
    assert_eq!(head.sequence, 3);
    let sign = ["contribute", "partial", "--approve", digest(&partial)];
    let signed = net.ok("alice", &sign);
    let vote: Contribution = serde_json::from_str(&signed).unwrap();
    assert_eq!(vote.heads.len(), 1);
    assert_eq!(vote.heads[0].sequence, 2);
    net.save("partial-a", signed);
    net.save("partial-b", net.ok("bob", &sign));
    let excluded = "Local posts excluded by this proposal: 2 (admission outside snapshot)";
    for report in [
        net.ok("alice", &["review", "partial"]),
        net.ok("alice", &["check-contribution", "partial", "partial-a"]),
    ] {
        assert_eq!(digest(&report), digest(&partial));
        assert!(
            report.contains(&format!(
                "Full device ID: {}\n    {}",
                hex::encode(grant.device),
                chain_end(2, vote.heads[0].event)
            )),
            "{report}"
        );
        assert!(report.contains("Covered local posts: 1 (positions: 1; bodies: 1)"));
        assert!(report.contains(&format!(
            "Positions 1–2 with covered local bodies: 1; gaps: 1\n    {excluded}"
        )));
        assert!(!report.contains("Local posts outside these chains"));
        assert!(!report.contains("a post on the first revision"));
    }
    let empty = net.ok("alice", &["check-contribution", "partial", "partial-b"]);
    assert!(empty.contains("Local posts outside these chains: 1 (positions: 1)"));
    assert!(empty.contains(excluded));
    let remote = net.ok("bob", &["check-contribution", "partial", "partial-a"]);
    assert!(remote.contains("Positions 1–2 with covered local bodies: 0; gaps: 2"));
    assert!(!remote.contains("Local posts excluded"));

    // A fresh proposal including both admissions covers all three posts.
    let target = format!("revision:{}", hex::encode(rival.account));
    let request = net.ok("alice", &["propose", "remove", &target, a, b, c]);
    let proposal: Proposal = serde_json::from_str(&request).unwrap();
    assert_eq!(proposal.decision, Decision::Remove(rival.account));
    net.save("proposal", request);
    for (profile, vote) in TRUSTEES.into_iter().zip(["a", "b", "c"]) {
        let review = net.ok(profile, &["review", "proposal"]);
        assert!(!review.contains("Local posts excluded"));
        if profile == "alice" {
            assert!(review.contains("Positions 1–3 with covered local bodies: 3; gaps: 0"));
        }
        assert!(review.contains(&format!(
            "Also removed account revision: {}",
            hex::encode(grant.account)
        )));
        for device in [grant.device, rival.device] {
            assert!(review.contains(&hex::encode(device)));
            assert!(review.contains(&hex::encode(joined.endpoint(&device).unwrap())));
        }
        net.approve(profile, vote, digest(&review));
    }
    let mut vote: Contribution = serde_json::from_slice(&net.read("a")).unwrap();
    assert_eq!(vote.heads.len(), 1);
    assert_eq!(vote.heads[0].header, head.wire);
    let checked = net.ok("bob", &["check-contribution", "proposal", "a"]);
    assert!(checked.contains(&format!(
        "Full device ID: {}\n    {}",
        hex::encode(grant.device),
        chain_end(3, head.id)
    )));
    assert!(checked.contains(&format!(
        "Full device ID: {}\n    No message chains included",
        hex::encode(rival.device)
    )));
    // Even a packet with the right signed position is invalid evidence
    // if it smuggles in the detached body.
    vote.heads[0].header = channel.packet(&head.id).unwrap().clone();
    net.save("invalid", serde_json::to_vec(&vote).unwrap());
    net.reject("carol", &["check-contribution", "proposal", "invalid"]);
    net.reject("carol", &["combine", "proposal", "invalid", "b", "c"]);
    net.ok("carol", COMBINE);
    let profile: Value = serde_json::from_slice(&net.read("carol/network.json")).unwrap();
    let directory: Directory = serde_json::from_value(profile["directory"].clone()).unwrap();
    let removed = directory.verify(&pin, pin.genesis).unwrap();
    assert!(channel.update_roster(&removed).unwrap().is_empty());
    assert_eq!(channel.held_positions().count(), 3);
    for (author, sequence, event) in channel.held_positions() {
        assert!(channel.permits_event(&removed, author, &event, sequence, false));
        assert!(!channel.permits_event(&removed, author, &[0; 32], sequence, false));
        assert!(!channel.permits_event(&removed, &rival, &event, sequence, false));
    }
    assert!(!removed.has_control(&joined.review(&proposal).unwrap()));
}

#[test]
fn three_independent_approvals_change_the_whole_account_and_pin_the_result() {
    let net = Network::new();
    for action in ["trust", "withdraw-trust", "remove"] {
        let request = net.propose(action);
        let proposal: Proposal = serde_json::from_str(&request).unwrap();
        net.save("proposal", request);
        let revision = match proposal.decision {
            Decision::Trust(id) | Decision::WithdrawTrust(id) | Decision::Remove(id) => id,
        };
        for ((profile, file), endpoint) in
            TRUSTEES.into_iter().zip(["a", "b", "c"]).zip(&net.trustees)
        {
            let review = net.ok(profile, &["review", "proposal"]);
            assert!(review.contains(&format!("Decision: {action} ")));
            assert!(review.contains(&format!(
                "Target account revision: {}\n  endpoint: {}",
                hex::encode(revision),
                net.target
            )));
            for trustee in &net.trustees {
                assert!(review.contains(trustee));
            }
            for parent in &proposal.parents {
                assert!(review.contains(&hex::encode(parent)));
            }
            if action == "remove" {
                assert!(review.contains("No message chains included"));
                assert!(review.contains("Posts received after review can change those chains"));
                assert!(review.contains("Message chains from all three votes count"));
            }
            net.approve(profile, file, digest(&review));
            let checked = net.ok("alice", &["check-contribution", "proposal", file]);
            assert!(checked.contains(endpoint));
            assert_eq!(
                checked.contains("No message chains included"),
                action == "remove"
            );
            let vote: Value = serde_json::from_slice(&net.read(file)).unwrap();
            assert!(vote.get("signed_ms").is_none());
            assert!(!checked.contains("Signed at:"));
            assert_eq!(digest(&review), digest(&checked));
        }
        let before = net.read("alice/network.json");
        for profile in TRUSTEES {
            net.ok(profile, COMBINE);
        }
        net.reject("alice", COMBINE);
        if action == "remove" {
            // Reopen after removal, then try to erase just that last control.
            let [a, b, c] = &net.trustees;
            let again = ["propose", "trust", &net.target, a, b, c];
            // Still identifiable for historical review, no longer eligible.
            assert!(net.reject("alice", &again).contains("Unauthorized"));
            net.save("alice/network.json", before);
            assert!(
                net.reject("alice", &again)
                    .contains("missing saved network control")
            );
        }
    }
}

#[test]
fn a_listed_revision_selects_the_same_target_as_its_endpoint() {
    let net = Network::new();
    let members = net.ok("alice", &["members"]);
    let endpoint = format!("  endpoint: {}", net.target);
    let revision = members
        .lines()
        .zip(members.lines().skip(1))
        .find_map(|(header, line)| (line == endpoint).then_some(header))
        .unwrap()
        .strip_prefix("Historical account revision: ")
        .unwrap();
    let [a, b, c] = &net.trustees;
    let target = format!("revision:{revision}");
    let direct = net.ok("alice", &["propose", "trust", &target, a, b, c]);
    assert_eq!(direct, net.propose("trust"));
    net.reject("alice", &["propose", "trust", "revision:abcd", a, b, c]);
}

#[test]
fn explicit_consent_needs_the_exact_digest_but_no_saved_review() {
    let net = Network::new();
    let [a, _, c] = &net.trustees;
    net.reject("alice", &["propose", "trust", &net.target, a, a, c]);
    net.save("proposal", net.propose("trust"));
    net.save("other", net.propose("remove"));
    let review = net.ok("alice", &["review", "proposal"]);
    let id = digest(&review);
    let sign = ["contribute", "proposal", "--approve", id];
    net.approve("bob", "b", id);
    net.ok("target", &["review", "proposal"]);
    net.reject("target", &sign);
    net.reject("alice", &["contribute", "proposal"]);
    net.reject("alice", &["contribute", "proposal", id]);
    net.reject("alice", &["contribute", "proposal", "--approve", &id[..62]]);
    net.reject(
        "alice",
        &["contribute", "proposal", "--approve", &"00".repeat(32)],
    );
    net.reject("alice", &["contribute", "other", "--approve", id]);
    let alternate = net.ok("alice", &["review", "other"]);
    let second = net.ok(
        "alice",
        &["contribute", "other", "--approve", digest(&alternate)],
    );
    net.save("second", second);
    net.ok("bob", &["check-contribution", "other", "second"]);
    net.approve("alice", "a", id);
    net.reject("bob", &["check-contribution", "other", "a"]);
    let mut transferred: Value = serde_json::from_slice(&net.read("a")).unwrap();
    let other = net.ok("bob", &["review", "other"]);
    transferred["statement"] = json!(hex::decode(digest(&other)).unwrap());
    net.save("transferred", transferred.to_string());
    net.reject("bob", &["check-contribution", "other", "transferred"]);
    let mut forged: Value = serde_json::from_slice(&net.read("other")).unwrap();
    forged["genesis"] = json!(vec![0; 32]);
    net.save("forged", forged.to_string());
    net.reject("alice", &["review", "forged"]);
    assert_eq!(digest(&net.ok("carol", &["review", "proposal"])), id);
    net.approve("carol", "c", id);
    let mut broken: Value = serde_json::from_slice(&net.read("c")).unwrap();
    broken["signature"] = json!(vec![0; 64]);
    net.save("broken", broken.to_string());
    let before = net.read("alice/network.json");
    net.reject("alice", &["check-contribution", "proposal", "broken"]);
    net.reject("alice", &["combine", "proposal", "a", "b"]);
    net.reject("alice", &["combine", "proposal", "a", "b", "a"]);
    net.reject("alice", &["combine", "proposal", "a", "b", "broken"]);
    let mut changed: Value = serde_json::from_slice(&net.read("c")).unwrap();
    changed["signed_ms"] = json!(1_700_000_000_000_i64);
    net.save("dated", changed.to_string());
    net.reject("alice", &["check-contribution", "proposal", "dated"]);
    net.reject("alice", &["combine", "proposal", "a", "b", "dated"]);
    net.reject("alice", &["combine", "other", "a", "b", "c"]);
    #[cfg(unix)]
    {
        let lock = fs::File::open(net.root.path().join("alice")).unwrap();
        lock.try_lock().unwrap();
        net.reject("alice", &sign);
        net.reject("alice", COMBINE);
    }
    assert_eq!(net.read("alice/network.json"), before);
    net.ok("founder", &["withdraw-trust", a]);
    net.reject("founder", COMBINE);
    net.ok("alice", COMBINE);
}
