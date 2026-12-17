//! Independent signed policies and plaintext inner packets from doc/vectors/general.py.
use data_encoding::HEXLOWER;
use lalia_core::{
    history::{
        Error, Id, SlotState,
        channel::{Channel, General},
    },
    roster::{self, Account, Device, Directory, Pin},
    safe::Wire,
    signed::{self, SigningKey},
};
use serde_json::{Value, json};

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../doc/vectors/general.json")).unwrap()
}

fn bytes(value: &Value) -> Vec<u8> {
    HEXLOWER.decode(value.as_str().unwrap().as_bytes()).unwrap()
}

fn id(value: &Value) -> Id {
    bytes(value).try_into().unwrap()
}

fn key(pins: &Value, role: &str) -> SigningKey {
    let seed = serde_json::from_value(pins["seeds"][role].clone()).unwrap();
    SigningKey::from_bytes(&[seed; 32])
}

// Supply the detached proof and pin independently of Rust's local issuer.
fn proof(vectors: &Value, name: &str) -> (Pin, Directory) {
    let pins = &vectors["pins"];
    let policy = &vectors["policies"][name];
    let account = &vectors["accounts"][policy["account"].as_str().unwrap()];
    let pin = Pin {
        network: id(&pins["network"]),
        safe_conversation: id(&pins["safe"]),
        initial_key: id(&pins["root"]),
        genesis: id(&policy["genesis"]),
    };
    let directory = serde_json::from_value(json!({
        "initial": {
            "root": pin.initial_key,
            "record": bytes(&account["record"]),
            "devices": [{
                "incarnation": id(&pins["incarnation"]),
                "endpoint": id(&pins["endpoint"]),
                "signing_key": id(&pins["author"]),
                "wire": bytes(&pins["certificate"]),
            }],
        },
        "genesis": bytes(&policy["record"]),
        "changes": [],
    }))
    .unwrap();
    (pin, directory)
}

#[test]
fn signed_names_and_exact_channel_grants_match_independent_proofs() {
    let vectors = vectors();
    let pins = &vectors["pins"];
    let root = key(pins, "root");
    let device = Device {
        incarnation: id(&pins["incarnation"]),
        endpoint: &key(pins, "endpoint"),
        signing_key: &key(pins, "author"),
    };
    let (original, _) = proof(&vectors, "named");
    for (name, policy) in vectors["policies"].as_object().unwrap() {
        let (pin, directory) = proof(&vectors, name);
        let roster = directory.verify(&pin, pin.genesis).unwrap();
        let account = &vectors["accounts"][policy["account"].as_str().unwrap()];
        let grant = roster.active(&id(&pins["endpoint"])).unwrap();
        assert_eq!(grant.membership, pin.genesis, "{name}");
        assert_eq!(grant.account, id(&account["revision"]), "{name}");
        assert_eq!(grant.device, id(&pins["device"]), "{name}");
        assert_eq!(grant.signing_key, id(&pins["author"]), "{name}");
        assert_eq!(
            roster.stable_account(&grant.account),
            Some(id(&pins["stable"])),
            "{name}"
        );
        assert_eq!(
            roster.display_name(&grant.account),
            account["display_name"].as_str(),
            "{name}"
        );
        if name != "named" {
            assert_eq!(
                directory.verify(&original, original.genesis).unwrap_err(),
                roster::Error::WrongPin,
                "{name}"
            );
        }
        // Feature grants alone cannot open an unsupported default channel.
        let features = !policy["conversation"].is_null() && name != "chat_only";
        assert_eq!(roster.general_files(), features, "{name}");
        assert_eq!(roster.general_notes(), features, "{name}");
        assert_eq!(roster.general_calendar(), features, "{name}");
        assert_eq!(roster.general_reactions(), features, "{name}");
        assert_eq!(roster.general_replies(), features, "{name}");
        assert_eq!(roster.general_watch(), features, "{name}");
        assert_eq!(roster.general_folders(), features, "{name}");
        if policy["conversation"].is_null() {
            assert_eq!(roster.general_conversation(), None, "{name}");
            assert!(!roster.permits_general(&grant), "{name}");
            assert_eq!(
                General::open(&roster).err(),
                Some(Error::Unauthorized),
                "{name}"
            );
            continue;
        }
        assert_eq!(
            roster.general_conversation(),
            Some(id(&policy["conversation"])),
            "{name}"
        );
        assert!(roster.permits_general(&grant), "{name}");
        General::open(&roster).unwrap();
        if name == "chat_only" {
            // Older General networks predate the signed feature grants.
            continue;
        }

        // Invalid text may be received as an ignored hint, but not issued.
        if !account["name"].is_null() && !account["name"].is_string() {
            continue;
        }
        let local = Account::certify_named(
            pin.network,
            &root,
            std::slice::from_ref(&device),
            account["name"].as_str(),
        );
        if account["name"] != account["display_name"] {
            assert_eq!(local.unwrap_err(), roster::Error::InvalidProof, "{name}");
            continue;
        }
        let (issued, proof) =
            Directory::genesis(pin.network, pin.safe_conversation, &root, local.unwrap()).unwrap();
        assert_eq!(issued, pin, "{name}");
        assert_eq!(json!(proof), json!(directory), "{name}");
    }
}

#[test]
fn unsigned_edits_to_optional_extensions_fail_authentication() {
    for (section, field) in [("accounts", "account"), ("policies", "genesis")] {
        let mut vectors = vectors();
        vectors[section]["named"]["record"] = vectors["tampered"][field].clone();
        let (pin, directory) = proof(&vectors, "named");
        assert_eq!(
            directory.verify(&pin, pin.genesis).unwrap_err(),
            roster::Error::Record(signed::Error::InvalidSignature),
            "{field}"
        );
    }
}

#[test]
fn inner_packets_match_on_composition_delivery_and_replay() {
    let vectors = vectors();
    let (pin, directory) = proof(&vectors, "named");
    let roster = directory.verify(&pin, pin.genesis).unwrap();
    let pins = &vectors["pins"];
    let grant = roster.active(&id(&pins["endpoint"])).unwrap();
    let author = key(pins, "author");
    let now = vectors["received_ms"].as_i64().unwrap();
    let cases = &vectors["cases"];
    for (name, case) in cases.as_object().unwrap() {
        let packet = bytes(&case["inner"]);
        let mut room = General::open(&roster).unwrap();
        if let Some(prior) = case["after"].as_str() {
            room.restore(&bytes(&cases[prior]["inner"]), now)
                .unwrap()
                .install();
        }
        let error = match case["result"].as_str().unwrap() {
            "event" => None,
            "unsupported_packet" => Some(Error::Unsupported),
            "malformed" => Some(Error::Malformed),
            "unauthorized" => Some(Error::Unauthorized),
            "invalid_signers" => Some(Error::Record(signed::Error::InvalidSigners)),
            "invalid_signature" => Some(Error::Record(signed::Error::InvalidSignature)),
            "wrong_commitment" => Some(Error::WrongCommitment),
            other => panic!("{name}: unknown result {other}"),
        };
        if error.is_some() {
            assert_eq!(room.stage(&roster, &packet, now).err(), error, "{name}");
            assert_eq!(room.restore(&packet, now).err(), error, "{name}");
            assert!(room.rows().unwrap().is_empty(), "{name}");
            continue;
        }
        let post = serde_json::from_value(case["post"].clone()).unwrap();
        let event = id(&case["event"]);
        assert_eq!(
            room.compose(&roster, &grant, &author, &post).unwrap(),
            packet,
            "{name}"
        );
        let staged = room.stage(&roster, &packet, now).unwrap();
        assert!(staged.fresh(), "{name}");
        assert_eq!(staged.id(), event, "{name}");
        assert_eq!(staged.device(), grant.device, "{name}");
        staged.install();
        assert!(
            room.contains(&event) && room.offers(&roster, &event),
            "{name}"
        );
        assert!(!room.restore(&packet, now).unwrap().fresh(), "{name}");
        let rows = room.rows().unwrap();
        let row = rows.last().unwrap();
        assert_eq!(row.slot.state, SlotState::Event, "{name}");
        assert_eq!(row.slot.key.event(), event, "{name}");
        assert_eq!(row.message, Some((grant.device, post)), "{name}");
    }
}

#[test]
fn safe_also_checks_the_signed_kind_and_conversation_after_reframing() {
    let vectors = vectors();
    let (pin, directory) = proof(&vectors, "named");
    let roster = directory.verify(&pin, pin.genesis).unwrap();
    let now = vectors["received_ms"].as_i64().unwrap();
    for (name, case) in vectors["cases"].as_object().unwrap() {
        let Some(result) = case["safe_result"].as_str() else {
            continue;
        };
        let mut safe = Channel::from_roster(&roster).unwrap();
        let wire = Wire::wrap(&bytes(&case["inner"])).unwrap();
        let staged = safe.stage(wire, now, |_, _, _| true);
        match result {
            "event" => {
                let accepted = staged.unwrap();
                assert_eq!(accepted.id(), id(&case["event"]), "{name}");
                accepted.install();
                let rows = safe.rows().unwrap();
                assert_eq!(
                    json!(rows[0].message.as_ref().unwrap().1),
                    case["post"],
                    "{name}"
                );
            }
            "unauthorized" => assert_eq!(staged.err(), Some(Error::Unauthorized), "{name}"),
            other => panic!("{name}: unknown Safe result {other}"),
        }
    }
}
