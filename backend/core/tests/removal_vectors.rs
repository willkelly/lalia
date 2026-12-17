//! Founder and trustee removals from the independent doc/vectors/removal.py proofs.
use std::collections::BTreeSet;

use data_encoding::HEXLOWER;
use ed25519_dalek::Signer;
use lalia_core::{
    history::{
        Error, Id,
        channel::{Channel, General},
    },
    roster::{self, Account, Decision, Directory, Head, Pin, Roster},
    safe::Wire,
    signed::{self, SigningKey},
};
use serde_json::{Value, json};

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../doc/vectors/removal.json")).unwrap()
}

fn bytes(value: &Value) -> Vec<u8> {
    HEXLOWER.decode(value.as_str().unwrap().as_bytes()).unwrap()
}

fn id(value: &Value) -> Id {
    bytes(value).try_into().unwrap()
}

fn account(proof: &Value) -> Account {
    serde_json::from_value(json!({
        "root": id(&proof["root"]),
        "record": bytes(&proof["revision"]["wire"]),
        "devices": [{
            "incarnation": id(&proof["incarnation"]),
            "endpoint": id(&proof["endpoint"]),
            "signing_key": id(&proof["author"]),
            "wire": bytes(&proof["device"]["wire"]),
        }],
    }))
    .unwrap()
}

fn invited(v: &Value, trustees: &[Value]) -> Roster {
    let founder = &v["founder"];
    let pin = Pin {
        network: id(&v["network"]),
        safe_conversation: id(&v["safe"]),
        initial_key: id(&founder["root"]),
        genesis: id(&v["genesis"]["id"]),
    };
    let invitation = |record: &Value, member: &Value| {
        json!({
            "id": id(&record["id"]),
            "issuers": [id(&founder["revision"]["id"])],
            "parents": [pin.genesis],
            "action": {"Invite": {
                "device": id(&founder["device"]["id"]),
                "proof": account(member),
            }},
            "wire": bytes(&record["wire"]),
        })
    };
    let mut changes = vec![invitation(&v["invite"], &v["member"])];
    for trustee in trustees {
        changes.push(invitation(&trustee["invite"], trustee));
        changes.push(json!({
            "id": id(&trustee["trust"]["id"]),
            "issuers": [id(&founder["revision"]["id"])],
            "parents": [id(&trustee["invite"]["id"])],
            "action": {"Trust": id(&trustee["revision"]["id"])},
            "wire": bytes(&trustee["trust"]["wire"]),
        }));
    }
    let directory: Directory = serde_json::from_value(json!({
        "initial": account(founder),
        "genesis": bytes(&v["genesis"]["wire"]),
        "changes": changes,
    }))
    .unwrap();
    directory.verify(&pin, pin.genesis).unwrap()
}

fn heads(v: &Value, tips: &Value) -> Vec<Head> {
    tips.as_array()
        .unwrap()
        .iter()
        .map(|name| {
            let post = &v["posts"][name.as_str().unwrap()];
            Head {
                device: id(&v["member"]["device"]["id"]),
                sequence: post["sequence"].as_u64().unwrap(),
                event: id(&post["event"]),
                header: Wire::wrap(&bytes(&post["header"])).unwrap(),
            }
        })
        .collect()
}

fn removal(v: &Value, case: &Value, issuers: &[Id], parents: &[Id], lists: &Value) -> Value {
    json!({"Change": {
        "id": id(&case["id"]),
        "issuers": issuers,
        "parents": parents,
        "action": {"Remove": {
            "account": id(&v["member"]["revision"]["id"]),
            "heads": lists,
        }},
        "wire": bytes(&case["wire"]),
    }})
}

fn founder_cut(v: &Value, case: &Value) -> Value {
    let lists = case
        .get("heads")
        .cloned()
        .unwrap_or_else(|| json!([heads(v, &case["tips"])]));
    removal(
        v,
        case,
        &[id(&v["founder"]["revision"]["id"])],
        &[id(&v["invite"]["id"])],
        &lists,
    )
}

fn saved_directory(before: &Roster, proof: &Value) -> serde_json::Result<Directory> {
    let mut saved = json!(before.directory());
    saved["changes"]
        .as_array_mut()
        .unwrap()
        .push(proof["Change"].clone());
    serde_json::from_value(saved)
}

fn accept(before: &Roster, proof: &Value, endpoint: &Id) -> Roster {
    let after = before.append(&serde_json::to_vec(proof).unwrap()).unwrap();
    let reopened = saved_directory(before, proof)
        .unwrap()
        .verify(&before.pin(), after.tip())
        .unwrap();
    let control = serde_json::from_value::<Id>(proof["Change"]["id"].clone()).unwrap();
    for roster in [&after, &reopened] {
        assert!(roster.active(endpoint).is_none());
        assert_eq!(
            roster.removal_notice(endpoint).unwrap().last(),
            Some(&control)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&roster.control(&control).unwrap()).unwrap(),
            *proof
        );
    }
    after
}

fn reject(before: &Roster, name: &str, proof: &Value, expected: roster::Error) {
    let appended = before.append(&serde_json::to_vec(proof).unwrap());
    assert_eq!(appended.unwrap_err(), expected, "append {name}");
    let directory = saved_directory(before, proof);
    if name == "founder_reference" {
        assert!(
            directory.is_err(),
            "no earlier witness to resolve on replay"
        );
        return;
    }
    let pin = before.pin();
    assert_eq!(
        directory.unwrap().verify(&pin, pin.genesis).unwrap_err(),
        expected,
        "replay {name}"
    );
}

fn receive_safe(safe: &mut Channel, roster: &Roster, post: &Value, now: i64) {
    let wire = Wire::wrap(&bytes(&post["inner"])).unwrap();
    let staged = safe
        .stage_roster(roster, &wire, now, false)
        .unwrap()
        .unwrap();
    assert_eq!(staged.id(), id(&post["event"]));
    staged.install();
}

fn receive_general(general: &mut General, roster: &Roster, post: &Value, now: i64) {
    let staged = general.stage(roster, &bytes(&post["inner"]), now).unwrap();
    assert_eq!(staged.id(), id(&post["event"]));
    staged.install();
}

#[test]
fn local_invitation_and_founder_cut_match_the_signed_proofs() {
    let v = vectors();
    let roster = invited(&v, &[]);
    let member = &v["member"];
    let grant = roster.active(&id(&member["endpoint"])).unwrap();
    assert_eq!(grant.account, id(&member["revision"]["id"]));
    assert_eq!(grant.membership, id(&v["invite"]["id"]));
    assert_eq!(grant.device, id(&member["device"]["id"]));
    assert_eq!(
        roster.stable_account(&grant.account),
        Some(id(&member["stable"]))
    );
    assert_eq!(roster.general_conversation(), Some(id(&v["general"])));

    let root = SigningKey::from_bytes(&id(&v["root_seed"]));
    let inviter = SigningKey::from_bytes(&id(&v["inviter_seed"]));
    let (pin, genesis) = Directory::genesis(
        roster.network(),
        roster.safe_conversation(),
        &root,
        account(&v["founder"]),
    )
    .unwrap();
    let issued = genesis
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&inviter, account(member))
        .unwrap();
    assert_eq!(json!(issued.directory()), json!(roster.directory()));

    let now = v["received_ms"].as_i64().unwrap();
    let posts = &v["posts"];
    let mut safe = Channel::from_roster(&roster).unwrap();
    let mut general = General::open(&roster).unwrap();
    for name in ["s1", "s2b", "s2a"] {
        receive_safe(&mut safe, &roster, &posts[name], now);
    }
    for name in ["g4", "g1"] {
        receive_general(&mut general, &roster, &posts[name], now);
    }
    let (heads, _) = roster
        .removal_heads(grant.account, &[&safe, general.history()], None)
        .unwrap();
    let removed = roster.remove(&root, grant.account, &heads).unwrap();
    let control = removed.control(&id(&v["cut"]["id"])).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&control).unwrap(),
        founder_cut(&v, &v["cut"])
    );
}

#[test]
fn three_trustees_sign_individual_lists_and_commit_to_all_three_in_root_order() {
    use signed::Value::{Array, Bytes, Text};

    let v = vectors();
    let q = &v["quorum"];
    let trustees = q["trustees"].as_array().unwrap();
    let before = invited(&v, trustees);
    let target = id(&v["member"]["revision"]["id"]);
    let issuers: Vec<_> = q["issuers"].as_array().unwrap().iter().map(id).collect();
    let parents: Vec<_> = q["parents"].as_array().unwrap().iter().map(id).collect();
    let proposal = before
        .propose(
            issuers.as_slice().try_into().unwrap(),
            Decision::Remove(target),
        )
        .unwrap();
    assert_eq!(proposal.parents, parents);
    let reviewed = before.review(&proposal).unwrap();
    assert_eq!(reviewed, id(&q["proposal_id"]));

    let cut = &q["cut"];
    let mut votes = vec![];
    let mut signatures = vec![];
    for (i, trustee) in trustees.iter().enumerate() {
        let key = SigningKey::from_bytes(&id(&trustee["root_seed"]));
        let vote = before
            .contribute(&key, &proposal, reviewed, heads(&v, &cut["tips"][i]))
            .unwrap();
        assert_eq!(
            before.check_contribution(&proposal, &vote).unwrap(),
            id(&trustee["revision"]["id"])
        );
        votes.push(vote);

        // Pin the exact ID each trustee signed, including the single
        // empty byte string that differs from the proposal's empty array.
        let message = signed::encode(&Array(vec![
            Text("lalia/history/trustee-approval".into()),
            Bytes(bytes(&q["approval_ids"][i])),
        ]))
        .unwrap();
        signatures.push(Bytes(key.sign(&message).to_bytes().to_vec()));
    }
    assert_eq!(q["tag"], "lalia/history/device-quorum");
    assert_eq!(
        signed::decode(&bytes(&cut["wire"])).unwrap(),
        Array(vec![
            Text(q["tag"].as_str().unwrap().into()),
            Array(signatures)
        ])
    );

    let proof = |case: &Value| {
        let lists = case.get("heads").unwrap_or(&cut["heads"]);
        removal(&v, case, &issuers, &parents, lists)
    };
    votes.reverse();
    let combined = before.combine(&proposal, &votes).unwrap();
    let control = combined.control(&id(&cut["id"])).unwrap();
    let actual: Value = serde_json::from_slice(&control).unwrap();
    assert_eq!(actual, proof(cut));
    let after = accept(&before, &proof(cut), &id(&v["member"]["endpoint"]));
    assert_eq!(after.tip(), combined.tip());

    for (name, case) in q["reject"].as_object().unwrap() {
        let expected = match name.as_str() {
            "wrong_tag" | "wrong_id" | "different_header" => roster::Error::InvalidProof,
            "swapped_lists" | "signed_final_id" => {
                roster::Error::Record(signed::Error::InvalidSignature)
            }
            _ => panic!("unknown rejection case {name}"),
        };
        reject(&before, name, &proof(case), expected);
    }
}

#[test]
fn received_cut_recovers_only_exact_runs_one_signed_link_at_a_time() {
    let v = vectors();
    let before = invited(&v, &[]);
    let endpoint = id(&v["member"]["endpoint"]);
    let after = accept(&before, &founder_cut(&v, &v["cut"]), &endpoint);
    assert_eq!(
        after.removal_notice(&endpoint).unwrap(),
        [id(&v["invite"]["id"]), id(&v["cut"]["id"])]
    );
    let posts = &v["posts"];
    let now = v["received_ms"].as_i64().unwrap();
    let event = |name: &str| id(&posts[name]["event"]);
    let mut safe = Channel::from_roster(&after).unwrap();
    let mut general = General::open(&after).unwrap();
    let missing = |channel: &Channel| {
        channel
            .missing_witnesses_at(&after, now)
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(missing(&safe), ["s1", "s2a", "s2b"].map(event).into());
    assert_eq!(
        missing(general.history()),
        ["g1", "g3", "g4"].map(event).into()
    );

    // Both unseen siblings were valid before removal, including General
    // sequence 2, where the founder witnessed two *Safe* siblings.
    let unseen = Wire::wrap(&bytes(&posts["s2_unseen"]["inner"])).unwrap();
    receive_safe(
        &mut Channel::from_roster(&before).unwrap(),
        &before,
        &posts["s2_unseen"],
        now,
    );
    receive_general(
        &mut General::open(&before).unwrap(),
        &before,
        &posts["g2_unseen"],
        now,
    );
    assert_eq!(
        safe.stage_roster(&after, &unseen, now, false).err(),
        Some(Error::Unauthorized)
    );
    for name in ["s1", "s2a", "s2b"] {
        receive_safe(&mut safe, &after, &posts[name], now);
    }
    assert!(missing(&safe).is_empty());

    // g1 is independently witnessed. g2 is not authorized by either the
    // lower tip or the higher one until the exact g3 header connects it.
    for name in ["g1", "g4"] {
        receive_general(&mut general, &after, &posts[name], now);
    }
    assert_eq!(
        general
            .stage(&after, &bytes(&posts["g2"]["inner"]), now)
            .err(),
        Some(Error::Unauthorized)
    );
    receive_general(&mut general, &after, &posts["g3"], now);
    assert_eq!(missing(general.history()), [event("g2")].into());
    assert_eq!(
        general
            .history()
            .missing_witnesses_at(&after, i64::MAX)
            .next(),
        Some(event("g2"))
    );
    assert_eq!(
        general
            .stage(&after, &bytes(&posts["g2_unseen"]["inner"]), now)
            .err(),
        Some(Error::Unauthorized)
    );
    receive_general(&mut general, &after, &posts["g2"], now);
    assert!(missing(general.history()).is_empty());
}

#[test]
fn receive_rejects_numeric_cuts_mixed_admissions_and_changed_commitments() {
    let v = vectors();
    let roster = invited(&v, &[]);
    for (name, case) in v["reject"].as_object().unwrap() {
        let expected = match name.as_str() {
            "numeric" => {
                // Supply even the exact detached header and event ID. The
                // founder's authentic old signature never committed to it.
                let wire = bytes(&case["wire"]);
                let legacy = ["channel-roles", "device-cutoffs", "network-trust"];
                let record = signed::verify(&wire, &[roster.pin().initial_key], &legacy).unwrap();
                assert_eq!(record.id(), id(&case["id"]));
                assert_eq!(record.kind(), "netRemove");
                let mut pair = bytes(&v["member"]["device"]["id"]);
                pair.extend(2u64.to_be_bytes());
                assert_eq!(
                    record.fields().unwrap()[5],
                    signed::Value::Array(vec![signed::Value::Bytes(pair)])
                );
                roster::Error::Unsupported
            }
            "wrong_admission" => roster::Error::Unauthorized,
            "wrong_parents_root" | "substituted_tip" | "founder_reference" => {
                roster::Error::InvalidProof
            }
            "altered_event" => roster::Error::Record(signed::Error::InvalidSignature),
            _ => panic!("unknown rejection case {name}"),
        };
        reject(&roster, name, &founder_cut(&v, case), expected);
    }

    // The signed triples are intact, but the detached header authenticates
    // a different sibling at the very same position.
    let mut proof = founder_cut(&v, &v["cut"]);
    let tips = proof["Change"]["action"]["Remove"]["heads"][0]
        .as_array_mut()
        .unwrap();
    let tip = tips.iter_mut().find(|tip| tip["sequence"] == 2).unwrap();
    tip["header"]["safe"] = v["posts"]["s2_unseen"]["header"].clone();
    reject(&roster, "wrong_header", &proof, roster::Error::InvalidProof);
}
