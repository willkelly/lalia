//! Keep a contact across signed head changes, DM commits and rollbacks.
//! A third person can leave, and leave again, while both endpoints have Full.
use super::*;
use lalia_proto::roster::{RosterEffect, RosterIgnoreReason};

fn report(e: &mut Endpoint, h: Handle, number: u64, head: Head) {
    assert!(e.keeper.report(
        h,
        &Frame::Presence {
            start: START,
            number,
            devices: BTreeSet::new(),
            version: head.version,
            body_hash: head.hash,
        }
    ));
}

fn agreement(e: &Endpoint, reported: Head) -> &'static str {
    let snapshot = e.keeper.snapshot(e.peer, 0).unwrap();
    assert_eq!(snapshot.start, Some(START));
    assert_eq!(snapshot.links.len(), e.links.len());
    let agreed = e.keeper.routes()[&e.peer];
    assert_eq!(agreed, e.head == reported);
    for &h in &e.links {
        assert_eq!(snapshot.links[&h], (reported.version, reported.hash));
        assert_eq!(e.keeper.agreed(h), agreed);
        assert_eq!(e.keeper.offer_roster(h), e.head.version > reported.version);
    }
    assert_eq!(Head::current(&e.trust), Some(e.head));
    if agreed { "agreed" } else { "different" }
}

fn apply(t: &mut Trust, env: SignedEnvelope, head: Head) {
    let trust::Change::Roster { effects, .. } =
        trust::step_mut(t, trust::Event::Roster(env)).unwrap()
    else {
        unreachable!()
    };
    assert!(effects.iter().any(
        |out| matches!(out, RosterEffect::Applied { version, .. } if *version == head.version)
    ));
    assert_eq!(Head::current(t), Some(head));
}

#[derive(Clone, Copy)]
enum Update {
    Report,
    Publish,
    Rollback,
    Repeat,
    Older,
    Introduce,
}

fn heads(tc: &TestCase, trace: &mut Trace) {
    use Update::*;
    let mut e = Endpoint::new(tc.draw(gs::booleans()), &group(0), true);
    let mut reported = if tc.draw(gs::booleans()) {
        INITIAL.0
    } else {
        roster(2, &DEVICES[2..]).0
    };
    for _ in 0..pick(tc, &[1, 2]) {
        e.links
            .push(hello(&mut e.keeper, e.peer, START, reported, &[]));
    }
    let mut current = INITIAL.1.clone();
    let turns = tc.draw(gs::integers::<u32>().min_value(9).max_value(18));
    for n in 1..=turns {
        let h = pick(tc, &e.links);
        let before = agreement(&e, reported);
        let mut choices = vec![Report, Publish];
        if e.head == reported {
            choices.extend([Introduce, Repeat]);
        } else {
            if e.head.version > 1 {
                choices.push(Older);
            }
            if e.head.version < reported.version {
                choices.push(Rollback);
            }
        }
        let previous = e.keeper.presence().unwrap();
        let event = match pick(tc, &choices) {
            Report => {
                reported = roster(reported.version.max(e.head.version) + 1, &DEVICES[2..]).0;
                report(&mut e, h, u64::from(n), reported);
                (before == "different").then_some("claimOnly")
            }
            Publish if e.head.version >= reported.version => {
                let (head, env) = roster(e.head.version + 1, &DEVICES[2..]);
                apply(&mut e.trust, env.clone(), head);
                current = env;
                e.head = head;
                assert!(e.keeper.configure(e.trust.roster(), |_| true).is_empty());
                (before == "agreed").then_some("newHead")
            }
            action @ (Publish | Rollback) => {
                let (head, env) = roster(reported.version, &DEVICES[2..]);
                assert_eq!(head, reported);
                let mut staged = e.trust.clone();
                apply(&mut staged, env.clone(), head);
                assert_eq!(agreement(&e, reported), "different");
                // At the reducer boundary a failed commit discards the
                // verified stage. Reconcile with the published state only.
                let published = matches!(action, Publish);
                if published {
                    e.trust = staged;
                    current = env;
                    e.head = head;
                } else {
                    drop(staged);
                }
                assert!(e.keeper.configure(e.trust.roster(), |_| true).is_empty());
                Some(if published {
                    "verifiedAgreement"
                } else {
                    "rollback"
                })
            }
            action @ (Repeat | Older) => {
                let repeat = matches!(action, Repeat);
                let (head, env) = if repeat {
                    (e.head, current.clone())
                } else {
                    INITIAL.clone()
                };
                let old = e.trust.clone();
                let trust::Change::Roster { effects, .. } =
                    trust::step_mut(&mut e.trust, trust::Event::Roster(env)).unwrap()
                else {
                    unreachable!()
                };
                assert_eq!(
                    effects,
                    [RosterEffect::Ignored(
                        RosterIgnoreReason::OlderOrEqualVersion {
                            current: e.head.version,
                            incoming: head.version,
                        }
                    )]
                );
                assert_eq!(e.trust, old);
                assert!(e.keeper.configure(e.trust.roster(), |_| true).is_empty());
                Some(if repeat { "duplicate" } else { "olderRoster" })
            }
            Introduce => {
                let body = group(n);
                let input = introduction(&body, usize::from(e.low), e.peer);
                assert!(matches!(trust::step_mut(&mut e.trust, input).unwrap(),
                    trust::Change::Dm { audience, availability_changed: true, .. } if audience == body.id()));
                assert!(e.trust.witness(body.id()).is_some());
                Some("dmOnly")
            }
        };
        let after = agreement(&e, reported);
        if let Some(event) = event {
            if before == after {
                assert_eq!(e.keeper.presence().unwrap(), previous);
            }
            trace.observed("R", "agreement", before, event, after);
        }
    }
}

// Device 3 can speak for member 2 on another device. Its signed left
// stops applying when the roster removes that association.
fn membership_head(version: u64, sibling: bool) -> (Head, SignedEnvelope) {
    let env = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(SEEDS[0], 1, true)
        .member(2, Role::Member, true)
        .device(SEEDS[1], 2, true)
        .member(3, Role::Member, true)
        .device(SEEDS[2], 3, true)
        .device(SEEDS[3], if sibling { 2 } else { 3 }, true)
        .sign();
    (
        Head {
            version,
            hash: *blake3::hash(&env.payload).as_bytes(),
        },
        env,
    )
}

fn left(audience: AudienceId, sibling: bool, unknown: u64) -> SignedEnvelope {
    let (signer, person) = if sibling { (3, 2) } else { (2, 3) };
    common::signed_left(SEEDS[signer], audience, person, Some(unknown))
}

#[derive(Clone, Copy)]
enum Change {
    Control,
    Depart,
    Reassign,
    Damage,
    Restore,
    Agree,
    Pair(Event),
}

fn scope(e: &Endpoint, binding: Binding) -> &'static str {
    if !e.pair.current(binding) {
        return "cancelled";
    }
    let State::Open(_, Stage::Push { scope, .. }) = e.pair.state() else {
        panic!("continuing session lost its negotiated scope")
    };
    assert_eq!(scope, e.trust.session(e.peer, e.audience));
    match scope {
        SyncScope::Full => "full",
        SyncScope::Controls => "controls",
        SyncScope::None => panic!("unpermitted session"),
    }
}

pub(super) fn history(tc: &TestCase, trace: &mut Trace) {
    use Change::*;
    heads(tc, trace);
    let body = DmBody::group(
        network(),
        vec![seed_member(1), seed_member(2), seed_member(3)],
        [tc.draw(gs::integers::<u8>()); 32],
    )
    .unwrap();
    let mut e = Endpoint::new(tc.draw(gs::booleans()), &body, true);
    let (head, env) = membership_head(2, true);
    apply(&mut e.trust, env, head);
    e.head = head;
    assert!(e.keeper.configure(e.trust.roster(), |_| true).is_empty());
    let link = hello(&mut e.keeper, e.peer, START, head, &[]);
    e.links.push(link);
    let a = body.id();
    let mut sibling = true;
    let mut reported = head;
    let turns = tc.draw(gs::integers::<u32>().min_value(22).max_value(42));
    for n in 1..=turns {
        let before = view(&e.pair);
        // Walking has no negotiated scope yet. Observe only a continuing
        // push and track that binding even if L opens in the same step.
        let old = match before.state {
            State::Open(s, Stage::Push { .. }) => Some((s.binding, scope(&e, s.binding))),
            _ => None,
        };
        let needed = e.trust.session(e.peer, a);
        let mut choices = vec![Pair(Event::Committed)];
        if needed == SyncScope::None {
            choices.extend([Restore; 3]);
        } else if !e.keeper.agreed(link) {
            choices.extend([Agree; 3]);
        } else {
            choices.extend([Control; 3]);
            choices.push(Damage);
            choices.push(Pair(Event::Trigger));
            if sibling && needed == SyncScope::Full {
                choices.extend([Depart; 2]);
                if before.state == State::Idle(Reason::Local) {
                    choices.extend([Depart; 6]);
                }
            } else if e
                .trust
                .membership_winner(a, DEVICES[3], Some(seed_member(2)))
                .is_some()
            {
                choices.extend([Reassign; 2]);
            }
            if let State::Open(s, stage) = before.state {
                choices.push(Pair(Event::Ended(s.binding, Some(Reason::Local))));
                if sibling && needed == SyncScope::Full {
                    choices.push(Pair(Event::Ended(s.binding, Some(Reason::Local))));
                }
                if stage == Stage::Walking {
                    choices.extend(
                        [Pair(Event::Done(s.binding, needed, tc.draw(gs::booleans()))); 10],
                    );
                }
            } else if !e.low {
                choices.extend(
                    [Pair(Event::Open(
                        link,
                        Open {
                            audience: a,
                            opener: e.peer,
                            start: START,
                            counter: u64::from(n),
                            covers: before.wanted,
                        },
                    )); 6],
                );
            } else {
                choices.extend([Pair(Event::Trigger); 3]);
            }
        }
        let change = pick(tc, &choices);
        let mut transition = None;
        let event = match change {
            Pair(event) => event,
            Agree => {
                reported = e.head;
                report(&mut e, link, u64::from(n), reported);
                assert_eq!(agreement(&e, reported), "agreed");
                Event::Trigger
            }
            Reassign => {
                sibling = !sibling;
                let (head, env) = membership_head(e.head.version + 1, sibling);
                apply(&mut e.trust, env, head);
                e.head = head;
                assert!(e.keeper.configure(e.trust.roster(), |_| true).is_empty());
                assert_eq!(agreement(&e, reported), "different");
                let next = e.trust.session(e.peer, a);
                assert_ne!(needed, next);
                if next == SyncScope::Full {
                    transition = Some("fullRegrant");
                }
                Event::Trigger
            }
            Control | Depart => {
                let depart = matches!(change, Depart);
                let envelope = if depart || tc.draw(gs::booleans()) {
                    left(a, depart, u64::from(n))
                } else {
                    sign_attestation(&seed_sk(SEEDS[0]), a).unwrap()
                };
                let record = record_id(&envelope);
                let signer = envelope.signer;
                let person = if depart {
                    Some(seed_member(2))
                } else if signer == DEVICES[2] {
                    Some(seed_member(3))
                } else {
                    None
                };
                let previous = e.trust.membership_winner(a, signer, person);
                let delta = trust::step_mut(
                    &mut e.trust,
                    trust::Event::DmControl {
                        audience: a,
                        envelope,
                    },
                )
                .unwrap();
                let winner = e.trust.membership_winner(a, signer, person).unwrap();
                assert_eq!(winner, previous.map_or(record, |id| id.min(record)));
                match delta {
                    trust::Change::Dm {
                        record: Some(id),
                        replaced,
                        availability_changed: false,
                        departure_changed,
                        ..
                    } => {
                        assert_eq!((id, replaced), (record, previous));
                        assert_eq!(departure_changed, person.is_some() && previous.is_none());
                        if depart {
                            assert_eq!(needed, SyncScope::Full);
                            assert_eq!(e.trust.session(e.peer, a), SyncScope::Controls);
                            transition = Some("learnedDeparture");
                        } else if !departure_changed {
                            transition = Some("samePresenceWinner");
                        }
                        if departure_changed {
                            Event::Trigger
                        } else {
                            Event::Committed
                        }
                    }
                    trust::Change::Unchanged if previous == Some(record) => Event::Committed,
                    trust::Change::Superseded { winner: w } if w == winner && w < record => {
                        Event::Committed
                    }
                    other => panic!("unexpected control result {other:?}"),
                }
            }
            Damage => {
                let record = e.trust.witness(a).unwrap();
                let signer = DEVICES[..2]
                    .iter()
                    .copied()
                    .find(|&d| e.trust.membership_winner(a, d, None) == Some(record))
                    .unwrap();
                let delta = trust::step_mut(
                    &mut e.trust,
                    trust::Event::Damage {
                        audience: a,
                        signer,
                        person: None,
                        record,
                    },
                )
                .unwrap();
                let trust::Change::Dm {
                    availability_changed,
                    replaced: Some(lost),
                    record: None,
                    ..
                } = delta
                else {
                    unreachable!()
                };
                assert_eq!(lost, record);
                assert_eq!(availability_changed, e.trust.witness(a).is_none());
                if availability_changed {
                    assert_eq!(e.trust.session(e.peer, a), SyncScope::None);
                    transition = Some("losePermission");
                }
                Event::Trigger
            }
            Restore => {
                assert!(e.trust.witness(a).is_none());
                assert!(matches!(
                    trust::step_mut(&mut e.trust, introduction(&body, 1, e.peer)).unwrap(),
                    trust::Change::Dm {
                        availability_changed: true,
                        ..
                    }
                ));
                assert_ne!(e.trust.session(e.peer, a), SyncScope::None);
                Event::Trigger
            }
        };
        let effects = e.step(event, i64::from(n), &mut Trace::default());
        let after = view(&e.pair);
        if let (Some((b, from)), Some(cause)) = (old, transition) {
            let to = scope(&e, b);
            if event == Event::Committed {
                assert_eq!(before, after);
                assert!(effects.is_empty());
                assert_eq!(from, to);
            } else {
                assert_eq!(to, "cancelled");
                assert!(matches!(effects.first(), Some(Effect::Cancel(old, _)) if *old == b));
            }
            trace.observed("R", "scope", from, cause, to);
            if cause == "losePermission" {
                assert_eq!(after.state, State::Idle(Reason::Permission));
                trace.observed("R", "pair", before.pair(), "permissionLoss", after.pair());
            }
        }
        let remedy = match (before.state, change) {
            (State::Idle(Reason::Permission), Restore) => "regrant",
            (State::Idle(Reason::Local), Depart) => "authorityChange",
            _ => continue,
        };
        assert!(after.binding().is_some() || e.pair.want(link, &e.facts(i64::from(n))).is_some());
        trace.observed("R", "failure", before.failure(), remedy, after.failure());
    }
}
