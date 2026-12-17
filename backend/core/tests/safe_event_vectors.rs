//! Independent network Safe mode packets from doc/vectors/safe-event.py.
use data_encoding::HEXLOWER;
use lalia_core::{
    Envelope,
    history::{
        Error, Id, PostGrant, SlotState,
        channel::{Channel, Row},
    },
    safe::Wire,
    signed::{self, SigningKey},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../doc/vectors/safe-event.json")).unwrap()
}

fn id(value: &Value) -> Id {
    HEXLOWER
        .decode(value.as_str().unwrap().as_bytes())
        .unwrap()
        .try_into()
        .unwrap()
}

fn grant(pin: &Value) -> PostGrant {
    PostGrant {
        membership: id(&pin["admission"]),
        account: id(&pin["account"]),
        device: id(&pin["device"]),
        signing_key: id(&pin["public_key"]),
    }
}

fn channel(pins: &Value) -> Channel {
    Channel::new(
        id(&pins["network"]),
        id(&pins["conversation"]),
        vec![grant(&pins["author"]), grant(&pins["peer"])],
    )
    .unwrap()
}

fn expand(case: &mut Value) {
    let Some(spec) = case.get("expand") else {
        return;
    };
    let fill = "x".repeat(serde_json::from_value(spec["x_count"].clone()).unwrap());
    let safe = [
        spec["prefix"].as_str().unwrap(),
        &HEXLOWER.encode(fill.as_bytes()),
        spec["suffix"].as_str().unwrap(),
    ]
    .concat();
    let wire = json!({"safe": safe});
    let hash = Sha256::digest(serde_json::to_vec(&wire).unwrap());
    assert_eq!(HEXLOWER.encode(&hash), spec["wire_sha256"]);
    case["wire"] = wire;
    case["post"]["text"] = (fill + case["post"]["text"].as_str().unwrap()).into();
}

fn check_row(name: &str, row: &Row, case: &Value) {
    assert_eq!(row.slot.key.event(), id(&case["event"]), "{name}");
    assert_eq!(row.slot.key.depth(), case["depth"].as_u64(), "{name}");
    assert_eq!(row.clock_skew, case["clock_skew"], "{name}");
    if case["result"] == "unsupported" {
        assert_eq!(row.slot.state, SlotState::Unsupported, "{name}");
        assert!(row.message.is_none(), "{name}");
    } else {
        let post = serde_json::from_value(case["post"].clone()).unwrap();
        assert_eq!(row.slot.state, SlotState::Event, "{name}");
        assert_eq!(row.message, Some((id(&case["device"]), post)), "{name}");
    }
}

#[test]
fn network_events_match_independent_packets_and_projections() {
    let vectors = vectors();
    let pins = &vectors["pins"];
    let cases = &vectors["cases"];
    for (name, spec) in cases.as_object().unwrap() {
        let mut case = spec.clone();
        expand(&mut case);
        let expected = case["result"].as_str().unwrap();
        let wire = serde_json::from_value::<Wire>(case["wire"].clone());
        if expected == "invalid_wrapper" {
            assert!(wire.unwrap_err().is_data(), "{name}");
            continue;
        }
        let wire = wire.unwrap();

        let mut room = channel(pins);
        let now = case["received_ms"]
            .as_i64()
            .unwrap_or_else(|| vectors["received_ms"].as_i64().unwrap());
        if let Some(after) = case["after"].as_array() {
            for prior in after {
                let packet = &cases[prior.as_str().unwrap()]["wire"];
                room.stage(
                    serde_json::from_value(packet.clone()).unwrap(),
                    now,
                    |_, _, _| true,
                )
                .unwrap()
                .install();
            }
        }
        let relay = case["relay"]
            .as_str()
            .map_or(&case["wire"], |key| &cases[key]["wire"]);
        let post: Option<Envelope> = serde_json::from_value(case["post"].clone()).unwrap();
        if let Some(post) = &post
            && case["compose"] != false
        {
            let pin = if case["device"] == pins["peer"]["device"] {
                &pins["peer"]
            } else {
                &pins["author"]
            };
            let key = SigningKey::from_bytes(
                &[serde_json::from_value(pin["seed_byte"].clone()).unwrap(); 32],
            );
            let composed = room.compose(&grant(pin), &key, post);
            if expected == "limit" {
                assert_eq!(
                    composed.unwrap_err(),
                    Error::Record(signed::Error::Limit),
                    "{name}"
                );
            } else {
                assert_eq!(&json!(composed.unwrap()), relay, "{name}");
            }
        }

        if expected == "unauthorized" {
            // Only a missing admission in this scope is eligible for staging.
            let known = room
                .stage_known(&wire, now, |_, _, _| true)
                .map(|a| a.is_some());
            if case["missing_grant"] == true {
                assert_eq!(known, Ok(false), "{name}");
            } else {
                assert_eq!(known, Err(Error::Unauthorized), "{name}");
            }
        }
        let staged = room.stage(wire, now, |_, _, _| true);
        let error = match expected {
            "event" | "unsupported" | "anchor" | "quarantined" => None,
            "unsupported_packet" => Some(Error::Unsupported),
            "invalid_cbor" => Some(Error::Record(signed::Error::InvalidCbor)),
            "invalid_record" => Some(Error::Record(signed::Error::InvalidRecord)),
            "invalid_signers" => Some(Error::Record(signed::Error::InvalidSigners)),
            "invalid_signature" => Some(Error::Record(signed::Error::InvalidSignature)),
            "limit" => Some(Error::Record(signed::Error::Limit)),
            "malformed" => Some(Error::Malformed),
            "unauthorized" => Some(Error::Unauthorized),
            "wrong_commitment" => Some(Error::WrongCommitment),
            _ => panic!("{name}: unknown result {expected}"),
        };
        if error.is_some() {
            assert_eq!(staged.err(), error, "{name}");
            assert!(room.ids().next().is_none(), "{name}");
            continue;
        }
        let admission = staged.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let event = id(&case["event"]);
        assert_eq!(admission.id(), event, "{name}");
        if let Some(sequence) = case["sequence"].as_u64() {
            assert_eq!(admission.sequence(), sequence, "{name}");
        }
        assert_eq!(&json!(admission.wire()), relay, "{name}");
        admission.install();
        assert_eq!(&json!(room.packet(&event).unwrap()), relay, "{name}");
        let rows = room.rows().unwrap();
        assert!(rows.iter().all(|r| !r.late && !r.disputed), "{name}");
        if expected == "anchor" {
            assert!(rows.is_empty());
            assert!(room.needs_packet(&event, now));
            continue;
        }
        if expected == "quarantined" {
            // The signed claim is retained, but the known predecessor
            // disproves its depth. Only the original post may be displayed.
            let prior = &cases[case["after"][0].as_str().unwrap()];
            assert_eq!(rows.len(), 1, "{name}");
            check_row(name, &rows[0], prior);
            continue;
        }
        if let Some(gaps) = case["gaps"].as_array() {
            assert_eq!(rows.len(), gaps.len() + 1, "{name}");
            for (row, gap) in rows.iter().zip(gaps) {
                assert_eq!(row.slot.state, SlotState::Missing, "{name}");
                assert_eq!(row.slot.key.event(), id(&gap["event"]), "{name}");
                assert_eq!(row.slot.key.depth(), gap["depth"].as_u64(), "{name}");
                assert!(row.message.is_none(), "{name}");
            }
        }
        check_row(name, rows.last().unwrap(), &case);
        let expires = case["expires_ms"].as_i64().unwrap();
        assert_eq!(room.next_expiry(), Some(expires), "{name}");
        assert!(!room.expire(expires - 1), "{name}");
        assert!(room.expire(expires), "{name}");
        assert!(room.rows().unwrap().is_empty(), "{name}");
        assert!(!room.needs_packet(&event, expires), "{name}");
        let guard_end = case["guard_expires_ms"].as_i64().unwrap();
        if guard_end > expires {
            assert_eq!(room.next_expiry(), Some(guard_end), "{name}");
            room.expire(guard_end);
        }
        assert_eq!(room.next_expiry(), None, "{name}");
    }
}

#[test]
fn delivery_and_local_display_match_independent_projections() {
    let vectors = vectors();
    let cases = &vectors["cases"];
    let now = vectors["received_ms"].as_i64().unwrap();
    let local = SigningKey::from_bytes(&[3; 32]);
    for (name, spec) in vectors["projections"].as_object().unwrap() {
        let mut room = channel(&vectors["pins"]);
        for packet in spec["receive"].as_array().unwrap() {
            let case = &cases[packet.as_str().unwrap()];
            let wire = serde_json::from_value(case["wire"].clone()).unwrap();
            room.stage(wire, now, |_, _, _| true).unwrap().install();
            if packet == &spec["display"] {
                room.displayed(id(&case["event"]), &local).unwrap();
            }
        }
        let rows = room.rows().unwrap();
        let expected = spec["rows"].as_array().unwrap();
        assert_eq!(rows.len(), expected.len(), "{name}");
        for (row, want) in rows.iter().zip(expected) {
            check_row(name, row, &cases[want["case"].as_str().unwrap()]);
            assert_eq!(row.disputed, want["disputed"], "{name}");
            assert_eq!(row.late, want["late"], "{name}");
        }
    }
}

#[test]
fn detached_fill_and_replay_check_the_original_commitment_and_grant() {
    let vectors = vectors();
    let cases = &vectors["cases"];
    let wire = |name: &str| serde_json::from_value(cases[name]["wire"].clone()).unwrap();
    let event = id(&cases["signed"]["event"]);
    let now = vectors["received_ms"].as_i64().unwrap();
    let author = grant(&vectors["pins"]["author"]);
    let permits = |g: &PostGrant, e: &Id, _| *g == author && *e == event;
    let mut room = channel(&vectors["pins"]);
    room.stage(wire("anchor"), now, permits).unwrap().install();
    let fill = room.stage(wire("padded"), now + 1, permits).unwrap();
    assert!(fill.fills_gap());
    assert_eq!(fill.received_ms(), now);
    fill.install();
    assert_eq!(
        room.stage(wire("signed"), now + 2, |_, _, _| false).err(),
        Some(Error::Unauthorized)
    );
    assert_eq!(
        room.stage(wire("substituted_body"), now + 2, permits).err(),
        Some(Error::WrongCommitment)
    );
    let replay = room.stage(wire("anchor"), now + 2, permits).unwrap();
    assert!(!replay.fresh());
    replay.install();
    assert_eq!(json!(room.packet(&event).unwrap()), cases["signed"]["wire"]);
    assert!(room.expire(cases["signed"]["expires_ms"].as_i64().unwrap()));
    assert_eq!(json!(room.packet(&event).unwrap()), cases["anchor"]["wire"]);
}
