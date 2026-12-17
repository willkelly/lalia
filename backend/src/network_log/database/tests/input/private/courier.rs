use super::*;
use direct::Charge;
use lalia_core::roster::direct::{inbox::MAX_UNREAD, outbox::Outbox};
use serde_json::json;
use std::collections::BTreeSet;

struct Replay {
    preferences: CourierPreferences,
    packets: Vec<Vec<u8>>,
    blocked: BTreeSet<Id>,
    held: Vec<Charge>,
    outbox: Outbox,
}

impl DirectHistory for Replay {
    fn dispatch(&self) -> io::Result<impl Iterator<Item = DispatchFact>> {
        Ok(std::iter::empty())
    }

    fn originals(&self) -> impl Iterator<Item = &[u8]> {
        self.packets.iter().map(Vec::as_slice)
    }

    fn rows(&self) -> impl Iterator<Item = io::Result<DirectRow<'_>>> {
        std::iter::empty()
    }

    fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    fn blocks(&self) -> io::Result<BlockHistory<'_>> {
        Ok(BlockHistory {
            legacy_prefix: true,
            blocked: &self.blocked,
            account: None,
        })
    }

    fn preferences(&self) -> CourierPreferences {
        self.preferences
    }

    fn charges(&self) -> impl Iterator<Item = io::Result<Charge>> {
        self.held.iter().cloned().map(Ok)
    }
}

#[test]
fn retain_only_current_charges_in_order_and_never_infer_consent() -> io::Result<()> {
    let secret = key(4);
    let roster = founder(&secret);
    let genesis = roster.pin().genesis;
    let peer = [8u8; 32];
    let other = [9u8; 32];
    let block = |blocked| json!({"block":{"peer":peer,"blocked":blocked}});
    let charge = |n: usize| Charge {
        peer,
        event: [u8::try_from(n).unwrap(); 32],
        bytes: n + 1,
    };
    let mut records = vec![
        json!({"couriers":{"op":"use_couriers","enabled":true,"disclosed":true}}),
        json!({"couriers":{"op":"set_courier","bytes":65536}}),
        json!({"couriers":{"op":"use_couriers","enabled":false}}),
        json!({"couriers":{"op":"set_courier","bytes":0}}),
        json!({"block":{"peer":other,"blocked":true}}),
        json!({"custody":Charge { peer:other,..charge(211) }}),
        json!({"block":{"peer":other,"blocked":false}}),
        block(true),
    ];
    for n in 0..=MAX_UNREAD {
        records.push(json!({"custody":charge(n)}));
    }
    // A duplicate with a different charge neither moves the entry nor
    // changes the first amount.
    let mut duplicate = charge(1);
    duplicate.bytes += 1;
    records.push(json!({"custody":duplicate}));
    let mut replay = Replay {
        preferences: CourierPreferences {
            limit: 0,
            enabled: false,
            disclosed: true,
            purge: true,
        },
        packets: vec![],
        blocked: BTreeSet::from([peer]),
        held: (1..=MAX_UNREAD).map(charge).collect(),
        outbox: Outbox::default(),
    };
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let archive = Archive::fresh()?;
    let frames = Archive::direct(&secret);
    let mut tip = [0; 32];
    for record in records {
        let clear = serde_json::to_vec(&json!({"critical":true,"requires":[],"record":record}))?;
        let sealed = frames.seal_local_frame(genesis, tip, &clear)?;
        tip = direct::next(tip, &sealed);
        replay
            .packets
            .push([&[direct::PRIVATE], sealed.as_slice()].concat());
    }
    log.replace(&replay.packets)?;
    anchor(src.path(), &secret, genesis, tip)?;
    let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
    db.stage_private_frames(&log, &roster, &archive, &secret, replay.originals())?;
    db.stage_direct(&log, &roster, &archive, &secret, &replay)?;
    for drift in [
        "UPDATE courier_settings SET enabled=1",
        "UPDATE courier_settings SET disclosed=0",
        "UPDATE courier_settings SET purge=0",
        "UPDATE courier_settings SET budget=65536",
        "UPDATE courier_charge SET bytes=bytes+1",
        "DELETE FROM courier_charge WHERE ordinal=(SELECT min(ordinal) FROM courier_charge)",
    ] {
        assert!(db.db.execute(drift, []).map_err(sql)? > 0);
        assert!(
            db.audit_direct(&log, &roster, &archive, &secret, &replay)
                .is_err(),
            "{drift}"
        );
        db.stage_direct(&log, &roster, &archive, &secret, &replay)?;
    }
    db.audit_direct(&log, &roster, &archive, &secret, &replay)
}
