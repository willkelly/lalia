//! Exercise offline code handling through the installed peer.
use super::*;
use lalia::recovery::{Code, Keys, wrap};
use lalia_core::roster::{DeviceRequest, signin::Request};
use std::{
    io::{self, Write},
    process::{Output, Stdio},
};

const CHECK: &str = "check-recovery";
// Public test vector for rejected argv and raw seed checks.
const CODE: &str = "000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFH-QGRK";

// Both peers must understand per-revision grant decisions. Supply a
// reader without root succession to observe an actual issuer-only freeze.
#[test]
#[ignore = "requires LALIA_ACCOUNT_READER built without root succession"]
fn an_older_reader_catches_up_after_learning_the_root_control() {
    mixed_readers("LALIA_ACCOUNT_READER", true);
}

#[test]
#[ignore = "requires LALIA_PRE_SLOT_READER built before per-revision grants and root rotation"]
fn a_pre_slot_reader_exchanges_general_while_another_account_is_frozen() {
    mixed_readers("LALIA_PRE_SLOT_READER", false);
}

fn mixed_readers(variable: &str, slots: bool) {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let old = std::path::PathBuf::from(std::env::var_os(variable).unwrap());
    // Start with the reader's own local profile format. Current profiles
    // explicitly record a relay policy these historical readers cannot use.
    let [mut alice, mut bob, mut carol] =
        super::super::chain(root.path(), &old, ["alice", "bob", "carol"]);
    alice.binary = &binary;
    bob.binary = &binary;
    carol.binary = &binary;
    let reader = Profile {
        binary: &old,
        dir: alice.dir.clone(),
    };
    let epochs = |profile: &Profile| {
        fs::read_dir(profile.dir.join("network.epochs"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let post = |chat, id| json!({"op":"submit", "chat":chat, "id":id, "text":id});
    let seen = |s: &Value, id: &str| {
        s["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["text"] == id)
    };
    thread::scope(|scope| {
        let mut a = reader.start(scope);
        let mut b = bob.start(scope);
        let mut c = carol.start(scope);
        c.send(post(GENERAL, "prior"));
        a.until(|s| seen(s, "prior"));
        let mut expected = epochs(&alice);
        assert_eq!(expected.len(), 1);
        c.stop();
        carol.network(&["rotate-root"]);
        let mut c = carol.start(scope);
        a.until(|s| {
            s["network_warning"]
                .as_str()
                .is_some_and(|w| w.contains("carol"))
        });
        assert_eq!(a.view["network_member_count"], 2);
        assert!(a.view["network_read_only"].is_null());
        c.send(post(GENERAL, "deferred"));
        c.send(post(SAFE, "waiting"));
        b.until(|s| seen(s, "deferred") && seen(s, "waiting"));
        let before = epochs(&bob);
        b.send(post(GENERAL, "unaffected"));
        c.until(|s| seen(s, "unaffected"));
        let after = epochs(&bob);
        let grant = after.difference(&before).next().unwrap();
        // A pre-slot neighbor must not downgrade Bob's link to Carol.
        assert!(epochs(&carol).contains(grant));
        a.until(|s| seen(s, "unaffected"));
        if slots {
            assert!(expected.insert(grant.clone()));
        }
        assert_eq!(epochs(&alice), expected);
        assert!(seen(&a.view, "prior"));
        assert!(!seen(&a.view, "deferred") && !seen(&a.view, "waiting"));
        a.send(post(GENERAL, "reply"));
        b.until(|s| seen(s, "reply"));
        let replies = epochs(&alice);
        assert_eq!(replies.len(), expected.len() + 1);
        assert!(replies.is_subset(&epochs(&bob)));
        c.stop();
        a.stop();
        let a = reader.start(scope);
        assert!(
            a.view["network_warning"]
                .as_str()
                .unwrap()
                .contains("carol")
        );
        assert!(!seen(&a.view, "deferred") && !seen(&a.view, "waiting"));
        a.stop();
        let mut a = alice.start(scope);
        a.until(|s| seen(s, "deferred") && seen(s, "waiting"));
        assert_eq!(a.view["network_member_count"], 3);
        assert!(a.view["network_warning"].is_null());
        // A gap lookup can reveal Carol's text before the ordinary
        // inventory has upgraded Bob's exporter-only copy.
        b.send(post(GENERAL, "after-upgrade"));
        a.until(|s| seen(s, "after-upgrade"));
        assert_eq!(epochs(&alice), epochs(&bob));
        assert_eq!(roster(&alice).tip(), roster(&bob).tip());
        a.stop();
        b.stop();
    });
}

fn generate(profile: &Profile) -> String {
    let out = profile
        .command()
        .args(["network", "recovery-code"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    let line = String::from_utf8(out.stdout).unwrap();
    let text = line.strip_suffix('\n').unwrap();
    assert!(Code::parse(text).unwrap().encode().as_str() == text);
    text.to_owned()
}

pub(super) fn hidden(bytes: &[u8], secret: &[u8]) {
    assert!(!bytes.windows(secret.len()).any(|w| w == secret));
    let text = String::from_utf8_lossy(bytes);
    assert!(!text.contains(&hex::encode(secret)));
    let array = json!(secret).to_string();
    assert!(!text.contains(&array[1..array.len() - 1]));
}

fn hidden_recovery(bytes: &[u8], code: &str, keys: &Keys) {
    hidden(bytes, code.as_bytes());
    if code == CODE {
        hidden(bytes, &(0..32).collect::<Vec<u8>>());
    }
    hidden(bytes, &keys.signing.to_bytes());
    hidden(bytes, keys.recipient.as_bytes());
}

fn check_profile_files(owner: &Profile, code: &str, keys: &Keys) {
    for entry in fs::read_dir(&owner.dir).unwrap() {
        let file = entry.unwrap().path();
        if file.is_file() {
            hidden_recovery(&fs::read(file).unwrap(), code, keys);
        }
    }
}

#[track_caller]
fn piped(profile: &Profile, args: &[&str], input: &str, success: bool) -> Output {
    let mut child = profile
        .command()
        .arg("network")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.success(), success, "{}", args[0]);
    assert!(success || out.stdout.is_empty());
    assert_eq!(out.stderr.is_empty(), success);
    for line in input.lines() {
        hidden(&out.stdout, line.as_bytes());
        hidden(&out.stderr, line.as_bytes());
    }
    out
}

#[track_caller]
fn run(profile: &Profile, op: &str, input: &str, success: bool) -> Vec<u8> {
    let out = piped(profile, &[op], input, success);
    assert!(out.stdout.is_empty());
    out.stderr
}

fn check_revocation(owner: &Profile, before: &Roster, code: &str) {
    let account = grant(before, owner).account;
    let (salt, scope) = before.recovery_context(&account).unwrap();
    let keys = Code::parse(code).unwrap().derive(salt, scope).unwrap();
    let original = before.recovery(&account).unwrap();
    let after = roster(owner);
    assert_eq!(after.recovery_context(&account), Some((salt, scope)));
    let recovery = after.recovery(&account).unwrap();
    let generations = after.history_generations(&account);
    assert_eq!(generations.len(), original.wraps.len() + 1);
    assert_eq!(recovery.wraps.len(), generations.len());
    for (i, public) in generations.into_iter().enumerate() {
        let ciphertext = &recovery.wraps[&public];
        if i < original.wraps.len() {
            assert_eq!(ciphertext, &original.wraps[&public]);
        }
        let opened = keys.unwrap(salt, scope, public, ciphertext).unwrap();
        assert!(opened.as_bytes() == &secret(owner, &history_file(i, public)));
    }
    run(owner, CHECK, code, true);
    assert_eq!(roster(owner).tip(), after.tip());
}

#[test]
fn bad_recovery_input_leaves_no_profile_or_public_exchange() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [founder, unused] = ["founder", "unused"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    let pin = piped(&founder, &["create", "127.0.0.1:48101"], CODE, true);
    run(&founder, CHECK, CODE, true);
    let path = root.path().join("pin.json");
    fs::write(&path, pin.stdout).unwrap();
    let pin = path.to_str().unwrap();
    for args in [
        &["create", "127.0.0.1:48102"][..],
        &["request", "127.0.0.1:48102", pin],
    ] {
        for input in [
            "",
            &CODE.replace("QGRK", "QGRJ"),
            &format!("{CODE}\n{CODE}"),
        ] {
            let error = piped(&unused, args, input, false).stderr;
            assert!(String::from_utf8_lossy(&error).contains("invalid recovery code"));
            assert!(!unused.dir.try_exists().unwrap());
        }
        for extra in [CODE, "--recovery", "--name"] {
            let mut bad = args.to_vec();
            bad.push(extra);
            let error = piped(&unused, &bad, "", false).stderr;
            hidden(&error, CODE.as_bytes());
            assert!(String::from_utf8_lossy(&error).contains("usage:"));
            assert!(!unused.dir.try_exists().unwrap());
        }
    }
}

fn challenge_for(service: &iroh::SecretKey, nonce: Id) -> Value {
    let body = [
        b"lalia/recovery/challenge\0".as_slice(),
        service.public().as_bytes(),
        &nonce,
    ]
    .concat();
    json!({
        "service": hex::encode(service.public().as_bytes()),
        "nonce": hex::encode(nonce),
        "signature": hex::encode(service.sign(&body).to_bytes()),
    })
}

fn enrollment_receipt(service: &iroh::SecretKey, mut request: Value, nonce: Id) -> (Value, Id) {
    assert_eq!(request.as_object().unwrap().len(), 7);
    assert_eq!(request["service"], hex::encode(service.public().as_bytes()));
    assert_eq!(
        request.as_object_mut().unwrap().remove("nonce").unwrap(),
        hex::encode(nonce)
    );
    let link: Id = hex::decode(request["link"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    assert_ne!(link, nonce);
    let mut message = b"lalia/recovery/enrolled\0".to_vec();
    for field in ["network", "root", "revision", "service"] {
        message.extend(hex::decode(request[field].as_str().unwrap()).unwrap());
    }
    message.extend(link);
    request["signature"] = hex::encode(service.sign(&message).to_bytes()).into();
    (request, link)
}

// Independent service fixture for a founder with only genesis in its view.
fn first_receipt(
    view: &Roster,
    revision: Id,
    device: &DeviceRequest,
    attempt: Id,
    service: &iroh::SecretKey,
) -> Vec<u8> {
    use lalia_core::signed::{
        self,
        Value::{Array, Bytes, Map, Text, Unsigned},
    };
    let p = view.pin();
    assert_eq!(view.controls(), [p.genesis]);
    let bytes = |id: Id| Bytes(id.to_vec());
    let mut scope = vec![Text("https://auth.wilk.dev".into())];
    scope.extend(
        [
            *service.public().as_bytes(),
            view.recovery_enrollment(&revision).unwrap().link,
            p.genesis,
            revision,
            view.tip(),
            device.verify(p, revision).unwrap(),
            attempt,
        ]
        .map(bytes),
    );
    signed::sign(
        "signInDevice",
        &[
            Array(scope),
            Unsigned(200_000),
            Unsigned(210_000),
            Array(vec![]),
            Map(vec![]),
        ],
        &[&SigningKey::from_bytes(&service.to_bytes())],
    )
    .unwrap()
}

#[test]
fn fresh_sign_in_authorizes_sending_independently_of_history_unlock() {
    use lalia_core::roster::{Account, Device};
    let network = [16; 32];
    let root = SigningKey::from_bytes(&[1; 32]);
    let endpoint = SigningKey::from_bytes(&[2; 32]);
    let service = iroh::SecretKey::generate();
    let pin = *service.public().as_bytes();
    let secret = Secret::generate().unwrap();
    let account = Account::certify_recipients(
        network,
        &root,
        &[Device {
            incarnation: [4; 32],
            endpoint: &endpoint,
            signing_key: &SigningKey::from_bytes(&[3; 32]),
        }],
        None,
        &[Secret::generate().unwrap().public()],
        secret.public(),
    )
    .unwrap();
    let nonce = [5; 32];
    let request = account
        .enrollment_request(network, &root, pin, nonce, [6; 32])
        .unwrap();
    let (reply, link) = enrollment_receipt(&service, request, nonce);
    let linked = account
        .with_enrollment(network, &root, pin, link, &reply)
        .unwrap();
    let (salt, scope) = linked.recovery_context(network).unwrap();
    let code = || Code::parse(CODE).unwrap();
    let keys = code().derive(salt, scope).unwrap();
    for damaged in [false, true] {
        let mut wrap = keys.wrap_checked(salt, scope, &secret).unwrap();
        if damaged {
            wrap[79] ^= 1;
        }
        let founder = linked
            .clone()
            .pin_recovery(network, &root, &keys.signing, keys.recipient.public(), wrap)
            .unwrap();
        let (p, directory) = Directory::genesis(network, [7; 32], &root, founder).unwrap();
        let view = directory.verify(&p, p.genesis).unwrap();
        let original = endpoint.verifying_key().to_bytes();
        let revision = view.active(&original).unwrap().account;
        let device = DeviceRequest::new(
            p,
            revision,
            &Device {
                incarnation: [8; 32],
                endpoint: &SigningKey::from_bytes(&[9; 32]),
                signing_key: &SigningKey::from_bytes(&[10; 32]),
            },
            Secret::generate().unwrap().public(),
        )
        .unwrap();
        let attempt = [11; 32];
        let request = Request::new(&view, revision, pin, &device, attempt).unwrap();
        let receipt = first_receipt(&view, revision, &device, attempt, &service);
        let signer = SigningKey::from_bytes(&[10; 32]);
        let added = request.sign_device(&signer, &receipt, 200_000).unwrap().0;
        assert!(added.active(&device.endpoint()).is_some());
        assert!(
            Code::generate()
                .unwrap()
                .open_history(&added, revision)
                .is_err()
        );
        let unlocked = code().open_history(&added, revision);
        if damaged {
            assert!(unlocked.is_err());
        } else {
            let history = unlocked.unwrap();
            assert_eq!(history.len(), 1);
            assert!(history[0].as_bytes() == secret.as_bytes());
            first_signed_in_dm(&view, &added, device.endpoint(), &signer, &history[0]);
        }
        assert!(view.active(&original).is_some());
        assert!(view.active(&device.endpoint()).is_none());
    }
}

// From here on the fresh installation has only public evidence, its
// own everyday key and the recovered history key. The sibling is offline.
fn first_signed_in_dm(
    original: &Roster,
    added: &Roster,
    endpoint: Id,
    signer: &SigningKey,
    history: &Secret,
) {
    use lalia::network_seal::direct::{Origin, Text, history::Stream};
    use lalia_core::roster::{
        Account, Device,
        direct::{Draft, gaps::Position},
    };
    let other_root = SigningKey::from_bytes(&[21; 32]);
    let other_endpoint = SigningKey::from_bytes(&[22; 32]);
    let other_history = Secret::generate().unwrap();
    let other = Account::certify_recipients(
        added.network(),
        &other_root,
        &[Device {
            incarnation: [23; 32],
            endpoint: &other_endpoint,
            signing_key: &SigningKey::from_bytes(&[24; 32]),
        }],
        None,
        &[Secret::generate().unwrap().public()],
        other_history.public(),
    )
    .unwrap();
    let (salt, scope) = other.recovery_context(added.network()).unwrap();
    let keys = Code::generate().unwrap().derive(salt, scope).unwrap();
    let other = other
        .pin_recovery(
            added.network(),
            &other_root,
            &keys.signing,
            keys.recipient.public(),
            keys.wrap_checked(salt, scope, &other_history).unwrap(),
        )
        .unwrap();
    let view = added.invite(signer, other).unwrap();
    let grant = view.active(&endpoint).unwrap();
    let owner = view.stable_account(&grant.account).unwrap();
    let peer = other_endpoint.verifying_key().to_bytes();
    let recipient = view
        .stable_account(&view.active(&peer).unwrap().account)
        .unwrap();
    let wire = view
        .sign_direct_draft(
            &endpoint,
            signer,
            recipient,
            Draft {
                client: "fresh",
                text: "first message",
                created: 200_001,
                position: Some(Position::first([25; 16])),
            },
        )
        .unwrap();
    let message = Text {
        origin: Origin::Local,
        revision: grant.account,
        device: grant.device,
        received: 200_002,
        wire: wire.into(),
    };
    let stream = Stream::new(&view, owner, grant.device, [26; 32]).unwrap();
    let (copy, selection) = stream.seal(signer, &message).unwrap();
    // Returning sibling learns both controls and verifies the original
    // and the retained copy independently.
    let returning = original.merge(view.directory()).unwrap();
    let live = returning
        .receive_direct(&peer, &endpoint, &message.wire)
        .unwrap();
    let stream = Stream::new(&returning, owner, grant.device, [26; 32]).unwrap();
    let opened = stream
        .verify(&copy)
        .unwrap()
        .open(history, selection)
        .unwrap();
    assert_eq!(opened.event, live.event);
    assert_eq!(opened.text(), "first message");
    assert_eq!(opened.device, grant.device);
    assert_eq!(opened.position, Some(Position::first([25; 16])));
    assert!(
        stream
            .verify(&copy)
            .unwrap()
            .open(&other_history, selection)
            .is_err()
    );
}

#[test]
fn service_enrollment_authenticates_the_challenge_before_creating_a_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let founder = Profile {
        binary: &binary,
        dir: tmp.path().join("founder"),
    };
    let service = iroh::SecretKey::generate();
    let pin = hex::encode(service.public().as_bytes());
    let other = hex::encode(iroh::SecretKey::generate().public().as_bytes());
    let challenge = tmp.path().join("challenge.json");
    let challenge = challenge.to_str().unwrap();
    let reject = |key: &str, signed: &Value| {
        fs::write(challenge, signed.to_string()).unwrap();
        piped(
            &founder,
            &[
                "prepare-enrollment",
                key,
                challenge,
                "create",
                "127.0.0.1:48101",
            ],
            "",
            false,
        );
        assert!(!founder.dir.exists());
    };
    let signed = challenge_for(&service, [8; 32]);
    for invalid in ["00".repeat(32), "aa".repeat(31), other] {
        reject(&invalid, &signed);
    }
    for field in ["nonce", "signature"] {
        let mut tampered = signed.clone();
        let mut bytes = hex::decode(signed[field].as_str().unwrap()).unwrap();
        bytes[0] ^= 1;
        tampered[field] = hex::encode(bytes).into();
        reject(&pin, &tampered);
    }
}

fn interrupt_enrollment(owner: &Profile, args: &[&str], code: &str) {
    let (reader, writer) = io::pipe().unwrap();
    drop(reader);
    let (input, mut sender) = io::pipe().unwrap();
    writeln!(sender, "{code}").unwrap();
    drop(sender);
    let broken = owner
        .command()
        .arg("network")
        .args(args)
        .stdin(input)
        .stdout(writer)
        .output()
        .unwrap();
    assert!(!broken.status.success());
    hidden(&broken.stderr, code.as_bytes());
    assert!(String::from_utf8_lossy(&broken.stderr).contains("network.enrollment-result"));
}

#[test]
fn service_enrollment_is_private_resumable_and_required_before_a_linked_signup() {
    let tmp = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [founder, guest] = ["founder", "guest"].map(|name| Profile {
        binary: &binary,
        dir: tmp.path().join(name),
    });
    let service = iroh::SecretKey::generate();
    let pin = hex::encode(service.public().as_bytes());
    let other = hex::encode(iroh::SecretKey::generate().public().as_bytes());
    let file = tmp.path().join("exchange.json");
    let path = file.to_str().unwrap();
    let prepare = "prepare-enrollment";
    let address = "127.0.0.1:48101";
    let challenge = tmp.path().join("challenge.json");
    let challenge = challenge.to_str().unwrap();
    let signup = |owner: &Profile, args: &[&str], code: &str, nonce: Id| {
        fs::write(challenge, challenge_for(&service, nonce).to_string()).unwrap();
        let out = piped(owner, args, "", true);
        let pending = owner.dir.join("network.enrollment");
        assert!(pending.is_file());
        assert!(!owner.dir.join("network.json").exists());
        assert!(!owner.dir.join("network.request").exists());
        let restart = || piped(owner, &["enrollment-pending"], "", true).stdout;
        assert_eq!(restart(), out.stdout);
        let state = ["enrollment-state"];
        assert_eq!(piped(owner, &state, "", true).stdout, out.stdout);
        let draft = fs::read(&pending).unwrap();
        let mut wrong: Value = serde_json::from_slice(&draft).unwrap();
        wrong["draft"]["bind"] = "127.0.0.1:48109".into();
        fs::write(&pending, serde_json::to_vec(&wrong).unwrap()).unwrap();
        piped(owner, &["enrollment-pending"], "", false);
        piped(owner, &state, "", false);
        fs::write(&pending, &draft).unwrap();
        for name in [
            "identity",
            "network.root",
            "network.device",
            "network.recipient",
            "network.history-key",
        ] {
            let seed = secret(owner, name);
            hidden(&out.stdout, &seed);
            hidden(&draft, &seed);
        }
        let request = serde_json::from_slice(&out.stdout).unwrap();
        let (receipt, link) = enrollment_receipt(&service, request, nonce);
        let renew = ["renew-enrollment", &pin, challenge];
        let next = nonce.map(|n| !n);
        fs::write(challenge, challenge_for(&service, next).to_string()).unwrap();
        piped(owner, &["renew-enrollment", &other, challenge], "", false);
        assert_eq!(restart(), out.stdout);
        let refreshed = piped(owner, &renew, "", true).stdout;
        assert_eq!(restart(), refreshed);
        let renewed = serde_json::from_slice(&refreshed).unwrap();
        assert_eq!(
            enrollment_receipt(&service, renewed, next),
            (receipt.clone(), link)
        );
        let args = ["finish-enrollment", &pin, path];
        let mut unsigned = receipt.clone();
        unsigned.as_object_mut().unwrap().remove("signature");
        fs::write(&file, serde_json::to_vec(&unsigned).unwrap()).unwrap();
        piped(owner, &args, code, false);
        fs::write(&file, serde_json::to_vec(&receipt).unwrap()).unwrap();
        piped(owner, &["finish-enrollment", &other, path], code, false);
        piped(owner, &args, &CODE.replace("QGRK", "QGRJ"), false);
        let key = owner.dir.join("network.archive");
        let saved = fs::read(&key).unwrap();
        fs::write(&key, [0; 32]).unwrap();
        piped(owner, &["enrollment-pending"], "", false);
        piped(owner, &args, code, false);
        fs::write(&key, &saved).unwrap();
        let journal = owner.dir.join("network.journal");
        fs::write(&journal, b"prior installation").unwrap();
        piped(owner, &["enrollment-pending"], "", false);
        piped(owner, &args, code, false);
        assert_eq!(fs::read(&journal).unwrap(), b"prior installation");
        fs::remove_file(journal).unwrap();
        assert_eq!(restart(), refreshed);
        let result = owner.dir.join("network.enrollment-result");
        interrupt_enrollment(owner, &args, code);
        assert_eq!(piped(owner, &state, "", true).stdout, b"null\n");
        piped(owner, &renew, "", false);
        let installed = fs::read(&result).unwrap();
        let publication = owner.dir.join(if owner.dir == founder.dir {
            "network.json"
        } else {
            "network.request"
        });
        let original = fs::read(&publication).unwrap();
        let mut expected = if owner.dir == founder.dir {
            serde_json::to_vec(&roster(owner).pin()).unwrap()
        } else {
            original.clone()
        };
        expected.push(b'\n');
        assert_eq!(installed, expected);
        let ready = fs::read(&pending).unwrap();
        hidden(&ready, &nonce);
        hidden(&ready, code.as_bytes());
        let error = run(owner, CHECK, code, false);
        assert!(String::from_utf8_lossy(&error).contains("finish network enrollment"));
        let setup = owner.command().arg("setup").output().unwrap();
        assert!(!setup.status.success() && setup.stdout.is_empty());
        assert!(String::from_utf8_lossy(&setup.stderr).contains("finish network enrollment"));
        assert!(!owner.dir.join("network.journal").exists());
        piped(owner, &["enrollment-pending"], "", false);
        piped(owner, &["finish-enrollment", &other, path], code, false);
        piped(owner, &args, &generate(owner), false);
        fs::write(&key, [0; 32]).unwrap();
        piped(owner, &args, code, false);
        fs::write(&key, saved).unwrap();
        fs::write(&file, b"{}").unwrap();
        piped(owner, &args, code, false);
        fs::write(&file, serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
        fs::write(&publication, b"different signup").unwrap();
        piped(owner, &args, code, false);
        assert_eq!(fs::read(&publication).unwrap(), b"different signup");
        fs::write(&publication, &original).unwrap();
        assert_eq!(fs::read(&pending).unwrap(), ready);
        // Resume at either side of the publication boundary, with no
        // replacement of the original randomized recovery proof.
        if owner.dir == guest.dir {
            fs::remove_file(&publication).unwrap();
            piped(owner, &args, code, false);
            assert!(!publication.exists());
            fs::remove_file(&result).unwrap();
        }
        let orphan = tempfile::NamedTempFile::new_in(&owner.dir).unwrap();
        assert_eq!(piped(owner, &args, code, true).stdout, installed);
        assert!(orphan.path().exists());
        assert_eq!(fs::read(&publication).unwrap(), original);
        assert_eq!(fs::read(&result).unwrap(), installed);
        assert!(!pending.exists());
        piped(owner, &args, code, false);
        // Even a restored copy of the draft must not allow a second signup.
        fs::write(&pending, &draft).unwrap();
        piped(owner, &["enrollment-pending"], "", false);
        piped(owner, &args, &generate(owner), false);
        assert_eq!(fs::read(&publication).unwrap(), original);
        assert_eq!(fs::read(&result).unwrap(), installed);
        fs::remove_file(&pending).unwrap();
        hidden(&installed, &nonce);
        (installed, link)
    };
    let (network, founder_link) = signup(
        &founder,
        &[
            prepare, &pin, challenge, "create", address, "--name", "Alice",
        ],
        CODE,
        [8; 32],
    );
    fs::write(&file, network).unwrap();
    let guest_code = generate(&guest);
    let (request, guest_link) = signup(
        &guest,
        &[prepare, &pin, challenge, "request", "127.0.0.1:48102", path],
        &guest_code,
        [9; 32],
    );
    assert_ne!(founder_link, guest_link);
    fs::write(&file, request).unwrap();
    fs::write(&file, founder.network(&["invite", path])).unwrap();
    guest.network(&["join", path]);
    let admitted = roster(&founder);
    for (owner, code, link) in [
        (&founder, CODE, founder_link),
        (&guest, guest_code.as_str(), guest_link),
    ] {
        let id = grant(&admitted, owner).account;
        let entry = admitted.recovery_enrollment(&id).unwrap();
        assert_eq!(entry.link, link);
        assert_eq!(entry.service, *service.public().as_bytes());
        assert_eq!(roster(&guest).recovery_enrollment(&id), Some(entry));
        let (salt, scope) = admitted.recovery_context(&id).unwrap();
        let keys = Code::parse(code).unwrap().derive(salt, scope).unwrap();
        check_profile_files(owner, code, &keys);
        run(owner, CHECK, code, true);
    }
}

fn linked_founder(owner: &Profile, service: &iroh::SecretKey, port: &UdpSocket) -> Vec<u8> {
    let key = hex::encode(service.public().as_bytes());
    let nonce = [8; 32];
    let challenge = file(owner, &challenge_for(service, nonce));
    let addr = port.local_addr().unwrap().to_string();
    let request = exchange(
        owner,
        &["prepare-enrollment", &key, &challenge, "create", &addr],
    );
    let (receipt, _) = enrollment_receipt(service, request, nonce);
    piped(
        owner,
        &["finish-enrollment", &key, &file(owner, &receipt)],
        CODE,
        true,
    )
    .stdout
}

#[test]
fn an_unsettled_sign_in_blocks_setup_before_and_after_profile_publication() {
    use crate::local_history::refused;
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let member = Profile {
        binary: &binary,
        dir: root.path().join("member"),
    };
    let port = peer_socket();
    linked_founder(&member, &iroh::SecretKey::generate(), &port);
    let pending = member.dir.join("network.sign-in");
    let profile = member.dir.join("network.json");
    let saved = fs::read(&profile).unwrap();
    fs::write(&pending, b"interrupted").unwrap();
    refused(&member, "finish network sign-in");
    fs::remove_file(&profile).unwrap();
    refused(&member, "finish network sign-in");
    fs::write(profile, saved).unwrap();
    fs::remove_file(pending).unwrap();
    run(&member, CHECK, CODE, true);
}

#[test]
#[ignore = "requires LALIA_PRE_SIGNIN_PEER from before netSignInDevice"]
fn a_pre_sign_in_reader_preserves_both_sides_of_a_directory_upgrade() {
    use crate::local_history::{contents, refused};
    let root = tempfile::tempdir().unwrap();
    let old = std::env::var_os("LALIA_PRE_SIGNIN_PEER").unwrap();
    let reader = Profile {
        binary: Path::new(&old),
        dir: root.path().join("sibling"),
    };
    let binary = current_peer();
    let current = Profile {
        binary: &binary,
        dir: reader.dir.clone(),
    };
    let service = iroh::SecretKey::generate();
    let port = peer_socket();
    linked_founder(&reader, &service, &port);
    drop(port);
    run(&reader, CHECK, CODE, true);
    let base = roster(&reader);
    let original = grant(&base, &reader);
    let (added, device) = sign_in(&base, original.account, &service);
    let proof = file(
        &reader,
        &json!({"pin":base.pin(), "directory":added.directory()}),
    );
    let merge = ["merge-replacement-view", &proof];
    let before = contents(&reader.dir);
    let reason = "unknown variant `SignIn`";
    let rejected = piped(&reader, &merge, "", false);
    assert!(String::from_utf8_lossy(&rejected.stderr).contains(reason));
    assert_eq!(contents(&reader.dir), before);
    run(&reader, CHECK, CODE, true);
    assert_eq!(roster(&reader).tip(), base.tip());

    current.network(&merge);
    refused(&reader, reason);
    run(&current, CHECK, CODE, true);
    let restored = roster(&current);
    assert_eq!(restored.tip(), added.tip());
    assert_eq!(grant(&restored, &current), original);
    assert!(restored.active(&device).is_some());
}

fn sign_in(base: &Roster, account: Id, service: &iroh::SecretKey) -> (Roster, Id) {
    use lalia_core::roster::Device;
    let signer = SigningKey::from_bytes(&[10; 32]);
    let device = DeviceRequest::new(
        base.pin(),
        account,
        &Device {
            incarnation: [8; 32],
            endpoint: &SigningKey::from_bytes(&[9; 32]),
            signing_key: &signer,
        },
        Secret::generate().unwrap().public(),
    )
    .unwrap();
    let attempt = [11; 32];
    let receipt = first_receipt(base, account, &device, attempt, service);
    let request = Request::new(
        base,
        account,
        *service.public().as_bytes(),
        &device,
        attempt,
    )
    .unwrap();
    let added = request.sign_device(&signer, &receipt, 200_000).unwrap().0;
    (added, device.endpoint())
}

#[test]
#[ignore = "requires LALIA_BASE_SIGNIN_PEER with only the frozen audience verifier"]
fn a_base_reader_learns_a_sign_in_and_can_ask_for_help_before_upgrading() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let old = std::env::var_os("LALIA_BASE_SIGNIN_PEER").unwrap();
    let owner = Profile {
        binary: &binary,
        dir: root.path().join("owner"),
    };
    let reader = Profile {
        binary: Path::new(&old),
        dir: root.path().join("reader"),
    };
    let service = iroh::SecretKey::generate();
    let [a, b] = [(); 2].map(|_| peer_socket());
    let pin = linked_founder(&owner, &service, &a);
    let base = roster(&owner);
    let (added, device) = sign_in(&base, grant(&base, &owner).account, &service);
    // The invitation and sign-in are independent. The reader can only
    // learn the sign-in over its existing link to the owner.
    let path = root.path().join("invite");
    let path = path.to_str().unwrap();
    fs::write(path, pin).unwrap();
    fs::write(
        path,
        reader.network(&["request", &b.local_addr().unwrap().to_string(), path]),
    )
    .unwrap();
    fs::write(path, owner.network(&["invite", path])).unwrap();
    reader.network(&["join", path]);
    let proof = file(
        &owner,
        &json!({"pin":base.pin(),"directory":added.directory()}),
    );
    owner.network(&["merge-replacement-view", &proof]);
    drop((a, b));
    thread::scope(|scope| {
        let mut cmd = reader.command();
        cmd.env("LALIA_RELAY", "direct");
        let mut r = reader.start_with(scope, cmd);
        assert!(r.view["network_read_only"].is_null());
        let mut o = owner.start(scope);
        r.until(|s| s["network_safe_send"] == true);
        r.connected(&[(&endpoint(&owner).to_string(), None)]);
        r.reject_post(GENERAL);
        assert!(o.view["network_read_only"].is_null());
        let send = |chat, text| json!({"op":"submit","chat":chat,"id":text,"text":text});
        r.send(send(SAFE, "help"));
        o.until(|s| s["rows"][0]["text"] == "help");
        o.send(send(SAFE, "update"));
        r.until(|s| s["rows"][1]["text"] == "update");
        let endpoint_id = hex::encode(device);
        assert!(r.view["network_members"][&endpoint_id].is_string());
        let notice = &o.view["network_sign_in"];
        assert_eq!(notice["endpoint"], endpoint_id);
        o.send(
            json!({"op":"remove_sign_in","grant":notice["grant"],"remove_at":notice["remove_at"]}),
        );
        assert!(o.view.get("network_sign_in").is_none());
        r.until(|s| s["network_members"].get(&endpoint_id).is_none());
        assert_eq!(r.view["network_safe_send"], true);
        r.send(send(SAFE, "removed"));
        o.until(|s| s["rows"][2]["text"] == "removed");
        r.stop();
        let saved = roster(&reader);
        assert!(saved.active(&device).is_none());
        assert_eq!(saved.tip(), roster(&owner).tip());
        let upgraded = Profile {
            binary: &binary,
            dir: reader.dir.clone(),
        };
        let mut r = upgraded.start(scope);
        assert!(r.view["network_read_only"].is_null());
        r.send(send(GENERAL, "back"));
        o.until(|s| {
            s["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["text"] == "back")
        });
        r.stop();
        o.stop();
    });
}

#[test]
fn a_paired_device_gossips_merged_replacement_controls_while_the_owner_is_offline() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [owner, relay, third, removed] =
        ["owner", "relay", "third", "removed"].map(|name| Profile {
            binary: &binary,
            dir: root.path().join(name),
        });
    let [a, b, c, d] = [(); 4].map(|_| peer_socket());
    let service = iroh::SecretKey::generate();
    let pin = linked_founder(&owner, &service, &a);
    let invite = |host: &Profile, guest: &Profile, port: &UdpSocket| {
        let path = guest.dir.with_extension("json");
        let path = path.to_str().unwrap();
        fs::write(path, &pin).unwrap();
        let addr = port.local_addr().unwrap().to_string();
        fs::write(path, guest.network(&["request", &addr, path])).unwrap();
        fs::write(path, host.network(&["invite", path])).unwrap();
        guest.network(&["join", path]);
    };
    invite(&owner, &removed, &d);
    pair(&owner, &relay, b);
    // Only the relay knows the third peer's address. Its invitation is
    // concurrent with the owner's controls and must survive the merge.
    invite(&relay, &third, &c);
    let before = roster(&third);
    assert_eq!(roster(&relay).tip(), before.tip());
    let account = grant(&before, &owner).account;
    let target = endpoint(&removed);
    assert!(before.active(target.as_bytes()).is_some());
    owner.network(&["rotate-root"]);
    let removed_id = hex::encode(before.historical_account(target.as_bytes()).unwrap());
    let listed = || {
        exchange(&owner, &["recovery-accounts"])["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["account"] == removed_id)
    };
    assert!(listed());
    owner.network(&["remove", &target.to_string()]);
    assert!(!listed());
    reject(
        &owner,
        &["recovery-offer", &format!("revision:{removed_id}")],
    );
    let report = exchange(&owner, &["replacement-view"]);
    let reported = roster(&owner);
    assert_ne!(
        reported.account_root(&account),
        before.account_root(&account)
    );
    relay.network(&["merge-replacement-view", &file(&relay, &report["proof"])]);
    let merged = roster(&relay);
    assert_eq!(
        merged.tip(),
        before.merge(reported.directory()).unwrap().tip()
    );
    assert_eq!(roster(&third).tip(), before.tip());

    drop(c);
    thread::scope(|scope| {
        let mut receiver = third.start(scope);
        assert_eq!(receiver.view["network_member_count"], 3);
        let removed = target.to_string();
        assert!(receiver.view["network_members"][&removed].is_string());
        let sender = relay.start(scope);
        receiver.until(|s| s["network_member_count"] == 2);
        assert!(receiver.view["network_members"].get(&removed).is_none());
        receiver.stop();
        sender.stop();
    });
    let learned = roster(&third);
    assert_eq!(learned.tip(), merged.tip());
    assert_eq!(
        learned.account_root(&account),
        reported.account_root(&account)
    );
    assert!(learned.active(target.as_bytes()).is_none());
}

#[test]
fn unlock_reads_pre_pairing_messages_offline_but_check_only_verifies() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, reader, unused], port) = anchored(root.path(), &binary);
    let archive = root.path().join("share");
    let path = archive.to_str().unwrap();
    thread::scope(|scope| {
        let mut writer = owner.start(scope);
        let post = submit(&mut writer, GENERAL, "prior", "Before signing in");
        writer.stop();
        owner.network(&["share-archive", path]);
        pair(&owner, &reader, port);
        let history_key = reader.dir.join("network.history-key");
        fs::remove_file(&history_key).unwrap();
        run(&reader, CHECK, CODE, true);
        run(&reader, "unlock-history", &generate(&unused), false);
        assert!(!history_key.exists());
        run(&reader, "unlock-history", CODE, true);
        assert_eq!(
            reader.network(&["read-archive", path]),
            b"Recovered 1 missing General messages.\n"
        );
        let reopened = reader.start(scope);
        assert_eq!(reopened.view["online"], false);
        history(&reopened, &[post]);
        reopened.stop();
    });
}

#[test]
fn founder_and_invitee_pin_recovery_through_device_revocation() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [founder, member] = ["founder", "member"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    let exchange = root.path().join("exchange.json");
    let path = exchange.to_str().unwrap();
    let pin = piped(
        &founder,
        &["create", "127.0.0.1:48101", "--name", "Alice"],
        &format!("{CODE}\r\n"),
        true,
    )
    .stdout;
    fs::write(path, &pin).unwrap();
    let member_code = generate(&member);
    let request = piped(
        &member,
        &["request", "127.0.0.1:48102", path, "--name", "Bob"],
        &member_code,
        true,
    )
    .stdout;
    fs::write(path, &request).unwrap();
    let invitation = founder.network(&["invite", path]);
    fs::write(path, &invitation).unwrap();
    member.network(&["join", path]);

    let admitted = roster(&founder);
    assert_eq!(roster(&member).tip(), admitted.tip());
    for (owner, name, code, wrong) in [
        (&founder, "Alice", CODE, member_code.as_str()),
        (&member, "Bob", member_code.as_str(), CODE),
    ] {
        let account = grant(&admitted, owner).account;
        assert_eq!(admitted.display_name(&account), Some(name));
        let (salt, scope) = admitted.recovery_context(&account).unwrap();
        assert_ne!((salt, scope), (admitted.pin().genesis, account));
        let keys = Code::parse(code).unwrap().derive(salt, scope).unwrap();
        let initial = admitted.recovery(&account).unwrap();
        assert_eq!(initial.signing, keys.signing.verifying_key().to_bytes());
        assert_eq!(initial.recipient, keys.recipient.public());
        assert_eq!(initial.wraps.len(), 1);
        for bytes in [&pin, &request, &invitation] {
            hidden_recovery(bytes, code, &keys);
            hidden(bytes, &secret(owner, "network.history-key"));
            hidden(bytes, &secret(owner, "network.root"));
        }
        check_profile_files(owner, code, &keys);
        assert!(admitted.recovery_anchored(&account));
        run(owner, CHECK, code, true);
        hidden_recovery(&run(owner, CHECK, wrong, false), code, &keys);
        assert_eq!(roster(owner).tip(), admitted.tip());

        let retired = Profile {
            binary: &binary,
            dir: root.path().join(name),
        };
        pair(owner, &retired, peer_socket());
        run(&retired, CHECK, code, true);
        owner.network(&["revoke-device", &endpoint(&retired).to_string()]);
        check_revocation(owner, &admitted, code);
    }
}

#[test]
fn a_root_cannot_replace_the_signup_code_even_after_rotation() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, unused, _], _) = anchored(root.path(), &binary);
    let code = CODE;
    let wrong = generate(&unused);
    assert!(generate(&unused) != wrong);
    assert!(!unused.dir.try_exists().unwrap());

    let path = owner.dir.join("network.json");
    let before = fs::read(&path).unwrap();
    for op in ["enable-recovery", CHECK] {
        let out = owner
            .command()
            .args(["network", op, code])
            .output()
            .unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        hidden(&out.stderr, code.as_bytes());
        for bad in [
            "".to_owned(),
            format!("{code}\n{wrong}"),
            format!("{code} extra"),
            code[1..].to_owned(),
        ] {
            run(&owner, op, &bad, false);
        }
    }
    run(&owner, CHECK, &code.to_ascii_lowercase(), true);
    run(&owner, "enable-recovery", &wrong, false);
    assert_eq!(fs::read(&path).unwrap(), before);
    owner.network(&["rotate-root"]);
    let rotated = roster(&owner);
    run(&owner, "enable-recovery", &wrong, false);
    run(&owner, CHECK, &wrong, false);
    run(&owner, CHECK, code, true);
    assert_eq!(roster(&owner).tip(), rotated.tip());
}

#[test]
fn replacement_preparation_is_durable_private_and_does_not_replace_the_code() {
    const PREPARE: &str = "prepare-replacement";
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, retired, _], port) = anchored(root.path(), &binary);
    pair(&owner, &retired, port);
    owner.network(&["revoke-device", &endpoint(&retired).to_string()]);
    let paired = Profile {
        binary: &binary,
        dir: root.path().join("paired"),
    };
    pair(&owner, &paired, peer_socket());
    let view = roster(&owner);
    let account = grant(&view, &owner).account;
    let (salt, scope) = view.recovery_context(&account).unwrap();
    let prior = view.recovery(&account).unwrap();
    let args = [PREPARE, "1"];
    let name = format!("network.replacement-{}-1", hex::encode(prior.signing));
    for profile in [&paired, &owner] {
        let path = profile.dir.join(&name);
        let new = generate(profile);
        let keys = Code::parse(&new).unwrap().derive(salt, scope).unwrap();
        piped(profile, &args, CODE, false);
        piped(profile, &[PREPARE, "0"], &new, false);
        assert!(!path.exists());
        let begin = piped(profile, &args, &new, true).stdout;
        let saved = fs::read(&path).unwrap();
        let evidence: Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(
            evidence["begin"],
            serde_json::from_slice::<Value>(&begin).unwrap()
        );
        let backup: lalia_core::roster::Recovery =
            serde_json::from_value(evidence["backup"].clone()).unwrap();
        assert_eq!(backup.wraps.len(), 2);
        let request = view
            .replacement_request(endpoint(profile).as_bytes(), &backup, 1)
            .unwrap();
        assert_eq!(evidence["begin"]["kind"], "begin");
        assert_eq!(evidence["begin"]["request"], request.public_fields());
        assert_eq!(
            evidence["begin"]["signatures"]["root"].is_string(),
            profile.dir == owner.dir
        );
        for (i, public) in view.history_generations(&account).into_iter().enumerate() {
            let secret = secret(profile, &history_file(i, public));
            let opened = keys
                .unwrap(salt, scope, public, &backup.wraps[&public])
                .unwrap();
            assert!(opened.as_bytes() == &secret);
            hidden(&begin, &secret);
            hidden(&saved, &secret);
            hidden(&begin, &backup.wraps[&public]);
        }
        hidden_recovery(&begin, &new, &keys);
        check_profile_files(profile, &new, &keys);
        run(profile, CHECK, CODE, true);
        run(profile, CHECK, &new, false);
        assert_eq!(roster(profile).tip(), view.tip());
        piped(profile, &args, &generate(profile), false);
        assert_eq!(piped(profile, &args, &new, true).stdout, begin);
        assert_eq!(fs::read(&path).unwrap(), saved);
        for field in ["backup", "begin", "frontier"] {
            let mut bad = evidence.clone();
            match field {
                "backup" => {
                    bad[field]["wraps"][111] =
                        (bad[field]["wraps"][111].as_u64().unwrap() ^ 1).into()
                }
                "begin" => bad[field]["request"]["attempt"] = 2.into(),
                _ => bad[field] = json!([view.pin().genesis]),
            }
            let altered = serde_json::to_vec(&bad).unwrap();
            fs::write(&path, &altered).unwrap();
            piped(profile, &args, &new, false);
            assert_eq!(fs::read(&path).unwrap(), altered);
        }
        fs::write(&path, &saved).unwrap();
        if profile.dir == owner.dir {
            owner.network(&["rotate-root"]);
            piped(profile, &args, &new, false);
            run(profile, CHECK, CODE, true);
        } else {
            fs::remove_file(profile.dir.join("network.history-key")).unwrap();
            piped(profile, &[PREPARE, "2"], &generate(profile), false);
            assert_eq!(piped(profile, &args, &new, true).stdout, begin);
        }
    }
}

#[test]
fn a_paired_device_can_check_all_generations_without_local_history_keys() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, retired, _], port) = anchored(root.path(), &binary);
    pair(&owner, &retired, port);
    owner.network(&["revoke-device", &endpoint(&retired).to_string()]);
    let enrolled = roster(&owner);
    let account = grant(&enrolled, &owner).account;
    let original = enrolled.recovery(&account).unwrap();
    assert_eq!(original.wraps.len(), 2);

    let [second, paired] = ["second", "paired"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    pair(&owner, &second, peer_socket());
    owner.network(&["revoke-device", &endpoint(&second).to_string()]);
    check_revocation(&owner, &enrolled, CODE);
    pair(&owner, &paired, peer_socket());
    fs::remove_file(paired.dir.join("network.history-key")).unwrap();
    fs::remove_dir_all(paired.dir.join("network.history-keys")).unwrap();
    fs::remove_file(paired.dir.join("network.recipient")).unwrap();
    // A blank reader has only the public directory and the code. Check
    // the actual recovered bytes against the offline sibling, including
    // old generations, without changing either device's authority.
    let view = roster(&paired);
    let expected = view.history_generations(&account);
    let history = Code::parse(CODE)
        .unwrap()
        .open_history(&view, account)
        .unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history.len(), expected.len());
    for (i, (key, public)) in history.iter().zip(expected).enumerate() {
        assert_eq!(key.public(), public);
        assert!(key.as_bytes() == &secret(&owner, &history_file(i, public)));
    }
    assert!(
        Code::parse(CODE)
            .unwrap()
            .open_history(&view, [0; 32])
            .is_err()
    );
    run(&paired, CHECK, &format!("{CODE}\n"), true);
    run(&paired, CHECK, &generate(&owner), false);
    assert_eq!(roster(&paired).tip(), view.tip());
    assert!(view.active(endpoint(&owner).as_bytes()).is_some());
    assert!(
        !paired
            .dir
            .join("network.history-keys")
            .try_exists()
            .unwrap()
    );
}

#[test]
fn a_root_signed_but_unreadable_recovery_slot_fails_the_code_check() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, retired, _], port) = anchored(root.path(), &binary);
    pair(&owner, &retired, port);
    let view = roster(&owner);
    let founder = grant(&view, &owner);
    let account = founder.account;
    let (salt, scope) = view.recovery_context(&account).unwrap();
    let keys = Code::parse(CODE).unwrap().derive(salt, scope).unwrap();
    let key = Secret::generate().unwrap();
    let mut slot = wrap(&keys.recipient.public(), salt, scope, &key).unwrap();
    slot[79] ^= 1;
    let rekey = lalia_core::roster::HistoryRekey {
        parent: view.tip(),
        device: grant(&view, &retired).device,
        public: key.public(),
        wraps: [(founder.device, [7; 80])].into(),
    };
    let root_key = SigningKey::from_bytes(&secret(&owner, "network.root"));
    let signed = view
        .revoke_with_recovery(&root_key, account, rekey, &[], slot)
        .unwrap();
    let path = owner.dir.join("network.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["directory"] = json!(signed.directory());
    fs::write(&path, saved.to_string()).unwrap();
    assert_eq!(roster(&owner).tip(), signed.tip());
    let error = run(&owner, CHECK, CODE, false);
    hidden(&error, &root_key.to_bytes());
    hidden_recovery(&error, CODE, &keys);
    hidden(&error, &secret(&owner, "network.history-key"));
    assert_eq!(roster(&owner).tip(), signed.tip());
}

fn anchored<'a>(dir: &Path, binary: &'a Path) -> ([Profile<'a>; 3], UdpSocket) {
    let profiles = ["owner", "new", "helper"].map(|name| Profile {
        binary,
        dir: dir.join(name),
    });
    let [owner, _, helper] = &profiles;
    let [a, b, c] = [(); 3].map(|_| peer_socket());
    let path = dir.join("exchange.json");
    let path = path.to_str().unwrap();
    let pin = piped(
        owner,
        &["create", &a.local_addr().unwrap().to_string()],
        CODE,
        true,
    );
    fs::write(path, pin.stdout).unwrap();
    let request = helper.network(&["request", &c.local_addr().unwrap().to_string(), path]);
    fs::write(path, request).unwrap();
    fs::write(path, owner.network(&["invite", path])).unwrap();
    helper.network(&["join", path]);
    (profiles, b)
}

#[test]
fn founder_and_member_can_replace_lost_roots_without_lifting_a_network_pause() {
    use crate::controls::founder;

    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, new, helper], port) = anchored(root.path(), &binary);
    let [member, replacement] = ["member", "replacement"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    let code = generate(&member);
    let path = file(&member, &json!(roster(&owner).pin()));
    let addr = port.local_addr().unwrap().to_string();
    let request = piped(
        &member,
        &["request", &addr, &path, "--name", "Member"],
        &code,
        true,
    );
    fs::write(&path, request.stdout).unwrap();
    fs::write(&path, helper.network(&["invite", &path])).unwrap();
    member.network(&["join", &path]);

    let base = roster(&helper);
    let (id, change) = founder::change(&owner.dir, &base, true);
    let saved = helper.dir.join("network.json");
    let mut profile: Value = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
    profile["directory"]["changes"]
        .as_array_mut()
        .unwrap()
        .push(change);
    fs::write(saved, serde_json::to_vec(&profile).unwrap()).unwrap();
    recover_while_paused(&helper, &member, &owner, &new, CODE, id);
    recover_while_paused(&helper, &new, &member, &replacement, &code, id);
}

fn recover_while_paused(
    helper: &Profile,
    other: &Profile,
    owner: &Profile,
    new: &Profile,
    code: &str,
    id: Id,
) {
    let account = grant(&roster(owner), owner).account;
    let paused = roster(helper);
    assert!(paused.requires_update());
    let members = exchange(helper, &["recovery-accounts"]);
    let row = members["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account"] == hex::encode(account))
        .unwrap();
    let offer = exchange(
        helper,
        &[
            "recovery-offer",
            &format!("revision:{}", hex::encode(account)),
        ],
    );
    let path = file(new, &offer);
    let reviewed = exchange(new, &["recovery-review", &path]);
    assert_eq!(reviewed["account"], hex::encode(account));
    assert_eq!(reviewed["account_fingerprint"], row["account_fingerprint"]);
    assert_eq!(reviewed["tip"], hex::encode(paused.tip()));
    let port = peer_socket();
    let addr = port.local_addr().unwrap().to_string();
    let next = generate(new);
    let reply = piped(
        new,
        &["recover", &addr, &path, &hex::encode(paused.tip())],
        &format!("{code}\n{next}"),
        true,
    );
    fs::write(&path, reply.stdout).unwrap();
    // Both are active members of the same network. Only the original
    // helper's endpoint is covered by the replacement's reply signature.
    assert!(roster(new).active(endpoint(other).as_bytes()).is_some());
    let saved = exchange(new, &["saved-recovery-reply"]);
    assert_eq!(
        exchange(helper, &["review-recovery-reply", &path]),
        saved["review"]
    );
    reject(other, &["review-recovery-reply", &path]);
    reject(other, &["accept-recovery", &path]);
    helper.network(&["accept-recovery", &path]);
    run(new, CHECK, code, false);
    run(new, CHECK, &next, true);
    reject(new, &["pair-offer"]);
    let new_root = SigningKey::from_bytes(&secret(new, "network.root"));
    for peer in [helper, new] {
        let after = roster(peer);
        assert!(after.has_control(&id) && after.requires_update());
        if let Some(expected) = paused.display_name(&account) {
            let profile: Value =
                serde_json::from_slice(&fs::read(peer.dir.join("network.json")).unwrap()).unwrap();
            let wire = hex::decode(profile["names"][0][1].as_str().unwrap()).unwrap();
            let carried = after.verify_account_name(account, &wire).unwrap();
            assert_eq!(carried.name(), expected);
            assert_eq!(carried.counter(), 1);
        }
        assert_ne!(after.account_root(&account), paused.account_root(&account));
        assert_eq!(
            after.account_root(&account),
            Some(new_root.verifying_key().to_bytes())
        );
        let latest = after.history_key(&account).unwrap();
        assert_ne!(Some(latest), paused.history_key(&account));
        let history = secret(new, &history_file(1, latest));
        assert_eq!(Secret::from_bytes(history).public(), latest);
        let replacement = after.active(endpoint(new).as_bytes()).unwrap();
        assert_eq!(replacement.account, account);
        assert!(after.active(endpoint(owner).as_bytes()).is_none());
        assert!(!after.permits_general(&replacement));
    }
}

#[test]
fn conflicting_recoveries_pause_device_commands_and_saved_comparisons() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, new, helper], port) = anchored(root.path(), &binary);
    let other = Profile {
        binary: &binary,
        dir: root.path().join("other"),
    };
    let original = endpoint(&owner).to_string();
    let offer = exchange(&helper, &["recovery-offer", &original]);
    let prior = hex::encode(roster(&helper).tip());
    for device in [&new, &other] {
        let path = file(device, &offer);
        let addr = port.local_addr().unwrap().to_string();
        let next = generate(device);
        piped(
            device,
            &["recover", &addr, &path, &prior],
            &format!("{CODE}\n{next}"),
            true,
        );
        exchange(device, &["saved-recovery-reply"]);
    }
    let merged = roster(&new).merge(roster(&other).directory()).unwrap();
    assert_eq!(merged.recovery_conflicts().count(), 1);
    for device in [&owner, &new, &other] {
        let path = device.dir.join("network.json");
        let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        config["directory"] = json!(merged.directory());
        fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
        for op in ["devices", "saved-recovery-reply", "pair-offer"] {
            let out = piped(device, &[op], "", false);
            let reason = String::from_utf8(out.stderr).unwrap();
            assert!(reason.contains("Conflicting recoveries"), "{op}: {reason}");
        }
    }
    // Knowing the endpoint alone does not identify an installed device.
    fs::copy(
        other.dir.join("network.device"),
        new.dir.join("network.device"),
    )
    .unwrap();
    let wrong = piped(&new, &["devices"], "", false);
    assert!(
        String::from_utf8(wrong.stderr)
            .unwrap()
            .contains("no certified network identity")
    );
}

#[test]
fn the_new_root_can_later_revoke_a_retained_signup_device() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, new, _], port) = anchored(root.path(), &binary);
    let original = endpoint(&owner).to_string();
    let fingerprint = exchange(&owner, &["devices"])["account_fingerprint"].clone();
    assert!(fingerprint.as_str().unwrap().starts_with("L-"));
    let refusal = piped(&owner, &["revoke-device", &original], "", false);
    assert_eq!(refusal.status.code(), Some(1));
    assert!(
        String::from_utf8(refusal.stderr)
            .unwrap()
            .contains("signup device")
    );
    let offer = exchange(&owner, &["recovery-offer", &original]);
    let path = file(&new, &offer);
    assert_eq!(
        exchange(&new, &["recovery-review", &path])["account_fingerprint"],
        fingerprint
    );
    let addr = port.local_addr().unwrap().to_string();
    let prior = hex::encode(roster(&owner).tip());
    let next = generate(&new);
    let reply = piped(
        &new,
        &["recover", &addr, &path, &prior, &original],
        &format!("{CODE}\n{next}"),
        true,
    );
    fs::write(&path, reply.stdout).unwrap();
    owner.network(&["accept-recovery", &path]);
    let review = exchange(&new, &["devices"]);
    let kept = exchange(&owner, &["devices"]);
    assert_eq!(review["account_fingerprint"], fingerprint);
    assert_eq!(kept["account_fingerprint"], fingerprint);
    assert_eq!(kept["tip"], review["tip"]);
    assert_eq!(kept["can_revoke"], false);
    assert_eq!(review["can_revoke"], true);
    assert!(
        review["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|device| device["endpoint"] == original
                && device["signup"] == true
                && device["revocable"] == true)
    );
    let stale = piped(&new, &["revoke-device", &original, &prior], "", false);
    assert_eq!(stale.status.code(), Some(3));
    assert!(
        String::from_utf8(stale.stderr)
            .unwrap()
            .contains("Review devices again")
    );
    let current = review["tip"].as_str().unwrap();
    let local = review["local"].as_str().unwrap();
    assert!(
        review["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|device| device["endpoint"] == local && device["revocable"] == false)
    );
    reject(&new, &["revoke-device", local, current]);
    assert_eq!(exchange(&new, &["devices"]), review);
    assert_eq!(
        exchange(&new, &["saved-recovery-reply"])["review"]["helper"],
        original
    );
    new.network(&["revoke-device", &original, current]);
    reject(&new, &["saved-recovery-reply"]);
    run(&new, CHECK, &next, true);
    let after = exchange(&new, &["devices"]);
    assert_eq!(after["account_fingerprint"], fingerprint);
    assert_ne!(after["tip"], current);
    assert_eq!(after["devices"].as_array().unwrap().len(), 1);
    assert_eq!(after["devices"][0]["endpoint"], after["local"]);
    assert_eq!(after["devices"][0]["signup"], false);
    reject(
        &new,
        &["revoke-device", &original, after["tip"].as_str().unwrap()],
    );
    assert_eq!(exchange(&new, &["devices"]), after);

    drop(port);
    thread::scope(|scope| {
        let replacement = new.start(scope);
        let mut retired = owner.start(scope);
        retired.check_removed();
        retired.stop();
        replacement.stop();
        let mut reopened = owner.start(scope);
        reopened.check_read_only("membership");
        reopened.stop();
    });
    reject(&owner, &["devices"]);
}

#[test]
fn a_helper_and_a_printed_code_restore_both_chats_after_total_device_loss() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, new, helper], port) = anchored(root.path(), &binary);
    let old = endpoint(&owner);
    let target = old.to_string();
    reject(&owner, &["recovery-offer", &"00".repeat(32)]);
    let before = roster(&owner);
    let account = grant(&before, &owner).account;
    let original = secret(&owner, "network.history-key");
    let original_root = secret(&owner, "network.root");
    let mut posts = thread::scope(|scope| {
        let mut a = owner.start(scope);
        let mut b = helper.start(scope);
        a.send(json!({"op":"set_self_name","name":"Before loss"}));
        a.send(json!({"op":"set_self_name","name":"Workshop host"}));
        b.until(|s| s["network_names"][&target]["self_name"] == "Workshop host");
        let posts = vec![
            submit(&mut a, GENERAL, "1", "Before losing General"),
            submit(&mut a, SAFE, "2", "Before losing Safe"),
        ];
        delivered(&mut b, &posts);
        delivered(&mut a, &posts);
        a.stop();
        b.stop();
        posts
    });
    fs::remove_dir_all(&owner.dir).unwrap();
    assert_eq!(roster(&helper).tip(), before.tip());
    helper.network(&["label", &target, "Private helper label"]);
    let members = exchange(&helper, &["recovery-accounts"]);
    let row = members["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account"] == hex::encode(account))
        .unwrap();
    assert_eq!(row["name"]["local_label"], "Private helper label");
    let offer = exchange(&helper, &["recovery-offer", &target]);
    assert!(!offer.to_string().contains("Private helper label"));
    let witness = |view: &Roster, proof: &Value| {
        let wire = hex::decode(proof["name"].as_str().unwrap()).unwrap();
        view.verify_account_name(account, &wire).unwrap()
    };
    let prior = witness(&before, &offer);
    assert_eq!(prior.name(), "Workshop host");
    assert_eq!(prior.counter(), 2);
    let mut stripped = offer.clone();
    stripped.as_object_mut().unwrap().remove("name");
    reject(&new, &["recovery-review", &file(&new, &stripped)]);
    let by_id = exchange(
        &helper,
        &[
            "recovery-offer",
            &format!("revision:{}", hex::encode(account)),
        ],
    );
    assert_eq!(by_id, offer);
    assert_eq!(offer["heads"].as_array().unwrap().len(), 2);
    let mut omitted = offer.clone();
    omitted["heads"].as_array_mut().unwrap().pop();
    reject(&new, &["recovery-review", &file(&new, &omitted)]);
    let path = file(&new, &offer);
    let review = exchange(&new, &["recovery-review", &path]);
    let tip = hex::encode(before.tip());
    assert_eq!(review["pin"]["genesis"], hex::encode(before.pin().genesis));
    assert_eq!(review["account"], hex::encode(account));
    assert_eq!(review["tip"], tip);
    assert_eq!(review["helper"]["endpoint"], endpoint(&helper).to_string());
    assert_eq!(review["retire_by_default"], true);
    assert_eq!(
        review["devices"],
        json!([{"endpoint": target, "eligible": true}])
    );
    assert!(!new.dir.exists());
    let addr = port.local_addr().unwrap().to_string();
    let args = ["recover", &addr, &path, &tip];
    let next = generate(&new);
    let codes = format!("{CODE}\r\n{next}\r\n");
    for bad in [
        CODE.to_owned(),
        format!("{next}\n{CODE}"),
        format!("{CODE}\n{}", CODE.to_ascii_lowercase().replace('-', "")),
        format!("{CODE}\n{next}\nextra"),
    ] {
        piped(&new, &args, &bad, false);
        assert!(!new.dir.exists());
    }
    piped(
        &new,
        &["recover", &addr, &path, &"00".repeat(32)],
        &codes,
        false,
    );
    let saved = fs::read(helper.dir.join("network.json")).unwrap();
    piped(&helper, &args, &codes, false);
    assert_eq!(fs::read(helper.dir.join("network.json")).unwrap(), saved);

    fs::create_dir(&new.dir).unwrap();
    let reply = piped(&new, &args, &codes, true).stdout;
    assert_eq!(
        fs::read(new.dir.join("network.recovery-result")).unwrap(),
        reply
    );
    let restored = roster(&new);
    let mut stripped: Value = serde_json::from_slice(&reply).unwrap();
    let carried = witness(&restored, &stripped);
    assert_eq!(carried.name(), prior.name());
    assert_eq!(carried.counter(), 1);
    assert_ne!(carried.term(), prior.term());
    stripped.as_object_mut().unwrap().remove("name");
    reject(&helper, &["accept-recovery", &file(&helper, &stripped)]);
    assert_eq!(grant(&restored, &new).account, account);
    assert!(restored.active(old.as_bytes()).is_none());
    assert_ne!(
        restored.account_root(&account),
        before.account_root(&account)
    );
    assert_eq!(secret(&new, "network.history-key"), original);
    let latest = restored.history_key(&account).unwrap();
    let reset = restored.history_reset(&account, &latest).unwrap();
    assert!(reset.wraps.is_empty());
    assert_eq!(json!(reset.heads), offer["heads"]);
    run(&new, CHECK, CODE, false);
    run(&new, CHECK, &next, true);
    let (salt, scope) = before.recovery_context(&account).unwrap();
    for code in [CODE, &next] {
        let keys = Code::parse(code).unwrap().derive(salt, scope).unwrap();
        check_profile_files(&new, code, &keys);
        for bytes in [&reply, &serde_json::to_vec(&offer).unwrap()] {
            hidden_recovery(bytes, code, &keys);
            for key in [
                original,
                original_root,
                secret(&new, "network.root"),
                secret(&new, &history_file(1, latest)),
            ] {
                hidden(bytes, &key);
            }
            for post in &posts {
                hidden(bytes, post.text.as_bytes());
            }
        }
    }

    let mut changed: Value = serde_json::from_slice(&reply).unwrap();
    changed["signature"] = offer["signature"].clone();
    let result = new.dir.join("network.recovery-result");
    fs::write(&result, serde_json::to_vec(&changed).unwrap()).unwrap();
    reject(&new, &["saved-recovery-reply"]);
    fs::write(&result, &reply).unwrap();
    let resumed = exchange(&new, &["saved-recovery-reply"]);
    assert_eq!(
        resumed["reply"].as_str().unwrap(),
        std::str::from_utf8(&reply).unwrap().trim()
    );
    assert_eq!(
        resumed["review"]["account_fingerprint"],
        review["account_fingerprint"]
    );
    assert_ne!(resumed["review"]["comparison"], review["comparison"]);
    assert_eq!(resumed["review"]["endpoint"], endpoint(&new).to_string());
    assert_eq!(resumed["review"]["helper"], endpoint(&helper).to_string());
    reject(
        &helper,
        &["review-recovery-reply", &file(&helper, &changed)],
    );
    reject(&helper, &["accept-recovery", &file(&helper, &changed)]);
    fs::write(&path, &reply).unwrap();
    assert_eq!(
        exchange(&helper, &["review-recovery-reply", &path]),
        resumed["review"]
    );
    assert_eq!(fs::read(helper.dir.join("network.json")).unwrap(), saved);
    // The helper learned another control while the result was in transit.
    helper.network(&["rotate-root"]);
    fs::write(&path, reply).unwrap();
    for _ in 0..2 {
        helper.network(&["accept-recovery", &path]);
    }
    let union = roster(&helper);
    assert!(restored.controls().iter().all(|id| union.has_control(id)));
    assert_ne!(union.tip(), restored.tip());
    drop(port);
    thread::scope(|scope| {
        let mut a = new.start(scope);
        assert!(a.view["rows"].as_array().unwrap().is_empty());
        assert_eq!(
            a.view["network_names"][&target]["self_name"],
            "Workshop host"
        );
        let mut b = helper.start(scope);
        assert_eq!(
            b.view["network_names"][&target]["local_label"],
            "Private helper label"
        );
        delivered(&mut a, &posts);
        posts.push(submit(&mut a, GENERAL, "3", "Replacement writer"));
        delivered(&mut b, &posts);
        a.stop();
        b.stop();
    });
}

#[test]
fn code_recovery_keeps_new_general_shares_from_the_retired_original() {
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, new, _], port) = anchored(root.path(), &binary);
    let survivor = Profile {
        binary: &binary,
        dir: root.path().join("survivor"),
    };
    pair(&owner, &survivor, peer_socket());
    let share = root.path().join("share");
    let share = share.to_str().unwrap();
    thread::scope(|scope| {
        let mut original = owner.start(scope);
        let mut kept = survivor.start(scope);
        let mut posts = vec![
            submit(&mut original, GENERAL, "1", "General before loss"),
            submit(&mut original, SAFE, "2", "Safe before loss"),
        ];
        delivered(&mut kept, &posts);
        delivered(&mut original, &posts);
        original.stop();
        kept.stop();

        let offer = exchange(
            &survivor,
            &["recovery-offer", &endpoint(&owner).to_string()],
        );
        let path = file(&new, &offer);
        let tip = hex::encode(roster(&survivor).tip());
        let keep = endpoint(&survivor).to_string();
        let addr = port.local_addr().unwrap().to_string();
        let args = ["recover", &addr, &path, &tip, &keep];
        let codes = format!("{CODE}\n{}", generate(&new));
        let reply = piped(&new, &args, &codes, true).stdout;
        fs::write(&path, reply).unwrap();
        survivor.network(&["accept-recovery", &path]);
        drop(port);

        let kept = survivor.start(scope);
        let mut retired = owner.start(scope);
        retired.check_removed();
        history(&retired, &posts);
        retired.stop();
        let mut replacement = new.start(scope);
        delivered(&mut replacement, &posts);
        // Only the archive can deliver the next post to the survivor.
        kept.stop();
        posts.push(submit(&mut replacement, GENERAL, "3", "After recovery"));
        replacement.stop();
        new.network(&["share-archive", share]);

        let read = ["read-archive", share];
        reject(&owner, &read);
        let mut retired = owner.start(scope);
        retired.check_read_only("membership");
        history(&retired, &posts[..2]);
        retired.stop();

        assert_eq!(
            survivor.network(&read),
            b"Recovered 1 missing General messages.\n"
        );
        let kept = survivor.start(scope);
        history(&kept, &posts);
        kept.stop();

        // Even with an active grant, the pre-loss key alone must not work.
        let view = roster(&survivor);
        let account = grant(&view, &survivor).account;
        let fresh = history_file(1, view.history_key(&account).unwrap());
        assert!(!owner.dir.join(&fresh).try_exists().unwrap());
        check_rotated_share(&survivor, &fresh, share);
    });
}

#[test]
fn a_reset_keeps_only_selected_devices_and_recovers_both_branches_of_a_fork() {
    use lalia_core::roster::HistoryRekey;
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let ([owner, revoked, helper], port) = anchored(root.path(), &binary);
    pair(&owner, &revoked, port);
    let [survivor, new] = ["survivor", "replacement"].map(|name| Profile {
        binary: &binary,
        dir: root.path().join(name),
    });
    pair(&owner, &survivor, peer_socket());
    let view = roster(&owner);
    let founder = grant(&view, &owner);
    let kept = grant(&view, &survivor);
    let retired = grant(&view, &revoked);
    let account = founder.account;
    let root_key = SigningKey::from_bytes(&secret(&owner, "network.root"));
    let (salt, scope) = view.recovery_context(&account).unwrap();
    let recipient = view.recovery(&account).unwrap().recipient;
    // The helper saw two concurrent cuts. Neither generation is locally
    // available to the survivor; even the original rekey slots are unusable.
    let branch = |key: &Secret| {
        let change = HistoryRekey {
            parent: view.tip(),
            device: retired.device,
            public: key.public(),
            wraps: [(founder.device, [0; 80]), (kept.device, [0; 80])].into(),
        };
        view.revoke_with_recovery(
            &root_key,
            account,
            change,
            &[],
            wrap(&recipient, salt, scope, key).unwrap(),
        )
        .unwrap()
    };
    let keys = [(); 2].map(|_| Secret::generate().unwrap());
    let fork = branch(&keys[0])
        .merge(branch(&keys[1]).directory())
        .unwrap();
    assert!(fork.history_key(&account).is_none());
    assert!(
        Code::parse(CODE)
            .unwrap()
            .open_history(&fork, account)
            .is_err()
    );
    let relay = |profile: &Profile, roster: &Roster| {
        let path = profile.dir.join("network.json");
        let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        saved["directory"] = json!(roster.directory());
        fs::write(path, saved.to_string()).unwrap();
    };
    relay(&helper, &fork);
    let offer = exchange(&helper, &["recovery-offer", &endpoint(&owner).to_string()]);
    let path = file(&new, &offer);
    let review = exchange(&new, &["recovery-review", &path]);
    let devices = review["devices"].as_array().unwrap();
    let keep = endpoint(&survivor).to_string();
    let exclude = endpoint(&revoked).to_string();
    assert!(devices.contains(&json!({"endpoint": keep, "eligible": true})));
    assert!(devices.contains(&json!({"endpoint": exclude, "eligible": false})));
    let tip = hex::encode(fork.tip());
    let next = generate(&new);
    let codes = format!("{CODE}\n{next}");
    let args = ["recover", "127.0.0.1:48155", &path, &tip, &keep];
    for bad in [
        keep.clone(),
        exclude,
        endpoint(&helper).to_string(),
        "bogus".into(),
    ] {
        let mut invalid = args.to_vec();
        invalid.push(&bad);
        piped(&new, &invalid, &codes, false);
        assert!(!new.dir.exists());
    }
    let reply = piped(&new, &args, &codes, true).stdout;
    fs::write(&path, reply).unwrap();
    helper.network(&["accept-recovery", &path]);
    let after = roster(&helper);
    assert_eq!(after.tip(), roster(&new).tip());
    assert!(after.active(endpoint(&revoked).as_bytes()).is_none());
    assert!(after.active(endpoint(&owner).as_bytes()).is_none());
    let latest = after.history_key(&account).unwrap();
    let reset = after.history_reset(&account, &latest).unwrap();
    assert!(reset.wraps.keys().copied().eq([kept.device]));
    let generations = after.history_generations(&account);
    assert_eq!(generations.len(), 4);
    assert_eq!(reset.past.len(), 3);
    let reader = Secret::from_bytes(secret(&survivor, "network.recipient"));
    let info = [
        b"lalia/network/reset-history\0".as_slice(),
        &view.pin().genesis,
        &fork.tip(),
        &account,
        &latest,
        &kept.device,
    ]
    .concat();
    let slot = &reset.wraps[&kept.device];
    let key = reader.unwrap(&info, slot).unwrap();
    assert_eq!(Secret::from_bytes(*key).public(), latest);
    for retired in [&owner, &revoked] {
        let excluded = Secret::from_bytes(secret(retired, "network.recipient"));
        assert!(excluded.unwrap(&info, slot).is_err());
    }
    for &prior in &generations[..3] {
        let info = [
            b"lalia/network/reset-past-history\0".as_slice(),
            &view.pin().genesis,
            &fork.tip(),
            &account,
            &latest,
            &prior,
            &kept.device,
        ]
        .concat();
        for (&(device, public), ciphertext) in &reset.past {
            assert_eq!(device, kept.device);
            assert_eq!(reader.unwrap(&info, ciphertext).is_ok(), public == prior);
        }
        assert!(reader.unwrap(&info, &reset.wraps[&kept.device]).is_err());
    }
    for key in keys {
        assert!(secret(&new, &history_file(1, key.public())) == *key.as_bytes());
    }
    run(&new, CHECK, &next, true);
    // Rebuild even the initial key at its original path, without the code.
    fs::remove_file(survivor.dir.join("network.history-key")).unwrap();
    relay(&survivor, &after);
    thread::scope(|scope| survivor.start(scope).stop());
    for (i, public) in generations.into_iter().enumerate() {
        let slot = history_file(i, public);
        assert!(secret(&survivor, &slot) == secret(&new, &slot));
    }
    assert_eq!(grant(&after, &survivor), kept);
    for excluded in [&owner, &revoked] {
        relay(excluded, &after);
        thread::scope(|scope| excluded.start(scope).stop());
        let fresh = excluded.dir.join(history_file(1, latest));
        assert!(!fresh.try_exists().unwrap());
    }
}
