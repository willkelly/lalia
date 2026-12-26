//! Demand is reconstructed from the Wants delivered since contact with
//! this process and the Opens actually attempted in the same interval.
//! Stream callbacks carry the original handle even across a replacement.
use super::*;
use lalia_proto::sync::pair::Demand;

#[path = "sync_reducer_pairs/authority.rs"]
mod authority;
#[path = "sync_reducer_pairs/restart.rs"]
mod restart;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct View {
    state: State,
    newest: Option<Session>,
    pending: bool,
    wanted: u64,
    attempted: u64,
}

fn view(p: &Pair) -> View {
    let (pending, wanted, attempted) = match p.demand() {
        Demand::Low {
            wanted,
            attempted,
            local_pending,
        } => (*local_pending, *wanted, *attempted),
        Demand::High {
            pending,
            generation,
            ..
        } => (*pending, *generation, 0),
    };
    View {
        state: p.state(),
        newest: p.newest(),
        pending,
        wanted,
        attempted,
    }
}

impl View {
    fn demand(self) -> &'static str {
        if self.wanted == self.attempted {
            "covered"
        } else {
            "wanted"
        }
    }

    fn pair(self) -> &'static str {
        match self.state {
            State::Open(..) => "open",
            State::Idle(_) => "idle",
        }
    }

    fn binding(self) -> Option<Binding> {
        match self.state {
            State::Open(start, _) => Some(start.binding),
            State::Idle(_) => None,
        }
    }

    fn failure(self) -> &'static str {
        match self.state {
            State::Idle(Reason::Protocol) => "protocol",
            State::Idle(Reason::Local) => "local",
            State::Idle(Reason::PeerFailed) => "peerFailed",
            State::Idle(Reason::Permission) => "permission",
            State::Idle(Reason::UnknownAudience) => "unknownAudience",
            State::Idle(Reason::Restart) if self.pending => "ready",
            State::Open(..) => "ready",
            other => panic!("no failure or scheduled work: {other:?}"),
        }
    }
}

fn observe(
    trace: &mut Trace,
    before: View,
    after: View,
    event: Event,
    effects: &[Effect],
    low: bool,
    store: Result<bool, Reason>,
) {
    let ready = store == Ok(true);
    let accepted = matches!(effects.last(), Some(Effect::Accept(_)));
    let opened = matches!(effects.last(), Some(Effect::Open(..)));
    let transition = match event {
        Event::Trigger if opened && before.binding().is_none() => "start",
        Event::Want(..) if opened && before.binding().is_none() => "start",
        Event::Open(_, o)
            if before
                .newest
                .is_some_and(|s| s.start == o.start && o.counter < s.counter) =>
        {
            "olderOpen"
        }
        Event::Open(..) if accepted && before.binding().is_some() => "newerOpen",
        Event::Open(..) if accepted => "accept",
        Event::Ended(b, why) if before.binding() == Some(b) => {
            if why.is_some() {
                "explainedEnd"
            } else {
                "currentLoss"
            }
        }
        Event::Ended(_, Some(Reason::Restart)) if before.binding().is_some() => "lateReset",
        Event::Ended(b, Some(Reason::Restart)) if before.newest == Some(b.id) => "restartReset",
        Event::Ended(b, _) | Event::Refused(b) | Event::Done(b, ..)
            if before.binding() != Some(b) =>
        {
            "staleCallback"
        }
        _ => "",
    };
    if !transition.is_empty() {
        trace.observed("R", "pair", before.pair(), transition, after.pair());
    }
    if low {
        let event_name = match event {
            Event::Want(_, n) if !opened && n > before.wanted => "higherWant",
            Event::Want(_, n) if n == before.wanted => "duplicateWant",
            Event::Want(_, n) if n < before.wanted && before.demand() == "covered" => "olderWant",
            Event::Trigger if opened && before.demand() == "wanted" => "start",
            Event::Trigger if opened => "ownStart",
            Event::Committed if before.wanted > before.attempted && store == Ok(false) => {
                assert!(effects.is_empty());
                assert_eq!(before, after);
                "blocked"
            }
            Event::Done(b, ..) if before.binding() != Some(b) && before.demand() == "covered" => {
                "lateCompletion"
            }
            _ => "",
        };
        if !event_name.is_empty() {
            trace.observed("R", "demand", before.demand(), event_name, after.demand());
        }
        if event == Event::Trigger && (before.pending || after.pending) {
            let label = |v: View| if v.pending { "pending" } else { "clear" };
            let cause = if opened {
                "ready"
            } else if before.pending {
                "coalesce"
            } else {
                "ownTriggerBlocked"
            };
            trace.observed("R", "local", label(before), cause, label(after));
        }
    } else {
        let event_name = match event {
            Event::Trigger if before.pending => "newTrigger",
            Event::Trigger => "ownTrigger",
            Event::Open(_, o) if accepted && before.pending => {
                if o.covers < before.wanted {
                    "acceptCrossing"
                } else {
                    "acceptCovered"
                }
            }
            Event::Open(..) if accepted => "accept",
            Event::Open(..)
                if before.pending && matches!(effects.last(), Some(Effect::Refuse(..))) =>
            {
                "refused"
            }
            _ => "",
        };
        if !event_name.is_empty() {
            let label = |v: View| if v.pending { "pending" } else { "clear" };
            trace.observed("R", "remote", label(before), event_name, label(after));
        }
    }
    if store.is_err()
        && matches!(event, Event::Trigger | Event::Want(..) | Event::Open(..))
        && before.state != after.state
        && after.state == State::Idle(Reason::Local)
    {
        trace.observed("R", "failure", "ready", "unreadable", after.failure());
    }
    let remedy = match (before.state, event) {
        (State::Idle(Reason::Protocol), Event::Committed) => "commit",
        (State::Idle(Reason::Protocol), Event::Want(_, g)) if low && g == before.wanted => {
            assert!(effects.is_empty());
            assert_eq!(before, after);
            "duplicateWant"
        }
        (State::Idle(Reason::Protocol), Event::Trigger) if ready && (opened || !low) => {
            "ordinaryTrigger"
        }
        (State::Idle(Reason::Local), Event::Committed) if ready && (opened || !low) => "commit",
        (State::Idle(Reason::PeerFailed), Event::Committed) => {
            assert!(effects.is_empty());
            assert_eq!(before, after);
            "commit"
        }
        (State::Idle(Reason::PeerFailed), Event::Want(..)) if opened => "peerStarts",
        (State::Idle(Reason::PeerFailed), Event::Open(..)) if accepted => "peerStarts",
        _ => return,
    };
    trace.observed("R", "failure", before.failure(), remedy, after.failure());
}

fn blocked(pair: &Pair, facts: &Facts<'_>) -> Option<&'static str> {
    match (facts.ready, pair.state(), pair.demand()) {
        (
            Ok(false),
            State::Idle(Reason::Restart),
            Demand::Low {
                local_pending: true,
                ..
            },
        ) => Some("notReady"),
        (
            Ok(true),
            State::Open(..),
            Demand::Low {
                local_pending: false,
                ..
            },
        ) => Some("ready"),
        _ => None,
    }
}

struct Endpoint {
    low: bool,
    peer: DeviceId,
    audience: AudienceId,
    links: Vec<Handle>,
    keeper: Keeper,
    trust: Trust,
    head: Head,
    pair: Pair,
    // Independent facts, all scoped to this pair.
    triggers: u64,
    satisfied: u64,
    wants: Vec<u64>,
    attempts: Vec<Open>,
    contact_offset: usize,
    start: [u8; 16],
    handoffs: BTreeSet<Handle>,
    last_sent: Option<u64>,
    seen: Vec<Open>,
    streams: Vec<Binding>,
    active: Option<(Start, Stage)>,
    interrupted: Option<Handle>,
    reason: Reason,
    ready: Result<bool, Reason>,
    wake: i64,
    consumed: i64,
}

impl Endpoint {
    fn new(low: bool, body: &DmBody, ready: bool) -> Self {
        let local = DEVICES[usize::from(!low)];
        let peer = DEVICES[usize::from(low)];
        let mut trust = trust_for(local);
        trust::step_mut(&mut trust, introduction(body, 1, peer)).unwrap();
        let keeper = keeper(local, &trust);
        let pair = Pair::new(&keeper, peer, body.id());
        Self {
            low,
            peer,
            audience: body.id(),
            links: vec![],
            keeper,
            trust,
            head: INITIAL.0,
            pair,
            triggers: 0,
            satisfied: 0,
            wants: vec![],
            attempts: vec![],
            handoffs: BTreeSet::new(),
            last_sent: None,
            seen: vec![],
            streams: vec![],
            active: None,
            reason: Reason::Restart,
            ready: Ok(ready),
            start: START,
            contact_offset: 0,
            interrupted: None,
            wake: 0,
            consumed: 0,
        }
    }

    fn wanted(&self) -> u64 {
        self.wants.iter().copied().max().unwrap_or_default()
    }

    fn covered(&self) -> u64 {
        self.attempts[self.contact_offset..]
            .last()
            .map_or(0, |o| o.covers)
    }

    fn pending(&self) -> bool {
        self.satisfied < self.triggers
    }

    fn check(&self) {
        assert_eq!(Head::current(&self.trust), Some(self.head));
        let newest = if self.low { &self.attempts } else { &self.seen };
        let fence = newest.iter().max_by_key(|o| o.counter).map(|o| Session {
            peer: self.peer,
            audience: self.audience,
            start: o.start,
            counter: o.counter,
        });
        assert_eq!(self.pair.newest(), fence);
        assert_eq!(
            self.pair.state(),
            self.active
                .map_or(State::Idle(self.reason), |(s, stage)| State::Open(s, stage))
        );
        let demand = if self.low {
            Demand::Low {
                wanted: self.wanted(),
                attempted: self.covered(),
                local_pending: self.pending(),
            }
        } else {
            Demand::High {
                generation: self.triggers,
                pending: self.pending(),
                sent: self.handoffs.clone(),
            }
        };
        assert_eq!(self.pair.demand(), &demand);
        for &b in &self.streams {
            assert_eq!(
                self.pair.current(b),
                self.active.is_some_and(|(s, _)| s.binding == b)
            );
        }
        let needed = self.trust.session(self.peer, self.audience);
        let complete = if let Some((s, Stage::Push { scope, complete })) = self.active {
            assert!(self.keeper.agreed(s.binding.handle));
            assert_eq!(Some(s.head), Head::current(&self.trust));
            assert_ne!(needed, SyncScope::None);
            complete && scope >= needed
        } else {
            false
        };
        assert_eq!(self.pair.in_sync(&self.keeper, &self.trust), complete);
        for &h in &self.links {
            let due = !self.low
                && self.pending()
                && !self.handoffs.contains(&h)
                && self.keeper.agreed(h)
                && needed != SyncScope::None;
            assert_eq!(
                self.pair.want(h, &self.facts(0)),
                due.then_some(Network::Want(self.audience, self.triggers))
            );
        }
    }

    fn facts(&self, cut: i64) -> Facts<'_> {
        Facts {
            keeper: &self.keeper,
            trust: &self.trust,
            ready: self.ready,
            cut,
            observed: cut / 2,
        }
    }

    fn cancel(&mut self, effects: &mut Vec<Effect>) {
        if let Some((s, _)) = self.active.take() {
            effects.push(Effect::Cancel(s.binding, Reason::Restart));
        }
        self.reason = Reason::Restart;
        self.interrupted = None;
    }

    fn begin(&mut self, link: Handle, o: Open, cut: i64, expected: &mut Vec<Effect>) -> Start {
        let id = Session {
            peer: self.peer,
            audience: self.audience,
            start: o.start,
            counter: o.counter,
        };
        let binding = Binding { handle: link, id };
        let s = Start {
            binding,
            head: self.head,
            cut,
            observed: cut / 2,
        };
        self.streams.push(binding);
        self.active = Some((s, Stage::Walking));
        self.satisfied = self.triggers;
        if self.consumed < self.wake {
            expected.push(Effect::ConsumeRoom(self.wake));
            self.consumed = self.wake;
        }
        s
    }

    fn step(&mut self, event: Event, cut: i64, trace: &mut Trace) -> Vec<Effect> {
        let before = view(&self.pair);
        let waiting = blocked(&self.pair, &self.facts(cut));
        let mut expected = vec![];
        let current = self.active.map(|(s, _)| s.binding);
        let mut trigger = false;
        let permitted = self.trust.session(self.peer, self.audience) != SyncScope::None;
        match event {
            Event::Trigger if !permitted => {
                if let Some((s, _)) = self.active.take() {
                    expected.push(Effect::Cancel(s.binding, Reason::Permission));
                }
                self.reason = Reason::Permission;
                self.interrupted = None;
            }
            Event::Trigger => trigger = true,
            Event::Available => {
                if !self.low && self.pending() {
                    expected.push(Effect::WakeNetwork);
                }
            }
            Event::Committed => trigger = self.active.is_none() && self.reason == Reason::Local,
            Event::Want(_, g) => self.wants.push(g),
            Event::Sent(h, g) => {
                if self.pending() && self.triggers == g {
                    self.handoffs.insert(h);
                }
            }
            Event::Open(h, o) => {
                let fresh = self.seen.iter().all(|seen| seen.counter < o.counter);
                self.seen.push(o);
                if fresh {
                    self.cancel(&mut expected);
                }
                if fresh && self.ready == Ok(true) {
                    let start = self.begin(h, o, cut, &mut expected);
                    expected.push(Effect::Accept(start));
                } else {
                    // H names its own fault, so that only H tries again.
                    let why = self.ready.err().filter(|_| fresh);
                    let why = why.unwrap_or(Reason::Restart);
                    if fresh {
                        self.reason = why;
                    }
                    expected.push(Effect::Refuse(h, o, why));
                }
            }
            Event::Ended(b, why) => {
                if current == Some(b) {
                    self.active = None;
                    self.reason = why.unwrap_or(Reason::Restart);
                    if why.is_none() {
                        self.interrupted = Some(b.handle);
                        expected.push(Effect::Close(b.handle));
                    } else {
                        trigger = self.consumed < self.wake;
                    }
                }
            }
            Event::Done(b, scope, complete) => {
                if current == Some(b)
                    && let Some((s, Stage::Walking)) = self.active
                {
                    self.active = Some((s, Stage::Push { scope, complete }));
                    trigger = self.consumed < self.wake;
                }
            }
            Event::Refused(b) => {
                if current == Some(b)
                    && let Some((s, Stage::Push { scope, .. })) = self.active
                {
                    self.active = Some((
                        s,
                        Stage::Push {
                            scope,
                            complete: false,
                        },
                    ));
                }
            }
            Event::Lost(link) => {
                if !self.low {
                    self.handoffs.clear();
                    if self.pending() && !self.links.is_empty() {
                        expected.push(Effect::WakeNetwork);
                    }
                }
                if self.interrupted == Some(link) || current.is_some_and(|b| b.handle == link) {
                    if self.links.is_empty() {
                        self.cancel(&mut expected);
                    } else {
                        trigger = true;
                    }
                }
            }
            Event::Room(n) => {
                if n > self.wake {
                    self.wake = n;
                    trigger = !matches!(self.active, Some((_, Stage::Walking)));
                }
            }
        }
        if trigger {
            self.cancel(&mut expected);
            self.triggers += 1;
            self.handoffs.clear();
            if !self.low {
                expected.push(Effect::WakeNetwork);
            }
        }
        if self.low
            && self.ready != Ok(false)
            && permitted
            && (self.pending() || self.wanted() > self.covered())
            && let Some(link) = self.links.iter().copied().find(|&h| self.keeper.agreed(h))
        {
            if let Err(why) = self.ready {
                // The demand waits for the store.
                if let Some((s, _)) = self.active.take() {
                    expected.push(Effect::Cancel(s.binding, why));
                }
                self.reason = why;
            } else {
                self.cancel(&mut expected);
                let o = Open {
                    audience: self.audience,
                    opener: DEVICES[0],
                    start: self.start,
                    counter: u64::try_from(self.attempts.len()).unwrap() + 1,
                    covers: self.wanted(),
                };
                self.attempts.push(o);
                let s = self.begin(link, o, cut, &mut expected);
                expected.push(Effect::Open(s, o));
            }
        }
        let facts = Facts {
            keeper: &self.keeper,
            trust: &self.trust,
            ready: self.ready,
            cut,
            observed: cut / 2,
        };
        let effects = self.pair.step(&facts, event);
        assert_eq!(effects, expected, "event {event:?} low={}", self.low);
        self.check();
        let after = view(&self.pair);
        observe(trace, before, after, event, &effects, self.low, self.ready);
        if let Event::Sent(h, g) = event
            && before.pending
            && g == before.wanted
        {
            assert!(matches!(self.pair.demand(), Demand::High { sent, .. } if sent.contains(&h)));
            assert_eq!(before, after);
            let name = if self.last_sent.replace(g) == Some(g) {
                "resend"
            } else {
                "send"
            };
            trace.observed("R", "remote", "pending", name, "pending");
        }
        if event == Event::Committed && waiting == Some("notReady") {
            assert_eq!(before, after);
            assert!(effects.is_empty());
            let now = blocked(&self.pair, &self.facts(cut)).unwrap();
            trace.observed("R", "failure", "notReady", "commit", now);
        }
        effects
    }
}

#[derive(Clone, Copy)]
enum Input {
    Change(usize, bool),
    /// The store cannot be read from now on.
    Unreadable(usize),
    Callback(usize, Event),
    Second,
    Restart(usize),
    Lose,
    Send(usize),
    Deliver(usize),
    Receive(usize),
    Fail(usize),
    UnseenReset(usize),
    Stop(usize, Binding),
}

#[test]
fn wants_cross_delayed_opens_and_explained_ends() {
    evidence::histories("pairs", 100, |tc, trace| {
        let body = group(u32::from(tc.draw(gs::integers::<u16>())));
        let mut ends = [
            Endpoint::new(true, &body, tc.draw(gs::booleans())),
            Endpoint::new(false, &body, tc.draw(gs::booleans())),
        ];
        let mut opens = Vec::<(Start, Open)>::new();
        // One network writer per handle. Keep the generation sampled at
        // first byte until the handoff, even if a new trigger intervenes.
        let mut writes = [None; 2];
        let mut disconnected = None;
        let turns = tc.draw(gs::integers::<i64>().min_value(28).max_value(72));
        for cut in 1..=turns {
            let mut choices = Vec::new();
            if ends[0].links.len() < 2 {
                choices.push(Input::Second);
                if writes[0].is_some() {
                    choices.extend([Input::Second; 3]);
                }
            }
            if ends[0].links.len() == 2 && ends[0].active.is_some() {
                choices.push(Input::Lose);
            }
            if !ends[0].links.is_empty() {
                choices.push(Input::Restart(pick(&tc, &[0, 1])));
                if ends[0].links.len() == 1 {
                    choices.push(Input::Lose);
                    if ends
                        .iter()
                        .any(|e| e.pair.state() == State::Idle(Reason::Local))
                    {
                        choices.extend([Input::Lose; 5]);
                    }
                }
            }
            for (i, e) in ends.iter().enumerate().filter(|(_, e)| !e.links.is_empty()) {
                choices.extend([Input::Change(i, true); 2]);
                choices.push(Input::Change(i, false));
                choices.push(Input::Unreadable(i));
                choices.push(Input::Callback(i, Event::Committed));
                if e.reason == Reason::PeerFailed && e.active.is_none() {
                    choices.extend([Input::Callback(i, Event::Committed); 4]);
                    // The other side has the fault and starts again.
                    if ends[1 - i].active.is_none() {
                        choices.extend([Input::Callback(1 - i, Event::Trigger); 4]);
                    }
                }
                if let Some((s, stage)) = e.active {
                    let why = pick(
                        &tc,
                        &[
                            Reason::Restart,
                            Reason::Local,
                            Reason::PeerFailed,
                            Reason::Protocol,
                        ],
                    );
                    choices.push(Input::Callback(i, Event::Ended(s.binding, Some(why))));
                    // The other writer can still be carrying this generation
                    // when the first Open fails. Leave both delivery orders.
                    if e.low && e.wanted() != 0 && writes.contains(&Some(e.wanted())) {
                        choices.extend(
                            [Input::Callback(i, Event::Ended(s.binding, Some(Reason::Protocol)));
                                8],
                        );
                    }
                    let next = match stage {
                        Stage::Walking => {
                            Event::Done(s.binding, SyncScope::Full, tc.draw(gs::booleans()))
                        }
                        Stage::Push { .. } => Event::Refused(s.binding),
                    };
                    if ends[1 - i].active.is_some_and(|(other, _)| {
                        other.binding.id.counter == s.binding.id.counter
                            && other.binding.id.start == s.binding.id.start
                    }) {
                        choices.push(Input::Callback(i, next));
                    }
                }
                let stale: Vec<_> = e
                    .streams
                    .iter()
                    .copied()
                    .filter(|&b| e.active.is_none_or(|(s, _)| s.binding != b))
                    .collect();
                if !stale.is_empty() {
                    let b = pick(&tc, &stale);
                    if e.active.is_some_and(|(s, _)| {
                        s.binding.id.start == b.id.start && s.binding.id.counter > b.id.counter
                    }) {
                        choices.push(Input::Stop(i, b));
                    }
                    choices.push(Input::Callback(
                        i,
                        pick(
                            &tc,
                            &[
                                Event::Ended(b, None),
                                Event::Ended(b, Some(Reason::Restart)),
                                Event::Done(b, SyncScope::Full, true),
                                Event::Refused(b),
                            ],
                        ),
                    ));
                }
            }
            for (i, &link) in ends[1].links.iter().enumerate() {
                if writes[i].is_some() {
                    choices.extend([Input::Deliver(i); 6]);
                    if ends[0].pair.state() == State::Idle(Reason::Protocol) {
                        choices.extend([Input::Deliver(i); 6]);
                    }
                } else if ends[1].pending() && !ends[1].handoffs.contains(&link) {
                    choices.extend([Input::Send(i); 4]);
                    if writes.contains(&Some(ends[1].triggers)) {
                        choices.extend([Input::Send(i); 4]);
                    }
                }
            }
            if !opens.is_empty() {
                let i = tc.draw(gs::integers::<usize>().max_value(opens.len() - 1));
                choices.extend([Input::Receive(i); 5]);
                if ends[1].pair.state() == State::Idle(Reason::PeerFailed) {
                    choices.extend([Input::Receive(i); 8]);
                }
                choices.extend([Input::Fail(i); 2]);
                if ends[1].pair.newest().is_none() && !ends[0].pair.current(opens[i].0.binding) {
                    choices.push(Input::UnseenReset(i));
                }
            }
            let mut inputs = vec![];
            let input = pick(&tc, &choices);
            let reconnect = disconnected.is_some();
            let waiting = blocked(&ends[0].pair, &ends[0].facts(cut));
            match input {
                Input::Second => {
                    let starts = [ends[1].start, ends[0].start];
                    if let Some(old) = disconnected.take() {
                        assert_eq!(old, starts);
                    }
                    for (i, end) in ends.iter_mut().enumerate() {
                        let h = hello(&mut end.keeper, end.peer, starts[i], INITIAL.0, &[]);
                        end.links.push(h);
                        assert_eq!(
                            end.keeper.snapshot(end.peer, 0).unwrap().start,
                            Some(starts[i])
                        );
                        inputs.push((
                            i,
                            if end.links.len() == 1 {
                                Event::Trigger
                            } else {
                                Event::Available
                            },
                        ));
                    }
                }
                Input::Restart(i) => {
                    let j = 1 - i;
                    let mut fresh = Endpoint::new(i == 0, &body, tc.draw(gs::booleans()));
                    fresh.start = [u8::try_from(cut + 60).unwrap(); 16];
                    fresh.keeper = Keeper::new(DEVICES[i], network(), fresh.start);
                    assert!(
                        fresh
                            .keeper
                            .configure(fresh.trust.roster(), |_| true)
                            .is_empty()
                    );
                    fresh.links.push(hello(
                        &mut fresh.keeper,
                        fresh.peer,
                        ends[j].start,
                        INITIAL.0,
                        &[],
                    ));
                    let continuing = &mut ends[j];
                    let before = view(&continuing.pair);
                    let h = hello(
                        &mut continuing.keeper,
                        continuing.peer,
                        fresh.start,
                        INITIAL.0,
                        &continuing.links,
                    );
                    continuing.links = vec![h];
                    continuing.seen.clear();
                    continuing.wants.clear();
                    continuing.contact_offset = continuing.attempts.len();
                    // A replacement contact consumes no old Want. Record
                    // only the restart, even when L also immediately opens.
                    let effects = continuing.step(Event::Trigger, cut, &mut Trace::default());
                    opens.clear();
                    if let Some(&Effect::Open(s, o)) = effects.last() {
                        opens.push((s, o));
                    }
                    let now = view(&continuing.pair);
                    if continuing.low {
                        assert_eq!((now.wanted, now.attempted), (0, 0));
                        trace.observed("R", "demand", before.demand(), "newHStart", now.demand());
                    } else if before.newest.is_some() {
                        assert_eq!(now.newest, None);
                        trace.observed("R", "pair", before.pair(), "newLStart", now.pair());
                    }
                    ends[i] = fresh;
                    writes = [None; 2];
                    inputs.push((i, Event::Trigger));
                }
                Input::Lose => {
                    if let Some((s, _)) = ends[0].active {
                        ends[0].step(Event::Ended(s.binding, None), cut, trace);
                    }
                    if ends[0].links.len() == 1 {
                        disconnected = Some(
                            ends.each_ref()
                                .map(|e| e.keeper.snapshot(e.peer, 0).unwrap().start.unwrap()),
                        );
                    }
                    for (i, end) in ends.iter_mut().enumerate() {
                        let lost = end.links.remove(0);
                        end.keeper.ended(lost, 0, 0, Failure::Transport);
                        assert!(!end.keeper.agreed(lost));
                        assert_eq!(
                            end.keeper.snapshot(end.peer, 0).unwrap().links.len(),
                            end.links.len()
                        );
                        inputs.push((i, Event::Lost(lost)));
                    }
                    opens.clear();
                    writes = [writes[1], None];
                }
                Input::Change(i, ready) => {
                    ends[i].ready = Ok(ready);
                    inputs.push((i, Event::Trigger));
                }
                Input::Unreadable(i) => {
                    ends[i].ready = Err(Reason::Local);
                    let event = pick(&tc, &[Event::Trigger, Event::Committed]);
                    inputs.push((i, event));
                }
                Input::Callback(i, e) => inputs.push((i, e)),
                Input::Send(i) => {
                    let high = &ends[1];
                    let frame = high.pair.want(high.links[i], &high.facts(cut)).unwrap();
                    assert_eq!(frame, Network::Want(body.id(), high.triggers));
                    writes[i] = Some(high.triggers);
                }
                Input::Deliver(i) => {
                    let n = writes[i].take().unwrap();
                    inputs.push((1, Event::Sent(ends[1].links[i], n)));
                    inputs.push((0, Event::Want(ends[0].links[i], n)));
                }
                Input::Receive(i) => {
                    let (_, o) = opens.remove(i);
                    inputs.push((1, Event::Open(ends[1].links[0], o)));
                }
                Input::Fail(i) => {
                    let (s, _) = opens.remove(i);
                    inputs.push((0, Event::Ended(s.binding, Some(Reason::Restart))));
                }
                Input::UnseenReset(i) => {
                    // The stream was reset before its Open reached H. Use
                    // the actual attempt id in H's namespace, without
                    // delivering Open or advancing H's fence.
                    let (s, _) = opens.remove(i);
                    let h = &mut ends[1];
                    let b = Binding {
                        handle: h.links[0],
                        id: Session {
                            peer: h.peer,
                            ..s.binding.id
                        },
                    };
                    let before = view(&h.pair);
                    assert_eq!(before.newest, None);
                    assert_eq!(before.binding(), None);
                    assert!(
                        h.step(
                            Event::Ended(b, Some(Reason::Restart)),
                            cut,
                            &mut Trace::default()
                        )
                        .is_empty()
                    );
                    let after = view(&h.pair);
                    assert_eq!(before, after);
                    assert!(h.keeper.agreed(b.handle));
                    trace.observed("R", "pair", before.pair(), "unseenReset", after.pair());
                }
                Input::Stop(i, b) => {
                    // An explained stop on the old writer is delivered to
                    // Pair as Ended, just like a reset on the reader.
                    let e = &mut ends[i];
                    let before = view(&e.pair);
                    let current = before.binding().unwrap();
                    assert_eq!(current.id.start, b.id.start);
                    assert!(current.id.counter > b.id.counter);
                    assert!(
                        e.step(
                            Event::Ended(b, Some(Reason::Local)),
                            cut,
                            &mut Trace::default()
                        )
                        .is_empty()
                    );
                    let after = view(&e.pair);
                    assert_eq!(before, after);
                    assert!(e.pair.current(current) && e.keeper.agreed(current.handle));
                    trace.observed("R", "pair", before.pair(), "oldStop", after.pair());
                }
            }
            for (i, event) in inputs {
                let before = view(&ends[i].pair);
                let effects = ends[i].step(event, cut, trace);
                let e = &ends[i];
                let after = view(&e.pair);
                if matches!(input, Input::Change(0, true)) && waiting == Some("notReady") {
                    assert!(matches!(effects.last(), Some(Effect::Open(..))));
                    trace.observed(
                        "R",
                        "failure",
                        "notReady",
                        "indexReady",
                        blocked(&e.pair, &e.facts(cut)).unwrap(),
                    );
                }
                if matches!(input, Input::Second) && event == Event::Trigger && reconnect {
                    assert!(e.keeper.agreed(e.links[0]));
                    if e.low && before.wanted == before.attempted && before.wanted > 0 {
                        assert_eq!(
                            (after.wanted, after.attempted),
                            (before.wanted, before.attempted)
                        );
                        trace.observed(
                            "R",
                            "demand",
                            before.demand(),
                            "sameStartReconnect",
                            after.demand(),
                        );
                    }
                    if before.state == State::Idle(Reason::Local) && e.ready == Ok(true) {
                        assert!(matches!(
                            effects.last(),
                            Some(Effect::Open(..) | Effect::WakeNetwork)
                        ));
                        trace.observed(
                            "R",
                            "failure",
                            before.failure(),
                            "contact",
                            after.failure(),
                        );
                    }
                }
                if let Some(&Effect::Open(s, o)) = effects.last() {
                    opens.push((s, o));
                }
            }
            for e in &ends {
                assert_eq!(e.trust.session(e.peer, e.audience), SyncScope::Full);
                assert!(e.links.iter().all(|&h| e.keeper.agreed(h)));
                e.check();
            }
        }
        restart::history(&tc, trace, &body);
    });
}

#[test]
fn open_crosses_agreement_and_introduction() {
    evidence::histories("open", 100, |tc, trace| {
        let [peer, local, _, _] = *DEVICES;
        let mut t = trust_for(local);
        let mut k = keeper(local, &t);
        let mut links = vec![hello(&mut k, peer, START, INITIAL.0, &[])];
        if tc.draw(gs::booleans()) {
            links.push(hello(&mut k, peer, START, INITIAL.0, &[]));
        }
        let link = pick(&tc, &links);
        let eligible = tc.draw(gs::booleans());
        let body = if eligible {
            group(u32::from(tc.draw(gs::integers::<u16>())))
        } else {
            DmBody::direct(network(), [seed_member(2), seed_member(3)]).unwrap()
        };
        let audience = body.id();
        let saved = !eligible || tc.draw(gs::booleans());
        if saved {
            let witness =
                (!eligible).then(|| sign_attestation(&seed_sk(SEEDS[1]), audience).unwrap());
            t.restore_dm(audience, body.clone(), witness, []).unwrap();
        }
        let mut pair = Pair::new(&k, peer, audience);
        let mut agreed = true;
        let mut established = !eligible;
        let mut generation = 0;
        let mut newest = None;
        let mut number = 0;
        let mut pending = false;
        let mut state = State::Idle(Reason::Restart);
        let turns = tc.draw(gs::integers::<u64>().min_value(4).max_value(12));
        for counter in 1..=turns {
            let before = view(&pair);
            let mut expected = vec![];
            let mut refusal = None;
            let mut event = Event::Committed;
            let action = pick(&tc, &[0, 1, 2, 3, 3, 3]);
            match action {
                0 => {
                    agreed = !agreed;
                    number += 1;
                    let report = Frame::Presence {
                        start: START,
                        number,
                        devices: BTreeSet::new(),
                        version: if agreed {
                            INITIAL.0.version
                        } else {
                            INITIAL.0.version + 1
                        },
                        body_hash: INITIAL.0.hash,
                    };
                    assert!(k.report(pick(&tc, &links), &report));
                    for &h in &links {
                        assert_eq!(k.agreed(h), agreed);
                    }
                    if agreed && established && eligible {
                        event = Event::Trigger;
                    }
                }
                1 if !established => {
                    assert!(t.witness(audience).is_none());
                    assert!(
                        matches!(trust::step_mut(&mut t, introduction(&body, 0, peer)).unwrap(),
                        trust::Change::Dm { availability_changed: true, record: Some(id), .. }
                        if t.witness(audience) == Some(id))
                    );
                    established = true;
                    event = Event::Trigger;
                }
                3 => {
                    let open = Open {
                        audience,
                        opener: peer,
                        start: START,
                        counter,
                        covers: 0,
                    };
                    event = Event::Open(link, open);
                    let id = Session {
                        peer,
                        audience,
                        start: START,
                        counter,
                    };
                    if agreed {
                        newest = Some(id);
                    }
                    let denied = if !agreed {
                        Some(("openDisagreed", Reason::Restart))
                    } else if !established {
                        Some((
                            if saved {
                                "openUnwitnessed"
                            } else {
                                "openBeforeIntroduce"
                            },
                            Reason::UnknownAudience,
                        ))
                    } else if !eligible {
                        Some(("openWithoutPermission", Reason::Permission))
                    } else {
                        None
                    };
                    if let Some((name, why)) = denied {
                        if agreed {
                            state = State::Idle(why);
                        }
                        expected.push(Effect::Refuse(link, open, why));
                        refusal = Some(name);
                    } else {
                        let start = Start {
                            binding: Binding { handle: link, id },
                            head: INITIAL.0,
                            cut: 1,
                            observed: 0,
                        };
                        expected.push(Effect::Accept(start));
                        state = State::Open(start, Stage::Walking);
                        pending = false;
                    }
                }
                _ => {}
            }
            if event == Event::Trigger {
                generation += 1;
                pending = true;
                state = State::Idle(Reason::Restart);
                expected.push(Effect::WakeNetwork);
            }
            let facts = Facts {
                keeper: &k,
                trust: &t,
                ready: Ok(true),
                cut: 1,
                observed: 0,
            };
            let effects = pair.step(&facts, event);
            assert_eq!(effects, expected);
            assert_eq!(pair.state(), state);
            assert_eq!(pair.newest(), newest);
            assert_eq!(
                pair.demand(),
                &Demand::High {
                    generation,
                    pending,
                    sent: BTreeSet::new()
                }
            );
            for &h in &links {
                assert_eq!(
                    pair.want(h, &facts),
                    (agreed && pending).then_some(Network::Want(audience, generation))
                );
            }
            let after = view(&pair);
            if let Some(expected_name) = refusal {
                assert!(matches!(before.state, State::Idle(_)));
                assert!(matches!(pair.state(), State::Idle(_)));
                let [Effect::Refuse(h, o, reason)] = effects.as_slice() else {
                    panic!("missing named refusal: {effects:?}")
                };
                assert_eq!(event, Event::Open(*h, *o));
                assert_eq!(o.audience, audience);
                let name = match reason {
                    Reason::Restart if !k.agreed(*h) => "openDisagreed",
                    Reason::UnknownAudience if k.agreed(*h) && t.witness(audience).is_none() => {
                        if t.body(audience).is_some() {
                            "openUnwitnessed"
                        } else {
                            "openBeforeIntroduce"
                        }
                    }
                    Reason::Permission
                        if k.agreed(*h)
                            && t.witness(audience).is_some()
                            && t.session(peer, audience) == SyncScope::None =>
                    {
                        "openWithoutPermission"
                    }
                    other => panic!("unexpected refusal {other:?}"),
                };
                assert_eq!(name, expected_name);
                trace.observed("R", "pair", before.pair(), name, after.pair());
            }
            if matches!(
                before.state,
                State::Idle(Reason::Permission | Reason::UnknownAudience)
            ) {
                if action == 2 && event == Event::Committed {
                    assert_eq!(before, after);
                    trace.observed("R", "failure", before.failure(), "commit", after.failure());
                } else if action == 1
                    && event == Event::Trigger
                    && before.state == State::Idle(Reason::UnknownAudience)
                    && agreed
                    && t.witness(audience).is_some()
                    && pair.want(link, &facts).is_some()
                {
                    trace.observed(
                        "R",
                        "failure",
                        before.failure(),
                        "introduceCommitted",
                        after.failure(),
                    );
                }
            }
            if matches!(state, State::Open(..)) {
                break;
            }
        }
        authority::history(&tc, trace);
    });
}
