use super::*;
use crate::voice::{
    Call,
    tests::{account, key, roster},
};
use hegel::{TestCase, generators as gs};
use std::collections::BTreeSet;

mod sessions;

fn endpoint(n: u8) -> Id {
    key(n).verifying_key().to_bytes()
}

fn stable(roster: &Roster, n: u8) -> Id {
    roster
        .stable_account(&roster.active(&endpoint(n)).unwrap().account)
        .unwrap()
}

fn devices() -> Roster {
    with_devices(&[7, 10, 247, 244])
}

fn with_devices(endpoints: &[u8]) -> Roster {
    use crate::roster::{Account, Device, Directory};
    let (pin, dir) = Directory::genesis([1; 32], [2; 32], &key(3), account(3)).unwrap();
    let keys: Vec<_> = endpoints.iter().map(|&n| (n, key(n), key(n + 1))).collect();
    let devices: Vec<_> = keys
        .iter()
        .map(|(n, endpoint, signing_key)| Device {
            incarnation: [n - 1; 32],
            endpoint,
            signing_key,
        })
        .collect();
    let member = Account::certify([1; 32], &key(6), &devices).unwrap();
    dir.verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(5), member)
        .unwrap()
}

const NOW: Duration = Duration::ZERO;

fn start(roster: &Roster, audience: Audience) -> Arc<Evidence> {
    Evidence::start(roster, endpoint(7), &key(8), audience, [41; 32], [42; 32]).unwrap()
}

fn fields(evidence: &Evidence) -> Vec<Value> {
    signed::verify(evidence.wire(), &[endpoint(8)], &[])
        .unwrap()
        .fields()
        .unwrap()
        .to_vec()
}

#[test]
fn direct_invitations_require_the_original_link_current_authority_and_addressed_reader() {
    let roster = roster().invite(&key(5), account(9)).unwrap();
    let recipient = stable(&roster, 4);
    let sender = stable(&roster, 7);
    let target = Audience::Direct { recipient };
    let direct = start(&roster, target);
    let proof = direct.root().unwrap();
    assert_eq!(proof.audience(), target);
    assert_eq!(proof.initiator(), endpoint(7));
    assert_eq!(proof.direct_peer(recipient), Some(sender));
    assert_eq!(proof.direct_peer(sender), Some(recipient));
    assert_eq!(proof.direct_peer(stable(&roster, 10)), None);
    assert_eq!(
        start(&roster, Audience::General)
            .root()
            .unwrap()
            .direct_peer(sender),
        None
    );
    let access = Access {
        call: &Call::default(),
        roster: &roster,
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    let link = |to, from| Link::new([99; 32], endpoint(to), endpoint(from), 1200);
    let live = link(4, 7);
    assert_eq!(proof.caller(access, &live), Some(sender));
    let (pin, dir) =
        crate::roster::Directory::genesis([1; 32], [99; 32], &key(3), account(3)).unwrap();
    let other = dir
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(5), account(6))
        .unwrap();
    assert_ne!(other.pin().genesis, roster.pin().genesis);
    assert_eq!(
        proof.caller(
            Access {
                roster: &other,
                ..access
            },
            &live
        ),
        None
    );
    assert_eq!(proof.caller(access, &link(10, 7)), None);
    assert_eq!(proof.caller(access, &link(4, 10)), None);
    assert_eq!(
        proof.caller(
            Access {
                unrestricted: false,
                ..access
            },
            &live
        ),
        None
    );
    assert_eq!(
        proof.caller(
            Access {
                blocked: &BTreeSet::from([sender]),
                ..access
            },
            &live
        ),
        None
    );
    assert_eq!(
        start(&roster, Audience::General)
            .root()
            .unwrap()
            .caller(access, &live),
        None
    );
    for bad in [sender, [66; 32]] {
        assert!(matches!(
            Evidence::start(
                &roster,
                endpoint(7),
                &key(8),
                Audience::Direct { recipient: bad },
                [1; 32],
                [2; 32]
            ),
            Err(Error::Ineligible)
        ));
    }
    assert!(matches!(
        Evidence::start(&roster, endpoint(7), &key(5), target, [1; 32], [2; 32]),
        Err(Error::Ineligible)
    ));
    let removed = roster
        .remove(&key(3), direct.author().revision, &[])
        .unwrap();
    let historical = Verifier::default()
        .verify(&removed, direct.author(), direct.wire(), &[], NOW)
        .unwrap();
    assert_eq!(historical.id(), direct.id());
    assert_eq!(
        historical.root().unwrap().caller(
            Access {
                roster: &removed,
                ..access
            },
            &live
        ),
        None
    );
    assert!(matches!(
        Evidence::start(&removed, endpoint(7), &key(8), target, [1; 32], [2; 32]),
        Err(Error::Ineligible)
    ));
}

#[test]
fn signed_extensions_survive_and_requirements_stay_inert() {
    let roster = roster();
    let proof = start(&roster, Audience::General);
    let mut fields = fields(&proof);
    fields[8] = Map(vec![("future".into(), Bool(true))]);
    for required in [false, true] {
        if required {
            fields[7] = Array(vec![Text("future".into())]);
        }
        let mut wire = signed::sign(ROOT, &fields, &[&key(8)]).unwrap();
        let verified = Verifier::default()
            .verify(&roster, proof.author(), &wire, &[], NOW)
            .unwrap();
        assert_eq!(verified.wire(), wire);
        assert_ne!(verified.id(), proof.id());
        assert_eq!(verified.root().is_none(), required);
        *wire.last_mut().unwrap() ^= 1;
        assert!(matches!(
            Verifier::default().verify(&roster, proof.author(), &wire, &[], NOW),
            Err(Error::Invalid)
        ));
    }
    let other = start(
        &roster,
        Audience::Direct {
            recipient: stable(&roster, 4),
        },
    );
    let wrong = Evidence::start(
        &roster,
        endpoint(4),
        &key(5),
        Audience::General,
        [1; 32],
        [2; 32],
    )
    .unwrap();
    assert!(matches!(
        Verifier::default().verify(&roster, wrong.author(), other.wire(), &[], NOW),
        Err(Error::Invalid)
    ));
    assert!(matches!(
        Verifier::default().verify(&roster, other.author(), &[0; MAX_RECORD + 1], &[], NOW),
        Err(Error::TooLarge)
    ));
}

#[test]
fn detached_frontiers_survive_concurrent_growth_but_cannot_substitute_a_different_view() {
    let base = roster();
    let mut current = base.clone();
    for n in (9..=195).step_by(3) {
        current = current.invite(&key(5), account(n)).unwrap();
    }
    let inline = start(&current, Audience::General);
    assert!(matches!(&fields(&inline)[6],Array(heads) if heads.len()==64));
    let past = current.invite(&key(5), account(198)).unwrap();
    let detached = start(&past, Audience::General);
    assert_eq!(fields(&detached)[6], bytes(&past.tip()));
    assert!(detached.wire().len() < inline.wire().len());
    let later = past.invite(&key(5), account(201)).unwrap();
    let mut verifier = Verifier::default();
    let mut restore = |roster: &Roster, heads: &[Id]| {
        verifier.verify(roster, detached.author(), detached.wire(), heads, NOW)
    };
    let heads = detached.root().unwrap().frontier();
    assert_eq!(
        restore(&later, &[]).err(),
        Some(Error::NeedFrontier(past.tip()))
    );
    assert_eq!(restore(&base, heads).err(), Some(Error::MissingControls));
    assert_eq!(
        restore(&later, &later.history_frontier()).err(),
        Some(Error::Invalid)
    );
    assert_eq!(restore(&later, heads).unwrap().id(), detached.id());
    assert_eq!(restore(&base, heads).err(), Some(Error::MissingControls));
    assert_eq!(
        restore(&later, &current.history_frontier()).err(),
        Some(Error::Invalid)
    );
    let mut short = fields(&inline);
    short[6] = bytes(&current.tip());
    let signed_short = signed::sign(ROOT, &short, &[&key(8)]).unwrap();
    assert_eq!(
        verifier
            .verify(
                &later,
                inline.author(),
                &signed_short,
                &current.history_frontier(),
                NOW
            )
            .err(),
        Some(Error::Invalid)
    );
    for (view, wrong) in [
        (&current, bytes(&current.tip())),
        (&current, Array(vec![])),
        (&current, Null),
        (&past, Array(heads.iter().map(bytes).collect())),
    ] {
        let mut values = fields(&inline);
        values[6] = wrong;
        let wire = signed::sign(ROOT, &values, &[&key(8)]).unwrap();
        assert_eq!(
            verifier
                .verify(view, inline.author(), &wire, &[], NOW)
                .err(),
            Some(Error::Invalid)
        );
    }
}

#[hegel::test(test_cases = 64)]
fn a_valid_signature_cannot_substitute_a_seat_scope_or_grant(tc: TestCase) {
    let roster = roster();
    let proof = start(
        &roster,
        Audience::Direct {
            recipient: stable(&roster, 4),
        },
    );
    let original = fields(&proof);
    let mut verifier = Verifier::default();
    for field in 0..=12 {
        let mut values = original.clone();
        let byte = tc.draw(gs::integers::<usize>().max_value(31));
        let flip = |value: &mut Value| {
            let Bytes(data) = value else { panic!() };
            data[byte] ^= 1;
        };
        match field {
            0..=1 => flip(&mut values[field]),
            2..=3 => {
                let Array(audience) = &mut values[3] else {
                    panic!()
                };
                flip(&mut audience[field - 1]);
            }
            4 => values[4] = Unsigned(16),
            5..=10 => {
                let Array(seat) = &mut values[5] else {
                    panic!()
                };
                flip(&mut seat[field - 5]);
            }
            11 => {
                let Array(seat) = &mut values[5] else {
                    panic!()
                };
                seat[7] = Unsigned(2);
            }
            _ => values[6] = Array(vec![bytes(&roster.pin().genesis)]),
        }
        let wire = signed::sign(ROOT, &values, &[&key(8)]).unwrap();
        let expected = match field {
            3 | 6 | 12 => Error::Ineligible,
            _ => Error::Invalid,
        };
        assert_eq!(
            verifier
                .verify(
                    &roster,
                    proof.author(),
                    &wire,
                    &[],
                    Duration::from_secs(u64::try_from(field).unwrap() * 15)
                )
                .err(),
            Some(expected),
            "field {field}"
        );
    }
}

#[hegel::test(test_cases = 32)]
fn historical_founder_authority_follows_signed_observations_not_delivery_order(tc: TestCase) {
    let joined = roster();
    let removed = joined
        .remove(&key(3), joined.active(&endpoint(7)).unwrap().account, &[])
        .unwrap();
    let unrelated = joined.invite(&key(5), account(9)).unwrap();
    let union = if tc.draw(gs::booleans()) {
        removed.merge(unrelated.directory()).unwrap()
    } else {
        unrelated.merge(removed.directory()).unwrap()
    };
    let base = start(&joined, Audience::General);
    let mut verifier = Verifier::default();
    let mut now = NOW;
    for observed in tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(3))
            .min_size(4)
            .max_size(12),
    ) {
        // The invitation is always present. Only bit 0 says the signer
        // saw its own removal; the concurrent unrelated branch is bit 1.
        let past = [&joined, &removed, &unrelated, &union][usize::from(observed)];
        let mut values = fields(&base);
        values[6] = Array(past.history_frontier().iter().map(bytes).collect());
        let wire = signed::sign(ROOT, &values, &[&key(8)]).unwrap();
        let result = verifier.verify(&union, base.author(), &wire, &[], now);
        now += Duration::from_secs(15);
        if observed & 1 == 0 {
            assert_eq!(
                result.unwrap().root().unwrap().frontier(),
                past.history_frontier()
            );
        } else {
            assert_eq!(result.err(), Some(Error::Ineligible));
        }
    }
}

#[test]
fn retired_signers_share_one_refilling_budget_before_alternating_history_rebuilds() {
    let first = devices();
    let second = first.invite(&key(5), account(12)).unwrap();
    let removed = second
        .remove(&key(3), first.active(&endpoint(7)).unwrap().account, &[])
        .unwrap();
    let signer = stable(&first, 7);
    assert_eq!(signer, stable(&second, 10));
    let proof = |n: u8| {
        let device = if n.is_multiple_of(2) { 7 } else { 10 };
        let view = if device == 7 { &first } else { &second };
        Evidence::start(
            view,
            endpoint(device),
            &key(device + 1),
            Audience::General,
            [n; 32],
            [n; 32],
        )
        .unwrap()
    };
    let mut verifier = Verifier::default();
    let mut forged = proof(0).wire().to_vec();
    *forged.last_mut().unwrap() ^= 1;
    assert_eq!(
        verifier
            .verify(&removed, proof(0).author(), &forged, &[], NOW)
            .err(),
        Some(Error::Invalid)
    );
    let receive =
        |v: &mut Verifier, p: &Evidence, now| v.verify(&removed, p.author(), p.wire(), &[], now);
    let original = receive(&mut verifier, &proof(0), NOW).unwrap();
    for n in 1..4 {
        receive(&mut verifier, &proof(n), NOW).unwrap();
        receive(&mut verifier, &original, NOW).unwrap();
    }
    let next = proof(4);
    let when = Duration::from_secs(15);
    for t in [NOW, when - Duration::from_nanos(1)] {
        assert_eq!(
            receive(&mut verifier, &next, t).err(),
            Some(Error::Backpressure {
                account: signer,
                resume: when
            })
        );
        assert_eq!(verifier.past.as_ref().unwrap().1.tip(), second.tip());
    }
    let other = Evidence::start(
        &removed,
        endpoint(4),
        &key(5),
        Audience::General,
        [55; 32],
        [56; 32],
    )
    .unwrap();
    receive(&mut verifier, &other, NOW).unwrap();
    for n in 4..20 {
        let now = when * (u32::from(n) - 3);
        receive(&mut verifier, &proof(n), now).unwrap();
        assert!(Arc::ptr_eq(
            &original,
            &receive(&mut verifier, &original, now).unwrap()
        ));
        assert!(matches!(
            receive(&mut verifier, &proof(n + 1), now),
            Err(Error::Backpressure { .. })
        ));
    }
}

#[hegel::test(test_cases = 32)]
fn received_roots_follow_independent_account_credit_ledgers(tc: TestCase) {
    let roster = devices();
    let mut verifier = Verifier::default();
    let mut credit = [60_000u64; 2];
    let mut now = 0;
    let mut accepted = BTreeMap::new();
    for _ in 0..36 {
        let n = tc.draw(gs::integers::<u8>().max_value(23));
        let device = [4, 7, 10][usize::from(n % 3)];
        let account = usize::from(device != 4);
        let elapsed = tc.draw(gs::integers::<u64>().max_value(5000));
        now += elapsed;
        for balance in &mut credit {
            *balance = (*balance + elapsed).min(60_000);
        }
        let root = Evidence::start(
            &roster,
            endpoint(device),
            &key(device + 1),
            Audience::General,
            [n; 32],
            [n; 32],
        )
        .unwrap();
        let actual = verifier.verify(
            &roster,
            root.author(),
            root.wire(),
            &[],
            Duration::from_millis(now),
        );
        if let Some(prior) = accepted.get(&n) {
            assert!(Arc::ptr_eq(prior, &actual.unwrap()));
        } else if credit[account] >= 15_000 {
            credit[account] -= 15_000;
            accepted.insert(n, actual.unwrap());
        } else {
            assert_eq!(
                actual.err(),
                Some(Error::Backpressure {
                    account: stable(&roster, device),
                    resume: Duration::from_millis(now + 15_000 - credit[account])
                })
            );
        }
    }
}
