//! One genuine list writer, shared by the member contacts. The only
//! injected fault is local failure to commit a verified introduction.
use super::*;
use lalia_proto::sync::discovery::AnswerFrame;
use lalia_proto::trust::Discovery;

pub(super) fn cross(
    tc: &TestCase,
    trace: &mut Trace,
    first: &mut Receiver,
    survivor: DeviceId,
    mut writer: OfferingHolder,
) {
    let holder = writer.holder;
    let body = writer.body.clone();
    let a = body.id();
    let member = DEVICES[1];
    let trust = trust_for(member);
    let mut second = Receiver {
        keeper: keeper(member, &trust),
        trust,
        lists: Lists::default(),
        pairs: BTreeMap::new(),
    };
    // Interleave the two sessions from their Hellos. Neither has the
    // new DM; both see the same holder's independent offer and reply.
    let mut receivers = [first, &mut second];
    let mut connected = [false; 2];
    loop {
        let enabled: Vec<_> = receivers
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                (!connected[i] || writer.ready(DEVICES[i], &r.keeper, &r.lists, &r.trust))
                    .then_some(i)
            })
            .collect();
        if enabled.is_empty() {
            break;
        }
        let i = pick(tc, &enabled);
        let r = &mut receivers[i];
        if connected[i] {
            writer.deliver(DEVICES[i], &r.keeper, &mut r.lists, &r.trust, trace);
        } else {
            writer.connect(DEVICES[i], &mut r.keeper, &mut r.lists, &r.trust);
            connected[i] = true;
        }
        assert_eq!(r.trust.body(a), None);
        assert_eq!(r.recovery(), Recovery::Incomplete);
    }
    for (i, r) in receivers.into_iter().enumerate() {
        assert_eq!(r.lists.suppressed(holder, a), Some(Reason::Local));
        writer.disconnect(DEVICES[i], &mut r.keeper, &mut r.lists, &r.trust);
    }
    assert_eq!(second.recovery(), Recovery::NoHolder);

    // Reassign the receiving device to a person outside this group.
    // The old offer remains required until the receiver has the body,
    // even though the sender can already determine eligibility.
    let mut roster = TestRosterBuilder::new(network(), 250)
        .version(2)
        .member(1, Role::Founder, true)
        .device(SEEDS[0], 1, true)
        .member(2, Role::Member, true)
        .member(3, Role::Member, true)
        .device(SEEDS[1], 3, true);
    for &device_id in &DEVICES[2..] {
        roster.devices.push(DeviceRecord {
            device_id,
            kind: DeviceKind::BlindPeer,
            active: true,
        });
    }
    let roster = roster.sign();
    let before = if tc.draw(gs::booleans()) {
        trust::step_mut(
            &mut writer.trust,
            trust::Event::Damage {
                audience: a,
                signer: member,
                person: None,
                record: record_id(&writer.witness),
            },
        )
        .unwrap();
        Discovery::Partial
    } else {
        Discovery::Offer
    };
    assert_eq!(writer.trust.discovery(member, a), before);
    trust::step_mut(&mut writer.trust, trust::Event::Roster(roster.clone())).unwrap();
    assert_eq!(writer.trust.discovery(member, a), Discovery::Omit);
    let head = Head::current(&writer.trust).unwrap();
    assert_eq!(head.version, 2);
    assert!(
        writer
            .keeper
            .configure(writer.trust.roster(), |_| true)
            .is_empty()
    );
    let outgoing = hello(&mut writer.keeper, member, START, head, &[]);
    writer
        .lists
        .refresh(&writer.keeper, &writer.trust, member)
        .unwrap();
    assert_eq!(writer.lists.page(outgoing), Some(empty(head, 3)));
    trace.observed(
        "R",
        "offer",
        if before == Discovery::Offer {
            "available"
        } else {
            "partial"
        },
        "noLongerEndpoint",
        "hidden",
    );

    trust::step_mut(&mut second.trust, trust::Event::Roster(roster)).unwrap();
    assert_eq!(Head::current(&second.trust), Some(head));
    assert!(
        second
            .keeper
            .configure(second.trust.roster(), |_| true)
            .is_empty()
    );
    let link = hello(&mut second.keeper, survivor, START, head, &[]);
    second
        .lists
        .refresh(&second.keeper, &second.trust, survivor)
        .unwrap();
    second
        .lists
        .receive_page(&second.keeper, link, empty(head, 1))
        .unwrap();
    assert_eq!(second.trust.body(a), None);
    assert_eq!(second.recovery(), Recovery::Incomplete);
    assert!(!body.persons().contains(&seed_member(3)));
    assert_eq!(
        second.trust.roster().device_owner(member),
        Some(seed_member(3))
    );
    second.trust.restore_dm(a, body.clone(), [], []).unwrap();
    assert_eq!(second.trust.body(a), Some(&body));
    assert_eq!(second.trust.witness(a), None);
    assert_eq!(second.recovery(), Recovery::Complete);
    trace.observed("R", "recovery", "incomplete", "provenIneligible", "current");
}

pub(crate) struct OfferingHolder {
    holder: DeviceId,
    keeper: Keeper,
    lists: Lists,
    trust: Trust,
    body: DmBody,
    witness: SignedEnvelope,
    links: BTreeMap<DeviceId, (Handle, Handle)>,
}

impl OfferingHolder {
    pub(crate) fn new(holder: DeviceId, body: &DmBody) -> Self {
        let mut trust = trust_for(holder);
        assert!(trust.roster().is_blind_peer(holder));
        trust::step_mut(&mut trust, introduction(body, 1, DEVICES[1])).unwrap();
        Self {
            holder,
            keeper: keeper(holder, &trust),
            lists: Lists::default(),
            trust,
            body: body.clone(),
            witness: sign_attestation(&seed_sk(SEEDS[1]), body.id()).unwrap(),
            links: BTreeMap::new(),
        }
    }

    pub(crate) fn connect(
        &mut self,
        member: DeviceId,
        k: &mut Keeper,
        lists: &mut Lists,
        t: &Trust,
    ) {
        let from = self.keeper.incoming(member).unwrap();
        let to = k.incoming(self.holder).unwrap();
        self.keeper.quic_up(from, 0).unwrap();
        k.quic_up(to, 0).unwrap();
        let greeting = k.hello(to, 0).unwrap();
        let response = self.keeper.hello(from, 0).unwrap();
        assert!(
            self.keeper
                .connected(from, &greeting, 0)
                .unwrap()
                .is_empty()
        );
        assert!(k.connected(to, &response, 0).unwrap().is_empty());
        assert!(self.links.insert(member, (from, to)).is_none());
        self.lists
            .refresh(&self.keeper, &self.trust, member)
            .unwrap();
        lists.refresh(k, t, self.holder).unwrap();
        assert!(self.keeper.report(from, &k.presence().unwrap()));
        assert!(k.report(to, &self.keeper.presence().unwrap()));
        assert!(self.keeper.agreed(from) && k.agreed(to));
    }

    pub(crate) fn ready(&self, member: DeviceId, k: &Keeper, lists: &Lists, t: &Trust) -> bool {
        let Some(&(from, to)) = self.links.get(&member) else {
            return false;
        };
        self.lists.page(from).is_some()
            || lists.request(k, t, to).is_some()
            || self.lists.answer(&self.keeper, &self.trust, from).is_some()
    }

    pub(crate) fn deliver(
        &mut self,
        member: DeviceId,
        k: &Keeper,
        lists: &mut Lists,
        t: &Trust,
        trace: &mut Trace,
    ) {
        let (from, to) = self.links[&member];
        let a = self.body.id();
        let wire = |frame: Network| {
            let decoded = Network::decode(&frame.encode().unwrap()).unwrap();
            assert_eq!(decoded, frame);
            decoded
        };
        if let Some(p) = self.lists.page(from) {
            assert_eq!(p.audiences, [a]);
            assert!(p.last && !p.partial && p.previous.is_none());
            self.lists.sent_page(from, &p);
            let Network::List(p) = wire(Network::List(p)) else {
                unreachable!()
            };
            let g = p.generation;
            lists.receive_page(k, to, p).unwrap();
            assert_eq!(
                lists.request(k, t, to),
                t.witness(a).is_none().then_some(Network::Request(a, g))
            );
        } else if let Some(request) = lists.request(k, t, to) {
            let Network::Request(id, g) = wire(request) else {
                unreachable!()
            };
            assert_eq!(id, a);
            lists.started_request(to, a, g).unwrap();
            self.lists.requested(&self.keeper, from, a, g).unwrap();
            assert_eq!(lists.request(k, t, to), None);
        } else {
            let frame = match self.lists.answer(&self.keeper, &self.trust, from).unwrap() {
                AnswerFrame::Body(id, g, body) => {
                    assert_eq!((id, &body), (a, &self.body));
                    Network::Body(a, g, body.to_bytes().unwrap())
                }
                AnswerFrame::Witness(id, g, hash) => {
                    assert_eq!((id, hash), (a, record_id(&self.witness)));
                    Network::Witness(a, g, self.witness.as_bytes().to_vec())
                }
            };
            self.lists.sent_answer(from, &frame);
            let got = lists.reply(k, t, to, wire(frame.clone())).unwrap();
            if let Network::Witness(_, g, _) = frame {
                let Reply::Introduce(event) = got else {
                    panic!("missing Introduce: {got:?}")
                };
                assert_eq!(*event, introduction(&self.body, 1, to.peer));
                let (staged, result) = trust::step(t.clone(), *event);
                result.unwrap();
                assert_eq!(
                    staged.membership_winner(a, DEVICES[1], None),
                    Some(record_id(&self.witness))
                );
                assert_eq!(lists.suppressed(to.peer, a), None);
                lists.rejected(to, g, a, Reason::Local);
                assert_eq!(lists.suppressed(to.peer, a), Some(Reason::Local));
                trace.observed(
                    "R",
                    "request",
                    "staged",
                    "localCommitFailure",
                    "localSuppressed",
                );
            } else {
                assert_eq!(got, Reply::Staged);
            }
            assert_eq!(lists.request(k, t, to), None);
        }
    }

    pub(crate) fn disconnect(
        &mut self,
        member: DeviceId,
        k: &mut Keeper,
        lists: &mut Lists,
        t: &Trust,
    ) {
        let (from, to) = self.links.remove(&member).unwrap();
        self.keeper.ended(from, 0, 0, Failure::Transport);
        k.ended(to, 0, 0, Failure::Transport);
        self.lists
            .refresh(&self.keeper, &self.trust, from.peer)
            .unwrap();
        lists.refresh(k, t, to.peer).unwrap();
        assert_eq!(lists.request(k, t, to), None);
        assert_eq!(lists.suppressed(to.peer, self.body.id()), None);
    }
}
