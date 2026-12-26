//! Supply equal range responses to this member's walk. Push is obtained
//! only from the public completion of the exact binding being counted.
use super::*;
use lalia_proto::sync::walk::{Effect as Work, Event as Input, Walk};
use lalia_proto::sync::{Ack, Fingerprint, Message, Outcome, Push, RecordBatch, Set};

fn complete(k: &Keeper, t: &Trust, s: Start, scope: SyncScope, witnesses: usize) -> Push {
    let (mut walk, mut work) = Walk::begin(s, k, t).unwrap();
    loop {
        let input = match work {
            Work::Fingerprint(range) => {
                let count = if range.set() == Set::Membership {
                    u64::try_from(witnesses).unwrap()
                } else {
                    0
                };
                Input::Fingerprint(Fingerprint {
                    count,
                    digest: [0; 32],
                })
            }
            Work::Send(msg) => {
                let response = match msg {
                    Message::Select(_, _) => Message::Equal,
                    Message::Scope(local) => {
                        assert_eq!(local, scope);
                        Message::Scope(SyncScope::Full)
                    }
                    Message::Done { complete: true } => Message::Done { complete: true },
                    other => panic!("unexpected outbound {other:?}"),
                };
                assert!(matches!(walk.step(t, Input::Sent).unwrap(), Work::Read));
                Input::Frame(response)
            }
            Work::Complete(c) => {
                assert_eq!(c.scope, scope);
                assert!(c.complete && c.push.ready());
                return c.push;
            }
            other => panic!("unexpected work {other:?}"),
        };
        work = walk.step(t, input).unwrap();
    }
}

pub(super) fn finish(
    tc: &TestCase,
    trace: &mut Trace,
    rd: &mut Trace,
    r: &mut Receiver,
    m: &mut History,
    s: Start,
) {
    let Session {
        peer, audience: a, ..
    } = s.binding.id;
    let key = (peer, a);
    assert_eq!(r.pairs[&key].state(), State::Open(s, Stage::Walking));
    let witnesses = &m.witnesses[&a];
    if pick(tc, &[false, false, false, true]) {
        // Recovery takes authority as an input. Compare two restored
        // snapshots differing only in a damaged left mark; a roster
        // change would also retire the head and mask the scope check.
        let mut controls = r.trust.clone();
        controls.lose_body(a);
        controls
            .restore_dm(
                a,
                m.bodies[&a].clone(),
                witnesses
                    .iter()
                    .map(|&i| sign_attestation(&seed_sk(SEEDS[i]), a).unwrap()),
                [(DEVICES[0], seed_member(1))],
            )
            .unwrap();
        assert_eq!(controls.session(peer, a), SyncScope::Controls);
        complete(
            &r.keeper,
            &controls,
            s,
            SyncScope::Controls,
            witnesses.len(),
        );
        let event = Event::Done(s.binding, SyncScope::Controls, true);
        let facts = Facts {
            keeper: &r.keeper,
            trust: &controls,
            ready: Ok(true),
            cut: 0,
            observed: 0,
        };
        let pair = r.pairs.get_mut(&key).unwrap();
        assert!(pair.step(&facts, event).is_empty());
        assert!(pair.in_sync(&r.keeper, &controls));
        m.walks.get_mut(&key).unwrap().active = Some(Stage::Push {
            scope: SyncScope::Controls,
            complete: true,
        });
        let before = r.lists.recovery(&r.keeper, &controls, &r.pairs);
        assert_eq!(r.trust.session(peer, a), SyncScope::Full);
        assert!(!r.pairs[&key].in_sync(&r.keeper, &r.trust));
        if before == Recovery::Complete
            && m.holders[&peer].current().any(|p| p.audiences.contains(&a))
        {
            assert_eq!(r.recovery(), Recovery::Incomplete);
            trace.observed("R", "recovery", "current", "scopeRise", "incomplete");
        }
        return;
    }
    let mut push = complete(&r.keeper, &r.trust, s, SyncScope::Full, witnesses.len());
    step(
        tc,
        trace,
        rd,
        r,
        m,
        peer,
        Turn::Walk(a, Event::Done(s.binding, SyncScope::Full, true)),
    );
    if r.recovery() != Recovery::Complete
        || !m.holders[&peer].current().any(|p| p.audiences.contains(&a))
    {
        return;
    }
    let signer = pick(tc, &[0, 1]);
    let envelope = sign_attestation(&seed_sk(SEEDS[signer]), a).unwrap();
    let id = record_id(&envelope);
    let mut batch = RecordBatch::default();
    assert!(batch.push(&envelope).unwrap());
    let received = push.receive(&r.trust, batch).unwrap();
    assert!(received.membership);
    assert_eq!(received.batch.records(), std::slice::from_ref(&envelope));
    let change = trust::step_mut(
        &mut r.trust,
        trust::Event::DmControl {
            audience: a,
            envelope,
        },
    )
    .unwrap();
    if m.witnesses.get_mut(&a).unwrap().insert(signer) {
        assert!(
            matches!(change, trust::Change::Dm { audience, record: Some(hash), availability_changed: false, .. } if (audience, hash) == (a, id))
        );
    } else {
        assert_eq!(change, trust::Change::Unchanged);
    }
    assert_eq!(
        r.trust.membership_winner(a, DEVICES[signer], None),
        Some(id)
    );
    r.lists.refresh(&r.keeper, &r.trust, peer).unwrap();
    assert_eq!(
        push.committed(&[Outcome::Stored]).unwrap(),
        Message::Ack(vec![Ack {
            id,
            outcome: Outcome::Stored
        }])
    );
    push.answered();
    assert!(push.ready());
    assert!(r.pairs[&key].current(s.binding));
    assert!(r.pairs[&key].in_sync(&r.keeper, &r.trust));
    assert_eq!(r.recovery(), Recovery::Complete);
    trace.observed("R", "recovery", "current", "ordinaryPush", "current");
}
