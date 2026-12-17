//! The encrypted journal is append-only. Keep unknown fields and records
//! in their original ciphertext through compaction.
use super::*;

use seal::direct::BLOCKS;
pub(super) use seal::direct::{Frame, wire};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Record {
    Text(Text),
    Delivered(Delivered),
    Displayed(Displayed),
    Block {
        peer: Id,
        blocked: bool,
    },
    AccountBlocks {
        owner: Id,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signup: Option<Vec<Id>>,
    },
    AccountBlock {
        id: Id,
    },
    BlockImport {
        grants: Box<[[Id; 3]; 2]>,
        #[serde(serialize_with = "wire::serialize", deserialize_with = "wire::text")]
        view: Wire,
    },
    BlockKnown(Known),
    BlockImportEnd(Id),
    BlockBaseline(blocks::Baseline),
    BlockRecovery(blocks::Recovery),
    BlockApply(Box<blocks::Apply>),
    BlockResolve {
        id: Id,
    },
    Couriers(seal::direct::Setting),
    Custody(seal::direct::Charge),
    Dispatch(seal::direct::dispatch::Page),
    Deposit(seal::direct::dispatch::Deposit),
    Withdrawn(seal::direct::dispatch::Withdrawn),
}

#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Known(pub Vec<Id>);

impl Drop for Known {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

#[cfg(test)]
pub(super) fn encode(record: &Record) -> io::Result<Vec<u8>> {
    payload(record, None)
}

pub(super) fn payload(record: &Record, effect: Option<blocks::Effect>) -> io::Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Payload<'a> {
        critical: bool,
        requires: &'a [&'a str],
        record: &'a Record,
        #[serde(skip_serializing_if = "Option::is_none")]
        block_effect: Option<blocks::Effect>,
    }
    Ok(serde_json::to_vec(&Payload {
        critical: true,
        requires: if effect.is_some() { &[BLOCKS] } else { &[] },
        record,
        block_effect: effect,
    })?)
}

/// A malformed or required unknown operation fences the lane. Ignoring
/// a block, in particular, would change who can send and receive text.
pub(super) fn decode(
    frame: &Frame,
    skipped: &mut bool,
) -> std::result::Result<Option<Record>, Pause> {
    if frame.kind()?.is_none() {
        *skipped = true;
        return Ok(None);
    }
    let record = Record::deserialize(&frame.record).map_err(|_| Pause::Damaged)?;
    if frame.has_extensions() {
        *skipped = true;
    } else {
        let mut known = serde_json::to_value(&record).map_err(|_| Pause::Damaged)?;
        *skipped |= known != frame.record;
        seal::wipe(&mut known);
    }
    Ok(Some(record))
}

#[test]
fn transcript_payloads_round_trip_legacy_fields_and_respect_requirements() {
    let event = [1u8; 32];
    let endpoint = [2u8; 32];
    for record in [
        json!({"text":{"origin":"local", "revision":event, "device":endpoint,
                       "received":-1, "wire":"0001ff"}}),
        json!({"delivered":{"event":event,"endpoint":endpoint,"recipient":false}}),
        json!({"delivered":{"event":event,"endpoint":endpoint,"recipient":true,"via_courier":true}}),
        json!({"displayed":{"event":event,"peer":endpoint}}),
        json!({"couriers":{"op":"use_couriers","enabled":true}}),
        json!({"custody":{"event":event,"peer":endpoint,"bytes":7}}),
        json!({"dispatch":{"event":event,"courier":endpoint,"expires":u64::MAX,
            "body":"deadbeef","wraps":[{"reader":endpoint,"ticket":event,"data":"02ff"}],"more":true}}),
        json!({"dispatch":{"event":event,"courier":endpoint,"holder_term":event,"expires":9,
            "body":"","wraps":[{"reader":endpoint,"ticket":event,"data":"01"}],"more":false}}),
        json!({"deposit":{"peer":endpoint,"position":17,"ticket":event,"outcome":"declined"}}),
        json!({"withdrawn":{"peer":endpoint}}),
    ] {
        let mut value = json!({"critical":true,"requires":[],"record":record});
        let frame = serde_json::from_value(value.clone()).unwrap();
        let mut skipped = false;
        let decoded = decode(&frame, &mut skipped).unwrap().unwrap();
        assert!(!skipped);
        assert_eq!(
            serde_json::from_slice::<Value>(&encode(&decoded).unwrap()).unwrap(),
            value
        );

        value["requires"] = json!(["future"]);
        let frame = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(
            decode(&frame, &mut skipped),
            Err(Pause::Unsupported)
        ));
        value["critical"] = false.into();
        let frame = serde_json::from_value(value).unwrap();
        assert!(decode(&frame, &mut skipped).unwrap().is_none());
        assert!(skipped);
    }
}
