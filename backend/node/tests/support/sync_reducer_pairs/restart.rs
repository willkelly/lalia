//! A room wake is observable at the next start. Keep independent reducers
//! on the same prefix so that sampling this effect never advances the pair
//! whose next input is being drawn.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Wake {
    Clear,
    Latched(i64),
    Due(i64),
}

impl Wake {
    fn label(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Latched(_) => "latched",
            Self::Due(_) => "due",
        }
    }
}

fn next_open(e: &Endpoint, h: Handle) -> Event {
    let v = view(&e.pair);
    Event::Open(
        h,
        Open {
            audience: e.audience,
            opener: e.peer,
            start: START,
            counter: v.newest.map_or(1, |s| s.counter + 1),
            covers: v.wanted,
        },
    )
}

fn sample(e: &Endpoint, mut probe: Pair, cut: i64) -> Wake {
    let state = e.pair.state();
    assert_eq!(probe.state(), state);
    assert_eq!(probe.demand(), e.pair.demand());
    assert_eq!(probe.newest(), e.pair.newest());
    let event = if e.low {
        Event::Trigger
    } else {
        next_open(e, e.links[0])
    };
    let effects = probe.step(&e.facts(cut), event);
    let State::Open(s, Stage::Walking) = probe.state() else {
        panic!("probe failed: {effects:?}")
    };
    assert_eq!(
        (s.binding.id.peer, s.binding.id.audience),
        (e.peer, e.audience)
    );
    assert!(
        matches!(effects.last(), Some(Effect::Open(start, _) | Effect::Accept(start)) if *start == s)
    );
    let mut wakes = effects.iter().filter_map(|out| match out {
        Effect::ConsumeRoom(n) => Some(*n),
        _ => None,
    });
    let outstanding = wakes.next();
    assert_eq!(wakes.next(), None);
    assert_eq!(outstanding, (e.wake > e.consumed).then_some(e.wake));
    match (outstanding, state, e.pair.demand()) {
        (None, _, _) => Wake::Clear,
        (Some(n), State::Open(_, Stage::Walking), _) => Wake::Latched(n),
        (Some(n), State::Idle(Reason::Restart), Demand::High { pending: true, .. }) => Wake::Due(n),
        other => panic!("unscheduled wake: {other:?}"),
    }
}

pub(super) fn history(tc: &TestCase, trace: &mut Trace, body: &DmBody) {
    let mut e = Endpoint::new(tc.draw(gs::booleans()), body, true);
    let turns = tc.draw(gs::integers::<usize>().min_value(18).max_value(36));
    let mut probes: Vec<_> = (0..=turns)
        .map(|_| Pair::new(&e.keeper, e.peer, e.audience))
        .collect();
    e.links
        .push(hello(&mut e.keeper, e.peer, START, INITIAL.0, &[]));
    let mut before = sample(&e, probes.pop().unwrap(), 0);
    for number in 1..=turns {
        let cut = i64::try_from(number).unwrap();
        let state = e.pair.state();
        let mut choices = vec![Event::Committed, Event::Trigger];
        choices.extend([Event::Room(cut); 3]);
        if e.wake > 0 {
            choices.push(Event::Room(e.wake));
        }
        if !e.low {
            let h = pick(tc, &e.links);
            choices.extend([next_open(&e, h); 4]);
            if let Some(Network::Want(_, g)) = e.pair.want(h, &e.facts(cut)) {
                choices.push(Event::Sent(h, g));
            }
        }
        if let State::Open(s, stage) = state {
            choices.push(Event::Ended(s.binding, Some(Reason::Restart)));
            match stage {
                Stage::Walking => choices
                    .extend([Event::Done(s.binding, SyncScope::Full, tc.draw(gs::booleans())); 4]),
                Stage::Push { .. } => choices.push(Event::Refused(s.binding)),
            }
            if e.links.len() == 2 {
                choices.push(Event::Lost(s.binding.handle));
                if matches!(before, Wake::Latched(_)) {
                    choices.extend([Event::Lost(s.binding.handle); 3]);
                }
            }
        }
        // A handle joins with its own Hello. Keep a survivor when
        // delivering loss so the sampling start is always permitted.
        if e.links.len() == 1 {
            choices.push(Event::Available);
        }
        let event = pick(tc, &choices);
        match event {
            Event::Lost(h) => {
                e.keeper.ended(h, 0, 0, Failure::Transport);
                e.links.retain(|&l| l != h);
                assert!(!e.keeper.agreed(h));
            }
            Event::Available => e
                .links
                .push(hello(&mut e.keeper, e.peer, START, INITIAL.0, &[])),
            _ => {}
        }
        let effects = e.step(event, cut, &mut Trace::default());
        for p in &mut probes {
            assert_eq!(p.step(&e.facts(cut), event), effects);
        }
        let after = sample(&e, probes.pop().unwrap(), cut);
        let name = match (before, state, event, after) {
            (Wake::Clear, State::Open(_, Stage::Walking), Event::Room(n), Wake::Latched(m))
                if n == m =>
            {
                "roomDuringWalk"
            }
            (Wake::Clear, State::Open(_, Stage::Push { .. }), Event::Room(n), Wake::Due(m))
                if n == m =>
            {
                "roomInPush"
            }
            (Wake::Latched(old), _, Event::Room(n), Wake::Latched(m)) if n > old && m == n => {
                "anotherWake"
            }
            (Wake::Latched(n), State::Open(s, _), Event::Done(b, ..), Wake::Due(m))
                if b == s.binding && n == m =>
            {
                "passEnds"
            }
            (Wake::Latched(n), State::Open(s, _), Event::Lost(h), Wake::Due(m))
                if h == s.binding.handle && n == m =>
            {
                "sessionLost"
            }
            (Wake::Due(n), _, Event::Open(..), Wake::Clear) => {
                assert!(
                    matches!(effects.as_slice(), [Effect::ConsumeRoom(m), Effect::Accept(_)] if *m == n)
                );
                "schedule"
            }
            _ => "",
        };
        if !name.is_empty() {
            trace.observed("R", "restart", before.label(), name, after.label());
        }
        before = after;
    }
}
