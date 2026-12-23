//! Comparison reads at the store boundary, including neighbouring sets
//! and audiences. Invalid requests run separately and earn no S cells.
use super::*;
use hegel::generators as gs;
use lalia_proto::seal::{HistorySealBody, sign_history_seal};
use lalia_proto::sync::{Hour, Key, Range};
use lalia_proto::trust::{DmBody, Source, sign_attestation};
use order::{directory, key, measured};

fn save(store: &mut CoreStore, plan: &TxPlan) -> bool {
    store.start_live_measurement().unwrap();
    let result = store.commit_tx_plan(plan).unwrap();
    Measurements::default().record(store.finish_live_measurement().unwrap());
    assert_eq!(result.sync.outcomes, [Outcome::Stored]);
    result.sync.work
}

fn ordered(
    store: &CoreStore,
    a: AudienceId,
    set: Set,
    ranks: &mut [Rank],
    limit: usize,
    trace: &mut Trace,
) {
    ranks.sort();
    let before = directory(store, a, set);
    check_directory(store, a, set, ranks, &[ranks.len()], &[]);
    for (lo, hi) in [
        (None, None),
        (None, Some(ranks[1])),
        (Some(ranks[1]), None),
        (Some(ranks[0]), Some(ranks[1])),
        (Some(ranks[1]), Some(ranks[1])),
    ] {
        let read = check_range(store, a, set, ranks, lo, hi, limit);
        assert_eq!(directory(store, a, set), before);
        read.observe(trace, &before, ranks);
    }
    // Classify the actual full keys of a single descending SQL page.
    let db = store.sync().unwrap();
    let (page, work) = measured(store, || db.keys(a, Range::whole(set), None, K).unwrap());
    assert_eq!(work.rows, u64::try_from(ranks.len()).unwrap());
    let page: Vec<_> = page.into_iter().map(|(key, _)| key).collect();
    assert_eq!(
        page,
        ranks.iter().rev().copied().map(key).collect::<Vec<_>>()
    );
    assert_eq!(directory(store, a, set), before);
    match set {
        Set::Entries => {
            let hours: Vec<_> = page
                .iter()
                .map(|&k| {
                    let Key::Entry(hour, _) = k else {
                        panic!("missing signed hour")
                    };
                    hour.value()
                })
                .collect();
            assert_eq!(
                hours.first(),
                Some(&253_402_300_799_999_i64.div_euclid(3_600_000))
            );
            assert_eq!(hours.last(), Some(&i64::MIN.div_euclid(3_600_000)));
            trace.same("order", "entries", "domainEnds");
            assert!(hours.windows(2).any(|w| w == [0, -1]));
            trace.same("order", "entries", "crossZero");
            assert!(hours.windows(2).any(|w| w[0] == w[1]));
            trace.same("order", "entries", "equalHour");
        }
        Set::Membership | Set::Keys => {
            assert!(page.len() >= 2 && page.iter().all(|k| matches!(k, Key::Id(_))));
            trace.same(
                "order",
                if set == Set::Keys {
                    "control"
                } else {
                    "membership"
                },
                "idOnly",
            );
        }
    }
}

#[test]
fn signed_keys_in_sqlite_order() {
    evidence::histories("sql-order", 100, |tc, trace| {
        let mut store = open(CoreConfig::memory(builtin_features()));
        let [a, other] = [seed_aud(1), seed_aud(2)];
        let (writers, mut shares) = prepare(&mut store, &[a, other], false);
        let nonce = tc.draw(gs::integers::<u64>()).to_be_bytes();
        let mut seed = [0; 32];
        seed[..8].copy_from_slice(&nonce);
        let body = DmBody::group(network(), vec![seed_member(1), seed_member(2)], seed).unwrap();
        let dm = body.id();
        let mut members = Vec::new();
        for signer in [1, 2] {
            let witness = sign_attestation(&seed_sk(signer), dm).unwrap();
            members.push((None, *record_id(&witness).as_bytes()));
            let event = if signer == 1 {
                Event::Introduce {
                    audience: dm,
                    body: body.clone(),
                    attestation: witness,
                    source: Source::Local,
                }
            } else {
                Event::DmControl {
                    audience: dm,
                    envelope: witness,
                }
            };
            let staged = store.sync().unwrap().stage(event).unwrap();
            let generation = store.sync().unwrap().generation().unwrap();
            let work = save(
                &mut store,
                &action(Action::Trust {
                    staged,
                    origin: (signer == 2).then(|| session(dm)),
                    received_ms: 1,
                }),
            );
            if signer == 1 {
                assert!(work);
                shares.fresh(&store, dm, generation);
            } else {
                shares.check(&store);
            }
        }
        let mut stamps = [
            i64::MIN,
            -1,
            0,
            1,
            253_402_300_799_999,
            tc.draw(gs::integers::<i64>().max_value(253_402_300_799_999)),
        ];
        if tc.draw(gs::booleans()) {
            stamps.reverse();
        }
        let mut ranks = Vec::new();
        let mut controls = Vec::new();
        for (i, stamp) in (1..).zip(stamps) {
            let post = Post::new(&writers, a, i, i, stamp);
            save(&mut store, &post.receive(false));
            shares.check(&store);
            ranks.push(post.rank);
            if i <= 2 {
                let envelope = sign_history_seal(
                    &seed_sk(1),
                    &HistorySealBody {
                        network_id: network(),
                        audience_id: a,
                        revoked_device: post.input.device,
                        chunk_index: Some(0),
                        sealed_entries: vec![(post.input.event_id, post.id())],
                    },
                )
                .unwrap();
                controls.push((None, *record_id(&envelope).as_bytes()));
                save(
                    &mut store,
                    &action(Action::Record {
                        audience: a,
                        records: vec![Incoming {
                            envelope,
                            plaintext: None,
                        }],
                        origin: Some(session(a)),
                        received_ms: 1,
                    }),
                );
                shares.check(&store);
            }
        }
        let neighbour = Post::new(&writers, other, 1, 1, -1);
        save(&mut store, &neighbour.receive(false));
        shares.check(&store);
        let limit = usize::from(tc.draw(gs::integers::<u8>().min_value(1).max_value(6)));
        ordered(&store, a, Set::Entries, &mut ranks, limit, trace);
        ordered(&store, a, Set::Keys, &mut controls, limit, trace);
        ordered(&store, dm, Set::Membership, &mut members, limit, trace);
        check_directory(&store, other, Set::Entries, &[neighbour.rank], &[1], &[]);
        check_directory(&store, other, Set::Keys, &[], &[], &[]);
        check_directory(&store, a, Set::Membership, &[], &[], &[]);
        check_directory(&store, dm, Set::Keys, &[], &[], &[]);
        shares.finish(&mut store);
    });
}

#[test]
fn invalid_read_bounds_do_not_advance_or_truncate_a_page() {
    let mut store = open(CoreConfig::memory(builtin_features()));
    let a = seed_aud(1);
    let (writers, shares) = prepare(&mut store, &[a], false);
    let mut ranks = Vec::new();
    for n in 1..=4 {
        let post = Post::new(&writers, a, n, n, -1);
        save(&mut store, &post.receive(false));
        shares.check(&store);
        ranks.push(post.rank);
    }
    ranks.sort();
    let db = store.sync().unwrap();
    let (initial, _) = measured(&store, || db.inclusions(a, 0, K).unwrap());
    assert_eq!(initial.len(), 4);
    for set in [Set::Entries, Set::Membership, Set::Keys] {
        let [below, lo, mid, hi] = std::array::from_fn(|i| {
            let (h, id) = ranks[i];
            key((if set == Set::Entries { h } else { None }, id))
        });
        let range = Range::new(set, Some(lo), Some(hi)).unwrap();
        let wrong = if set == Set::Entries {
            Key::Id(mid.id())
        } else {
            Key::Entry(Hour::MIN, mid.id())
        };
        let (error, _) = measured(&store, || db.neighbours(a, set, wrong).unwrap_err());
        assert_eq!(error.to_string(), "wrong comparison set");
        let (error, _) = measured(&store, || {
            db.keys(a, Range::whole(set), Some(wrong), 1).unwrap_err()
        });
        assert_eq!(error.to_string(), "invalid key page");
        for (cursor, limit) in [
            (None, 0),
            (None, K + 1),
            (Some(mid), usize::MAX),
            (Some(below), K),
            (Some(hi), K),
            (Some(wrong), K),
        ] {
            let (error, _) = measured(&store, || db.keys(a, range, cursor, limit).unwrap_err());
            assert_eq!(error.to_string(), "invalid key page");
        }
        let empty = Range::new(set, Some(mid), Some(mid)).unwrap();
        let (error, _) = measured(&store, || db.keys(a, empty, Some(mid), 1).unwrap_err());
        assert_eq!(error.to_string(), "invalid key page");
        for limit in [1, K - 1, K] {
            let (rest, _) = measured(&store, || db.keys(a, range, Some(mid), limit).unwrap());
            if set == Set::Entries {
                assert_eq!(rest.iter().map(|r| r.0).collect::<Vec<_>>(), [lo]);
            } else {
                assert!(rest.is_empty());
            }
            assert!(
                measured(&store, || db.keys(a, range, Some(lo), limit).unwrap())
                    .0
                    .is_empty()
            );
        }
    }
    for (after, limit) in [(-1, 1), (i64::MIN, K), (0, 0), (1, K + 1), (1, usize::MAX)] {
        let (error, _) = measured(&store, || db.inclusions(a, after, limit).unwrap_err());
        assert_eq!(error.to_string(), "invalid sequence page");
    }
    for limit in [1, K - 1, K] {
        let (page, _) = measured(&store, || {
            db.inclusions(a, initial[0].sequence, limit).unwrap()
        });
        assert_eq!(page, initial[1..1 + limit.min(3)]);
    }
    assert!(
        measured(&store, || db.inclusions(a, i64::MAX, 1).unwrap())
            .0
            .is_empty()
    );
    assert_eq!(
        measured(&store, || db.inclusions(a, 0, K).unwrap()).0,
        initial
    );
    check_directory(&store, a, Set::Entries, &ranks, &[4], &[]);
    shares.finish(&mut store);
}
