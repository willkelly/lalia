//! A future writer, shared by the profile and live handoff tests.
use lalia_core::{
    history::Id,
    roster::{FOUNDER_CONTROL_LEVEL, Roster},
    signed::{self, SigningKey, Value::*},
};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub fn future_level() -> u64 {
    u64::from(FOUNDER_CONTROL_LEVEL) + 1
}

pub fn change(dir: &Path, roster: &Roster, critical: bool) -> (Id, Value) {
    at_level(dir, roster, critical, future_level())
}

pub fn at_level(dir: &Path, roster: &Roster, critical: bool, level: u64) -> (Id, Value) {
    let key = |name| fs::read(dir.join(name)).unwrap().try_into().unwrap();
    let root = SigningKey::from_bytes(&key("network.root"));
    let endpoint = iroh::SecretKey::from_bytes(&key("identity")).public();
    let issuer = roster.active(endpoint.as_bytes()).unwrap().account;
    let genesis = roster.pin().genesis;
    let parents = signed::hash("parents", &Array(vec![Bytes(genesis.to_vec())])).unwrap();
    let channel = roster.general_conversation().unwrap();
    let fields = [
        Bytes(roster.network().to_vec()),
        Bytes(parents.to_vec()),
        Bytes(issuer.to_vec()),
        Bytes(channel.to_vec()),
        Text("generalFeature".into()),
        Text("add".into()),
        Bool(critical),
        Text("future".into()),
        Bytes(vec![0xf6]),
        Array(vec![]),
        Map(vec![("introduced".into(), Unsigned(level))]),
    ];
    let wire = signed::sign("netControl", &fields, &[&root]).unwrap();
    let id = signed::verify(&wire, &[roster.pin().initial_key], &[])
        .unwrap()
        .id();
    let change = json!({"id":id, "issuers":[issuer], "parents":[genesis], "wire":wire,
        "action":{"Control":{"conversation":channel,"scope":"generalFeature","effect":"add",
        "critical":critical,"feature":"future","payload":[246]}}});
    (id, change)
}
