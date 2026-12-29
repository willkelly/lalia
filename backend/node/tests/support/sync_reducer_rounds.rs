//! Small, changing Ids pages. The composed peer history has one stable
//! membership slot and only the receiver at L is short of room. Here the
//! slots can change on the wire and either receiver can have a recount due.
use super::*;
use lalia_proto::ids::{KeyId, Nonce};
use lalia_proto::sync::{Ack, Outcome, RecordBatch};
use lalia_proto::sync_gate::{EncryptedEntryBody, FeatureLabel, sign_encrypted_entry};

#[path = "sync_reducer_batches.rs"]
mod batches;
#[path = "sync_reducer_refusal.rs"]
mod refusal;

type Page = BTreeMap<Key, SignedEnvelope>;

fn keys(page: &Page) -> Vec<Key> {
    page.keys().rev().copied().collect()
}

fn entry(a: AudienceId, author: usize, seq: u64, hour: i64) -> (Key, SignedEnvelope) {
    sized_entry(a, author, seq, hour, 32)
}

fn sized_entry(
    a: AudienceId,
    author: usize,
    seq: u64,
    hour: i64,
    size: usize,
) -> (Key, SignedEnvelope) {
    let mut nonce = [0; 12];
    nonce[..8].copy_from_slice(&seq.to_be_bytes());
    let body = EncryptedEntryBody {
        network_id: network(),
        audience_id: a,
        event_id: common::seed_event(seq),
        key_id: KeyId::from_bytes([SEEDS[author]; 16]),
        nonce: Nonce::from_bytes(nonce),
        ciphertext: vec![71; size].into(),
        blob_hash: None,
        feature: Some(FeatureLabel::Chat),
        author_seq: Some(seq),
        stream_id: None,
        hour: Some(hour),
        erase: Default::default(),
    };
    let env = sign_encrypted_entry(&seed_sk(SEEDS[author]), &body).unwrap();
    (Key::Entry(Hour::new(hour).unwrap(), record_id(&env)), env)
}

fn scope(l: &mut Side, h: &mut Side, scope: SyncScope) {
    h.frame(l.send(Message::Scope(scope), &[]), &[]);
    let next = [Range::whole(Set::Keys)];
    let next = if scope == SyncScope::Full {
        &next[..]
    } else {
        &[]
    };
    l.frame(h.send(Message::Scope(scope), next), next);
}

fn full(l: &mut Side, h: &mut Side, t: &mut Trace) {
    let a = l.start.binding.id.audience;
    let witness = sign_attestation(&seed_sk(SEEDS[0]), a).unwrap();
    equal(
        l,
        h,
        &[Range::whole(Set::Membership)],
        &[],
        &[Key::Id(record_id(&witness))],
        t,
    );
    scope(l, h, SyncScope::Full);
}

fn entries(l: &mut Side, h: &mut Side, t: &mut Trace) {
    full(l, h, t);
    equal(
        l,
        h,
        &[Range::whole(Set::Keys)],
        &[Range::whole(Set::Entries)],
        &[],
        t,
    );
}

// All entries predate a head under which devices 2 and 3 have become
// blind holders. Check the old writer right on the very same DM.
fn holders(tc: &TestCase, body: &DmBody, min_cut: i64) -> [Side; 2] {
    let old = TestRosterBuilder::new(network(), 250)
        .member(1, Role::Founder, true)
        .device(SEEDS[0], 1, true)
        .member(2, Role::Member, true)
        .device(SEEDS[1], 2, true)
        .device(SEEDS[2], 2, true)
        .device(SEEDS[3], 2, true)
        .sign();
    let (head, new) = roster(2, &DEVICES[2..]);
    let a = body.id();
    [(0, 2), (2, 0)].map(|(local, peer)| {
        let mut trust = Trust::new(network(), seed_dev(250), DEVICES[local]);
        trust::step_mut(&mut trust, trust::Event::Roster(old.clone())).unwrap();
        trust
            .restore_dm(
                a,
                body.clone(),
                [sign_attestation(&seed_sk(SEEDS[0]), a).unwrap()],
                [],
            )
            .unwrap();
        for d in &DEVICES[2..] {
            assert!(trust.rights(*d, a).writes);
        }
        trust::step_mut(&mut trust, trust::Event::Roster(new.clone())).unwrap();
        for d in &DEVICES[2..] {
            let rights = trust.rights(*d, a);
            assert!(!rights.reads && !rights.writes);
            assert_eq!(rights.syncs, SyncScope::Full);
        }
        Side::open(
            DEVICES[local],
            DEVICES[peer],
            a,
            trust,
            head,
            tc.draw(gs::integers::<i64>().min_value(min_cut).max_value(600)),
        )
    })
}

fn membership(tc: &TestCase, body: &DmBody) -> ([Side; 2], [Page; 2], SignedEnvelope) {
    let a = body.id();
    let witness = sign_attestation(&seed_sk(SEEDS[0]), a).unwrap();
    let n = u64::from(tc.draw(gs::integers::<u16>()));
    let mut lefts = [1, 2, 3].map(|i| common::signed_left(SEEDS[0], a, 1, Some(n + i)));
    lefts.sort_by_key(record_id);
    let [fresh, mut lo, mut hi] = lefts;
    if tc.draw(gs::booleans()) {
        std::mem::swap(&mut lo, &mut hi);
    }
    let pages = [lo, hi].map(|left| {
        Page::from([
            (Key::Id(record_id(&witness)), witness.clone()),
            (Key::Id(record_id(&left)), left),
        ])
    });
    let sides = std::array::from_fn(|i| {
        let mut trust = trust_for(DEVICES[i]);
        trust
            .restore_dm(a, body.clone(), pages[i].values().cloned(), [])
            .unwrap();
        assert_eq!(trust.session(DEVICES[1 - i], a), SyncScope::Controls);
        Side::open(
            DEVICES[i],
            DEVICES[1 - i],
            a,
            trust,
            INITIAL.0,
            tc.draw(gs::integers::<i64>().min_value(2).max_value(500)),
        )
    });
    (sides, pages, fresh)
}

fn winner(side: &Side) -> Option<Key> {
    side.trust
        .membership_winner(
            side.start.binding.id.audience,
            DEVICES[0],
            Some(seed_member(1)),
        )
        .map(Key::Id)
}

fn install(side: &mut Side, env: &SignedEnvelope) -> Outcome {
    let audience = side.start.binding.id.audience;
    let before = winner(side).unwrap();
    let id = record_id(env);
    let change = trust::step_mut(
        &mut side.trust,
        trust::Event::DmControl {
            audience,
            envelope: env.clone(),
        },
    )
    .unwrap();
    if before.id() == id {
        assert_eq!(change, trust::Change::Unchanged);
        assert_eq!(winner(side), Some(before));
        Outcome::Stored
    } else if before.id() < id {
        assert_eq!(
            change,
            trust::Change::Superseded {
                winner: before.id()
            }
        );
        assert_eq!(winner(side), Some(before));
        Outcome::Superseded
    } else {
        assert!(
            matches!(change,trust::Change::Dm {record:Some(k),replaced:Some(old),departure_changed:false,availability_changed:false,..} if k==id && old==before.id())
        );
        assert_eq!(winner(side), Some(Key::Id(id)));
        Outcome::Stored
    }
}

// A request may race repair, damage, or another peer's lower winner.
// Keep the advertised id fixed across all of them.
fn change_slot(tc: &TestCase, h: &mut Side, key: Key, fresh: &SignedEnvelope) {
    assert_eq!(winner(h), Some(key));
    match pick(tc, &[0, 1, 2]) {
        0 => {}
        1 => assert_eq!(install(h, fresh), Outcome::Stored),
        _ => {
            let audience = h.start.binding.id.audience;
            let change = trust::step_mut(
                &mut h.trust,
                trust::Event::Damage {
                    audience,
                    signer: DEVICES[0],
                    person: Some(seed_member(1)),
                    record: key.id(),
                },
            )
            .unwrap();
            assert!(
                matches!(change,trust::Change::Dm {record:None,replaced:Some(k),departure_changed:false,availability_changed:false,..} if k==key.id())
            );
            assert_eq!(winner(h), None);
            assert_eq!(
                h.trust.rights(DEVICES[0], audience).syncs,
                SyncScope::Controls
            );
        }
    }
}

fn advertise(l: &mut Side, h: &mut Side, r: Range, pages: &[Page; 2], t: &mut Trace) {
    let [local, remote] = pages.each_ref().map(keys);
    assert_ne!(local, remote);
    select(l, h, &[r], summary(&local));
    h.step(Input::Fingerprint(summary(&remote)), &[r]);
    assert!(matches!(h.work,Work::Keys(x,None) if x==r));
    h.step(saved(remote.clone()), &[r]);
    if r.set() == Set::Membership {
        for &k in &remote {
            assert!(matches!(h.work,Work::Original(x) if x==k));
            h.step(Input::Original(Some(pages[1][&k].clone())), &[r]);
        }
    }
    l.frame(h.send(Message::Ids(remote.clone()), &[r]), &[r]);
    assert!(matches!(l.work,Work::Keys(x,None) if x==r));
    if remote.is_empty() {
        t.observed("R", "select", "pending", "unequalZero", "ids");
    }
    l.step(saved(local), &[r]);
}

fn records(
    sender: &mut Side,
    receiver: &mut Side,
    stack: &[Range],
    rows: &[(Key, SignedEnvelope)],
    recount: &BTreeSet<DeviceId>,
    t: &mut Trace,
) -> Message {
    let r = *stack.last().unwrap();
    let mut batch = RecordBatch::default();
    for (key, env) in rows {
        assert!(matches!(sender.work,Work::Original(k) if k==*key));
        assert!(batch.push(env).unwrap());
        sender.step(Input::Original(Some(env.clone())), stack);
    }
    let frame = sender.send(Message::Records(batch.clone()), stack);
    assert!(matches!(sender.work, Work::Read));
    t.observed("R", "round", "waiting", "outstandingOutcome", "waiting");
    receiver.frame(frame, stack);
    let Work::Commit(incoming) = &receiver.work else {
        panic!("expected commit")
    };
    assert_eq!(incoming.membership, r.set() == Set::Membership);
    assert_eq!(incoming.batch, batch);
    let mut acks = vec![];
    for (key, env) in rows {
        let outcome = if r.set() == Set::Membership {
            install(receiver, env)
        } else if recount.contains(&env.signer) {
            let entry = receiver
                .trust
                .entry(receiver.start.binding.id.audience, env)
                .unwrap();
            assert_eq!(Key::Entry(entry.hour(), entry.id()), *key);
            assert_eq!(
                receiver.trust.classify(&entry, Default::default()),
                trust::Eligibility::Held(trust::Hold::Seal)
            );
            Outcome::RefusedCap
        } else {
            Outcome::Stored
        };
        acks.push(Ack {
            id: key.id(),
            outcome,
        });
    }
    receiver.step(
        Input::Committed(acks.iter().map(|a| a.outcome).collect()),
        stack,
    );
    let Work::Send(actual) = &receiver.work else {
        panic!("expected Ack")
    };
    assert_eq!(actual, &Message::Ack(acks));
    actual.clone()
}

// Only account for acknowledgements the sender actually received. The
// proof cut is public at Done; the intermediate own-refusal bit isn't.
fn acknowledged(
    msg: Message,
    rows: &[(Key, SignedEnvelope)],
    refused: &mut BTreeSet<DeviceId>,
    requesting: bool,
    comparing: bool,
    t: &mut Trace,
) {
    if let Message::Superseded(id) = msg {
        assert!(requesting);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0.id(), id);
        if comparing {
            t.observed("R", "merge", "requesting", "lowerIntact", "comparing");
        }
        return;
    }
    let Message::Ack(acks) = msg else {
        panic!("missing outcomes")
    };
    assert_eq!(acks.len(), rows.len());
    for (ack, (key, env)) in acks.into_iter().zip(rows) {
        assert_eq!(ack.id, key.id());
        assert_eq!(ack.id, record_id(env));
        if ack.outcome == Outcome::RefusedCap {
            refused.insert(env.signer);
        }
        if comparing {
            let (from, event) = match (requesting, ack.outcome) {
                (true, Outcome::Stored) => ("requesting", "record"),
                (true, Outcome::RefusedCap) => ("requesting", "recordRefusedHere"),
                (true, Outcome::Superseded) => continue,
                (false, Outcome::Stored) => ("sending", "stored"),
                (false, Outcome::RefusedCap) => ("sending", "refused"),
                (false, Outcome::Superseded) => ("sending", "superseded"),
            };
            t.observed("R", "merge", from, event, "comparing");
        }
    }
}

// Entries need one round per direction, however the sides interleave:
// first the records only L has, then one Request for those only H has.
// Membership takes the highest key first, one key per round.
fn run_page(
    tc: &TestCase,
    ends: &mut [Side; 2],
    mut pages: [Page; 2],
    fresh: Option<SignedEnvelope>,
    t: &mut Trace,
) -> Option<[BTreeSet<DeviceId>; 2]> {
    let [l, h] = ends;
    let r = Range::whole(if fresh.is_some() {
        Set::Membership
    } else {
        Set::Entries
    });
    let recount = [DEVICES[2], DEVICES[3]]
        .into_iter()
        .filter(|_| tc.draw(gs::booleans()))
        .collect();
    let mut refused = [BTreeSet::new(), BTreeSet::new()];
    advertise(l, h, r, &pages, t);
    let [local, remote] = &mut pages;
    loop {
        let top = |p: &Page| p.keys().next_back().copied();
        while !local.is_empty() && top(local) == top(remote) {
            local.pop_last();
            remote.pop_last();
        }
        if local.is_empty() && remote.is_empty() {
            break;
        }
        let only_local = local.keys().any(|k| !remote.contains_key(k));
        let requesting = if fresh.is_some() {
            top(remote) > top(local)
        } else {
            !only_local
        };
        let mut rows = vec![];
        let mut replaced = None;
        let mut superseded = false;
        if requesting {
            if fresh.is_some() {
                rows.push(remote.pop_last().unwrap());
            } else {
                rows.extend(remote.extract_if(.., |k, _| !local.contains_key(k)));
                rows.reverse();
            }
            let msg = l.send(
                Message::Request(rows.iter().map(|row| row.0).collect()),
                &[r],
            );
            assert!(matches!(l.work, Work::Read));
            t.observed("R", "merge", "comparing", "remoteOnly", "requesting");
            t.observed("R", "round", "waiting", "outstandingRequest", "waiting");
            if let Some(new) = &fresh {
                let k = rows[0].0;
                assert_eq!(rows.len(), 1);
                change_slot(tc, h, k, new);
                if winner(h).is_none() {
                    assert!(matches!(h.work, Work::Read));
                    assert!(matches!(
                        h.walk.step(&h.trust, Input::Frame(msg)),
                        Err(Reason::Restart)
                    ));
                    assert_eq!(h.walk.ranges(), [r]);
                    t.observed("R", "merge", "requesting", "damagedNoWinner", "restart");
                    return None;
                }
                superseded = winner(h).unwrap() < k;
                let cached = winner(l).unwrap();
                if local.contains_key(&cached) && tc.draw(gs::booleans()) {
                    assert_eq!(install(l, new), Outcome::Stored);
                    local.remove(&cached);
                    let now = winner(l).unwrap();
                    assert!(now < cached && cached < k);
                    local.insert(now, new.clone());
                    replaced = Some(now);
                }
            }
            h.frame(msg, &[r]);
        } else {
            if fresh.is_some() {
                rows.push(local.pop_last().unwrap());
            } else {
                rows.extend(local.extract_if(.., |k, _| !remote.contains_key(k)));
                rows.reverse();
            }
            assert!(matches!(l.work,Work::Original(k) if k==rows[0].0));
        }
        let (response, sent_by_l) = if superseded {
            (Message::Superseded(rows[0].0.id()), false)
        } else if requesting {
            (records(h, l, &[r], &rows, &recount, t), true)
        } else {
            let ack = records(l, h, &[r], &rows, &recount, t);
            t.observed("R", "merge", "comparing", "localOnly", "sending");
            (ack, false)
        };
        // After an Ack, a common suffix settles Entries immediately.
        // Membership first discards and re-reads any cached local keys.
        let done = local.keys().eq(remote.keys()) && (fresh.is_none() || local.is_empty());
        let stack: &[Range] = if done { &[] } else { std::slice::from_ref(&r) };
        let received = if sent_by_l {
            let msg = l.send(response, stack);
            h.frame(msg.clone(), &[r]);
            msg
        } else {
            let msg = h.send(response, &[r]);
            l.frame(msg.clone(), stack);
            msg
        };
        assert!(matches!(h.work, Work::Read));
        let comparing = matches!(
            l.work,
            Work::Keys(..) | Work::Original(_) | Work::Send(Message::Request(_))
        );
        assert_eq!(comparing, !done);
        acknowledged(
            received,
            &rows,
            &mut refused[usize::from(requesting)],
            requesting,
            comparing,
            t,
        );
        if fresh.is_some() && !local.is_empty() {
            assert!(matches!(l.work,Work::Keys(x,Some(k)) if x==r && k==rows[0].0));
            let end = keys(local) == keys(remote);
            l.step(
                saved(keys(local)),
                if end { &[] } else { std::slice::from_ref(&r) },
            );
            if let Some(new) = replaced {
                assert!(matches!(l.work,Work::Original(k) if k==new));
                t.observed("R", "merge", "comparing", "cachedReplacement", "comparing");
            }
        }
    }
    h.frame(l.send(Message::End(r), &[]), &[]);
    t.observed("R", "select", "ids", "end", "settled");
    t.observed("R", "round", "waiting", "allSettled", "complete");
    Some(refused)
}

fn interrupt(s: &mut Side, t: &mut Trace) {
    let b = s.start.binding;
    assert_eq!(s.pair.state(), State::Open(s.start, Stage::Walking));
    assert!(s.walk.ranges().is_empty());
    assert!(matches!(
        s.work,
        Work::Read | Work::Send(Message::Done { .. })
    ));
    s.keeper.ended(b.handle, 0, 0, Failure::Transport);
    let facts = Facts {
        keeper: &s.keeper,
        trust: &s.trust,
        cut: s.start.cut,
        observed: s.start.observed,
        ready: Ok(true),
    };
    assert_eq!(
        s.pair.step(&facts, Event::Lost(b.handle)),
        [Effect::Cancel(b, Reason::Restart)]
    );
    assert_eq!(s.pair.state(), State::Idle(Reason::Restart));
    assert!(!s.pair.current(b));
    assert!(!s.pair.in_sync(&s.keeper, &s.trust));
    t.observed("R", "done", "waiting", "interruption", "cancelled");
    t.observed("R", "qualify", "undecided", "interrupted", "noProof");
}

fn finish(s: &mut Side, full: bool, complete: bool, refused: &BTreeSet<DeviceId>, t: &mut Trace) {
    let id = s.start.binding.id;
    let local = s.local;
    let reader = s.trust.rights(id.peer, id.audience).reads;
    let (event, proof) = if !full {
        ("controls", false)
    } else if !reader {
        ("blindRecipient", false)
    } else if refused.contains(&local) {
        ("ownRefusal", false)
    } else if !refused.is_empty() {
        ("relayOnlyReader", true)
    } else {
        assert_eq!(local, DEVICES[2]);
        assert!(!s.trust.rights(local, id.audience).writes);
        ("formerWriterReader", true)
    };
    s.check_proof(full, complete, proof);
    let Work::Complete(c) = &s.work else {
        unreachable!()
    };
    let facts = Facts {
        keeper: &s.keeper,
        trust: &s.trust,
        cut: s.start.cut,
        observed: s.start.observed,
        ready: Ok(true),
    };
    assert_eq!(s.pair.state(), State::Open(s.start, Stage::Walking));
    assert!(
        s.pair
            .step(&facts, Event::Done(s.start.binding, c.scope, c.complete))
            .is_empty()
    );
    assert_eq!(
        s.pair.state(),
        State::Open(
            s.start,
            Stage::Push {
                scope: c.scope,
                complete
            }
        )
    );
    assert_eq!(s.pair.in_sync(&s.keeper, &s.trust), complete);
    t.observed(
        "R",
        "qualify",
        "undecided",
        event,
        if c.full_cut.is_some() {
            "proof"
        } else {
            "noProof"
        },
    );
}

pub(super) fn history(tc: &TestCase, t: &mut Trace) {
    page_history(tc, t);
    refusal::history(tc, t);
}

fn page_history(tc: &TestCase, t: &mut Trace) {
    let body = group(tc.draw(gs::integers::<u32>()));
    let full = tc.draw(gs::booleans());
    let (mut ends, pages, fresh) = if full {
        let mut pages = [Page::new(), Page::new()];
        let n = tc.draw(gs::integers::<u64>().min_value(1).max_value(12));
        for seq in 1..=n {
            let author = pick(tc, &[0, 2, 3]);
            let hour = tc.draw(gs::integers::<i64>().min_value(-4).max_value(4));
            let (key, env) = entry(body.id(), author, seq, hour);
            let where_present = if seq == 1 {
                pick(tc, &[1, 2])
            } else {
                pick(tc, &[1, 2, 3])
            };
            for (i, page) in pages.iter_mut().enumerate() {
                if where_present & (1 << i) != 0 {
                    page.insert(key, env.clone());
                }
            }
        }
        let mut ends = holders(tc, &body, 16);
        let [l, h] = &mut ends;
        entries(l, h, t);
        (ends, pages, None)
    } else {
        let (ends, pages, fresh) = membership(tc, &body);
        (ends, pages, Some(fresh))
    };
    let Some(refused) = run_page(tc, &mut ends, pages, fresh, t) else {
        return;
    };
    let [l, h] = &mut ends;
    if !full {
        scope(l, h, SyncScope::Controls);
    }
    let complete = refused.iter().all(BTreeSet::is_empty);
    let done = Message::Done { complete };
    let first = l.send(done.clone(), &[]);
    assert!(matches!(l.work, Work::Read));
    h.frame(first, &[]);
    assert!(matches!(&h.work,Work::Send(msg) if msg==&done));
    match tc.draw(gs::integers::<u8>().max_value(9)) {
        0 => return interrupt(l, t),
        1 => return interrupt(h, t),
        _ => {}
    }
    let reply = h.send(done, &[]);
    finish(h, full, complete, &refused[1], t);
    l.frame(reply, &[]);
    finish(l, full, complete, &refused[0], t);
    if !complete {
        t.observed("R", "stage", "done", "refused", "incomplete");
    }
}

// The scripted responder changes only one property of its answer. In
// particular the wrong-hour case retains the signed id and the wrong-id
// case retains the signed hour. Both pass frame decoding and verification.
pub(super) fn invalid(tc: &TestCase, t: &mut Trace) {
    let body = group(tc.draw(gs::integers::<u32>()));
    let mut l = Side::new(
        0,
        &body,
        false,
        tc.draw(gs::integers::<i64>().min_value(1).max_value(500)),
    );
    let mut h = Side::new(
        1,
        &body,
        false,
        tc.draw(gs::integers::<i64>().min_value(1).max_value(500)),
    );
    // Keep the scripted peer's setup out of the ordinary R counts.
    let mut setup = Trace::default();
    entries(&mut l, &mut h, &mut setup);
    let a = body.id();
    let r = Range::whole(Set::Entries);
    let mut page = Page::new();
    let hour = tc.draw(gs::integers::<i64>().min_value(-10).max_value(10));
    let n = tc.draw(gs::integers::<u64>().min_value(2).max_value(8));
    for seq in 1..=n + 1 {
        let (key, env) = entry(a, pick(tc, &[0, 1]), seq, hour);
        page.insert(key, env);
    }
    let fault = pick(
        tc,
        &[
            "wrongHour",
            "wrongKey",
            "wrongOrder",
            "unknownKind",
            "earlyEnd",
        ],
    );
    let on_ack = fault == "earlyEnd"
        || matches!(fault, "wrongKey" | "wrongOrder") && tc.draw(gs::booleans());
    let index = tc.draw(gs::integers::<usize>().max_value(page.len() - 2));
    // Reserve an adjacent key so substituting it preserves strict order.
    let spare_key = keys(&page)[index + 1];
    let spare = page.remove(&spare_key).unwrap();
    let mut advertised = keys(&page);
    let mut answer: Vec<_> = page.values().rev().cloned().collect();
    if !on_ack {
        match fault {
            "wrongHour" => {
                advertised[0] = Key::Entry(Hour::new(hour + 1).unwrap(), advertised[0].id())
            }
            "wrongKey" => answer[index] = spare,
            "wrongOrder" => answer.swap(index, (index + 1) % advertised.len()),
            "unknownKind" => {}
            _ => unreachable!(),
        }
    }
    select(&mut l, &mut h, &[r], summary(&[]));
    h.step(Input::Fingerprint(summary(&advertised)), &[r]);
    assert!(matches!(h.work,Work::Keys(x,None) if x==r));
    h.step(saved(advertised.clone()), &[r]);
    l.frame(h.send(Message::Ids(advertised.clone()), &[r]), &[r]);
    assert!(matches!(l.work,Work::Keys(x,None) if x==r));
    l.step(Input::Keys(vec![]), &[r]);
    h.frame(l.send(Message::Request(advertised.clone()), &[r]), &[r]);
    assert!(matches!(h.work,Work::Original(k) if k==advertised[0]));
    assert!(matches!(l.work, Work::Read));
    if on_ack {
        // Unlike End during the Original read, this premature End arrives
        // when H is actually reading the wire, with the batch unsettled.
        let rows: Vec<_> = page.into_iter().rev().collect();
        let msg = records(&mut h, &mut l, &[r], &rows, &BTreeSet::new(), &mut setup);
        if fault == "earlyEnd" {
            h.reject(Message::End(r), t, "stack", "ids", "earlyEnd");
            return;
        }
        let Message::Ack(mut acks) = msg else {
            unreachable!()
        };
        if fault == "wrongKey" {
            acks[index].id = spare_key.id();
        } else {
            acks.swap(index, (index + 1) % advertised.len());
        }
        let bad = Message::Ack(acks);
        let decoded = Message::decode(&bad.encode().unwrap()).unwrap();
        assert_eq!(decoded, bad);
        h.reject(decoded, t, "round", "waiting", fault);
        return;
    }
    let ids: Vec<_> = answer.iter().map(record_id).collect();
    assert_eq!(ids.windows(2).all(|w| w[0] > w[1]), fault != "wrongOrder");
    assert_eq!(
        ids.iter()
            .all(|&id| page.contains_key(&Key::Entry(Hour::new(hour).unwrap(), id))),
        fault != "wrongKey"
    );
    let mut batch = RecordBatch::default();
    for env in answer {
        let e = l.trust.entry(a, &env).unwrap();
        assert_eq!(e.hour().value(), hour);
        assert_eq!(e.id(), record_id(&env));
        assert!(batch.push(&env).unwrap());
    }
    let msg = Message::Records(batch);
    let mut raw = msg.encode().unwrap();
    let decoded = Message::decode(&raw).unwrap();
    assert_eq!(decoded, msg);
    if fault == "unknownKind" {
        // No Message variant exists for an unknown kind. Exercise the
        // public frame boundary while L is awaiting these exact records.
        assert_eq!(&raw[4..7], &[0xa2, 0, 15]);
        raw[6] = pick(tc, &[21, 22, 23]);
        assert_eq!(
            Message::decode(&raw),
            Err(lalia_proto::link::FrameError::UnknownKind(raw[6]))
        );
        assert_eq!(l.walk.ranges(), [r]);
        t.observed("RD", "round", "waiting", "unknownKind", "protocol");
    } else {
        l.reject(decoded, t, "round", "waiting", fault);
    }
}
