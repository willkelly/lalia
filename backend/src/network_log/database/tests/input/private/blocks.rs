use super::*;
use direct::Effect;
use lalia_core::roster::direct::{
    blocks::{Blocks, Step},
    outbox::Outbox,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

struct History {
    expect_bad_frames: bool,
    owner: Id,
    packets: Vec<Vec<u8>>,
    graph: Blocks,
    blocked: BTreeSet<Id>,
    pending: BTreeSet<Id>,
    sources: BTreeMap<Id, lalia_core::roster::direct::blocks::sibling::Coverage>,
    outbox: Outbox,
}

impl DirectHistory for History {
    fn dispatch(&self) -> io::Result<impl Iterator<Item = DispatchFact>> {
        Ok(std::iter::empty())
    }

    fn preferences(&self) -> CourierPreferences {
        CourierPreferences::default()
    }

    fn charges(&self) -> impl Iterator<Item = io::Result<direct::Charge>> {
        std::iter::empty()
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
        assert!(
            !self.expect_bad_frames,
            "accepted malformed private operations before peer comparison"
        );
        Ok(BlockHistory {
            legacy_prefix: false,
            blocked: &self.blocked,
            account: Some(AccountBlocks {
                owner: self.owner,
                graph: &self.graph,
                legacy: false,
                baseline: false,
                pending: &self.pending,
                sources: &self.sources,
                fences: Restrictions::None,
            }),
        })
    }
}

#[test]
fn a_concurrent_block_survives_an_unblock_and_projection_damage() -> io::Result<()> {
    let secret = key(4);
    let roster = invite(&founder(&secret), 10);
    let genesis = roster.pin().genesis;
    let owner = roster
        .stable_account(&roster.active(&local()).unwrap().account)
        .unwrap();
    let target = roster
        .stable_account(
            &roster
                .active(&key(11).verifying_key().to_bytes())
                .unwrap()
                .account,
        )
        .unwrap();
    let mut graph = Blocks::new(genesis, owner);
    let sign = |graph: &Blocks, blocked, nonce| {
        let Step::Decision(s) = graph
            .sign(&roster, &local(), &secret, target, blocked, [nonce; 16])
            .unwrap()
        else {
            panic!("small frontier")
        };
        s
    };
    let first = sign(&graph, true, 1);
    let concurrent = sign(&graph, true, 2);
    let mut records = vec![(
        json!({"account_blocks":{"owner":owner}}),
        Effect::Unchanged(graph.root()),
    )];
    let mut append = |graph: &mut Blocks, statement| {
        let change = graph.prepare(statement).unwrap().unwrap();
        records.push((
            json!({"account_block":{"id":change.statement().id()}}),
            Effect::changed(&change),
        ));
        change.commit();
    };
    append(&mut graph, first);
    let lift = sign(&graph, false, 3);
    append(&mut graph, concurrent);
    append(&mut graph, lift);
    assert_eq!(graph.heads(&target).count(), 2);
    assert!(graph.blocked(&target));
    let mut tip = [0; 32];
    let key = Archive::direct(&secret);
    let mut packets = vec![];
    for (record, effect) in records {
        let clear = serde_json::to_vec(&json!({
            "critical":true, "requires":[direct::BLOCKS], "record":record, "block_effect":effect,
        }))?;
        let ciphertext = key.seal_local_frame(genesis, tip, &clear)?;
        tip = direct::next(tip, &ciphertext);
        packets.push([&[direct::PRIVATE], ciphertext.as_slice()].concat());
    }
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    log.replace(&packets)?;
    anchor(src.path(), &secret, genesis, tip)?;
    let archive = Archive::fresh()?;
    let history = History {
        expect_bad_frames: false,
        owner,
        graph,
        packets,
        blocked: BTreeSet::from([target]),
        pending: BTreeSet::new(),
        sources: BTreeMap::new(),
        outbox: Outbox::default(),
    };
    let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
    db.stage_private_frames(&log, &roster, &archive, &secret, history.originals())?;
    let audit = |db: &Candidate| db.audit_direct(&log, &roster, &archive, &secret, &history);
    let stored = |db: &Candidate| -> io::Result<Id> {
        db.db
            .query_row(
                "SELECT account FROM block_member WHERE kind='blocked'",
                [],
                |r| r.get(0),
            )
            .map_err(sql)
    };
    db.stage_direct(&log, &roster, &archive, &secret, &history)?;
    for drift in [
        "UPDATE block_decision SET blocked=0 WHERE blocked=1",
        "DELETE FROM block_parent",
        "DELETE FROM block_head WHERE decision IN (SELECT decision FROM block_decision WHERE blocked=1)",
        "DELETE FROM block_member WHERE kind='blocked'",
        "UPDATE block_policy SET baseline=1",
        "UPDATE block_policy SET mode='except'",
        "UPDATE block_policy SET root=zeroblob(32)",
        "INSERT INTO block_source VALUES(zeroblob(32),1)",
        "INSERT INTO block_member VALUES('fence',zeroblob(32))",
    ] {
        audit(&db)?;
        assert!(db.db.execute(drift, []).unwrap() > 0);
        assert!(audit(&db).is_err(), "{drift}");
        db.stage_direct(&log, &roster, &archive, &secret, &history)?;
        assert_eq!(stored(&db)?, target);
    }
    let before = db.ready()?;
    let mut history = history;
    history.packets.swap(1, 2);
    assert!(
        db.stage_direct(&log, &roster, &archive, &secret, &history)
            .is_err()
    );
    assert_eq!(db.ready()?, before);
    assert_eq!(stored(&db)?, target);
    history.packets.swap(1, 2);
    db.audit_direct(&log, &roster, &archive, &secret, &history)?;
    Ok(())
}

#[test]
fn authenticated_invalid_effects_never_start_a_block_replacement() -> io::Result<()> {
    use lalia_core::roster::{DeviceRequest, direct::blocks::sibling::Coverage};
    let secret = key(4);
    let base = founder(&secret);
    let revision = base.active(&local()).unwrap().account;
    let owner = base.stable_account(&revision).unwrap();
    let sibling = key(21).verifying_key().to_bytes();
    let request = DeviceRequest::new(
        base.pin(),
        revision,
        &Device {
            incarnation: [23; 32],
            endpoint: &key(21),
            signing_key: &key(22),
        },
        crate::hpke::Secret::from_bytes([24; 32]).public(),
    )
    .unwrap();
    let roster = base.pair_device(&key(1), revision, request).unwrap();
    let genesis = roster.pin().genesis;
    let target = [51; 32];
    let graph = Blocks::new(genesis, owner);
    let frame = |record: Value, effect: Effect| {
        json!({
            "critical":true,"requires":[direct::BLOCKS],"record":record,"block_effect":effect
        })
    };
    let unchanged = |record| frame(record, Effect::Unchanged(graph.root()));
    let barrier = unchanged(json!({"account_blocks":{"owner":owner}}));
    let legacy =
        json!({"critical":true,"requires":[],"record":{"block":{"peer":target,"blocked":true}}});
    let decision = |endpoint, key: &SigningKey, blocked, nonce| {
        let Step::Decision(s) = graph
            .sign(&roster, &endpoint, key, target, blocked, [nonce; 16])
            .unwrap()
        else {
            panic!("small frontier")
        };
        s
    };
    let changed = |g: &mut Blocks, s: lalia_core::roster::direct::blocks::Statement, kind: &str| {
        let id = s.id();
        let change = g.prepare(s).unwrap().unwrap();
        let value = frame(json!({(kind):{"id":id}}), Effect::changed(&change));
        change.commit();
        value
    };
    let fresh = || Blocks::new(genesis, owner);
    let mut local_graph = fresh();
    let block = changed(
        &mut local_graph,
        decision(local(), &secret, true, 1),
        "account_block",
    );
    let stale = changed(
        &mut local_graph,
        decision(local(), &secret, false, 2),
        "block_resolve",
    );
    let remote = changed(
        &mut fresh(),
        decision(sibling, &key(22), true, 3),
        "account_block",
    );
    let mut optional = remote.clone();
    optional["critical"] = false.into();
    optional["record"] = json!({"future":{}});
    let unblock = changed(
        &mut fresh(),
        decision(local(), &secret, false, 4),
        "account_block",
    );
    let resolve = changed(
        &mut fresh(),
        decision(local(), &secret, false, 5),
        "block_resolve",
    );
    let view = graph
        .freeze(
            &roster,
            sibling,
            local(),
            &key(22),
            [91; 32],
            Coverage::Partial,
        )
        .unwrap();
    let start =
        unchanged(json!({"block_import":{"grants":view.grants(),"view":hex::encode(view.wire())}}));
    let noop = unchanged(json!({"withdrawn":{"peer":target}}));
    let signup =
        unchanged(json!({"account_blocks":{"owner":owner,"signup":base.history_frontier()}}));
    let mut cases = vec![
        (
            "missing",
            vec![
                barrier.clone(),
                json!({"critical":false,"requires":[],"record":{"future":{}}}),
            ],
        ),
        ("before", vec![noop.clone()]),
        (
            "stale unchanged",
            vec![barrier.clone(), block.clone(), noop.clone()],
        ),
        ("nonlocal", vec![barrier.clone(), remote]),
        ("opaque nonlocal", vec![barrier.clone(), optional]),
        (
            "pending unblock",
            vec![legacy.clone(), barrier.clone(), unblock],
        ),
        (
            "nested",
            vec![barrier.clone(), start.clone(), start.clone()],
        ),
        ("interleaved", vec![barrier.clone(), start.clone(), noop]),
        ("unfinished", vec![barrier.clone(), start]),
        ("unfenced", vec![barrier.clone(), resolve]),
        (
            "stale parents",
            vec![
                barrier.clone(),
                unchanged(json!({"block_recovery":{}})),
                block.clone(),
                stale,
            ],
        ),
        (
            "premature apply",
            vec![barrier.clone(), unchanged(json!({"block_apply":{}}))],
        ),
        ("second barrier", vec![barrier.clone(), barrier.clone()]),
        ("legacy signup", vec![legacy, signup]),
    ];
    for field in ["before", "after", "id"] {
        let mut bad = block.clone();
        if field == "id" {
            bad["record"]["account_block"][field] = json!(target);
        } else {
            bad["block_effect"]["changed"][field] = json!(target);
        }
        cases.push((field, vec![barrier.clone(), bad]));
    }
    let src = private_dir()?;
    let mut log = Log::open(src.path(), local(), roster.controls())?;
    let archive = Archive::fresh()?;
    let frames = Archive::direct(&secret);
    for (label, records) in cases {
        let mut tip = [0; 32];
        let mut packets = vec![];
        for record in records {
            let ciphertext =
                frames.seal_local_frame(genesis, tip, &serde_json::to_vec(&record)?)?;
            tip = direct::next(tip, &ciphertext);
            packets.push([&[direct::PRIVATE], ciphertext.as_slice()].concat());
        }
        log.replace(&packets)?;
        anchor(src.path(), &secret, genesis, tip)?;
        let history = History {
            expect_bad_frames: true,
            owner,
            packets,
            graph: fresh(),
            blocked: BTreeSet::new(),
            pending: BTreeSet::new(),
            sources: BTreeMap::new(),
            outbox: Outbox::default(),
        };
        let (_tmp, mut db) = floor::candidate(&log, &roster, &archive)?;
        db.stage_private_frames(&log, &roster, &archive, &secret, history.originals())?;
        db.db
            .execute("INSERT INTO block_member VALUES('blocked',?)", [target])
            .map_err(sql)?;
        let before = db.ready()?;
        assert_eq!(
            db.stage_direct(&log, &roster, &archive, &secret, &history)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
            "{label}"
        );
        assert_eq!(db.ready()?, before, "{label}");
        assert_eq!(
            db.db
                .query_row(
                    "SELECT account FROM block_member WHERE kind='blocked'",
                    [],
                    |r| r.get::<_, Id>(0)
                )
                .map_err(sql)?,
            target,
            "{label}"
        );
    }
    Ok(())
}
