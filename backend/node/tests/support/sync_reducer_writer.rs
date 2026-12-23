//! Follow the two ends of a list separately. Written pages can remain
//! unread when a handle disappears, even if the writer has no work left.
use super::*;
use lalia_proto::sync::ListPage;
use lalia_proto::sync::discovery::{Lists, Recovery};
use lalia_proto::trust::Discovery;

// Share the signature checks for the exact page boundary across draws.
static FULL_PAGE: LazyLock<(Trust, BTreeSet<AudienceId>)> = LazyLock::new(|| {
    let mut t = trust_for(DEVICES[2]);
    let mut ids = BTreeSet::new();
    for n in 0..256 {
        let body = group(n);
        assert!(ids.insert(body.id()));
        trust::step_mut(&mut t, introduction(&body, 1, DEVICES[1])).unwrap();
    }
    (t, ids)
});

struct End {
    trust: Trust,
    keeper: Keeper,
    lists: Lists,
    links: Vec<Handle>,
}

impl End {
    fn new(local: DeviceId, peer: DeviceId, trust: Trust) -> Self {
        let mut keeper = keeper(local, &trust);
        let mut lists = Lists::default();
        let links = (0..2)
            .map(|_| {
                let h = hello(&mut keeper, peer, START, INITIAL.0, &[]);
                lists.refresh(&keeper, &trust, peer).unwrap();
                h
            })
            .collect();
        Self {
            trust,
            keeper,
            lists,
            links,
        }
    }

    fn lose(&mut self, index: usize) {
        let h = self.links.remove(index);
        self.keeper.ended(h, 0, 0, Failure::Transport);
        self.lists
            .refresh(&self.keeper, &self.trust, h.peer)
            .unwrap();
        assert_eq!(self.lists.page(h), None);
        assert_eq!(self.lists.request(&self.keeper, &self.trust, h), None);
    }

    fn check_writer(&self, remaining: &[ListPage]) {
        assert_eq!(self.lists.page(self.links[0]).as_ref(), remaining.first());
        for &other in &self.links[1..] {
            assert_eq!(self.lists.page(other), None);
        }
    }

    fn write(&mut self, remaining: &[ListPage]) -> ListPage {
        self.check_writer(remaining);
        let h = self.links[0];
        let page = self.lists.page(h).unwrap();
        self.lists.sent_page(h, &page);
        self.check_writer(&remaining[1..]);
        page
    }

    fn check_reader(&self, first: Option<AudienceId>, generation: u64) {
        for &h in &self.links {
            assert_eq!(
                self.lists.request(&self.keeper, &self.trust, h),
                first.map(|a| Network::Request(a, generation))
            );
        }
        assert_eq!(
            self.lists
                .recovery(&self.keeper, &self.trust, &BTreeMap::new()),
            if first.is_some() {
                Recovery::Incomplete
            } else {
                Recovery::Complete
            }
        );
    }

    fn read(&mut self, p: ListPage, first: Option<AudienceId>) {
        let g = p.generation;
        self.lists
            .receive_page(&self.keeper, self.links[0], p)
            .unwrap();
        self.check_reader(first, g);
    }
}

fn pages(ids: &BTreeSet<AudienceId>, generation: u64) -> Vec<ListPage> {
    let all: Vec<_> = ids.iter().copied().collect();
    let mut expected = Vec::new();
    let mut previous = None;
    for chunk in all.chunks(256) {
        expected.push(ListPage {
            head: INITIAL.0,
            generation,
            previous,
            audiences: chunk.to_vec(),
            last: chunk.last() == all.last(),
            partial: false,
        });
        previous = chunk.last().copied();
    }
    expected
}

#[test]
fn list_carrier_and_unread_suffix() {
    LazyLock::force(&FULL_PAGE);
    evidence::histories("list_writer", 100, |tc, trace| {
        let [member, _, holder, _] = *DEVICES;
        let multiple = tc.draw(gs::booleans());
        let (initial, mut ids) = if multiple {
            (*FULL_PAGE).clone()
        } else {
            (trust_for(holder), BTreeSet::new())
        };
        let mut sender = End::new(holder, member, initial);
        let mut reader = End::new(member, holder, trust_for(member));
        let prior = ListPage {
            head: INITIAL.0,
            generation: 1,
            previous: None,
            audiences: ids.iter().copied().collect(),
            last: true,
            partial: false,
        };
        sender.check_writer(std::slice::from_ref(&prior));
        let old_handle = sender.links[0];
        let delivered = !multiple || tc.draw(gs::booleans());
        if delivered {
            let p = sender.write(std::slice::from_ref(&prior));
            reader.read(p, ids.first().copied());
        }
        let prior_id = ids.first().copied();
        let body = group(256 + u32::from(tc.draw(gs::integers::<u16>())));
        let a = body.id();
        assert_eq!(sender.trust.discovery(member, a), Discovery::Omit);
        trust::step_mut(&mut sender.trust, introduction(&body, 1, DEVICES[1])).unwrap();
        assert_eq!(sender.trust.discovery(member, a), Discovery::Offer);
        assert!(ids.insert(a));
        sender
            .lists
            .refresh(&sender.keeper, &sender.trust, member)
            .unwrap();
        let current = pages(&ids, 2);
        sender.check_writer(&current);
        trace.observed("R", "offer", "hidden", "eligible", "available");
        sender.lists.sent_page(old_handle, &prior);
        sender.check_writer(&current);
        let written = tc.draw(
            gs::integers::<usize>()
                .min_value(1)
                .max_value(current.len()),
        );
        let read = tc.draw(gs::integers::<usize>().max_value(written));
        let carrier = tc.draw(gs::booleans());
        let first = ids.first().copied();
        for i in 0..written {
            let p = sender.write(&current[i..]);
            if i < read {
                reader.read(p, first);
            }
        }
        let lost = usize::from(!carrier);
        sender.lose(lost);
        reader.lose(lost);
        if read != 0 {
            reader.check_reader(first, 2);
        } else if delivered {
            reader.check_reader(prior_id, 1);
        } else {
            assert_eq!(
                reader
                    .lists
                    .recovery(&reader.keeper, &reader.trust, &BTreeMap::new()),
                Recovery::Incomplete
            );
            assert_eq!(
                reader
                    .lists
                    .request(&reader.keeper, &reader.trust, reader.links[0]),
                None
            );
        }
        let event = match (carrier, read, written == current.len()) {
            (false, _, false) => "loseOtherMidList",
            (false, _, true) => "loseOtherAfterFinal",
            (true, 0, _) => "loseCarrierBeforeFirstRead",
            (true, _, false) => "loseCarrierMidList",
            (true, n, true) if n < written => "loseCarrierFinalUnread",
            (true, _, true) => "loseCarrierAfterRead",
        };
        let remaining = if carrier {
            pages(&ids, 3)
        } else {
            for p in &current[read..written] {
                reader.read(p.clone(), first);
            }
            current[written..].to_vec()
        };
        sender.check_writer(&remaining);
        sender.lists.sent_page(old_handle, &current[written - 1]);
        sender.check_writer(&remaining);
        for i in 0..remaining.len() {
            let p = sender.write(&remaining[i..]);
            reader.read(p, first);
        }
        sender.check_writer(&[]);
        reader.check_reader(first, if carrier { 3 } else { 2 });
        trace.observed(
            "R",
            "listWriter",
            "active",
            event,
            if carrier { "restarted" } else { "active" },
        );
    });
}

#[test]
fn availability_while_a_page_or_answer_is_pending() {
    use lalia_proto::sync::discovery::AnswerFrame;
    evidence::histories("offers", 100, |tc, trace| {
        let [member, signer, holder, _] = *DEVICES;
        let mut sender = End::new(holder, member, trust_for(holder));
        let base = u32::from(tc.draw(gs::integers::<u16>()));
        let bodies = [group(base), group(base + 1), group(base + 2)];
        let mut known = BTreeSet::new();
        let mut offered = BTreeSet::new();
        let mut generation = 1;
        let mut last = None;
        let turns = tc.draw(gs::integers::<usize>().min_value(6).max_value(18));
        for _ in 0..turns {
            let body = pick(&tc, &[&bodies[0], &bodies[1], &bodies[2]]);
            let a = body.id();
            let h = pick(&tc, &sender.links);
            let attestation = sign_attestation(&seed_sk(SEEDS[1]), a).unwrap();
            let id = record_id(&attestation);
            let partial = known.len() != offered.len();
            let before = if offered.contains(&a) {
                Discovery::Offer
            } else if known.contains(&a) {
                Discovery::Partial
            } else {
                Discovery::Omit
            };
            assert_eq!(sender.trust.discovery(member, a), before);
            let (event, after) = if offered.remove(&a) {
                // Pick a reply on either handle, possibly hand off the
                // body, and invalidate the still-pending frame.
                if last.is_some() {
                    sender
                        .lists
                        .requested(&sender.keeper, h, a, generation)
                        .unwrap();
                    assert!(
                        matches!(sender.lists.answer(&sender.keeper, &sender.trust, h),
                        Some(AnswerFrame::Body(key,g,b)) if (key,g,&b) == (a,generation,body))
                    );
                    if tc.draw(gs::booleans()) {
                        sender.lists.sent_answer(
                            h,
                            &Network::Body(a, generation, body.to_bytes().unwrap()),
                        );
                        assert!(
                            matches!(sender.lists.answer(&sender.keeper, &sender.trust, h),
                            Some(AnswerFrame::Witness(key,g,w)) if (key,g,w) == (a,generation,id))
                        );
                    }
                }
                trust::step_mut(
                    &mut sender.trust,
                    trust::Event::Damage {
                        audience: a,
                        signer,
                        person: None,
                        record: id,
                    },
                )
                .unwrap();
                ("lostWitness", Discovery::Partial)
            } else if !known.contains(&a) && tc.draw(gs::booleans()) {
                sender.trust.restore_dm(a, body.clone(), [], []).unwrap();
                known.insert(a);
                ("namedButUnavailable", Discovery::Partial)
            } else {
                trust::step_mut(&mut sender.trust, introduction(body, 1, signer)).unwrap();
                offered.insert(a);
                (
                    if known.insert(a) {
                        "eligible"
                    } else {
                        "witnessRestored"
                    },
                    Discovery::Offer,
                )
            };
            assert_eq!(sender.trust.discovery(member, a), after);
            assert!(!sender.trust.needs_attestation(a));
            sender
                .lists
                .refresh(&sender.keeper, &sender.trust, member)
                .unwrap();
            assert!(
                sender
                    .lists
                    .answer(&sender.keeper, &sender.trust, h)
                    .is_none()
            );
            let class = |d| match d {
                Discovery::Omit => "hidden",
                Discovery::Offer => "available",
                Discovery::Partial => "partial",
            };
            trace.observed("R", "offer", class(before), event, class(after));
            let changed = before == Discovery::Offer || after == Discovery::Offer || !partial;
            if changed {
                generation += 1;
            }
            let p = ListPage {
                head: INITIAL.0,
                generation,
                previous: None,
                last: true,
                partial: known.len() != offered.len(),
                audiences: offered.iter().copied().collect(),
            };
            if let Some(previous) = &last {
                sender.lists.sent_page(sender.links[0], previous);
            }
            if changed || last.is_none() {
                sender.check_writer(std::slice::from_ref(&p));
                if tc.draw(gs::booleans()) {
                    last = Some(sender.write(&[p]));
                } else {
                    last = None;
                }
            } else {
                sender.check_writer(&[]);
            }
        }
    });
}
