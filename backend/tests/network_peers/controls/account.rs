//! An independent writer of a critical account control.
use lalia_core::{
    history::Id,
    roster::Roster,
    signed::{self, SigningKey, Value::*},
};
use serde_json::json;

pub(super) fn change(roster: &Roster, issuer: Id, key: &SigningKey) -> Vec<u8> {
    let parents = roster.history_frontier();
    let digest = signed::hash(
        "parents",
        &Array(parents.iter().map(|id| Bytes(id.to_vec())).collect()),
    )
    .unwrap();
    let fields = [
        Bytes(roster.network().to_vec()),
        Bytes(digest.to_vec()),
        Bytes(issuer.to_vec()),
        Text("replace".into()),
        Bool(true),
        Text("future".into()),
        Bytes(vec![1, 2]),
        Array(vec![]),
        Map(vec![]),
    ];
    let wire = signed::sign("netAccount", &fields, &[key]).unwrap();
    let id = signed::verify(&wire, &[key.verifying_key().to_bytes()], &[])
        .unwrap()
        .id();
    let proof = json!({"Change":{"id":id, "issuers":[issuer], "parents":parents, "wire":wire,
        "action":{"Account":{"effect":"replace","critical":true,"feature":"future","payload":[1,2]}}}});
    serde_json::to_vec(&proof).unwrap()
}
