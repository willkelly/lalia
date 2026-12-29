//! One group DM shares the channel history's writer, roster, jobs and proofs.
use super::*;
use lalia_core::sync::JobKind;
use lalia_node::{CommandActor, CommandOutcome, CommandRefusal, CommandRequest};
use lalia_proto::trust::{Change, DOMAIN_ATTESTATION, Discovery, DmBody, Source, SyncScope, Trust};

fn body() -> DmBody {
    let people = [1, 2, 4].map(seed_member);
    DmBody::group(network(), people.into(), [47; 32]).unwrap()
}

pub(super) fn dm() -> AudienceId {
    body().id()
}

pub(super) fn audiences() -> [AudienceId; 3] {
    let [a, b] = rooms();
    [a, b, dm()]
}

#[derive(minicbor::Encode)]
#[cbor(map)]
struct Witness {
    #[n(0)]
    audience: AudienceId,
    #[n(91)]
    extension: u8,
}

pub(super) fn request(changed: bool) -> Leave {
    Leave {
        operation: "leave".into(),
        action_id: "group departure".into(),
        fingerprint: [u8::from(changed); 32],
    }
}

pub(super) fn seed_keys(writers: &mut bulk::Writers, label: &str) -> Vec<PersistedSenderKey> {
    let a = dm();
    [1, 2]
        .map(|d| {
            let mut seed = blake3::Hasher::new_derive_key("lalia/test/saved-sender-key");
            seed.update(network().as_bytes());
            seed.update(seed_dev(d).as_bytes());
            seed.update(a.as_bytes());
            seed.update(label.as_bytes());
            let bytes = *seed.finalize().as_bytes();
            let mut key = PersistedSenderKey {
                audience_id: a,
                sender_device: seed_dev(d),
                key_id: SymmetricKey::from_bytes(bytes).key_id(),
                key_bytes: bytes.into(),
                is_outbound: true,
            };
            writers
                .get_mut(&seed_dev(d))
                .unwrap()
                .keys
                .restore_persisted_keys(vec![key.clone()]);
            key.is_outbound = d == 1;
            key
        })
        .into()
}

// Work that can change what is saved of the group.
pub(super) fn concerns(due: &Due) -> bool {
    match *due {
        Due::Enumerate(_) => true,
        Due::Inclusion(a, _)
        | Due::Recount(a, _)
        | Due::Wraps(a, _)
        | Due::Recheck(a, _)
        | Due::Seals(a, _)
        | Due::Proof(a) => a == dm(),
    }
}

pub(super) fn departure(h: &History, step: &Step) -> bool {
    if let Step::Dm(Operation::LoseSlot(id)) = step {
        return h.model.controls[id].fact.person().is_some();
    }
    matches!(step, Step::Dm(Operation::Left(_) | Operation::Leave(_)))
}

pub(super) enum Operation {
    Introduce(Control),
    Left(Control),
    Leave(Control),
    LoseBody,
    LoseSlot(EntryHash),
    StaleSlot(EntryHash),
    WrongBody,
    StaleLeave,
    Keys,
    Replay { changed: bool, stale: bool },
}

pub(super) fn left(signer: u8, person: u8, unknown: Option<u64>, turn: i64) -> Control {
    let a = dm();
    Control {
        a,
        env: signed_left(signer, a, person, unknown),
        fact: ControlFact::Left(seed_member(person)),
        received: turn,
        inclusion: None,
        damaged: false,
        charge: 0,
    }
}

// Competing lefts of one signer differ only in a field nobody knows here.
fn unknown(tc: &TestCase) -> Option<u64> {
    let n = tc.draw(gs::integers::<u64>().max_value(10));
    (n > 0).then_some(n)
}

fn local_left(turn: i64) -> Control {
    left(1, 1, None, turn)
}

pub(super) fn first_witness(received: i64) -> Control {
    Control {
        a: dm(),
        env: witness(3, 0),
        fact: ControlFact::Witness,
        received,
        inclusion: None,
        damaged: false,
        charge: 0,
    }
}

fn witness(signer: u8, extension: u8) -> SignedEnvelope {
    let value = Witness {
        audience: dm(),
        extension,
    };
    SignedEnvelope::sign(&seed_sk(signer), DOMAIN_ATTESTATION, &value).unwrap()
}

// Enumerate normally needs a final empty page after the last audience.
// Its first page can be empty if the only register disappears in between.
pub(super) fn empty_enumeration(trace: &mut Trace) {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("empty.sqlite"), builtin_features());
    let (mut h, mut store) = History::start(core, Limits::default());
    let d = seed_dev(2);
    let due = Due::Enumerate(d);
    let env = witness(2, 0);
    let id = record_id(&env);
    let offer = Step::Dm(Operation::Introduce(Control {
        a: dm(),
        env,
        fact: ControlFact::Witness,
        received: 1,
        inclusion: None,
        damaged: false,
        charge: 0,
    }));
    store = h.turn(store, offer, Finish::Commit, trace);
    assert!(h.seen.listed.contains(&d));
    assert_eq!(h.seen.rows.len(), 1);
    assert_eq!(h.seen.slots[&(d, None)], Some(id));
    assert!(!h.seen.jobs.contains_key(&due));
    let drop_signer = Step::Authority {
        roster: true,
        keys: false,
        roles: Roles {
            unlisted: true,
            ..h.model.roles
        },
    };
    store = h.turn(store, drop_signer, Finish::Commit, trace);
    assert!(!h.seen.listed.contains(&d));
    let queued = h.seen.jobs[&due].clone();
    assert!(queued.position.cursor.is_empty());
    store = h.turn(
        store,
        Step::Dm(Operation::LoseSlot(id)),
        Finish::Commit,
        trace,
    );
    assert!(h.seen.rows.is_empty());
    assert_eq!(h.seen.jobs[&due], queued);
    let generation = h.seen.generation;
    let mut remaining = h.seen.jobs.clone();
    remaining.remove(&due);
    assert!(!remaining.contains_key(&Due::Inclusion(dm(), d)));
    store = h.turn(store, Step::Page(due), Finish::Commit, trace);
    assert_eq!(h.seen.jobs, remaining);
    assert_eq!(h.seen.generation, generation);
    let late = Step::StalePage(due, queued.position);
    store = h.turn(store, late, Finish::Commit, trace);
    let store = h.turn(store, Step::Reopen, Finish::Commit, trace);
    h.finish_sharing(store);
}

fn draw_witness(tc: &TestCase, m: &Model) -> SignedEnvelope {
    let signers: Vec<_> = model::DEVICES
        .into_iter()
        .filter(|&d| m.member(seed_dev(d)))
        .collect();
    // Restore a dormant register even when the offered attestation loses.
    // Pick from a finite set of genuine competing signed records.
    if !m.body && tc.draw(gs::booleans()) {
        let mut losers = Vec::new();
        for &signer in &signers {
            if let Some((&winner, _)) = m.controls.iter().find(|(_, c)| {
                c.env.signer == seed_dev(signer) && matches!(c.fact, ControlFact::Witness)
            }) {
                losers.extend(
                    (0..=5)
                        .map(|n| witness(signer, n))
                        .filter(|e| record_id(e) > winner),
                );
            }
        }
        if !losers.is_empty() {
            return losers.swap_remove(pick(tc, &losers));
        }
    }
    witness(
        signers[pick(tc, &signers)],
        tc.draw(gs::integers::<u8>().max_value(3)),
    )
}

fn introduce(attestation: SignedEnvelope) -> Event {
    Event::Introduce {
        audience: dm(),
        body: body(),
        attestation,
        source: Source::Peer(seed_dev(3)),
    }
}

// Bias some histories towards races that require several operations
// on one key. Leave ordinary turns enabled throughout.
#[derive(Clone, Copy)]
pub(super) enum Focus {
    Listing,
    Departed,
    Sealed,
    Leave,
}

pub(super) fn focus(tc: &TestCase) -> Option<Focus> {
    match tc.draw(gs::integers::<u8>().max_value(8)) {
        0 => Some(Focus::Listing),
        1 => Some(Focus::Departed),
        2 => Some(Focus::Leave),
        3 | 4 => Some(Focus::Sealed),
        _ => None,
    }
}

impl Focus {
    pub(super) fn draw(self, h: &History, tc: &TestCase, turn: i64) -> Option<Step> {
        let m = &h.model;
        let a = dm();
        let d = seed_dev(2);
        let s = Session {
            peer: seed_dev(3),
            counter: u64::try_from(turn).unwrap(),
            ..session(a)
        };
        let choice = tc.draw(gs::integers::<u8>().max_value(15));
        if choice >= 13 {
            return None;
        }
        let witness_step = || {
            let signer = if m.listed(d) && tc.draw(gs::booleans()) {
                2
            } else {
                3
            };
            Step::Dm(Operation::Introduce(Control {
                a,
                env: witness(signer, tc.draw(gs::integers::<u8>().max_value(5))),
                fact: ControlFact::Witness,
                received: turn,
                inclusion: None,
                damaged: false,
                charge: 0,
            }))
        };
        let roster = |roles| Step::Authority {
            roster: true,
            keys: false,
            roles,
        };
        let mut roles = m.roles;
        let due = |k| h.seen.jobs.contains_key(&k).then_some(Step::Page(k));
        match self {
            Self::Listing => {
                let chat = rooms()[0];
                let channel = Session {
                    audience: chat,
                    ..s
                };
                let work: Vec<_> = h.seen.jobs.keys().copied().filter(|&key| {
                    matches!(key, Due::Enumerate(s) | Due::Inclusion(_, s) | Due::Recheck(_, s) if s == d)
                }).collect();
                // The roster probe found an audience, but the last
                // register may disappear before enumeration visits it.
                if m.roles.unlisted
                    && choice <= 1
                    && h.seen
                        .jobs
                        .get(&Due::Enumerate(d))
                        .is_some_and(|j| j.position.cursor.is_empty())
                    && let Some((&id, _)) = m
                        .controls
                        .iter()
                        .find(|(_, c)| c.env.signer == d && c.fact.membership())
                {
                    return Some(Step::Dm(Operation::LoseSlot(id)));
                }
                match choice {
                    0..=3 | 9 | 10 if !work.is_empty() => Some(Step::Page(work[pick(tc, &work)])),
                    4 | 5 => {
                        roles.unlisted = !roles.unlisted;
                        Some(roster(roles))
                    }
                    6 => {
                        roles.closed = !roles.closed;
                        Some(roster(roles))
                    }
                    7 | 8 => {
                        let action = "register-post".to_owned();
                        (m.writes(chat, seed_dev(1))
                            || m.receipts.contains_key(&(chat, action.clone())))
                        .then_some(Step::Command(Request {
                            a: chat,
                            action,
                            stamp: 1234,
                            changed: false,
                        }))
                    }
                    9 => {
                        let targets: Vec<_> = m
                            .saved
                            .iter()
                            .filter_map(|(&id, r)| {
                                (r.slot().1 == d && r.inclusion.is_some()).then_some(id)
                            })
                            .collect();
                        (!targets.is_empty()).then(|| Step::Damage(targets[pick(tc, &targets)]))
                    }
                    10 if m.listed(d) && m.established() && h.seen.ready.contains(&a) => {
                        let n = tc.draw(gs::integers::<u64>().max_value(12));
                        Some(Step::Dm(Operation::Left(left(2, 2, Some(n), turn))))
                    }
                    11 | 12 if m.listed(d) && !m.roles.closed && h.seen.ready.contains(&chat) => {
                        let p = h.fresh(
                            chat,
                            2,
                            tc.draw(gs::integers::<u64>().max_value(4)),
                            m.next(chat, d),
                            turn,
                            false,
                        );
                        Some(Step::Batch(channel, vec![p], turn))
                    }
                    _ => Some(witness_step()),
                }
            }
            _ if !m.established() => Some(witness_step()),
            Self::Departed | Self::Sealed if !m.listed(d) => {
                roles.unlisted = false;
                Some(roster(roles))
            }
            _ if !h.seen.ready.contains(&a) => [d, seed_dev(4)]
                .into_iter()
                .find_map(|d| due(Due::Inclusion(a, d)).or_else(|| due(Due::Enumerate(d)))),
            Self::Departed => {
                let local = seed_dev(1);
                let waiting = m.waiting.get(&(a, local, s.peer));
                let slot = m.controls.iter().find_map(|(&id, c)| {
                    (c.env.signer == d && c.fact.person() == Some(seed_member(2))).then_some(id)
                });
                let read = m.writes(a, local);
                match choice {
                    0 if waiting.is_some() => {
                        // A blind holder keeps Full while its former
                        // sibling departs on behalf of person 1.
                        Some(Step::Dm(Operation::Left(left(3, 1, None, turn))))
                    }
                    1 if waiting == Some(&true) => Some(Step::Restart(a, s.peer)),
                    0..=3 if m.departed(d) && read => {
                        // Written before the departure or not, a late post
                        // looks the same here.
                        let count = tc.draw(
                            gs::integers::<u64>()
                                .min_value(1)
                                .max_value(m.limits.records + 1),
                        );
                        let next = m.next(a, d);
                        let mut posts = (0..count)
                            .map(|n| h.fresh(a, 2, n, next + n, turn, false))
                            .collect::<Vec<_>>();
                        posts.sort_by_key(|p| std::cmp::Reverse(p.rank));
                        Some(Step::Batch(s, posts, turn))
                    }
                    4 if read && m.leave.is_none() => {
                        Some(Step::Dm(Operation::Leave(local_left(turn))))
                    }
                    5 if read => {
                        roles.blind = true;
                        Some(roster(roles))
                    }
                    6 if slot.is_some() => slot.map(|id| Step::Dm(Operation::LoseSlot(id))),
                    7 if !m.marks.is_empty() => Some(Step::Reopen),
                    8 if read => Some(Step::Dm(Operation::Keys)),
                    9 => due(Due::Recheck(a, d)),
                    10 => Some(witness_step()),
                    _ => Some(Step::Dm(Operation::Left(left(2, 2, unknown(tc), turn)))),
                }
            }
            // A third person seals the posts of a revoked device. Either of
            // them may leave, and the key may come, before or after.
            Self::Sealed => {
                if !m.writes(a, seed_dev(1)) {
                    return None;
                }
                let third = seed_dev(4);
                let posts: Vec<_> = m
                    .saved
                    .iter()
                    .filter(|(_, r)| r.slot().0 == a && r.slot().1 == d && !r.damaged)
                    .map(|(&id, r)| (r.slot().2, id))
                    .collect();
                match choice {
                    2..=4 if !posts.is_empty() && m.listed(third) => {
                        let mut pairs = posts;
                        if tc.draw(gs::booleans()) {
                            pairs = vec![pairs[pick(tc, &pairs)]];
                        }
                        Some(Step::Controls(s, vec![seal(a, 4, pairs, turn)]))
                    }
                    5 | 6 if !roles.revoked => {
                        roles.revoked = true;
                        Some(roster(roles))
                    }
                    5 => {
                        roles.revoked = false;
                        Some(roster(roles))
                    }
                    6 => {
                        roles.sealer = match roles.sealer {
                            Sealer::Active => lost_sealer(tc),
                            Sealer::Login | Sealer::Inactive | Sealer::Unlisted => Sealer::Active,
                        };
                        Some(roster(roles))
                    }
                    7 if m.listed(third) => Some(Step::Dm(Operation::Left(left(4, 4, None, turn)))),
                    8 if m.listed(third) => {
                        Some(Step::Controls(s, vec![h.draw_wrap(tc, a, 4, turn)]))
                    }
                    9 => Some(Step::Dm(Operation::Keys)),
                    10 => due(Due::Recheck(a, d)),
                    11 => due(Due::Seals(a, d)),
                    12 => h.denied(tc, turn),
                    _ => {
                        let event = tc.draw(gs::integers::<u64>().max_value(3));
                        let post = h.fresh(a, 2, event, m.next(a, d), turn, false);
                        Some(Step::Batch(s, vec![post], turn))
                    }
                }
            }
            Self::Leave => {
                let proof = Due::Proof(a);
                if m.leave.is_some() {
                    return match choice {
                        0..=5 => due(proof),
                        6..=9 => h
                            .retired
                            .get(&proof)
                            .map(|p| Step::StalePage(proof, p.clone())),
                        _ => Some(h.draw_dm(tc, turn)),
                    };
                }
                if !m.writes(a, seed_dev(1)) {
                    return None;
                }
                match choice {
                    0..=4 => {
                        let event = tc.draw(gs::integers::<u64>().max_value(6));
                        let p = h.fresh(
                            a,
                            1,
                            event,
                            m.next(a, seed_dev(1)),
                            turn,
                            tc.draw(gs::booleans()),
                        );
                        Some(Step::Batch(s, vec![p], turn))
                    }
                    5..=8 => Some(Step::Complete(s, m.high[&a], None)),
                    9 => due(proof),
                    10 => Some(Step::Dm(Operation::Keys)),
                    _ if m.proofs.contains_key(&a) => {
                        Some(Step::Dm(Operation::Leave(local_left(turn))))
                    }
                    _ => Some(witness_step()),
                }
            }
        }
    }
}

impl History {
    // Revisit transient states before other inputs close the window. In
    // particular, Enumerate can find nothing on its very first page if the
    // only saved record for a dropped signer was a withdrawn register.
    pub(super) fn membership_race(&self, tc: &TestCase, turn: i64) -> Option<Step> {
        let m = &self.model;
        let d = seed_dev(2);
        let a = dm();
        let choice = tc.draw(gs::integers::<u8>().max_value(9));
        let only_registers = !m.saved.values().any(|r| r.slot().1 == d)
            && m.controls
                .values()
                .all(|c| c.env.signer != d || c.fact.membership());
        if only_registers && choice < 7 {
            let slot = m.controls.iter().find(|(_, c)| c.env.signer == d);
            if m.roles.unlisted && self.seen.jobs.contains_key(&Due::Enumerate(d)) {
                return Some(match slot {
                    Some((&id, _)) => Step::Dm(Operation::LoseSlot(id)),
                    None => Step::Page(Due::Enumerate(d)),
                });
            }
            if !m.roles.unlisted && slot.is_some() {
                return Some(Step::Authority {
                    roster: true,
                    keys: false,
                    roles: Roles {
                        unlisted: true,
                        ..m.roles
                    },
                });
            }
        }
        if !m.body && choice < 4 {
            return Some(Step::Dm(Operation::WrongBody));
        }
        if !m.body || only_registers && !m.roles.unlisted && choice < 7 {
            let signer = if m.roles.unlisted { 3 } else { 2 };
            return Some(Step::Dm(Operation::Introduce(Control {
                a,
                env: witness(signer, choice),
                fact: ControlFact::Witness,
                received: turn,
                inclusion: None,
                damaged: false,
                charge: 0,
            })));
        }
        if choice >= 8 {
            return Some(Step::Dm(Operation::LoseBody));
        }
        // A refusal for a historical local original can outlive a change
        // to *another* signer's departure. The sibling retains Full throughout.
        let local = seed_dev(1);
        let peer = seed_dev(3);
        if m.roles.blind && m.full_pair(a, peer) && m.listed(d) && self.seen.ready.contains(&a) {
            if m.waiting.get(&(a, local, peer)) == Some(&false) {
                let n = tc.draw(gs::integers::<u64>().min_value(1).max_value(12));
                return Some(Step::Dm(Operation::Left(left(2, 2, Some(n), turn))));
            }
            let s = Session {
                peer,
                counter: turn.try_into().unwrap(),
                ..session(a)
            };
            let mut posts: Vec<_> = (1..=m.limits.records + 1)
                .map(|n| self.fresh(a, 1, n, m.next(a, local) + n, turn, false))
                .collect();
            posts.sort_by_key(|p| std::cmp::Reverse(p.rank));
            return Some(Step::Batch(s, posts, turn));
        }
        None
    }

    // The device of a person who left offers a record. Its session carries
    // only controls, so nothing of this may be taken.
    fn denied(&self, tc: &TestCase, turn: i64) -> Option<Step> {
        let (a, m) = (dm(), &self.model);
        if !m.writes(a, seed_dev(1)) || !m.listed(seed_dev(2)) {
            return None;
        }
        let peers: Vec<_> = [2, 4]
            .map(seed_dev)
            .into_iter()
            .filter(|&d| m.active(d) && m.departed(d))
            .collect();
        let peer = *peers.get(tc.draw(gs::integers::<usize>().max_value(1)))?;
        let s = Session {
            peer,
            counter: u64::try_from(turn).unwrap(),
            ..session(a)
        };
        let post = self.fresh(a, 2, 5000, m.next(a, seed_dev(2)), turn, false);
        Some(Step::Denied(s, post))
    }

    pub(super) fn draw_dm(&self, tc: &TestCase, turn: i64) -> Step {
        let a = dm();
        let m = &self.model;
        let live = m.established();
        let local = m.writes(a, seed_dev(1));
        let s = Session {
            peer: seed_dev(3),
            counter: u64::try_from(turn).unwrap(),
            ..session(a)
        };
        let members: Vec<_> = m
            .controls
            .iter()
            .filter(|(_, c)| c.fact.membership())
            .map(|(&id, _)| id)
            .collect();
        let pending: Vec<_> = m
            .saved
            .iter()
            .filter(|(_, r)| r.slot().0 == a && r.slot().1 == seed_dev(1) && !r.delivered)
            .map(|(&id, _)| id)
            .collect();
        let old_ack = || {
            let (session, sent) = self.before_leave.as_ref()?;
            let ids: Vec<_> = sent
                .iter()
                .copied()
                .filter(|id| pending.contains(id))
                .collect();
            (!ids.is_empty() && !m.writes(a, session.peer))
                .then(|| Step::Credit(*session, vec![ids[pick(tc, &ids)]]))
        };
        // Keep all the other DM operations available, including damage and
        // rollback between the proposed cut, departure and proof page.
        if tc.draw(gs::booleans()) {
            if local && pending.is_empty() {
                let event = tc.draw(gs::integers::<u64>().max_value(3));
                let seq = m.next(a, seed_dev(1));
                let own = self.fresh(a, 1, event, seq, turn, tc.draw(gs::booleans()));
                return Step::Batch(s, vec![own], turn);
            }
            if local && m.leave.is_none() {
                match tc.draw(gs::integers::<u8>().max_value(4)) {
                    0 | 1 => return Step::Dm(Operation::Leave(local_left(turn))),
                    2 => return Step::Complete(s, m.high[&a], None),
                    3 => return self.batch(tc, s, turn),
                    _ => return Step::Dm(Operation::Keys),
                }
            }
            if m.leave.is_some() {
                if tc.draw(gs::booleans())
                    && let Some(step) = old_ack()
                {
                    return step;
                }
                return Step::Dm(Operation::Replay {
                    changed: tc.draw(gs::booleans()),
                    stale: !m.body || tc.draw(gs::booleans()),
                });
            }
        }
        let op = match tc.draw(gs::integers::<u8>().max_value(26)) {
            24 | 25 if let Some(step) = self.denied(tc, turn) => return step,
            0 if m.body => Operation::LoseBody,
            1 if !members.is_empty() => Operation::LoseSlot(members[pick(tc, &members)]),
            2 | 3 | 13 if m.leave.is_some() => Operation::Replay {
                changed: tc.draw(gs::booleans()),
                stale: !m.body || tc.draw(gs::booleans()),
            },
            2 | 3 if local => Operation::Leave(local_left(turn)),
            4 | 5 | 14 if live => {
                let signer = if m.listed(seed_dev(2)) { 2 } else { 3 };
                let (signer, person) = match tc.draw(gs::integers::<u8>().max_value(7)) {
                    0 => (signer, 1),
                    1 => (3, 1),
                    2 | 3 if m.listed(seed_dev(4)) => (4, 4),
                    _ => (signer, 2),
                };
                Operation::Left(left(signer, person, unknown(tc), turn))
            }
            6 | 15 if local => Operation::Keys,
            7..=10 if local => return self.batch(tc, s, turn),
            11 if local => return Step::Complete(s, m.high[&a], None),
            12 if !m.body => Operation::WrongBody,
            13 if self.stale_leave.is_some() => Operation::StaleLeave,
            16 if !members.is_empty() => Operation::StaleSlot(members[pick(tc, &members)]),
            17 if m.leave.is_some() && !m.writes(a, s.peer) => {
                if let Some(step) = old_ack() {
                    return step;
                }
                Operation::Replay {
                    changed: false,
                    stale: !m.body,
                }
            }
            18 if local => return Step::Rotate(a),
            19 | 20 if local && !pending.is_empty() => {
                if m.proofs.contains_key(&a) {
                    Operation::Leave(local_left(turn))
                } else {
                    return Step::Complete(s, m.high[&a], None);
                }
            }
            21 if m.body
                && members
                    .iter()
                    .any(|id| m.controls[id].fact.person().is_some()) =>
            {
                Operation::LoseBody
            }
            22 if live && !m.marks.is_empty() => {
                let eligible: Vec<_> = m
                    .marks
                    .iter()
                    .filter(|(d, _)| m.listed(*d))
                    .copied()
                    .collect();
                if eligible.is_empty() {
                    return Step::Reopen;
                }
                let (d, p) = eligible[pick(tc, &eligible)];
                let mut devices = model::DEVICES.into_iter();
                let signer = devices.find(|&n| seed_dev(n) == d).unwrap();
                let person = [1, 2, 4]
                    .into_iter()
                    .find(|&n| seed_member(n) == p)
                    .unwrap();
                Operation::Left(left(signer, person, unknown(tc), turn))
            }
            23 if live && !members.is_empty() => {
                let c = &m.controls[&members[pick(tc, &members)]];
                if !m.listed(c.env.signer) {
                    return Step::Reopen;
                }
                let repeated = Control {
                    received: turn,
                    ..c.clone()
                };
                if c.fact.person().is_some() {
                    Operation::Left(repeated)
                } else if m.member(c.env.signer) {
                    Operation::Introduce(repeated)
                } else {
                    Operation::StaleSlot(record_id(&c.env))
                }
            }
            _ => Operation::Introduce(Control {
                a,
                env: draw_witness(tc, m),
                fact: ControlFact::Witness,
                received: turn,
                inclusion: None,
                damaged: false,
                charge: 0,
            }),
        };
        Step::Dm(op)
    }

    pub(super) fn dm_plan(
        &mut self,
        store: &CoreStore,
        op: &Operation,
        next: &mut Model,
        outcomes: &mut Vec<Outcome>,
    ) -> TxPlan {
        let a = dm();
        let read = store.sync().unwrap();
        match op {
            Operation::Keys => {
                for k in self.all.keys.iter().filter(|k| k.audience_id == a) {
                    if !next.book.keys.iter().any(|prior| {
                        prior.audience_id == a
                            && prior.sender_device == k.sender_device
                            && prior.key_id == k.key_id
                    }) {
                        next.book.keys.push(k.clone());
                    }
                }
                key_plan(store, next.book.clone())
            }
            Operation::LoseBody => {
                next.damage_membership(None);
                action(Action::Damage(Damaged {
                    audience: a,
                    target: Target::Body,
                    raw_hash: *blake3::hash(&body().to_bytes().unwrap()).as_bytes(),
                }))
            }
            Operation::LoseSlot(id) | Operation::StaleSlot(id) => {
                let mut raw_hash = *blake3::hash(next.controls[id].env.as_bytes()).as_bytes();
                if matches!(op, Operation::StaleSlot(_)) {
                    raw_hash[0] ^= 1;
                } else {
                    next.damage_membership(Some(*id));
                }
                action(Action::Damage(Damaged {
                    audience: a,
                    target: Target::Record(*id),
                    raw_hash,
                }))
            }
            Operation::Introduce(c) | Operation::Left(c) | Operation::Leave(c) => {
                let id = record_id(&c.env);
                self.attempted.insert(id, a);
                let event = if matches!(op, Operation::Introduce(_)) {
                    introduce(c.env.clone())
                } else {
                    Event::DmControl {
                        audience: a,
                        envelope: c.env.clone(),
                    }
                };
                let staged = read.stage(event).unwrap();
                let origin = matches!(op, Operation::Left(_)).then_some(Session {
                    peer: seed_dev(3),
                    counter: u64::try_from(c.received).unwrap(),
                    ..session(a)
                });
                outcomes.push(next.membership(c.clone(), origin));
                assert_eq!(
                    Some(staged.change().clone()),
                    expected_change(op, &self.model, next)
                );
                check_trust(staged.trust(), next);
                if matches!(op, Operation::Leave(_)) {
                    let unconfirmed = next
                        .saved
                        .values()
                        .filter(|r| r.slot().0 == a && r.slot().1 == seed_dev(1) && !r.delivered)
                        .count();
                    next.leave = Some(Receipt {
                        id,
                        unconfirmed: u64::try_from(unconfirmed).unwrap(),
                    });
                    // Retain both bases. The successful write retires both,
                    // and matching replay must win over either stale check.
                    let mut plan = key_plan(store, next.book.clone());
                    plan.sync = Some(Action::Leave {
                        staged,
                        request: request(false),
                    });
                    plan
                } else {
                    action(Action::Trust { staged, origin })
                }
            }
            Operation::Replay { .. } | Operation::WrongBody | Operation::StaleLeave => {
                unreachable!()
            }
        }
    }

    // The caller compares the whole store with its state before this.
    pub(super) fn refuse_after_leave(&self, store: &mut CoreStore) {
        let a = dm();
        let actor = CommandActor {
            author: AuthorId::Member(seed_member(1)),
            device: seed_dev(1),
            event_key: lalia_node::EventKey::of(seed_sk(1).as_bytes()),
            action_id: "after leave".into(),
        };
        let post = CommandRequest {
            chat: a,
            action_id: actor.action_id.clone(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: chat_command::post_body("late".into(), None, 1),
        };
        let (answer, sent, _) = store.execute_command_tx::<ChatFeature, ()>(
            &post,
            lalia_core::tx::CommandSource::Ordinary,
            &[],
            &actor,
            1,
            |_, _, _, _| unreachable!("signed after leaving"),
        );
        assert_eq!(answer, CommandOutcome::Refused(CommandRefusal::NoAccess));
        assert!(sent.is_none());
        // A device that became a blind holder keeps what it cannot read.
        if self.model.roles.blind {
            return;
        }
        for author in [1, 2] {
            let late = self.fresh(a, author, 5000, 5000, 1, false);
            let result = store.commit_tx_plan(&late.receive(false));
            assert!(
                matches!(&result, Err(CommitError::Storage(e)) if e.to_string().contains("record permission")),
                "{result:?}"
            );
            let db = store.sync().unwrap();
            assert!(db.record(a, late.id()).unwrap().is_none());
        }
    }

    pub(super) fn replay_leave(&mut self, store: &mut CoreStore, changed: bool, stale: bool) {
        assert!(!self.model.writes(dm(), seed_dev(1)));
        let mut current;
        let plan = if stale {
            self.leave_plan.as_mut().unwrap()
        } else {
            let staged = store
                .sync()
                .unwrap()
                .stage(Event::DmControl {
                    audience: dm(),
                    envelope: left(1, 1, Some(777), 0).env,
                })
                .unwrap();
            current = action(Action::Leave {
                staged,
                request: request(changed),
            });
            &mut current
        };
        let Some(Action::Leave {
            request: stored, ..
        }) = &mut plan.sync
        else {
            unreachable!()
        };
        *stored = request(changed);
        let result = store.commit_tx_plan(plan);
        if changed {
            assert!(matches!(result, Err(CommitError::Conflict)));
        } else {
            let result = result.unwrap();
            assert!(result.visible_changed_chats.is_empty());
            assert!(result.assigned_nrs.is_empty());
            let e = result.sync;
            assert_eq!(e.leave_receipt, self.model.leave);
            assert!(
                e.outcomes.is_empty()
                    && e.authority.is_none()
                    && !e.work
                    && e.included.is_empty()
                    && e.damaged.is_empty()
                    && e.ready.is_empty()
                    && e.restart.is_empty()
            );
        }
    }
}

pub(super) fn wrong_body(store: &CoreStore) {
    let a = dm();
    let event = Event::Introduce {
        audience: a,
        body: DmBody::group(network(), vec![seed_member(1), seed_member(2)], [48; 32]).unwrap(),
        attestation: lalia_proto::trust::sign_attestation(&seed_sk(3), a).unwrap(),
        source: Source::Peer(seed_dev(3)),
    };
    let error = store.sync().unwrap().stage(event).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<CommitError>(),
        Some(CommitError::Record(_))
    ));
}

pub(super) fn pending_leave(store: &CoreStore, m: &Model) -> TxPlan {
    let a = dm();
    let envelope = local_left(0).env;
    let staged = store
        .sync()
        .unwrap()
        .stage(Event::DmControl {
            audience: a,
            envelope,
        })
        .unwrap();
    let mut plan = key_plan(store, m.book.clone());
    plan.sync = Some(Action::Leave {
        staged,
        request: request(false),
    });
    plan
}

pub(super) fn expected_change(op: &Operation, before: &Model, after: &Model) -> Option<Change> {
    let (record, replaced) = match op {
        Operation::Left(c) | Operation::Leave(c) | Operation::Introduce(c) => {
            let id = record_id(&c.env);
            let old = before.incumbent(c);
            if let Some(winner) = old
                && winner <= id
            {
                return Some(if winner == id {
                    Change::Unchanged
                } else {
                    Change::Superseded { winner }
                });
            }
            (Some(id), old)
        }
        Operation::LoseSlot(id) if before.body => (None, Some(*id)),
        _ => return None,
    };
    // Introduce contests the saved slot *after* restoring the body.
    // Its effect describes that contest; rights use the whole commit.
    let mut restored = before.clone();
    restored.body = true;
    let devices = model::DEVICES.map(seed_dev);
    Some(Change::Dm {
        audience: dm(),
        record,
        replaced,
        availability_changed: restored.witnessed() != after.witnessed(),
        departure_changed: devices
            .iter()
            .any(|&d| restored.departed(d) != after.departed(d)),
    })
}

fn check_trust(trust: &Trust, m: &Model) {
    let a = dm();
    assert_eq!(trust.body(a).cloned(), m.body.then(body));
    assert_eq!(
        trust.dm_ids().collect::<Vec<_>>(),
        m.body.then_some(a).into_iter().collect::<Vec<_>>()
    );
    assert_eq!(
        trust.needs_attestation(a),
        m.body
            && m.member(seed_dev(1))
            && !m
                .controls
                .values()
                .any(|c| c.env.signer == seed_dev(1) && matches!(c.fact, ControlFact::Witness))
    );
    for d in model::DEVICES.map(seed_dev) {
        let scope = |d| {
            if !m.established() || !m.active(d) {
                SyncScope::None
            } else if m.departed(d) {
                SyncScope::Controls
            } else {
                SyncScope::Full
            }
        };
        assert_eq!(trust.rights(d, a).syncs, scope(d));
        let local = seed_dev(1);
        let session = if d == local {
            SyncScope::None
        } else {
            scope(d).min(scope(local))
        };
        assert_eq!(trust.session(d, a), session);
        let discovery = if session != SyncScope::None {
            Discovery::Offer
        } else if d != local && m.body && !m.established() && m.active(d) && m.member(d) {
            Discovery::Partial
        } else {
            Discovery::Omit
        };
        assert_eq!(trust.discovery(d, a), discovery);
    }
    check_slots(trust, m);
}

fn check_slots(trust: &Trust, m: &Model) {
    let a = dm();
    // Trust's slots are private. Encode the independently selected exact
    // winners and marks into a fresh DM for equality, without asking the
    // reducer to pick a winner or to predict any rights.
    if m.body {
        let mut expected = trust.clone();
        expected.lose_body(a);
        let winners = m
            .controls
            .values()
            .filter(|c| c.fact.membership())
            .map(|c| c.env.clone());
        expected
            .restore_dm(a, body(), winners, m.marks.iter().copied())
            .unwrap();
        assert_eq!(&expected, trust);
    }
}

// Another device of this person gets the same records in some other order,
// under the current roster. It shows the same messages, whoever has left
// and whoever sealed the posts of a revoked device.
pub(super) fn other_arrival_order(h: &History, tc: &TestCase, store: &CoreStore, t: &mut Trace) {
    enum Input<'a> {
        Keys,
        Control(&'a Control),
        Post(&'a Post),
    }
    let (a, m) = (dm(), &h.model);
    if !m.writes(a, seed_dev(1)) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("other.sqlite"), builtin_features());
    let mut other = open_at(&core, Limits::default());
    let plan = trust(&other, head(m.head, m.roles));
    other.commit_tx_plan(&plan).unwrap();
    let controls = m
        .controls
        .values()
        .filter(|c| c.a == a && !c.damaged && m.listed(c.env.signer));
    let posts = || {
        let rows = m.saved.values();
        rows.filter(|r| r.slot().0 == a && !r.damaged && m.listed(r.slot().1))
    };
    let mut inputs: Vec<_> = controls
        .map(Input::Control)
        .chain(posts().map(|r| Input::Post(&r.post)))
        .chain([Input::Keys])
        .collect();
    // The group has to be known before anything else of it can be saved.
    let known = |i: &Input| matches!(i, Input::Control(c) if matches!(c.fact, ControlFact::Witness) && m.member(c.env.signer));
    let first = inputs.iter().position(known).unwrap();
    inputs.swap(0, first);
    let mut book = m.book.clone();
    book.keys.clear();
    let offer = |p: &Post, book: &PersistedKeyBook| {
        action(Action::Record {
            audience: a,
            records: vec![Incoming {
                envelope: p.envelope.clone(),
                plaintext: Some(p.open_with(book)),
            }],
            origin: Some(sibling(a)),
        })
    };
    // How many versions of this event wait for a seal in a store.
    let held = |store: &CoreStore, p: &Post| {
        let db = store.sync().unwrap();
        let slot = m.saved[&p.id()].slot();
        let versions = m.saved.values().filter(|r| r.slot() == slot);
        let rows = versions.filter_map(|r| db.record(a, r.post.id()).unwrap());
        rows.filter(|r| r.status == Status::HeldSeal).count() as u64
    };
    let limit = Limits::default().per_event;
    let mut refused = Vec::new();
    let mut rest = inputs.split_off(1);
    while let Some(input) = inputs.pop() {
        let records = !matches!(input, Input::Keys);
        let plan = match input {
            Input::Keys => {
                book.keys.clone_from(&m.book.keys);
                book.keys.retain(|k| k.audience_id == a);
                key_plan(&other, book.clone())
            }
            Input::Control(c) if c.fact.membership() => {
                let event = if c.fact.person().is_none() {
                    introduce(c.env.clone())
                } else {
                    Event::DmControl {
                        audience: a,
                        envelope: c.env.clone(),
                    }
                };
                let staged = other.sync().unwrap().stage(event).unwrap();
                action(Action::Trust {
                    staged,
                    origin: c.fact.person().map(|_| sibling(a)),
                })
            }
            Input::Control(c) => action(Action::Record {
                audience: a,
                records: vec![Incoming {
                    envelope: c.env.clone(),
                    plaintext: None,
                }],
                origin: Some(sibling(a)),
            }),
            Input::Post(p) => offer(p, &book),
        };
        let result = other.commit_tx_plan(&plan).unwrap();
        if result.sync.outcomes == [Outcome::RefusedCap] {
            // Too many versions of this event wait for a seal already. The
            // peer offers this one again in a later session.
            let Input::Post(p) = input else {
                panic!("only a post has this limit")
            };
            assert_eq!(held(&other, p), limit);
            refused.push(p);
        } else {
            let expected = vec![Outcome::Stored; usize::from(records)];
            assert_eq!(result.sync.outcomes, expected);
            if let Input::Post(p) = input {
                assert!(held(&other, p) <= limit);
            }
        }
        if !rest.is_empty() {
            inputs.push(rest.swap_remove(pick(tc, &rest)));
        }
    }
    for d in [seed_dev(1), seed_dev(2)] {
        while let Some(job) = {
            let db = other.sync().unwrap();
            db.job(JobKind::Recheck, Some(a), Some(d)).unwrap()
        } {
            let work = other.sync().unwrap().work(&job.position).unwrap();
            let opened = work.open.into_iter().map(|(id, env)| Opened {
                id,
                raw_hash: *blake3::hash(env.as_bytes()).as_bytes(),
                plaintext: m.saved[&id].post.open_with(&book),
            });
            let plan = action(Action::Page {
                position: job.position,
                opened: opened.collect(),
                seal: None,
            });
            other.commit_tx_plan(&plan).unwrap();
        }
    }
    // Shown here since before the removal of its author, and nobody has sealed
    // it. Only a login leaves it like that: it cannot seal it for others, so
    // elsewhere it waits for a confirmed device.
    let unsealed = |r: &model::Saved| {
        let bare = r.status == Status::Admitted
            && m.distrusted(a, r.slot().1)
            && m.sources(&r.post).is_empty();
        assert!(!bare || !m.sealer(a, seed_dev(1)), "it could have sealed");
        bare
    };
    // All seals are here now, so only a post that waits here too is refused.
    let mut waiting = BTreeSet::new();
    for p in refused {
        let plan = offer(p, &book);
        let result = other.commit_tx_plan(&plan).unwrap();
        if result.sync.outcomes == [Outcome::RefusedCap] {
            let r = &m.saved[&p.id()];
            assert!(
                r.status == Status::HeldSeal || unsealed(r),
                "a lost message"
            );
            assert_eq!(held(&other, p), limit);
            waiting.insert(p.id());
        } else {
            assert_eq!(result.sync.outcomes, [Outcome::Stored]);
            t.observed("N", "arrival", "refusedAtCap", "offeredAgain", "stored");
        }
    }
    let (here, there) = (store.sync().unwrap(), other.sync().unwrap());
    for r in posts().filter(|r| !waiting.contains(&r.post.id())) {
        let status =
            |db: &lalia_core::sync::Read<'_>| db.record(a, r.post.id()).unwrap().unwrap().status;
        if unsealed(r) {
            assert_eq!(status(&there), Status::HeldSeal);
            t.same("arrival", "held", "shownByLogin");
            continue;
        }
        assert_eq!(
            status(&there),
            status(&here),
            "arrival order changed a message"
        );
        let state = match r.status {
            Status::Admitted => "admitted",
            Status::HeldSeal => "held",
            Status::Key | Status::Blind | Status::Control => continue,
        };
        let d = r.slot().1;
        let mut sealers = m.sources(&r.post).into_iter();
        if !m.distrusted(a, d) {
            if m.departed(d) {
                t.same("arrival", state, "departedAuthor");
            }
        } else if state == "held" {
            t.same("arrival", state, "revokedAuthor");
        } else if sealers.all(|id| m.departed(m.controls[&id].env.signer)) {
            t.same("arrival", state, "departedSealer");
        } else {
            t.same("arrival", state, "presentSealer");
        }
    }
}

// End a generated history with a new enrollment of 2 under person 1.
// The normal generator assumes 2 authors as person 2, so do not issue
// new posts after this change. Old signatures keep their signed person.
pub(super) fn change_owner(h: &mut History, mut store: CoreStore, trace: &mut Trace) {
    let m = &h.model;
    let a = dm();
    let signer = seed_dev(2);
    if !m.body
        || !m.listed(signer)
        || !m
            .controls
            .values()
            .any(|c| c.env.signer == signer && c.fact.membership())
    {
        h.finish_sharing(store);
        return;
    }
    // All member devices now have the same owner. Include its marks, and
    // ignore every departure signed for the previous owner.
    let departed = m
        .controls
        .values()
        .filter_map(|c| Some((c.env.signer, c.fact.person()?)))
        .chain(m.marks.iter().copied())
        .any(|(d, person)| person == seed_member(1) && m.member(d));
    let devices = [seed_dev(1), signer, seed_dev(3)];
    let writes = |d| m.witnessed() && m.member(d) && m.active(d) && !departed;
    let db = store.sync().unwrap();
    assert_eq!(
        db.trust().roster().device_owner(signer),
        Some(seed_member(2))
    );
    let prior = db.inclusions(a, 0, K).unwrap();
    let mut plan = trust(&store, head_with_owner(m.head + 1, m.roles, 1));
    let mut book = m.book.clone();
    if devices.iter().any(|&d| m.writes(a, d) && !writes(d)) {
        for k in book.keys.iter_mut().filter(|k| k.audience_id == a) {
            k.is_outbound = false;
        }
        if book != m.book {
            plan.key_base = Some(db.key_base());
            plan.key_book = Some(book.clone());
        }
    }
    let mut next = m.clone();
    next.second_owner = 1;
    next.sharing_policy(m);
    // The change of owner affects both channels as well as the DM.
    for k in &mut book.keys {
        if !k.audience_id.is_group_dm_id()
            && m.writes(k.audience_id, signer)
            && !next.writes(k.audience_id, signer)
        {
            k.is_outbound = false;
        }
    }
    assert_eq!(next.book, book);
    let result = store.commit_tx_plan(&plan).unwrap();
    let Some(Change::Roster { dropped, added, .. }) = result.sync.authority else {
        panic!("missing owner change");
    };
    assert!(dropped.is_empty() && added.is_empty());
    assert!(result.sync.included.is_empty() && result.assigned_nrs.is_empty());
    let db = store.sync().unwrap();
    let current = db.trust();
    assert_eq!(current.roster().version(), m.head + 1);
    assert_eq!(current.roster().device_owner(signer), Some(seed_member(1)));
    assert_eq!(db.inclusions(a, 0, K).unwrap(), prior);
    assert_eq!(db.high_water(a).unwrap(), m.high[&a]);
    assert_eq!(db.unconfirmed(a).unwrap(), h.seen.remaining);
    assert_eq!(db.receipt(a, &request(false)).unwrap(), m.leave);
    assert_eq!(store.load_key_book().unwrap(), book);
    assert_eq!(
        store.access_grants().unwrap().contains(&a),
        writes(seed_dev(1))
    );
    check_slots(current, m);
    for (&id, c) in &m.controls {
        if c.env.signer == signer && c.fact.membership() {
            assert_eq!(h.seen.slots[&(signer, c.fact.person())], Some(id));
            let old = &h.seen.rows[&id];
            assert!(old.sequence.is_some() && !old.damaged);
            let row = db.record(a, id).unwrap().unwrap();
            assert_eq!(row.raw, c.env.as_bytes());
            assert_eq!((row.signer, row.kind, row.damage), (signer, old.kind, None));
            assert_eq!((row.sequence, row.origin), (old.sequence, old.origin));
            trace.same("membership", "intact", "ownerChange");
        }
    }
    for device in devices {
        let rights = current.rights(device, a);
        assert_eq!(
            (rights.reads, rights.writes),
            (writes(device), writes(device))
        );
    }
    let shares = sharing::check(&store, &next, &db.jobs(0).unwrap());
    if sharing::transition(m, &next, h.seen.generation, &h.seen.shares, &shares) {
        assert!(result.sync.work);
    }
    sharing::finish(&mut store, &mut next, &mut h.attempted);
}

pub(super) fn check(store: &CoreStore, m: &Model) -> Option<Receipt> {
    let read = store.sync().unwrap();
    let a = dm();
    check_trust(read.trust(), m);
    if !m.body && (!m.marks.is_empty() || m.controls.values().any(|c| c.fact.membership())) {
        // A staged, uncommitted Introduce exposes dormant slots, including
        // ineffective marks which are no departure under this head.
        let saved = m
            .controls
            .values()
            .find(|c| c.env.signer == seed_dev(3) && matches!(c.fact, ControlFact::Witness));
        let env = saved.map_or_else(|| witness(3, 0), |c| c.env.clone());
        let staged = read.stage(introduce(env.clone())).unwrap();
        let mut probe = m.clone();
        let offered = Control {
            a,
            env,
            fact: ControlFact::Witness,
            received: 0,
            damaged: false,
            charge: 0,
            inclusion: None,
        };
        probe.membership(offered.clone(), None);
        assert_eq!(
            Some(staged.change().clone()),
            expected_change(&Operation::Introduce(offered), m, &probe)
        );
        check_trust(staged.trust(), &probe);
        assert!(read.trust().body(a).is_none());
    }
    let receipt = read.receipt(a, &request(false)).unwrap();
    assert_eq!(receipt, m.leave);
    if m.leave.is_some() {
        let error = read.receipt(a, &request(true)).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<CommitError>(),
            Some(CommitError::Conflict)
        ));
    }
    receipt
}

// Any author may have left, so everything comes through a present device.
fn sibling(a: AudienceId) -> Session {
    Session {
        peer: seed_dev(3),
        ..session(a)
    }
}
