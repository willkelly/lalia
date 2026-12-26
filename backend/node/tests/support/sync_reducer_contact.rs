//! A log survives process loss. A contact, its two independent network
//! queues and any unfinished audience exchanges do not.
use super::*;
use crate::peers::{self, Change, Peers};
use lalia_proto::sync::discovery::{AnswerFrame, Lists, Recovery, Reply};
use std::collections::VecDeque;

#[path = "sync_reducer_exchange.rs"]
mod exchange;
use exchange::Pass;

#[path = "sync_reducer_holder.rs"]
mod holder;
#[path = "sync_reducer_streams.rs"]
mod streams;

#[derive(Default)]
struct Saved {
    known: bool,
    rows: Vec<Row>,
    through: i64,
    // Store facts at L: an outstanding charge recount for signer 3,
    // a committed waiting observation and its unconsumed wake.
    recount: bool,
    waiting: bool,
    wake: bool,
}

impl Saved {
    fn high(&self) -> i64 {
        self.through
    }

    fn witnesses(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().filter(|r| r.set == Set::Membership)
    }

    fn available(&self) -> bool {
        self.witnesses().next().is_some()
    }

    fn attest(&mut self, env: SignedEnvelope) {
        self.known = true;
        self.store(
            &Row {
                seq: 0,
                origin: None,
                set: Set::Membership,
                key: Key::Id(record_id(&env)),
                env,
                outcome: Outcome::Stored,
            },
            None,
        );
    }

    fn store(&mut self, row: &Row, origin: Option<Session>) {
        if let Some(old) = self.rows.iter().find(|old| old.key == row.key) {
            assert_eq!(old.env.as_bytes(), row.env.as_bytes());
            return;
        }
        self.through += 1;
        self.rows.push(Row {
            seq: self.high(),
            origin,
            outcome: Outcome::Stored,
            ..row.clone()
        });
    }

    fn outcomes(&self, rows: &mut [Row]) {
        for row in rows {
            let held = row.env.signer == DEVICES[3];
            let absent = !self.rows.iter().any(|r| r.key == row.key);
            row.outcome = if held && self.recount && absent {
                Outcome::RefusedCap
            } else {
                Outcome::Stored
            };
        }
    }

    fn receive(&mut self, trust: &mut Trust, rows: &[Row], session: Session) {
        for row in rows {
            if row.outcome == Outcome::Stored {
                if row.set == Set::Membership {
                    let duplicate = self.rows.iter().any(|r| r.key == row.key);
                    let change = trust::step_mut(
                        trust,
                        trust::Event::DmControl {
                            audience: session.audience,
                            envelope: row.env.clone(),
                        },
                    )
                    .unwrap();
                    if duplicate {
                        assert_eq!(change, trust::Change::Unchanged);
                    } else {
                        assert!(
                            matches!(change, trust::Change::Dm {record:Some(id), availability_changed:false, ..} if id == record_id(&row.env))
                        );
                    }
                }
                self.store(row, Some(session));
            } else {
                assert_eq!(row.outcome, Outcome::RefusedCap);
                assert!(self.recount && row.env.signer == DEVICES[3]);
                assert!(!self.rows.iter().any(|r| r.key == row.key));
                self.waiting = true;
            }
        }
    }
}

struct Peer {
    local: usize,
    device: DeviceId,
    process: [u8; 16],
    remote: DeviceId,
    a: AudienceId,
    saved: Saved,
    k: Keeper,
    trust: Trust,
    lists: Lists,
    holder_offer: Option<u64>,
    pairs: BTreeMap<(DeviceId, AudienceId), Pair>,
    handles: Vec<Handle>,
    retired: Vec<Binding>,
}

impl Peer {
    fn include(
        &mut self,
        originals: &mut BTreeMap<Key, SignedEnvelope>,
        relay: bool,
        is_control: bool,
    ) {
        let n = i64::try_from(originals.len()).unwrap() + 1;
        let author = if relay {
            3
        } else {
            assert!(self.trust.rights(self.device, self.a).writes);
            self.local
        };
        let (set, (key, env)) = if is_control {
            (Set::Keys, control(self.a, author, n))
        } else {
            (Set::Entries, entry(self.a, author, n, 32))
        };
        assert!(originals.insert(key, env.clone()).is_none());
        let before = self.pair().state();
        self.saved.store(
            &Row {
                seq: 0,
                origin: None,
                set,
                key,
                env,
                outcome: Outcome::Stored,
            },
            None,
        );
        assert!(self.step(Event::Committed).is_empty());
        assert_eq!(self.pair().state(), before);
    }

    fn open(local: usize, remote: DeviceId, body: &DmBody, saved: Saved, epoch: u8) -> Self {
        Self::open_as(local, DEVICES[local], remote, body, saved, epoch)
    }

    fn open_as(
        local: usize,
        device: DeviceId,
        remote: DeviceId,
        body: &DmBody,
        saved: Saved,
        epoch: u8,
    ) -> Self {
        let mut trust = trust_for(device);
        let a = body.id();
        if saved.known {
            trust
                .restore_dm(
                    a,
                    body.clone(),
                    saved.witnesses().map(|r| r.env.clone()),
                    [],
                )
                .unwrap();
        }
        Self::from_trust(local, device, remote, a, saved, epoch, trust)
    }

    fn from_trust(
        local: usize,
        device: DeviceId,
        remote: DeviceId,
        a: AudienceId,
        saved: Saved,
        epoch: u8,
        trust: Trust,
    ) -> Self {
        let mut k = Keeper::new(device, network(), [epoch; 16]);
        assert!(k.configure(trust.roster(), |_| true).is_empty());
        let pair = Pair::new(&k, remote, a);
        Self {
            local,
            device,
            process: [epoch; 16],
            remote,
            a,
            saved,
            k,
            trust,
            lists: Lists::default(),
            holder_offer: None,
            pairs: BTreeMap::from([((remote, a), pair)]),
            handles: vec![],
            retired: vec![],
        }
    }

    fn pair(&self) -> &Pair {
        &self.pairs[&(self.remote, self.a)]
    }

    fn facts(&self) -> Facts<'_> {
        Facts {
            keeper: &self.k,
            trust: &self.trust,
            ready: Ok(true),
            cut: self.saved.high(),
            observed: self.saved.high() + 100,
        }
    }

    fn step(&mut self, event: Event) -> Vec<Effect> {
        let cut = self.saved.high();
        let facts = Facts {
            keeper: &self.k,
            trust: &self.trust,
            ready: Ok(true),
            cut,
            observed: cut + 100,
        };
        let pair = self.pairs.get_mut(&(self.remote, self.a)).unwrap();
        let old = pair.state();
        let out = pair.step(&facts, event);
        for e in &out {
            if let Effect::Cancel(b, _) = e {
                assert!(matches!(old, State::Open(s, _) if s.binding == *b));
                assert!(!pair.current(*b));
                self.retired.push(*b);
            }
        }
        out
    }

    fn refresh(&mut self) {
        if self.handles.is_empty() {
            self.holder_offer = None;
        }
        self.lists
            .refresh(&self.k, &self.trust, self.remote)
            .unwrap();
    }

    fn start(&self) -> Start {
        let State::Open(s, _) = self.pair().state() else {
            panic!("expected an open pair")
        };
        assert!(self.k.agreed(s.binding.handle));
        assert!(self.pair().current(s.binding));
        assert_eq!(self.pair().newest(), Some(s.binding.id));
        s
    }
}

struct Link {
    // FIFO within each direction; no order across Links.
    queues: [VecDeque<Vec<u8>>; 2],
}

#[derive(Clone, Copy)]
enum Turn {
    Attest,
    Write(usize, usize),
    Read(usize, usize),
    Walk,
    Scan(usize),
    Answer(usize),
    Ack(usize),
}

struct Contact<'a> {
    ends: [Peer; 2],
    body: DmBody,
    witness: SignedEnvelope,
    links: Vec<Link>,
    epoch: u8,
    sessions: BTreeSet<Session>,
    pass: Option<Pass>,
    originals: BTreeMap<Key, SignedEnvelope>,
    trace: &'a mut Trace,
}

impl Contact<'_> {
    fn bindings(&self) -> Option<[Binding; 2]> {
        self.pass
            .as_ref()
            .map(|_| self.ends.each_ref().map(|p| p.start().binding))
    }

    fn cancelled(&self, old: [Binding; 2]) {
        for (p, b) in self.ends.iter().zip(old) {
            assert_eq!(p.retired.last(), Some(&b));
            assert!(!p.pair().current(b));
        }
    }

    fn connect(&mut self) {
        let first = self.links.is_empty();
        self.links.push(Link {
            queues: Default::default(),
        });
        let greetings = self.ends.each_mut().map(|p| {
            let h = p.k.incoming(p.remote).unwrap();
            p.k.quic_up(h, 0).unwrap();
            p.handles.push(h);
            p.k.hello(h).unwrap().encode().unwrap()
        });
        for i in 0..2 {
            let frame = Frame::decode(&greetings[1 - i]).unwrap();
            let p = &mut self.ends[i];
            let h = *p.handles.last().unwrap();
            assert!(p.k.connected(h, &frame, 0).unwrap().is_empty());
            assert!(p.k.agreed(h));
            p.refresh();
        }
        for i in 0..2 {
            let frame = self.ends[1 - i].k.presence().unwrap();
            let p = &mut self.ends[i];
            assert!(
                p.k.report(
                    *p.handles.last().unwrap(),
                    &Frame::decode(&frame.encode().unwrap()).unwrap()
                ) || !first
            );
        }
        let event = if first {
            Event::Trigger
        } else {
            Event::Available
        };
        self.ends[1].step(event);
        self.low(event);
    }

    fn lose(&mut self, index: usize) {
        self.disconnect(index, false);
    }

    fn disconnect(&mut self, index: usize, stream_loss: bool) {
        let before = self.pass.as_ref().map(|p| p.stage(&self.ends));
        let current = self.pass.is_some()
            && self.ends[0].start().binding.handle == self.ends[0].handles[index];
        self.links.remove(index);
        let bindings = self.bindings();
        if stream_loss {
            assert!(current);
            let l = &mut self.ends[0];
            let b = bindings.unwrap()[0];
            assert_eq!(l.step(Event::Ended(b, None)), [Effect::Close(b.handle)]);
            assert_eq!(l.pair().state(), State::Idle(Reason::Restart));
            assert!(!l.pair().current(b));
            l.retired.push(b);
            self.pass = None;
            self.trace.observed(
                "R",
                "stage",
                before.unwrap(),
                "currentStreamLost",
                "cancelled",
            );
        }
        let handles = self.ends.each_mut().map(|p| {
            let h = p.handles.remove(index);
            p.k.ended(h, 0, 0, Failure::Transport);
            p.refresh();
            assert!(!p.k.agreed(h));
            h
        });
        self.ends[1].step(Event::Lost(handles[1]));
        self.low(Event::Lost(handles[0]));
        if current {
            let stage = before.unwrap();
            self.cancelled(bindings.unwrap());
            if stage == "done" {
                self.trace
                    .observed("R", "done", "waiting", "interruption", "cancelled");
            }
        }
    }

    fn explained(&mut self, reason: Reason) {
        let old = self.bindings().unwrap();
        let stage = self.pass.as_ref().unwrap().stage(&self.ends);
        for (p, b) in self.ends.iter_mut().zip(old) {
            assert!(p.pair().current(b));
            assert!(p.step(Event::Ended(b, Some(reason))).is_empty());
            assert!(!p.pair().current(b));
            assert_eq!(p.pair().state(), State::Idle(reason));
            assert!(p.k.agreed(b.handle));
            p.retired.push(b);
        }
        self.pass = None;
        self.trace
            .observed("R", "stage", stage, "explainedEnd", "cancelled");
    }

    fn low(&mut self, event: Event) {
        let previous = self.ends[0].pair().newest();
        for effect in self.ends[0].step(event) {
            match effect {
                Effect::Cancel(..) => self.pass = None,
                Effect::ConsumeRoom(n) => {
                    assert_eq!(n, 1);
                    assert!(std::mem::take(&mut self.ends[0].saved.wake));
                }
                Effect::Open(start, open) => {
                    let [l, h] = &mut self.ends;
                    assert_eq!(start, l.start());
                    assert_eq!(start.cut, l.saved.high());
                    assert_eq!(start.observed, l.saved.high() + 100);
                    assert_eq!(start.head, INITIAL.0);
                    assert_eq!(start.binding.handle, l.handles[0]);
                    assert_eq!(open.counter, previous.map_or(1, |id| id.counter + 1));
                    assert_eq!(open.start, l.process);
                    assert!(!l.saved.wake);
                    assert_eq!(open.opener, DEVICES[0]);
                    assert_eq!(open.audience, self.body.id());
                    assert!(self.sessions.insert(start.binding.id));
                    let msg = Message::Open(open);
                    let Message::Open(received) = Message::decode(&msg.encode().unwrap()).unwrap()
                    else {
                        unreachable!()
                    };
                    assert_eq!(received, open);
                    let responses = h.step(Event::Open(h.handles[0], received));
                    let high = h.start();
                    assert_eq!(responses.last(), Some(&Effect::Accept(high)));
                    assert_eq!(high.binding.handle, h.handles[0]);
                    assert_eq!(
                        high.binding.id,
                        Session {
                            peer: DEVICES[0],
                            ..start.binding.id
                        }
                    );
                    assert_eq!(high.cut, h.saved.high());
                    assert_eq!(high.observed, h.saved.high() + 100);
                    assert_eq!(high.head, INITIAL.0);
                    self.pass = Some(Pass::begin(&self.ends, self.trace));
                }
                other => panic!("unexpected low effect {other:?}"),
            }
        }
    }

    fn outgoing(&self, i: usize, link: usize) -> Option<Network> {
        let p = &self.ends[i];
        let h = p.handles[link];
        if let Some(frame) = p.lists.answer(&p.k, &p.trust, h) {
            return Some(match frame {
                AnswerFrame::Body(a, g, b) => {
                    assert_eq!(b, self.body);
                    Network::Body(a, g, b.to_bytes().unwrap())
                }
                AnswerFrame::Witness(a, g, id) => {
                    assert_eq!(id, record_id(&self.witness));
                    Network::Witness(a, g, self.witness.as_bytes().to_vec())
                }
            });
        }
        if let Some(page) = p.lists.page(h) {
            assert_eq!(
                page.audiences,
                p.saved
                    .available()
                    .then_some(p.a)
                    .into_iter()
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                page.partial,
                p.saved.known && !p.saved.available() && p.remote == DEVICES[1]
            );
            assert!(page.last && page.previous.is_none());
            return Some(Network::List(page));
        }
        p.lists
            .request(&p.k, &p.trust, h)
            .or_else(|| p.pair().want(h, &p.facts()))
    }

    fn write(&mut self, i: usize, link: usize) {
        let frame = self.outgoing(i, link).unwrap();
        let p = &mut self.ends[i];
        let h = p.handles[link];
        let raw = frame.encode().unwrap();
        assert_eq!(Network::decode(&raw).unwrap(), frame);
        self.links[link].queues[i].push_back(raw);
        match frame {
            Network::List(page) => p.lists.sent_page(h, &page),
            Network::Request(a, g) => {
                assert_eq!(i, 0);
                assert!(!p.saved.available());
                p.lists.started_request(h, a, g).unwrap();
                assert!(
                    p.handles
                        .iter()
                        .all(|&x| p.lists.request(&p.k, &p.trust, x).is_none())
                );
            }
            Network::Body(..) | Network::Witness(..) => p.lists.sent_answer(h, &frame),
            Network::Want(a, g) => {
                assert_eq!((i, a), (1, p.a));
                assert!(p.step(Event::Sent(h, g)).is_empty());
                assert_eq!(p.pair().want(h, &p.facts()), None);
            }
            _ => unreachable!(),
        }
    }

    fn read(&mut self, from: usize, link: usize) {
        let raw = self.links[link].queues[from].pop_front().unwrap();
        let p = &mut self.ends[1 - from];
        let h = p.handles[link];
        match Network::decode(&raw).unwrap() {
            Network::List(page) => {
                if p.remote == DEVICES[2] {
                    assert!(page.last && !page.partial && page.previous.is_none());
                    assert_eq!(page.audiences, [p.a]);
                    assert!(p.holder_offer.is_none_or(|old| old < page.generation));
                    p.holder_offer = Some(page.generation);
                }
                p.lists.receive_page(&p.k, h, page).unwrap();
                assert_eq!(p.lists.suppressed(p.remote, p.a), None);
            }
            Network::Request(a, g) => p.lists.requested(&p.k, h, a, g).unwrap(),
            frame @ (Network::Body(_, g, _) | Network::Witness(_, g, _)) => {
                match p.lists.reply(&p.k, &p.trust, h, frame).unwrap() {
                    Reply::Staged | Reply::Ignored => {}
                    Reply::Suppressed(_) => panic!("valid reply suppressed"),
                    Reply::Introduce(event) => {
                        if !p.introduce(h, g, *event, &self.body) {
                            return;
                        }
                        assert_eq!(p.trust.witness(p.a), Some(record_id(&self.witness)));
                        p.saved.attest(self.witness.clone());
                        p.refresh();
                        self.low(Event::Trigger);
                    }
                }
            }
            Network::Want(a, g) => {
                assert_eq!((from, a), (1, p.a));
                self.low(Event::Want(h, g));
            }
            _ => unreachable!(),
        }
    }

    fn commit(&mut self, at: usize, relay: bool, is_control: bool) {
        let p = &mut self.ends[at];
        assert!(p.saved.available());
        let idle = matches!(p.pair().state(), State::Open(_, Stage::Push { .. }))
            && self
                .pass
                .as_ref()
                .is_some_and(|pass| pass.caught_up(at, p.saved.high()));
        p.include(&mut self.originals, relay, is_control);
        if idle {
            let pass = self.pass.as_ref().unwrap();
            assert!(!pass.caught_up(at, p.saved.high()));
            pass.check_commit(at, p.saved.rows.last().unwrap());
            let mut turns = vec![];
            pass.ready(&self.ends, &mut turns);
            if turns.iter().any(|s| matches!(s,Turn::Scan(i) if *i==at)) {
                self.trace
                    .observed("R", "push", "idle", "newCommit", "ready");
            }
        }
    }

    fn attest(&mut self) {
        let p = &mut self.ends[0];
        assert!(p.trust.needs_attestation(p.a));
        let env = sign_attestation(&seed_sk(SEEDS[0]), p.a).unwrap();
        let change = trust::step_mut(
            &mut p.trust,
            trust::Event::DmControl {
                audience: p.a,
                envelope: env.clone(),
            },
        )
        .unwrap();
        assert!(
            matches!(change,trust::Change::Dm{availability_changed:false,record:Some(id),..} if id == record_id(&env))
        );
        assert!(
            self.originals
                .insert(Key::Id(record_id(&env)), env.clone())
                .is_none()
        );
        p.saved.attest(env);
        assert!(!p.trust.needs_attestation(p.a));
        p.refresh();
        assert!(p.step(Event::Committed).is_empty());
    }

    fn withdraw(&mut self) {
        let old = self.bindings().unwrap();
        let stage = self.pass.as_ref().unwrap().stage(&self.ends);
        let [l, h] = &mut self.ends;
        let id = record_id(&self.witness);
        assert_eq!(l.trust.witness(l.a), Some(id));
        let damage = trust::Event::Damage {
            audience: l.a,
            signer: DEVICES[1],
            person: None,
            record: id,
        };
        assert!(matches!(trust::step_mut(&mut l.trust,damage).unwrap(),
            trust::Change::Dm{availability_changed:true,replaced:Some(w),record:None,..} if w==id));
        l.saved.rows.retain(|r| r.key != Key::Id(id));
        assert!(!l.saved.available());
        assert_eq!(l.trust.session(l.remote, l.a), SyncScope::None);
        assert!(!l.saved.wake);
        l.saved.waiting = false;
        l.refresh();
        assert_eq!(
            l.step(Event::Trigger),
            [Effect::Cancel(old[0], Reason::Permission)]
        );
        assert!(
            h.step(Event::Ended(old[1], Some(Reason::Permission)))
                .is_empty()
        );
        assert!(
            self.ends
                .iter()
                .all(|p| p.pair().state() == State::Idle(Reason::Permission))
        );
        self.pass = None;
        for (p, b) in self.ends.iter().zip(old) {
            assert!(!p.pair().current(b));
            assert!(p.k.agreed(b.handle));
        }
        self.trace
            .observed("R", "stage", stage, "permissionLoss", "cancelled");
    }

    fn room(&mut self) {
        let old = self.bindings();
        let p = &mut self.ends[0];
        assert!(std::mem::take(&mut p.saved.recount));
        if !p.saved.waiting {
            return;
        }
        assert!(!p.saved.wake);
        p.saved.wake = true;
        let walking = matches!(p.pair().state(), State::Open(_, Stage::Walking));
        self.low(Event::Room(1));
        if walking {
            assert_eq!(old, self.bindings());
            assert!(self.ends[0].saved.wake);
        } else if let Some(old) = old {
            self.cancelled(old);
            assert!(!self.ends[0].saved.wake);
        }
    }

    fn restart(&mut self, i: usize) {
        // Drop the secondary first: the process being stopped cannot
        // start a successor on a surviving Link.
        while let Some(index) = self.links.len().checked_sub(1) {
            self.lose(index);
        }
        self.epoch += 1;
        let saved = std::mem::take(&mut self.ends[i].saved);
        self.ends[i] = Peer::open_as(
            i,
            self.ends[i].device,
            self.ends[i].remote,
            &self.body,
            saved,
            self.epoch,
        );
        if self.ends[i].saved.wake {
            assert!(self.ends[i].step(Event::Room(1)).is_empty());
        }
        self.connect();
    }
}

impl Peers for Contact<'_> {
    type Work = Turn;

    fn ready(&self) -> Vec<Turn> {
        let mut turns = Vec::new();
        for (index, link) in self.links.iter().enumerate() {
            for i in 0..2 {
                if self.outgoing(i, index).is_some() {
                    turns.push(Turn::Write(i, index));
                }
                if !link.queues[i].is_empty() {
                    turns.push(Turn::Read(i, index));
                }
            }
        }
        let l = &self.ends[0];
        if l.saved.available() && l.trust.needs_attestation(l.a) {
            turns.push(Turn::Attest);
        }
        if let Some(pass) = &self.pass {
            pass.ready(&self.ends, &mut turns);
        }
        turns
    }

    fn deliver(&mut self, work: Turn) {
        match work {
            Turn::Attest => self.attest(),
            Turn::Write(i, index) => self.write(i, index),
            Turn::Read(i, index) => self.read(i, index),
            Turn::Walk | Turn::Scan(_) | Turn::Answer(_) | Turn::Ack(_) => {
                let pass = self.pass.as_mut().unwrap();
                if let Some(done) = pass.deliver(&mut self.ends, work, self.trace) {
                    let wake = self.ends[0].saved.wake;
                    let old = self.bindings().unwrap();
                    self.low(done);
                    if wake {
                        self.cancelled(old);
                    } else {
                        assert_eq!(self.bindings(), Some(old));
                        let stage = self.pass.as_ref().unwrap().stage(&self.ends);
                        let Event::Done(_, SyncScope::Full, complete) = done else {
                            unreachable!()
                        };
                        assert_eq!(stage, if complete { "push" } else { "incomplete" });
                        self.trace.observed(
                            "R",
                            "stage",
                            "done",
                            if complete { "clean" } else { "refused" },
                            stage,
                        );
                    }
                }
            }
        }
    }

    fn changes(&self) -> Vec<Change> {
        let mut choices = vec![Change::Restart(0), Change::Restart(1)];
        if self.links.len() < 2 {
            choices.push(Change::Connect);
        }
        choices.extend((0..self.links.len()).map(Change::Lose));
        for (at, p) in self.ends.iter().enumerate() {
            if p.saved.available() {
                for control in [true, false] {
                    if p.device != DEVICES[2] {
                        choices.push(Change::Commit {
                            at,
                            relay: false,
                            control,
                        });
                    }
                    if at == 1 {
                        choices.push(Change::Commit {
                            at,
                            relay: true,
                            control,
                        });
                    }
                }
            }
        }
        let l = &self.ends[0];
        if l.saved.waiting && l.saved.recount {
            choices.push(Change::Room);
        }
        if self.pass.is_some() {
            choices.push(Change::Trigger);
            if !l.saved.wake && l.trust.needs_attestation(l.a) {
                choices.push(Change::WithdrawWitness);
            }
            if !l.retired.is_empty() {
                choices.push(Change::LateCallback);
            }
        }
        choices
    }

    fn change(&mut self, event: Change) {
        match event {
            Change::Commit { at, relay, control } => self.commit(at, relay, control),
            Change::Connect => self.connect(),
            Change::Lose(index) => self.lose(index),
            Change::Restart(i) => self.restart(i),
            Change::WithdrawWitness => self.withdraw(),
            Change::Room => self.room(),
            Change::Trigger => {
                let old = self.bindings().unwrap();
                let stage = self.pass.as_ref().unwrap().stage(&self.ends);
                self.low(Event::Trigger);
                self.cancelled(old);
                self.trace
                    .observed("R", "stage", stage, "ownTrigger", "cancelled");
            }
            Change::LateCallback => {
                let pass = self.pass.as_ref().unwrap();
                let stage = pass.stage(&self.ends);
                let p = &mut self.ends[0];
                let stale = *p.retired.last().unwrap();
                assert!(!p.pair().current(stale));
                let before = p.pair().state();
                assert!(p.step(Event::Ended(stale, None)).is_empty());
                assert_eq!(p.pair().state(), before);
                assert_eq!(pass.stage(&self.ends), stage);
                self.trace
                    .observed("R", "stage", stage, "staleCallback", stage);
            }
        }
    }

    fn check(&self) {
        assert_eq!(
            self.pass.is_some(),
            !self.links.is_empty() && self.ends.iter().all(|p| p.saved.available())
        );
        for p in &self.ends {
            assert_eq!(p.handles.len(), self.links.len());
            assert!(p.handles.iter().all(|&h| p.k.agreed(h)));
            assert_eq!(p.trust.body(p.a), p.saved.known.then_some(&self.body));
            let witness = p.saved.witnesses().min_by_key(|r| r.env.signer);
            assert_eq!(p.trust.witness(p.a), witness.map(|r| r.key.id()));
            assert_eq!(
                p.trust.session(p.remote, p.a),
                if p.saved.available() {
                    SyncScope::Full
                } else {
                    SyncScope::None
                }
            );
            p.check_recovery();
            let mut seen = BTreeSet::new();
            let mut last = 0;
            for r in &p.saved.rows {
                assert!(seen.insert(r.key));
                assert!(r.seq > last && r.seq <= p.saved.high());
                last = r.seq;
                assert_eq!(self.originals[&r.key].as_bytes(), r.env.as_bytes());
                if let Some(origin) = r.origin {
                    assert_eq!((origin.peer, origin.audience), (p.remote, p.a));
                    assert!(self.sessions.contains(&Session {
                        peer: self.ends[0].remote,
                        ..origin
                    }));
                }
            }
            if self.pass.is_none() {
                assert!(matches!(p.pair().state(), State::Idle(_)));
                assert!(!p.pair().in_sync(&p.k, &p.trust));
            }
        }
        if let Some(pass) = &self.pass {
            pass.stage(&self.ends);
        }
    }

    fn settle(&mut self) {
        // Remove only external blockers. Leave every queued frame, live
        // cursor and outstanding round to finish on its original stream.
        if self.ends[0].saved.recount {
            self.room();
        }
        if self.links.is_empty() {
            self.connect();
        }
    }

    fn converged(&self) {
        assert!(!self.links.is_empty());
        assert!(self.ready().is_empty());
        self.pass.as_ref().unwrap().converged(&self.ends);
        for p in &self.ends {
            if p.remote == DEVICES[2] {
                assert!(p.holder_offer.is_some());
                assert_eq!(p.lists.suppressed(p.remote, p.a), None);
                assert_eq!(
                    p.lists.recovery(&p.k, &p.trust, &p.pairs),
                    Recovery::Complete
                );
            }
            assert!(!p.saved.waiting && !p.saved.wake);
            assert_eq!(p.saved.rows.len(), self.originals.len());
            assert!(!p.trust.needs_attestation(p.a));
            for (&key, env) in &self.originals {
                let r = p.saved.rows.iter().find(|r| r.key == key).unwrap();
                assert_eq!(r.env.as_bytes(), env.as_bytes());
                if r.set == Set::Membership {
                    assert_eq!(
                        p.trust.membership_winner(p.a, env.signer, None),
                        Some(key.id())
                    );
                }
            }
        }
    }
}

#[test]
fn reducer_peers_converge_after_changes_stop() {
    evidence::histories("reducer-peers", 100, |tc, trace| {
        peer_history(tc, trace, DEVICES[1]);
    });
}

fn peer_history(tc: TestCase, trace: &mut Trace, high_device: DeviceId) {
    let holder = high_device == DEVICES[2];
    let body = if tc.draw(gs::booleans()) {
        group(u32::from(tc.draw(gs::integers::<u16>())))
    } else {
        DmBody::direct(network(), [seed_member(1), seed_member(2)]).unwrap()
    };
    let witness = sign_attestation(&seed_sk(SEEDS[1]), body.id()).unwrap();
    let mut high = Saved::default();
    high.attest(witness.clone());
    let mut low = Saved {
        recount: tc.draw(gs::booleans()),
        ..Saved::default()
    };
    if !holder && tc.draw(gs::booleans()) {
        low.attest(witness.clone());
    }
    let ends = [
        Peer::open(0, high_device, &body, low, 1),
        Peer::open_as(1, high_device, DEVICES[0], &body, high, 2),
    ];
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
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(5)) {
        let at = if contact.ends[0].saved.available() {
            pick(&tc, &[0, 1])
        } else {
            1
        };
        contact.commit(
            at,
            at == 1 && (holder || tc.draw(gs::booleans())),
            tc.draw(gs::booleans()),
        );
    }
    contact.connect();
    if tc.draw(gs::booleans()) {
        contact.connect();
    }
    if holder {
        contact.failed_introduction(&tc);
    }
    peers::run(&tc, &mut contact);
}
