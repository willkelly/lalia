//! Longer contacts with a succession of stream interruptions. Sample
//! distances in observable stages so a large Ids page does not crowd out
//! Scope and Done. Commits, Link traffic and callbacks can cross each
//! audience handoff. Keep the same log and demand fences throughout.
use super::*;
use lalia_proto::roster::AudienceKind;

impl Contact<'_> {
    fn stream_work(&self) -> Vec<Turn> {
        // Delay L's own signature while there is just one witness to
        // damage. The normal quiet drain must do that work too.
        self.ready()
            .into_iter()
            .filter(|w| !matches!(w, Turn::Attest))
            .collect()
    }

    fn traffic(&mut self, tc: &TestCase) {
        let at = pick(tc, &[0, 1, 1]);
        self.commit(
            at,
            at == 1 && tc.draw(gs::booleans()),
            tc.draw(gs::booleans()),
        );
    }

    fn interval(&mut self, tc: &TestCase) {
        if self.links.is_empty() || (self.links.len() == 1 && tc.draw(gs::booleans())) {
            self.connect();
        }
        while self.pass.is_none() {
            let work = self.stream_work();
            assert!(!work.is_empty(), "missing discovery work");
            self.deliver(pick(tc, &work));
            self.check();
        }
        let mut distance = tc.draw(gs::integers::<usize>().max_value(6));
        let mut changes = tc.draw(gs::integers::<usize>().max_value(3));
        let mut stage = self.pass.as_ref().unwrap().stage(&self.ends);
        while distance > 0 && matches!(self.ends[0].pair().state(), State::Open(_, Stage::Walking))
        {
            if changes > 0 && tc.draw(gs::booleans()) {
                self.traffic(tc);
                changes -= 1;
            } else {
                self.deliver(pick(tc, &self.stream_work()));
            }
            self.check();
            let next = self.pass.as_ref().unwrap().stage(&self.ends);
            if next != stage {
                distance -= 1;
                stage = next;
            }
        }

        // Vary the cut within the selected stage too. A late commit can
        // reach the walk as well as push, or arrive behind the cursor.
        let turns = if distance > 0 { 12 } else { 2 };
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(turns)) {
            let ready = self.stream_work();
            if ready.is_empty() || tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
                self.traffic(tc);
            } else {
                self.deliver(pick(tc, &ready));
            }
            self.check();
        }
        if !self.ends[0].retired.is_empty() && tc.draw(gs::booleans()) {
            self.change(Change::LateCallback);
        }
        match tc.draw(gs::integers::<u8>().max_value(4)) {
            0 => self.change(Change::Trigger),
            1 => self.disconnect(0, true),
            2 => self.change(Change::WithdrawWitness),
            3 => {
                self.explained(pick(tc, &[Reason::Protocol, Reason::Restart]));
                // No restart from the reset. A new contact or independent
                // own trigger is required, even after another commit.
                if tc.draw(gs::booleans()) {
                    self.traffic(tc);
                    assert!(
                        self.ends
                            .iter()
                            .all(|p| matches!(p.pair().state(), State::Idle(_)))
                    );
                }
                if tc.draw(gs::booleans()) {
                    self.low(Event::Trigger);
                } else {
                    while !self.links.is_empty() {
                        self.lose(self.links.len() - 1);
                    }
                }
            }
            4 => self.traffic(tc),
            _ => unreachable!(),
        }
        self.check();
    }
}

#[test]
fn changing_streams_keep_the_same_inclusion_history() {
    evidence::histories("reducer-streams", 100, |tc, trace| {
        let body = if tc.draw(gs::booleans()) {
            group(u32::from(tc.draw(gs::integers::<u16>())))
        } else {
            DmBody::direct(network(), [seed_member(1), seed_member(2)]).unwrap()
        };
        let witness = sign_attestation(&seed_sk(SEEDS[1]), body.id()).unwrap();
        let recount = tc.draw(gs::booleans());
        let ends = std::array::from_fn(|i| {
            let mut saved = Saved {
                recount: i == 0 && recount,
                ..Saved::default()
            };
            saved.attest(witness.clone());
            Peer::open(
                i,
                DEVICES[1 - i],
                &body,
                saved,
                u8::try_from(i + 1).unwrap(),
            )
        });
        let mut contact = Contact {
            ends,
            body,
            originals: BTreeMap::from([(Key::Id(record_id(&witness)), witness.clone())]),
            witness,
            links: vec![],
            epoch: 2,
            sessions: BTreeSet::new(),
            pass: None,
            trace,
        };
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(9).max_value(15)) {
            contact.interval(&tc);
        }
        peers::finish(&tc, &mut contact);
    });
}

// A roster audience has no membership stream or Introduce. Both devices
// belong to the same person, so the same contact can carry Personal.
#[test]
fn roster_audiences_start_in_control_and_drain() {
    evidence::histories("reducer-roster", 100, |tc, trace| {
        let channel = crate::common::seed_aud(tc.draw(gs::integers::<u8>()));
        let personal = lalia_proto::chat::derive_personal_replica_id(network(), seed_member(1));
        let a = pick(&tc, &[channel, personal]);
        let roster = TestRosterBuilder::new(network(), 250)
            .version(1)
            .member(1, Role::Founder, true)
            .device(SEEDS[0], 1, true)
            .device(SEEDS[1], 1, true)
            .audience(channel, AudienceKind::Channel, &[1])
            .audience(personal, AudienceKind::Personal, &[1])
            .sign();
        let head = Head {
            version: 1,
            hash: *blake3::hash(&roster.payload).as_bytes(),
        };
        let mut ends: [Peer; 2] = std::array::from_fn(|i| {
            let mut trust = Trust::new(network(), seed_dev(250), DEVICES[i]);
            trust::step_mut(&mut trust, trust::Event::Roster(roster.clone())).unwrap();
            assert_eq!(trust.session(DEVICES[1 - i], a), SyncScope::Full);
            let mut p = Peer::from_trust(
                i,
                DEVICES[i],
                DEVICES[1 - i],
                a,
                Saved::default(),
                u8::try_from(i + 1).unwrap(),
                trust,
            );
            let h = hello(
                &mut p.k,
                p.remote,
                [u8::try_from(2 - i).unwrap(); 16],
                head,
                &[],
            );
            p.handles.push(h);
            p
        });
        let mut originals = BTreeMap::new();
        let mut commit = |ends: &mut [Peer; 2]| {
            ends[pick(&tc, &[0, 1])].include(&mut originals, false, tc.draw(gs::booleans()));
        };
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(4)) {
            commit(&mut ends);
        }
        let [l, h] = &mut ends;
        let effects = l.step(Event::Trigger);
        let [Effect::Open(start, open)] = effects.as_slice() else {
            panic!("missing Open")
        };
        assert_eq!(*start, l.start());
        let wire = Message::Open(*open).encode().unwrap();
        let Message::Open(received) = Message::decode(&wire).unwrap() else {
            unreachable!()
        };
        assert_eq!(received, *open);
        assert_eq!(
            h.step(Event::Open(h.handles[0], received)),
            [Effect::Accept(h.start())]
        );
        for p in &ends {
            assert_eq!(p.start().head, head);
            assert_eq!(p.start().cut, p.saved.high());
            assert_eq!(p.start().binding.id.audience, a);
        }
        let mut pass = Pass::begin(&ends, trace);
        let mut changes = tc.draw(gs::integers::<usize>().min_value(1).max_value(9));
        loop {
            let mut work = vec![];
            pass.ready(&ends, &mut work);
            if changes > 0 && (work.is_empty() || tc.draw(gs::booleans())) {
                commit(&mut ends);
                changes -= 1;
            } else if work.is_empty() {
                break;
            } else if let Some(done) = pass.deliver(&mut ends, pick(&tc, &work), trace) {
                assert!(ends[0].step(done).is_empty());
            }
            pass.stage(&ends);
        }
        pass.converged(&ends);
        for p in ends {
            assert_eq!(p.saved.rows.len(), originals.len());
            for (key, env) in &originals {
                let r = p.saved.rows.iter().find(|r| r.key == *key).unwrap();
                assert_eq!(r.env.as_bytes(), env.as_bytes());
            }
        }
    });
}
