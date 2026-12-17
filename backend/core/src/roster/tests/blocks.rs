use super::*;
use direct::blocks::sibling::{Coverage, PAGE};
use direct::blocks::{Blocks, Statement, Step};
use hegel::{TestCase, generators as gs};

fn fixture() -> (Roster, Id, Id) {
    let (_, base) = genesis();
    let roster = base.invite(&key(41), devices(2, &[2, 4])).unwrap();
    let owner = roster.stable_account(&live(&roster, 2).account).unwrap();
    let target = roster.stable_account(&live(&roster, 1).account).unwrap();
    (roster, owner, target)
}

fn signed_by(
    graph: &Blocks,
    roster: &Roster,
    device: u8,
    target: Id,
    block: bool,
    salt: u8,
) -> Statement {
    let Step::Decision(statement) = graph
        .sign(
            roster,
            &endpoint(device),
            &key(40 + device),
            target,
            block,
            [salt; 16],
        )
        .unwrap()
    else {
        panic!("small frontier")
    };
    statement
}

#[test]
fn adoption_binds_the_reader_and_challenge_and_rechecks_both_grants() {
    let (_, base) = genesis();
    let base = base
        .invite(&key(41), pairing::revocation::certified(2))
        .unwrap();
    let roster = pairing::pair(&pairing::pair(&base, 2, 3), 2, 4);
    let owner = roster.stable_account(&live(&roster, 2).account).unwrap();
    let target = roster.stable_account(&live(&roster, 1).account).unwrap();
    let mut graph = Blocks::new(roster.pin().genesis, owner);
    let first = signed_by(&graph, &roster, 3, target, true, 1);
    graph.record(first.clone()).unwrap();
    let challenge = [5; 32];
    let freeze = |roster: &Roster, source, reader| {
        graph.freeze(
            roster,
            endpoint(source),
            endpoint(reader),
            &key(40 + source),
            challenge,
            Coverage::Baseline,
        )
    };
    for (a, b) in [(1, 2), (2, 1), (2, 2)] {
        assert!(freeze(&roster, a, b).is_err());
    }
    let view = freeze(&roster, 2, 4).unwrap();
    let verify = |source, reader, nonce| {
        graph.verify_view(
            &roster,
            endpoint(source),
            endpoint(reader),
            nonce,
            view.wire(),
        )
    };
    for (a, b) in [(2, 3), (3, 4), (4, 2), (1, 4), (2, 1)] {
        assert!(verify(a, b, challenge).is_err());
    }
    assert!(verify(2, 4, [6; 32]).is_err());
    assert_eq!(verify(2, 4, challenge).unwrap().id(), view.id());
    let cut = pairing::revocation::revoke(&roster, 3, 51, &[2, 4], &[]);
    assert!(freeze(&cut, 3, 4).is_err());
    assert!(
        graph
            .receive(&cut, &endpoint(4), &endpoint(3), first.wire())
            .is_err()
    );
    let candidate = |source, reader| {
        freeze(&cut, source, reader)
            .unwrap()
            .candidate()
            .push(&cut, 0, first.id(), first.clone())
            .unwrap()
    };
    let adoption = candidate(2, 4).finish(&cut).unwrap();
    let (coverage, mut statements) = adoption.evidence(&cut).unwrap();
    assert_eq!(coverage, Coverage::Baseline);
    assert_eq!(statements.next().unwrap().wire(), first.wire());
    assert!(statements.next().is_none());
    let changed = pairing::revocation::revoke(&cut, 4, 52, &[2], &[]);
    assert!(view.page(&changed, &graph, 0).is_err());
    let replay = |local| graph.replay_view(&changed, endpoint(local), view.grants(), view.wire());
    assert!(replay(2).is_err());
    assert!(replay(4).unwrap().finish(view.id()).is_err());
    let mut record = replay(4).unwrap();
    record.push(&graph, first.id()).unwrap();
    assert_eq!(record.finish(view.id()), Ok(Coverage::Baseline));
    let mut wrong = replay(4).unwrap();
    wrong.push(&graph, first.id()).unwrap();
    assert!(wrong.finish([9; 32]).is_err());
    let mut forged = view.grants();
    forged[0][1] = [8; 32];
    assert!(
        graph
            .replay_view(&changed, endpoint(4), forged, view.wire())
            .is_err()
    );
    for (source, reader) in [(2, 4), (4, 2)] {
        assert!(candidate(source, reader).finish(&changed).is_err());
        let verified = candidate(source, reader).finish(&cut).unwrap();
        assert!(verified.evidence(&changed).is_err());
    }
}

#[test]
fn frozen_parent_first_pages_exclude_concurrent_edits_and_require_exact_closure() {
    let (roster, owner, target) = fixture();
    let mut graph = Blocks::new(roster.pin().genesis, owner);
    for n in 0..=PAGE {
        let decision = signed_by(
            &graph,
            &roster,
            2,
            target,
            n % 2 == 0,
            n.try_into().unwrap(),
        );
        graph.record(decision).unwrap();
    }
    let view = graph
        .freeze(
            &roster,
            endpoint(2),
            endpoint(4),
            &key(42),
            [8; 32],
            Coverage::Partial,
        )
        .unwrap();
    assert_eq!(
        view.matches(&roster, &graph).unwrap(),
        Some(Coverage::Partial)
    );
    let late = signed_by(&graph, &roster, 2, target, false, 201);
    graph.record(late.clone()).unwrap();
    assert_eq!(view.matches(&roster, &graph).unwrap(), None);
    let first = view.page(&roster, &graph, 0).unwrap();
    let tail = view.page(&roster, &graph, PAGE).unwrap();
    assert_eq!(first.len(), PAGE);
    assert_eq!(tail.len(), 1);
    assert!(view.page(&roster, &graph, PAGE + 1).unwrap().is_empty());
    assert!(view.page(&roster, &graph, usize::MAX).is_err());
    let reader = Blocks::new(roster.pin().genesis, owner);
    let begin = || {
        reader
            .verify_view(&roster, endpoint(2), endpoint(4), [8; 32], view.wire())
            .unwrap()
            .candidate()
    };
    let get = |id: Id| graph.get(&id).unwrap().clone();
    assert!(begin().push(&roster, 0, first[1], get(first[1])).is_err());
    assert!(begin().push(&roster, 1, first[0], get(first[0])).is_err());
    assert!(begin().push(&roster, 0, first[1], get(first[0])).is_err());
    let prefix = || {
        first
            .iter()
            .enumerate()
            .fold(begin(), |candidate, (i, &id)| {
                candidate.push(&roster, i, id, get(id)).unwrap()
            })
    };
    assert!(prefix().finish(&roster).is_err());
    assert!(
        prefix()
            .push(&roster, PAGE, first[0], get(first[0]))
            .is_err()
    );
    let fork = signed_by(&reader, &roster, 2, target, false, 202);
    assert!(
        prefix()
            .push(&roster, PAGE, fork.id(), fork)
            .unwrap()
            .finish(&roster)
            .is_err()
    );
    let adoption = prefix()
        .push(&roster, PAGE, tail[0], get(tail[0]))
        .unwrap()
        .finish(&roster)
        .unwrap();
    let (coverage, evidence) = adoption.evidence(&roster).unwrap();
    assert_eq!(coverage, Coverage::Partial);
    assert!(
        evidence
            .map(Statement::id)
            .eq(first.iter().chain(tail).copied())
    );
}

#[test]
fn an_offline_block_wins_until_seen_by_an_explicit_unblock() {
    let (roster, owner, target) = fixture();
    let new = || Blocks::new(roster.pin().genesis, owner);
    let mut phone = new();
    let mut desktop = new();
    let block = signed_by(&phone, &roster, 2, target, true, 1);
    let stale = signed_by(&desktop, &roster, 4, target, false, 2);
    phone.record(block.clone()).unwrap();
    desktop.record(stale.clone()).unwrap();
    for (here, local, source, decision) in
        [(&mut desktop, 4, 2, &block), (&mut phone, 2, 4, &stale)]
    {
        let received = here
            .receive(
                &roster,
                &endpoint(local),
                &endpoint(source),
                decision.wire(),
            )
            .unwrap();
        assert!(here.record(received).unwrap());
        assert!(here.blocked(&target));
        assert_eq!(here.heads(&target).count(), 2);
    }
    let clear = signed_by(&desktop, &roster, 4, target, false, 3);
    assert_eq!(clear.parents().len(), 2);
    let mut restored = new();
    restored.record(block.clone()).unwrap();
    assert_eq!(restored.record(clear.clone()), Err(Error::MissingParent));
    assert!(restored.blocked(&target));
    restored.record(stale).unwrap();
    restored.record(clear.clone()).unwrap();
    assert!(restored.covers(&target, &[block.id(), clear.id()]));
    assert!(!restored.record(block).unwrap());
    assert!(!restored.blocked(&target));
    // A same-key backup has seen neither of the other device's decisions.
    restored
        .record(signed_by(&new(), &roster, 2, target, true, 4))
        .unwrap();
    assert!(restored.blocked(&target));
}

#[hegel::test(test_cases = 128)]
fn sibling_union_matches_replaying_over_concurrent_local_edits(tc: TestCase) {
    let (roster, owner, target) = fixture();
    let new = || Blocks::new(roster.pin().genesis, owner);
    let mut writer = new();
    let mut reader = new();
    let mut oracle = new();
    let mut inventory = vec![];
    // Common prefix, then independent edits on both devices, including
    // decisions that already supersede the other branch's parents.
    for n in 0..tc.draw(gs::integers::<u8>().min_value(4).max_value(24)) {
        let both = n == 0;
        let local = !both && tc.draw(gs::booleans());
        let account = if both || tc.draw(gs::booleans()) {
            target
        } else {
            [9; 32]
        };
        let decision = signed_by(
            if local { &reader } else { &writer },
            &roster,
            if local { 4 } else { 2 },
            account,
            tc.draw(gs::booleans()),
            n,
        );
        if local || both {
            reader.record(decision.clone()).unwrap();
            oracle.record(decision.clone()).unwrap();
        }
        if !local {
            writer.record(decision.clone()).unwrap();
            inventory.push(decision);
        }
    }
    let source = endpoint(2);
    let destination = endpoint(4);
    let offer = || {
        let view = writer
            .freeze(
                &roster,
                source,
                destination,
                &key(42),
                [3; 32],
                Coverage::Partial,
            )
            .unwrap();
        inventory
            .iter()
            .enumerate()
            .fold(view.candidate(), |pass, (i, s)| {
                pass.push(&roster, i, s.id(), s.clone()).unwrap()
            })
            .finish(&roster)
            .unwrap()
    };
    let before = reader.root();
    assert!(
        offer()
            .stage(&roster, destination, source, &mut reader)
            .is_err()
    );
    let abandoned = offer()
        .stage(&roster, source, destination, &mut reader)
        .unwrap();
    assert_eq!(abandoned.changes().len(), inventory.len() - 1);
    drop(abandoned);
    assert_eq!(reader.root(), before);
    let merge = offer()
        .stage(&roster, source, destination, &mut reader)
        .unwrap();
    let mut policy = BTreeMap::new();
    for ((decision, prior, next), expected) in merge.changes().iter().zip(&inventory[1..]) {
        assert_eq!(decision.id(), expected.id());
        assert_eq!(*prior, oracle.root());
        assert!(oracle.record(expected.clone()).unwrap());
        assert_eq!(*next, oracle.root());
        policy.insert(expected.target(), oracle.blocked(&expected.target()));
    }
    assert_eq!(merge.commit(), policy);
    assert_eq!(reader.root(), oracle.root());
    for account in [target, [9; 32]] {
        assert!(reader.heads(&account).eq(oracle.heads(&account)));
        assert_eq!(reader.blocked(&account), oracle.blocked(&account));
    }
    assert!(
        offer()
            .stage(&roster, source, destination, &mut reader)
            .unwrap()
            .commit()
            .is_empty()
    );
}

#[test]
fn require_current_siblings_and_exact_historical_evidence() {
    let (roster, owner, target) = fixture();
    let graph = Blocks::new(roster.pin().genesis, owner);
    let decision = signed_by(&graph, &roster, 2, target, true, 5);
    let (revision, device) = decision.signer();
    let receive = |roster, local, source, wire: &[u8]| {
        graph.receive(roster, &endpoint(local), &endpoint(source), wire)
    };
    for (local, source) in [(1, 2), (2, 1), (2, 2), (2, 4)] {
        assert!(receive(&roster, local, source, decision.wire()).is_err());
    }
    assert!(
        graph
            .sign(&roster, &endpoint(2), &key(42), owner, true, [1; 16])
            .is_err()
    );
    assert!(
        graph
            .sign(&roster, &endpoint(2), &key(44), target, true, [1; 16])
            .is_err()
    );
    let removed = roster.remove(&key(1), revision, &[]).unwrap();
    assert!(receive(&removed, 4, 2, decision.wire()).is_err());
    assert!(
        graph
            .restore(&removed, revision, device, decision.wire())
            .is_ok()
    );
    let verified = signed::verify(decision.wire(), &[public(&key(42))], &[]).unwrap();
    let sign = |fields: &[Value]| signed::sign("directBlock", fields, &[&key(42)]).unwrap();
    for i in 0..6 {
        let mut fields = verified.fields().unwrap().to_vec();
        fields[i] = Bytes(vec![0; 32]);
        assert!(receive(&roster, 4, 2, &sign(&fields)).is_err());
    }
    for parents in [vec![2, 1], vec![3, 3], vec![0; 129]] {
        let mut fields = verified.fields().unwrap().to_vec();
        fields[9] = Array(parents.into_iter().map(|n| Bytes(vec![n; 32])).collect());
        assert!(receive(&roster, 4, 2, &sign(&fields)).is_err());
    }
    let mut fields = verified.fields().unwrap().to_vec();
    fields[11] = Map(vec![("future".into(), Value::Bool(true))]);
    let extended = sign(&fields);
    assert_eq!(receive(&roster, 4, 2, &extended).unwrap().wire(), extended);
    fields[10] = Array(vec![Text("future".into())]);
    assert!(matches!(
        receive(&roster, 4, 2, &sign(&fields)),
        Err(Error::Unsupported)
    ));
}
