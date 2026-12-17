//! Compare the two JSON Lines programs, including the transition out of setup.
use std::{
    fs,
    io::{BufRead, BufReader, Lines, Read, Seek, Write},
    net::UdpSocket,
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
};

use hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

// Ed25519 public IDs for the two test identities. Never take the expected
// sender from the link, its review, or the creator's response.
const SENDER: &str = "ed4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d1";
const LOCAL: &str = "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c";
const REGISTRY: &str = "https://registry.invalid";
const BUSY: &str = "127.0.0.1:48102";

struct Session {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
    diagnostics: fs::File,
    simulated: bool,
    rev: usize,
}

impl Session {
    fn start(dir: &Path, simulated: bool, creator: bool) -> Self {
        let mut cmd = if simulated {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_lalia-core"));
            cmd.arg("--setup");
            if creator {
                cmd.arg("--other");
            }
            cmd
        } else {
            fs::write(dir.join("identity"), [if creator { 3 } else { 7 }; 32]).unwrap();
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_lalia-peer"));
            cmd.arg(dir).arg("setup");
            cmd
        };
        let diagnostics = tempfile::tempfile().unwrap();
        let mut child = cmd
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(diagnostics.try_clone().unwrap())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            lines,
            diagnostics,
            simulated,
            rev: 0,
        }
    }

    #[track_caller]
    fn send(&mut self, mut cmd: Value, error: Option<&str>) -> Value {
        let bad_seq = cmd["seq"] == -1;
        if !bad_seq {
            cmd["seq"] = json!(41 + self.rev);
        }
        writeln!(self.child.stdin.as_mut().unwrap(), "{cmd}").unwrap();
        let (line, view) = loop {
            let line = self.lines.next().expect("missing setup reply").unwrap();
            let view: Value = serde_json::from_str(&line).unwrap();
            self.rev += 1;
            assert_eq!(view["rev"], self.rev);
            if view["seq"] == cmd["seq"] || (bad_seq && view["error"] == "invalid seq") {
                break (line, view);
            }
            // The paired driver can publish a notice before our reply.
            assert!(view["seq"].is_null() && view.get("setup").is_none());
            assert!(!line.contains("lalia:invite/"));
        };
        assert_eq!(view["simulated"], self.simulated);
        assert_eq!(view["online"], false);
        assert_eq!(view.get("error"), Some(&json!(error)), "{cmd}: {view}");
        if bad_seq {
            assert!(view["seq"].is_null() && view.get("error_kind").is_none());
        } else {
            assert_eq!(view.get("error_kind"), error.map(Value::from).as_ref());
        }
        let created = cmd["op"] == "invite_create" && error.is_none();
        assert_eq!(view.get("invite_created").is_some(), created);
        assert_eq!(line.matches("lalia:invite/").count(), usize::from(created));
        view
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        for line in self.lines {
            let line = line.unwrap();
            let view: Value = serde_json::from_str(&line).unwrap();
            assert!(view["seq"].is_null() && view.get("setup").is_none());
            assert!(!line.contains("lalia:invite/"));
        }
        assert!(self.child.wait().unwrap().success());
        self.diagnostics.rewind().unwrap();
        let mut log = String::new();
        self.diagnostics.read_to_string(&mut log).unwrap();
        assert!(!log.contains("lalia:invite/"));
    }
}

fn hash(link: &str) -> String {
    blake3::hash(link.as_bytes()).to_string()
}

fn exercise(simulated: bool, policy: &Value, occupied: &str, faults: &[u8]) -> Vec<Value> {
    let (sender, local) = if simulated {
        ("cd".repeat(32), "ab".repeat(32))
    } else {
        (SENDER.to_owned(), LOCAL.to_owned())
    };
    let from = tempfile::tempdir().unwrap();
    let mut creator = Session::start(from.path(), simulated, true);
    let receipt = creator.send(json!({"op":"invite_create","policy":policy}), None);
    assert_eq!(receipt["setup"]["endpoint"], sender);
    let fixture = if simulated {
        None
    } else {
        let view = creator.send(
            json!({"op":"invite_create","policy":{"addresses":[BUSY],"chats":null}}),
            None,
        );
        Some(view["invite_created"]["link"].as_str().unwrap().to_owned())
    };
    creator.finish();

    // Keep the real port reserved until the successful attempt. The fixture
    // has its own fixed available and unavailable ports.
    let direct = !policy["addresses"].as_array().unwrap().is_empty();
    let reserved = (direct && !simulated).then(|| UdpSocket::bind("127.0.0.1:0").unwrap());
    let bind = direct.then(|| match &reserved {
        Some(socket) => socket.local_addr().unwrap().to_string(),
        None => "127.0.0.1:48101".to_owned(),
    });
    let created = &receipt["invite_created"];
    let link = created["link"].as_str().unwrap();
    let digest = hash(link);
    let origin = &policy["registration_origin"];
    let approve = json!({"op":"invite_accept","expected_sender":sender,
        "link_hash":digest,"trusted_origin":origin,"bind":bind});
    let inspect = json!({"op":"invite_inspect","link":link});
    let mut expected = policy.clone();
    expected["sender"] = json!(sender);
    expected["link_hash"] = json!(digest);
    expected["expires"] = json!(created["expires"].as_u64().unwrap());
    expected["expired"] = json!(false);

    let to = tempfile::tempdir().unwrap();
    let config = to.path().join("peer.json");
    let mut recipient = Session::start(to.path(), simulated, false);
    let mut trace = Vec::new();
    let mut sticky = false;
    // Check process-specific values before comparing snapshots across the
    // two clocks, identities and link encodings.
    let mut step = |cmd: Value, error: Option<&str>, reviewed: Option<&str>| {
        let accepted = cmd["op"] == "invite_accept" && error.is_none();
        let inspected = cmd["op"] == "invite_inspect" && error.is_none();
        let mut view = recipient.send(cmd, error);
        sticky = !accepted && (sticky || error == Some("storage"));
        assert_eq!(
            view.get("storage_error"),
            sticky.then(|| json!("storage")).as_ref()
        );
        assert_eq!(view["setup"]["endpoint"], local);
        assert_eq!(
            view["setup"]["state"],
            if accepted { "accepted" } else { "unpaired" }
        );
        assert_eq!(view["setup"].get("reviewed"), Some(&json!(reviewed)));
        if inspected {
            let invite = &mut view["setup"]["invite"];
            if reviewed == Some(digest.as_str()) {
                assert_eq!(*invite, expected);
            }
            assert_eq!(invite["sender"], sender);
            assert_eq!(invite["link_hash"], json!(reviewed));
            assert!(invite["expires"].is_u64());
            for key in ["sender", "link_hash", "expires"] {
                invite.as_object_mut().unwrap().remove(key);
            }
        } else {
            assert!(view["setup"].get("invite").is_none());
        }
        view.as_object_mut().unwrap().remove("simulated");
        view["setup"].as_object_mut().unwrap().remove("endpoint");
        view["setup"]["reviewed"] = json!(reviewed.is_some());
        trace.push(view);
    };

    step(approve.clone(), Some("link_changed"), None);
    step(inspect.clone(), None, Some(&digest));
    step(
        json!({"op":"unknown"}),
        Some("invalid_command"),
        Some(&digest),
    );
    step(
        json!({"op":"invite_inspect"}),
        Some("invalid_command"),
        None,
    );
    // On a real profile the identity or pairing may change while the
    // review is on screen. Each simulator fault fires at its own check.
    let identity = to.path().join("identity");
    for (name, error) in [
        ("no-identity", "no_identity"),
        ("already-paired", "already_paired"),
    ] {
        let demo = format!("lalia:invite/{name}");
        let link = fixture.as_ref().unwrap_or(&demo);
        let other = hash(link);
        step(
            json!({"op":"invite_inspect","link":link}),
            None,
            Some(&other),
        );
        if !simulated {
            if name == "no-identity" {
                fs::remove_file(&identity).unwrap();
            } else {
                fs::write(&config, b"another pairing").unwrap();
            }
        }
        let mut bad = json!({"op":"invite_accept","expected_sender":local,"link_hash":other,
            "trusted_origin":REGISTRY,"bind":null});
        step(bad.clone(), Some("wrong_sender"), Some(&other));
        bad["expected_sender"] = json!(sender);
        if name == "already-paired" {
            step(bad.clone(), Some("origin_mismatch"), Some(&other));
            bad["trusted_origin"] = Value::Null;
        }
        step(bad.clone(), Some(error), Some(&other));
        if !simulated {
            if name == "no-identity" {
                fs::write(&identity, [7; 32]).unwrap();
            } else {
                assert_eq!(fs::read(&config).unwrap(), b"another pairing");
                fs::remove_file(&config).unwrap();
            }
        }
        bad["trusted_origin"] = Value::Null;
        step(bad, Some("bind_required"), Some(&other));
    }
    // Only the simulator has a canned storage failure. On the real peer
    // introduce a loop after startup, then repair it before the next line.
    #[cfg(unix)]
    {
        let fault = fixture.as_deref().unwrap_or("lalia:invite/storage");
        let other = hash(fault);
        step(
            json!({"op":"invite_inspect","link":fault}),
            None,
            Some(&other),
        );
        step(approve.clone(), Some("link_changed"), Some(&other));
        if !simulated {
            std::os::unix::fs::symlink(&config, &config).unwrap();
        }
        step(
            json!({"op":"invite_accept","expected_sender":sender,"link_hash":other,
            "trusted_origin":null,"bind":"127.0.0.1:48101"}),
            Some("storage"),
            Some(&other),
        );
        if !simulated {
            fs::remove_file(&config).unwrap();
        }
        step(json!({"op":"snapshot"}), None, Some(&other));
    }
    step(
        json!({"op":"invite_inspect","link":"bad"}),
        Some("invalid_link"),
        None,
    );
    step(approve.clone(), Some("link_changed"), None);
    step(inspect, None, Some(&digest));
    let kept = Some(digest.as_str());
    // Combine overlapping mistakes on the same held review. Every mask
    // changes at least one decision; the earliest failure must win.
    for &mask in faults {
        let mut wrong = approve.clone();
        if mask & 1 != 0 {
            wrong["expected_sender"] = json!(local);
        }
        if mask & 2 != 0 {
            wrong["trusted_origin"] = json!(origin.is_null().then_some(REGISTRY));
        }
        if mask & 4 != 0 {
            wrong["bind"] = json!((!direct).then_some(occupied));
        }
        let reason = if mask & 1 != 0 {
            "wrong_sender"
        } else if mask & 2 != 0 {
            "origin_mismatch"
        } else if direct {
            "bind_required"
        } else {
            "bind_not_allowed"
        };
        step(wrong, Some(reason), kept);
    }
    step(json!({"op":"snapshot"}), None, kept);
    step(json!({"op":"invite_create"}), Some("invalid_command"), kept);
    step(
        json!({"op":"invite_create","policy":null}),
        Some("policy_required"),
        kept,
    );
    step(
        json!({"op":"invite_create","policy":{"relay":"http://relay.invalid/"}}),
        Some("invalid_policy"),
        kept,
    );
    for key in ["trusted_origin", "bind"] {
        let mut missing = approve.clone();
        missing.as_object_mut().unwrap().remove(key);
        step(missing, Some("invalid_command"), kept);
    }
    let mut refuse = |key: &str, value: Value, error| {
        let mut wrong = approve.clone();
        wrong[key] = value;
        step(wrong, Some(error), kept);
    };
    refuse("expected_sender", json!(local), "wrong_sender");
    refuse(
        "trusted_origin",
        json!(origin.is_null().then_some(REGISTRY)),
        "origin_mismatch",
    );
    if direct {
        refuse("bind", Value::Null, "bind_required");
        refuse("bind", json!("0.0.0.0:0"), "bind_invalid");
        refuse(
            "bind",
            json!(if simulated { BUSY } else { occupied }),
            "bind_unavailable",
        );
    } else {
        refuse("bind", json!(occupied), "bind_not_allowed");
    }
    assert!(!config.try_exists().unwrap());
    drop(reserved);
    step(approve.clone(), None, None);
    let chat = &policy["chats"][0]["id"];
    for (cmd, error) in [
        (
            json!({"op":"submit","chat":chat,"id":"m","text":"paired"}),
            None,
        ),
        (json!({"op":"snapshot","limit":1}), None),
        (json!({"op":"invite_accept","seq":-1}), Some("invalid seq")),
        (json!({"op":"invite_inspect","seq":-1}), Some("invalid seq")),
        (approve, Some("already_paired")),
        (json!({"op":"invite_create","policy":null}), None),
    ] {
        let view = recipient.send(cmd, error);
        assert!(view.get("setup").is_none() && view.get("storage_error").is_none());
        assert_eq!(view["local_endpoint"], local);
        assert_eq!(view["remote_endpoint"], sender);
        assert_eq!(view["chats"], policy["chats"]);
        assert_eq!(view.get("account").is_some(), !origin.is_null());
        assert_eq!(view["account"]["origin"], *origin);
        let row = &view["rows"][0];
        assert_eq!(row["chat"], *chat);
        assert_eq!(row["text"], "paired");
        assert_eq!(row["status"], "queued");
        trace.push(json!([
            view["chats"],
            view["account"]["origin"],
            row["id"],
            row["status"]
        ]));
    }
    recipient.finish();
    if !simulated {
        let mut saved = policy.clone();
        saved["remote"] = json!(sender);
        saved["bind"] = json!(bind);
        saved["address"] = Value::Null;
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(config).unwrap()).unwrap(),
            saved
        );
    }
    trace
}

// Each example launches four processes and commits a real profile. Hegel
// counts that disk and process time against its input-generation budget.
#[hegel::test(test_cases = 16, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn setup_agrees_through_refusals_review_replacement_and_handoff(tc: TestCase) {
    let direct = tc.draw(gs::booleans());
    let registered = tc.draw(gs::booleans());
    let faults = tc.draw(
        gs::vecs(gs::integers::<u8>().min_value(1).max_value(7))
            .min_size(2)
            .max_size(12),
    );
    let room = format!("#room-{}", tc.draw(gs::integers::<u16>()));
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let occupied = socket.local_addr().unwrap().to_string();
    let policy = json!({
        "addresses":if direct {vec![&occupied]} else {vec![]},
        "relay":(!direct).then_some("https://127.0.0.1:4433/"),
        "registration_origin":registered.then_some(REGISTRY),
        "chats":[{"kind":"channel","id":room,"name":"غرفة"}]
    });
    assert_eq!(
        exercise(false, &policy, &occupied, &faults),
        exercise(true, &policy, &occupied, &faults)
    );
}
