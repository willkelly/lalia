//! The same two-peer history with a blind H. A single scripted fault
//! substitutes another DM's signed witness in the network queue. The
//! holder's inventory, saved originals and subsequent replies stay intact.
use super::*;

impl Peer {
    pub(super) fn check_recovery(&self) {
        let expected = if self.remote != DEVICES[2] || self.handles.is_empty() {
            assert!(self.holder_offer.is_none());
            Recovery::NoHolder
        } else {
            assert!(self.trust.roster().is_blind_peer(self.remote));
            let synced = matches!(
                self.pair().state(),
                State::Open(
                    _,
                    Stage::Push {
                        scope: SyncScope::Full,
                        complete: true
                    }
                )
            );
            assert_eq!(self.pair().in_sync(&self.k, &self.trust), synced);
            if self.holder_offer.is_some() && synced {
                Recovery::Complete
            } else {
                Recovery::Incomplete
            }
        };
        assert_eq!(
            self.lists.recovery(&self.k, &self.trust, &self.pairs),
            expected
        );
    }

    pub(super) fn introduce(
        &mut self,
        h: Handle,
        g: u64,
        event: trust::Event,
        body: &DmBody,
    ) -> bool {
        assert!(!self.saved.available());
        assert_eq!(self.lists.suppressed(self.remote, self.a), None);
        let mut staged = self.trust.clone();
        let result = trust::step_mut(&mut staged, event.clone());
        if result.is_ok() {
            assert_eq!(event, introduction(body, 1, self.remote));
            assert!(matches!(
                result,
                Ok(trust::Change::Dm {
                    availability_changed: true,
                    ..
                })
            ));
            self.trust = staged;
            return true;
        }

        assert_eq!(self.remote, DEVICES[2]);
        assert_eq!(self.holder_offer, Some(g));
        let trust::Event::Introduce {
            audience,
            body: received,
            source,
            attestation,
        } = event
        else {
            panic!("expected an introduction");
        };
        assert_eq!(audience, self.a);
        assert_eq!(&received, body);
        assert_eq!(source, Source::Peer(self.remote));
        assert_eq!(attestation.signer, DEVICES[1]);
        assert_eq!(result, Err(trust::TrustError::WrongAudience));
        assert_eq!(staged, self.trust);
        assert_eq!(
            self.lists.request(&self.k, &self.trust, h),
            Some(Network::Request(self.a, g))
        );
        self.lists.rejected(h, g, self.a, Reason::Protocol);
        self.check_suppressed(g);
        false
    }

    fn check_suppressed(&self, g: u64) {
        assert_eq!(self.holder_offer, Some(g));
        assert_eq!(
            self.lists.suppressed(self.remote, self.a),
            Some(Reason::Protocol)
        );
        assert!(!self.handles.is_empty());
        for &h in &self.handles {
            assert_eq!(self.lists.request(&self.k, &self.trust, h), None);
        }
        assert_eq!(self.trust.witness(self.a), None);
        assert!(!self.saved.available());
        assert_eq!(
            self.lists.recovery(&self.k, &self.trust, &self.pairs),
            Recovery::Incomplete
        );
    }
}

impl Contact<'_> {
    pub(super) fn failed_introduction(&mut self, tc: &TestCase) {
        let other = group(1 + u32::from(u16::MAX) + u32::from(tc.draw(gs::integers::<u16>())));
        assert_ne!(other.id(), self.body.id());
        let wrong = sign_attestation(&seed_sk(SEEDS[1]), other.id()).unwrap();
        let mut arrivals = tc.draw(gs::integers::<usize>().max_value(4));
        let rejected = loop {
            self.check();
            let work = self.ready();
            assert!(!work.is_empty(), "missing holder response");
            if arrivals > 0 && tc.draw(gs::booleans()) {
                self.commit(1, true, tc.draw(gs::booleans()));
                arrivals -= 1;
                continue;
            }
            let turn = pick(tc, &work);
            if let Turn::Read(1, index) = turn {
                let raw = self.links[index].queues[1].front_mut().unwrap();
                if let Network::Witness(a, g, bytes) = Network::decode(raw).unwrap() {
                    assert_eq!(a, self.body.id());
                    assert_eq!(bytes, self.witness.as_bytes());
                    *raw = Network::Witness(a, g, wrong.as_bytes().to_vec())
                        .encode()
                        .unwrap();
                    self.deliver(turn);
                    self.ends[0].check_suppressed(g);
                    break g;
                }
            }
            self.deliver(turn);
        };
        self.check();

        // Drain the remaining Wants and list traffic. No request can
        // start on either Link until the holder actually relists.
        loop {
            let work = self.ready();
            if work.is_empty() {
                break;
            }
            self.deliver(pick(tc, &work));
            self.ends[0].check_suppressed(rejected);
            self.check();
        }
        if self.links.len() == 1 && tc.draw(gs::booleans()) {
            self.connect();
            self.ends[0].check_suppressed(rejected);
        }
        // Losing the list writer forces a new generation. Keep testing
        // the old suppression on a survivor until the new page arrives.
        self.lose(0);
        if self.links.is_empty() {
            self.connect();
        } else {
            self.ends[0].check_suppressed(rejected);
        }
        loop {
            self.check();
            let l = &self.ends[0];
            if let Some(g) = l.holder_offer.filter(|&g| g > rejected) {
                for &h in &l.handles {
                    assert_eq!(
                        l.lists.request(&l.k, &l.trust, h),
                        Some(Network::Request(l.a, g))
                    );
                }
                break;
            }
            let work = self.ready();
            assert!(!work.is_empty(), "missing replacement list");
            self.deliver(pick(tc, &work));
        }
    }
}

#[test]
fn holder_recovers_after_rejecting_a_mismatched_witness() {
    evidence::histories("reducer-holder", 100, |tc, trace| {
        peer_history(tc, trace, DEVICES[2])
    });
}
