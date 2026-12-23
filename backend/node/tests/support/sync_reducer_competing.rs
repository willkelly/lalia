//! Controls after a damaged left on both sides. Independent sources can
//! restore different originals for that slot while a push is in flight.
use super::*;

struct Log {
    high: i64,
    rows: Vec<Row>,
}

impl Log {
    fn insert(&mut self, row: &Row, origin: Option<Session>) {
        self.high += 1;
        self.rows.push(Row {
            seq: self.high,
            origin,
            outcome: Outcome::Stored,
            ..row.clone()
        });
    }

    fn winner(&self, signer: DeviceId) -> Option<Key> {
        // Only L's signed left and H's signed attestation change.
        let mut winners = self
            .rows
            .iter()
            .filter(|r| r.set == Set::Membership && r.env.signer == signer);
        let first = winners.next().map(|r| r.key);
        assert!(winners.next().is_none());
        first
    }

    fn outcome(&self, row: &Row) -> Outcome {
        if self.winner(row.env.signer).is_some_and(|k| k < row.key) {
            Outcome::Superseded
        } else {
            Outcome::Stored
        }
    }

    fn apply(&mut self, trust: &mut Trust, session: Session, row: &Row, remote: bool) {
        let a = session.audience;
        let signer = row.env.signer;
        let person = (signer == DEVICES[0]).then(|| seed_member(1));
        let old = self.winner(signer);
        assert_eq!(trust.membership_winner(a, signer, person), old.map(Key::id));
        let result = trust::step_mut(
            trust,
            trust::Event::DmControl {
                audience: a,
                envelope: row.env.clone(),
            },
        )
        .unwrap();
        if let Some(winner) = old.filter(|&k| k < row.key) {
            assert_eq!(
                result,
                trust::Change::Superseded {
                    winner: winner.id()
                }
            );
        } else if old == Some(row.key) {
            assert_eq!(result, trust::Change::Unchanged);
        } else {
            assert!(matches!(result,trust::Change::Dm{
                record:Some(id),replaced,availability_changed:false,departure_changed:false,..
            } if id==row.key.id() && replaced==old.map(Key::id)));
            self.rows.retain(|r| Some(r.key) != old);
            self.insert(row, remote.then_some(session));
        }
        assert_eq!(
            trust.membership_winner(a, signer, person),
            self.winner(signer).map(Key::id)
        );
        assert_eq!(trust.session(session.peer, a), SyncScope::Controls);
    }
}

#[derive(Clone, Copy)]
enum Action {
    Include(usize),
    Scan(usize),
    Answer,
}

fn member(env: SignedEnvelope) -> Row {
    Row {
        seq: 0,
        origin: None,
        set: Set::Membership,
        key: Key::Id(record_id(&env)),
        env,
        outcome: Outcome::Stored,
    }
}

#[test]
fn controls_push_competing_repairs_and_skip_data() {
    evidence::histories("reducer-controls", 100, |tc, t| {
        let body = group(u32::from(tc.draw(gs::integers::<u16>())));
        let a = body.id();
        // Historical signatures precede the departure. The live
        // controls-only peers cannot sign another departure now.
        let mut author = trust_for(DEVICES[0]);
        trust::step_mut(&mut author, introduction(&body, 0, DEVICES[1])).unwrap();
        let cut = tc.draw(gs::integers::<i64>().min_value(1).max_value(1000));
        let mut peers = endpoints(&body, false, cut, t);
        let mut logs = peers.each_ref().map(|(end, _)| Log {
            high: end.cursor,
            rows: vec![],
        });
        let mut arrivals = Vec::new();
        let mut best = None;
        for n in 1..=tc.draw(gs::integers::<u64>().min_value(2).max_value(6)) {
            let row = member(common::signed_left(SEEDS[0], a, 1, Some(n)));
            best = Some(best.map_or(row.key, |k: Key| k.min(row.key)));
            arrivals.push((pick(&tc, &[0, 1]), row));
        }
        let witness = member(sign_attestation(&seed_sk(SEEDS[1]), a).unwrap());
        arrivals.push((1, witness.clone()));
        for n in 1..=tc.draw(gs::integers::<i64>().min_value(1).max_value(5)) {
            let (set, (key, env)) = if tc.draw(gs::booleans()) {
                (Set::Entries, entry(a, 1, cut + n, 32))
            } else {
                (Set::Keys, control(a, 1, cut + n))
            };
            arrivals.push((
                pick(&tc, &[0, 1]),
                Row {
                    seq: 0,
                    origin: None,
                    set,
                    key,
                    env,
                    outcome: Outcome::Stored,
                },
            ));
        }
        let mut outstanding: Option<(usize, Flight)> = None;
        loop {
            let mut actions: Vec<_> = (0..arrivals.len()).map(Action::Include).collect();
            if outstanding.is_some() {
                actions.push(Action::Answer);
            } else {
                for (i, (end, _)) in peers.iter().enumerate() {
                    assert!(end.push.ready());
                    if end.push.cursor() < logs[i].high {
                        actions.push(Action::Scan(i));
                    }
                }
            }
            if actions.is_empty() {
                break;
            }
            match pick(&tc, &actions) {
                Action::Include(index) => {
                    let (i, row) = arrivals.swap_remove(index);
                    let (end, trust) = &mut peers[i];
                    if row.set == Set::Membership {
                        logs[i].apply(trust, end.session, &row, false);
                    } else {
                        logs[i].insert(&row, None);
                    }
                }
                Action::Scan(i) => {
                    let log = &logs[i];
                    if let Some(f) = peers[i].0.send(&log.rows, log.high, t) {
                        assert_eq!(f.sent.len(), 1);
                        assert_eq!(f.sent[0].set, Set::Membership);
                        outstanding = Some((i, f));
                    }
                }
                Action::Answer => {
                    let (i, mut f) = outstanding.take().unwrap();
                    let j = 1 - i;
                    let (receiver, trust) = &mut peers[j];
                    f.sent[0].outcome = logs[j].outcome(&f.sent[0]);
                    let mut staged = trust.clone();
                    let session = receiver.session;
                    let acks = receiver.answer(trust, &f, |batch| {
                        logs[j].apply(&mut staged, session, &batch[0], true);
                    });
                    *trust = staged;
                    let (sender, trust) = &mut peers[i];
                    sender.settle(&keeper(DEVICES[i], trust), trust, f, &acks, t);
                }
            }
        }
        for ((end, trust), log) in peers.into_iter().zip(logs) {
            assert_eq!(end.push.cursor(), log.high);
            assert!(end.push.ready());
            assert_eq!(log.winner(DEVICES[0]), best);
            assert_eq!(log.winner(DEVICES[1]), Some(witness.key));
            assert_eq!(
                trust.membership_winner(a, DEVICES[0], Some(seed_member(1))),
                best.map(Key::id)
            );
        }
    });
}
