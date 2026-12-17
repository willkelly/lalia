use std::{
    io::Write,
    process::{Command, Stdio},
};

use hegel::{TestCase, generators as gs};
use lalia::simulator::Simulator;
use serde_json::{Value, json};

const DEMO: &str = "lalia:invite/demo";
const REGISTERED: &str = "lalia:invite/registered";
const EXPIRED: &str = "lalia:invite/expired";
const REGISTRY: &str = "https://registry.invalid";
const BIND: &str = "127.0.0.1:48101";

fn hash(link: &str) -> String {
    blake3::hash(link.as_bytes()).to_string()
}

fn approval(link: &str) -> Value {
    json!({"op":"invite_accept","link_hash":hash(link),"expected_sender":"cd".repeat(32),
        "trusted_origin":(link == REGISTERED).then_some(REGISTRY),"bind":BIND})
}

#[hegel::test]
fn review_is_replaced_only_by_inspection_and_consumed_only_on_success(tc: TestCase) {
    let mut sim = Simulator::setup();
    let mut reviewed = None;
    let mut paired = false;
    let mut registered_origin = false;
    let actions = tc.draw(
        gs::vecs(gs::sampled_from(&[
            "inspect",
            "invalid",
            "malformed",
            "snapshot",
            "create",
            "other",
            "accept",
            "wrong_sender",
            "wrong_origin",
            "no_origin",
            "no_bind",
            "bad_bind",
            "injected",
        ]))
        .min_size(1)
        .max_size(24),
    );
    // Exercise the trust checks and transition even on short traces.
    let live = tc.draw(gs::sampled_from(&[DEMO, REGISTERED]));
    let tail = [
        "inspect",
        "wrong_sender",
        "wrong_origin",
        "no_origin",
        "no_bind",
        "bad_bind",
        "accept",
        "snapshot",
        "accept",
        "create",
    ];
    let count = actions.len();
    for (index, action) in actions.into_iter().chain(tail).enumerate() {
        let link = if index < count {
            tc.draw(gs::sampled_from(&[DEMO, REGISTERED, EXPIRED]))
        } else {
            live
        };
        let before = paired;
        let (mut command, error) = match action {
            "snapshot" => (json!({"op":"snapshot","limit":1}), None),
            "create" => (
                json!({"op":"invite_create","policy":{"addresses":[BIND]}}),
                None,
            ),
            "other" => (
                json!({"op":"online","value":false}),
                (!paired).then_some("invalid_command"),
            ),
            "inspect" | "invalid" | "malformed" => {
                let input = match action {
                    "inspect" => json!(link),
                    "invalid" => json!("lalia:invite/invalid"),
                    _ => Value::Null,
                };
                let error = if paired {
                    Some("already_paired")
                } else {
                    reviewed = (action == "inspect").then_some(link);
                    match action {
                        "inspect" => None,
                        "invalid" => Some("invalid_link"),
                        _ => Some("invalid_command"),
                    }
                };
                (json!({"op":"invite_inspect","link":input}), error)
            }
            _ => {
                let mut cmd = approval(link);
                match action {
                    "wrong_sender" => cmd["expected_sender"] = json!("ab".repeat(32)),
                    "wrong_origin" => {
                        cmd["trusted_origin"] = json!((link != REGISTERED).then_some(REGISTRY))
                    }
                    "no_origin" => {
                        cmd.as_object_mut().unwrap().remove("trusted_origin");
                    }
                    "no_bind" => cmd["bind"] = Value::Null,
                    "bad_bind" => cmd["bind"] = json!("[::ffff:0.0.0.0]:44"),
                    "injected" => cmd["link"] = json!(link),
                    _ => {}
                }
                let error = match action {
                    _ if paired => Some("already_paired"),
                    "no_origin" | "injected" => Some("invalid_command"),
                    _ if reviewed != Some(link) => Some("link_changed"),
                    "wrong_sender" => Some("wrong_sender"),
                    _ if link == EXPIRED => Some("expired"),
                    "wrong_origin" => Some("origin_mismatch"),
                    "no_bind" => Some("bind_required"),
                    "bad_bind" => Some("bind_invalid"),
                    _ => {
                        paired = true;
                        registered_origin = link == REGISTERED;
                        reviewed = None;
                        None
                    }
                };
                (cmd, error)
            }
        };
        command["seq"] = json!(index + 40);
        let view = sim.line(command.to_string().as_bytes());
        assert_eq!(view["seq"], index + 40);
        assert_eq!(view["rev"], index + 1);
        assert_eq!(view["simulated"], true);
        assert_eq!(view["error"], json!(error), "{command}");
        assert_eq!(view["error_kind"], json!(error));
        assert_eq!(view.get("invite_created").is_some(), action == "create");
        if action != "create" {
            assert!(!view.to_string().contains("lalia:invite/"));
        }
        if before {
            assert!(view.get("setup").is_none());
            assert_eq!(view.get("account").is_some(), registered_origin);
            assert_eq!(view["local_endpoint"], "ab".repeat(32));
            assert_eq!(view["remote_endpoint"], "cd".repeat(32));
            assert_eq!(
                view["chats"],
                json!([{"id":"#dev","name":"#dev","kind":"channel"}])
            );
            assert!(view["files"].is_array());
            continue;
        }
        let mut setup = json!({"endpoint":"ab".repeat(32),"reviewed":reviewed.map(hash),
            "state":if paired {"accepted"} else {"unpaired"}});
        if action == "inspect" {
            setup["invite"] = json!({
                "sender":"cd".repeat(32), "link_hash":hash(link), "addresses":["127.0.0.1:48102"],
                "relay":null,"registration_origin":(link == REGISTERED).then_some(REGISTRY),
                "chats":null, "expired":link == EXPIRED,
                "expires":if link == EXPIRED {1_800_000_000} else {1_800_086_400},
            });
        }
        assert_eq!(view["setup"], setup);
        for key in ["account", "watch", "files", "windows"] {
            assert!(view.get(key).is_none());
        }
    }
}

fn run(sim: &mut Simulator, mut command: Value) -> Value {
    command["seq"] = json!(42);
    let view = sim.line(command.to_string().as_bytes());
    assert_eq!(view["seq"], 42);
    view
}

#[hegel::test]
fn simulated_links_round_trip_across_process_state_and_scope_chat(tc: TestCase) {
    let registered = tc.draw(gs::booleans());
    let direct = tc.draw(gs::booleans());
    let origin = registered.then_some(REGISTRY);
    let chat = format!("room:{}", tc.draw(gs::integers::<u16>()));
    let chats = json!([{"id":chat,"name":"غرفة","kind":"channel"}]);
    let create = json!({"op":"invite_create","policy":{
        "addresses":if direct {vec!["[fd00::5]:4532","192.168.1.2:32"]} else {vec![]},
        "relay":"https://relay.invalid/", "registration_origin":origin, "chats":chats
    }});
    let mut creator = Simulator::setup_other();
    let from = run(&mut creator, create);
    let link = from["invite_created"]["link"].as_str().unwrap();
    let self_review = run(&mut creator, json!({"op":"invite_inspect","link":link}));
    assert_eq!(
        self_review["setup"]["invite"]["sender"],
        from["setup"]["endpoint"]
    );
    let mut own = approval(link);
    own["trusted_origin"] = json!(origin);
    own["bind"] = json!(direct.then_some(BIND));
    assert_eq!(run(&mut creator, own)["error_kind"], "wrong_sender");
    let mut to = Simulator::setup();
    let review = run(&mut to, json!({"op":"invite_inspect","link":link}));
    assert_eq!(review["setup"]["invite"]["chats"], chats);
    assert_eq!(
        review["setup"]["invite"]["sender"],
        from["setup"]["endpoint"]
    );
    let mut accept = approval(link);
    accept["trusted_origin"] = json!(origin);
    accept["bind"] = json!((!direct).then_some(BIND));
    assert_eq!(
        run(&mut to, accept.clone())["error_kind"],
        if direct {
            "bind_required"
        } else {
            "bind_not_allowed"
        }
    );
    accept["bind"] = json!(direct.then_some(BIND));
    assert_eq!(run(&mut to, accept)["setup"]["state"], "accepted");
    let view = run(&mut to, json!({"op":"register_begin"}));
    assert_eq!(view["chats"], chats);
    assert_eq!(view["remote_endpoint"], from["setup"]["endpoint"]);
    assert_eq!(view["file_peer"], view["remote_endpoint"]);
    assert_eq!(view["account"]["browser_url"].is_string(), registered);
    assert_eq!(
        view["error_kind"],
        json!((!registered).then_some("registration_unconfigured"))
    );
    assert!(!view.to_string().contains(link));
    let reply = run(&mut to, json!({"op":"invite_create","policy":null}));
    let back = reply["invite_created"]["link"].as_str().unwrap();
    let inspected = run(&mut creator, json!({"op":"invite_inspect","link":back}));
    assert_eq!(
        inspected["setup"]["invite"]["sender"],
        review["setup"]["endpoint"]
    );
    let mut confirm = approval(back);
    confirm["expected_sender"] = review["setup"]["endpoint"].clone();
    confirm["trusted_origin"] = json!(origin);
    confirm["bind"] = json!(direct.then_some("[fd00::5]:4532"));
    assert_eq!(run(&mut creator, confirm)["setup"]["state"], "accepted");
    let other = run(&mut creator, json!({"op":"snapshot"}));
    assert_eq!(other["local_endpoint"], view["remote_endpoint"]);
    assert_eq!(other["remote_endpoint"], view["local_endpoint"]);
    assert_eq!(other["file_peer"], view["local_endpoint"]);
    if registered {
        assert_eq!(other["account"]["endpoint"], other["local_endpoint"]);
    }
    for id in ["#dev", &chat] {
        for command in [
            json!({"op":"submit","chat":id,"text":"hi","id":"post"}),
            json!({"op":"file_offer","chat":id}),
            json!({"op":"watch_offer","chat":id}),
        ] {
            let view = run(&mut to, command.clone());
            assert_eq!(
                view["error"].is_null(),
                id == chat,
                "{command}: {}",
                view["error"]
            );
        }
    }
    let both = run(
        &mut to,
        json!({"op":"file_offer","chat":chat,"sender":view["local_endpoint"]}),
    );
    assert_eq!(both["error"], Value::Null);
    let cards = both["files"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    for card in cards {
        let sender = if card["outgoing"] == true {
            &view["local_endpoint"]
        } else {
            &view["remote_endpoint"]
        };
        assert_eq!(&card["sender"], sender);
        assert!(
            both["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == card["post_id"] && &r["file"]["sender"] == sender)
        );
    }
}

#[test]
fn one_shot_faults_preserve_consent_and_follow_profile_precedence() {
    for (case, expected) in [
        ("no-identity", "no_identity"),
        ("already-paired", "already_paired"),
        ("storage", "storage"),
    ] {
        let mut sim = Simulator::setup();
        let link = format!("lalia:invite/{case}");
        run(&mut sim, json!({"op":"invite_inspect","link":link}));
        let mut first = approval(&link);
        if case != "storage" {
            first["bind"] = Value::Null;
        }
        if case == "no-identity" {
            first["trusted_origin"] = json!(REGISTRY);
        }
        let failed = run(&mut sim, first);
        assert_eq!(failed["error_kind"], expected);
        assert_eq!(failed["setup"]["reviewed"], hash(&link));
        let mut busy = approval(&link);
        busy["bind"] = json!("[::ffff:127.0.0.1]:48102");
        assert_eq!(run(&mut sim, busy)["error_kind"], "bind_unavailable");
        let accepted = run(&mut sim, approval(&link));
        assert_eq!(accepted["setup"]["state"], "accepted");
        assert!(accepted.get("storage_error").is_none());
    }
}

#[test]
fn simulated_failures_preserve_the_real_review_and_storage_rules() {
    let mut sim = Simulator::setup();
    for (case, error) in [
        ("expires-on-accept", "expired"),
        ("no-identity", "no_identity"),
        ("already-paired", "already_paired"),
        ("storage", "storage"),
    ] {
        let link = format!("lalia:invite/{case}");
        let view = run(&mut sim, json!({"op":"invite_inspect","link":link}));
        assert_eq!(view["setup"]["invite"]["expired"], false);
        assert_eq!(run(&mut sim, approval(&link))["error_kind"], error);
    }
    for case in [
        "clock",
        "invalid-signature",
        "invalid-policy",
        "missing-expiry",
        "expiry-too-far",
    ] {
        let view = run(
            &mut sim,
            json!({"op":"invite_inspect","link":format!("lalia:invite/{case}")}),
        );
        assert_eq!(view["error_kind"], case.replace('-', "_"));
        assert_eq!(view["storage_error"], "storage");
        assert!(view["setup"]["reviewed"].is_null());
    }
    let link = "lalia:invite/mixed";
    let view = run(&mut sim, json!({"op":"invite_inspect","link":link}));
    assert_eq!(
        view["setup"]["invite"]["addresses"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let mut busy = approval(link);
    busy["bind"] = json!("127.0.0.1:48102");
    assert_eq!(run(&mut sim, busy)["error_kind"], "bind_unavailable");
    let accepted = run(&mut sim, approval(link));
    assert_eq!(accepted["setup"]["state"], "accepted");
    assert!(accepted.get("storage_error").is_none());
    for op in ["invite_inspect", "invite_accept"] {
        let invalid = sim.line(json!({"op":op,"seq":-1}).to_string().as_bytes());
        assert!(invalid["seq"].is_null());
        assert_eq!(invalid["error"], "invalid seq");
        assert!(invalid.get("error_kind").is_none());
        let refused = sim.line(json!({"op":op,"seq":23}).to_string().as_bytes());
        assert_eq!(refused["seq"], 23);
        assert_eq!(refused["error_kind"], "already_paired");
    }
}

#[test]
fn creation_boundaries_and_correlated_errors() {
    let mut sim = Simulator::setup();
    for (policy, error) in [
        (Value::Null, "policy_required"),
        (
            json!({"addresses":[BIND],"recorder":true}),
            "invalid_command",
        ),
        (
            json!({"addresses":["[::ffff:127.0.0.1]:48101",BIND]}),
            "invalid_policy",
        ),
        (json!({"relay":"http://relay.invalid/"}), "invalid_policy"),
        (json!({"addresses":[BIND],"expires":1800000000}), "expired"),
        (
            json!({"addresses":[BIND],"expires":1802592001}),
            "expiry_too_far",
        ),
    ] {
        let command = json!({"op":"invite_create","seq":42,"policy":policy});
        let view = sim.line(command.to_string().as_bytes());
        assert_eq!(view["error"], error);
        assert_eq!(view["error_kind"], error);
        assert_eq!(view["seq"], 42);
        assert!(view.get("invite_created").is_none());
    }
    let view = sim.line(br#"{"op":"invite_create","seq":4,"policy":{"relay":"https://relay.invalid/","expires":1802592000}}"#);
    assert_eq!(view["invite_created"]["expires"], 1802592000);
    for command in [
        r#"{"op":"invite_create","policy":{"addresses":["127.0.0.1:48101"]}}"#,
        r#"{"op":"invite_inspect","link":"lalia:invite/demo","seq":-1}"#,
    ] {
        let view = sim.line(command.as_bytes());
        assert_eq!(view["seq"], Value::Null);
        assert_eq!(view["error_kind"], "invalid_command");
        assert!(view.get("invite_created").is_none());
    }
}

#[test]
fn cli_handoff_is_ephemeral_and_exports_the_local_route() {
    let dir = tempfile::tempdir().unwrap();
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lalia-core"));
        cmd.current_dir(dir.path()).arg("--setup");
        cmd
    };
    assert!(!cli().arg("state").output().unwrap().status.success());
    assert!(
        !cli()
            .args(["--other", "state"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut accept = approval(REGISTERED);
    accept["seq"] = json!(4);
    let mut child = cli()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for command in [
        json!({"op":"snapshot","seq":1,"limit":1}),
        json!({"op":"invite_create","seq":2,"policy":{"addresses":[BIND],"registration_origin":REGISTRY}}),
        json!({"op":"invite_inspect","seq":3,"link":REGISTERED}),
        accept,
        json!({"op":"submit","seq":5,"id":"m","chat":"#dev","text":"hello"}),
        json!({"op":"invite_create","seq":6,"policy":null}),
        json!({"op":"snapshot","seq":7,"limit":1}),
    ] {
        writeln!(input, "{command}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    let views: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(views.len(), 7);
    for (index, view) in views.iter().enumerate() {
        assert_eq!(view["rev"], index + 1);
        assert_eq!(view["seq"], index + 1);
        assert!(view["error"].is_null());
    }
    assert_eq!(
        views[0],
        json!({"rev":1,"seq":1,"error":null,"simulated":true,"online":false,
        "chats":[],"docs":[],"rows":[],"setup":{"endpoint":"ab".repeat(32),"reviewed":null,"state":"unpaired"}})
    );
    assert_eq!(views[3]["setup"]["state"], "accepted");
    assert!(views[4].get("windows").is_none());
    assert_eq!(views[4]["rows"][0]["status"], "queued");
    assert_eq!(views[1]["invite_created"]["expires"], 1800086400);
    assert!(
        views[1]["invite_created"]["link"]
            .as_str()
            .unwrap()
            .starts_with("lalia:invite/")
    );
    assert_eq!(views[1]["invite_created"], views[5]["invite_created"]);
    assert!(views[6].get("invite_created").is_none());
    assert_eq!(views[6]["windows"]["#dev"]["total"], 1);
}
