//! Bias the same history towards a single holder. Another holder with a
//! missing list would mask every change to the recovery claim here.
use super::*;

#[path = "completion.rs"]
mod completion;

// Keep offers competing while the writer is busy. In particular, a new
// first page can omit the live id even when it was the least unknown id.
fn requests(tc: &TestCase, m: &History, peer: DeviceId) -> Action {
    let h = &m.holders[&peer];
    if h.links.is_empty() {
        return Action::Turn(Turn::Connect(false));
    }
    let link = pick(tc, &h.links);
    let mut choices = vec![Action::Replace, Action::Turn(Turn::Lose(link))];
    if h.links.len() == 1 {
        choices.extend([Action::Turn(Turn::Connect(false)); 3]);
    }
    if let Some(x) = h.live {
        choices.extend([Action::Turn(Turn::Answer(Answer::Valid)); 5]);
        choices.push(Action::Turn(Turn::Lose(x.handle)));
        if x.staged && h.failed.is_empty() && !m.witnesses.contains_key(&x.id) {
            choices.extend([Action::Turn(Turn::Answer(Answer::Local)); 4]);
        } else if !x.staged && !x.duplicate {
            choices.extend([Action::Repeat(link); 3]);
        }
    } else if m.due(peer).is_some() {
        choices.extend([Action::Turn(Turn::Send(link)); 8]);
    }
    if !h.failed.is_empty() {
        for &a in m.bodies.keys() {
            if !h.failed.contains_key(&a)
                && !m.witnesses.contains_key(&a)
                && h.live.is_none_or(|x| x.id != a)
            {
                choices.push(Action::Turn(Turn::Learn(a)));
            }
        }
    }
    if !h.retired.is_empty() {
        choices.push(Action::Turn(Turn::Late(pick(tc, &h.retired))));
    }
    pick(tc, &choices)
}

#[derive(Clone, Copy)]
enum Action {
    Turn(Turn),
    Replace,
    Next,
    Repeat(Handle),
    Suffix(Handle, u64, AudienceId),
    Finish(Start),
}

// Once the bodies are known, vary the order of list and pair completions,
// interruptions and replacement generations. A suffix is a possible next
// page of an interrupted generation, never a replay of its first page.
fn lists(tc: &TestCase, m: &History, peer: DeviceId) -> Action {
    let h = &m.holders[&peer];
    if h.links.is_empty() {
        return Action::Turn(Turn::Connect(false));
    }
    let mut choices = vec![Action::Replace; 4];
    if h.links.len() == 1 {
        choices.push(Action::Turn(Turn::Connect(false)));
    }
    if let Some(p) = h.latest() {
        choices.push(Action::Turn(Turn::Lose(pick(tc, &h.links))));
        if !h.clean() {
            // The other link can disappear without invalidating the
            // completed pairs on the first one.
            choices.extend([Action::Turn(Turn::Lose(*h.links.last().unwrap())); 2]);
        }
        if !p.last && h.links.contains(&h.carrier().unwrap()) {
            choices.extend([Action::Next; 6]);
        }
        if let Some(i) = h.pages[h.first..]
            .iter()
            .rposition(|(_, old)| old.generation < p.generation)
        {
            let i = h.first + i;
            let (link, old) = &h.pages[i];
            if h.links.contains(link) {
                if p.last {
                    choices.push(Action::Turn(Turn::OldPage(*link, i)));
                } else if !old.last {
                    choices.extend(
                        [Action::Suffix(*link, old.generation, *old.audiences.last().unwrap()); 4],
                    );
                }
            }
        }
    }
    for &a in m.bodies.keys() {
        let walk = &m.walks[&(peer, a)];
        match walk.current() {
            Some((s, Stage::Walking)) => choices.extend([Action::Finish(s); 4]),
            Some((s, _))
                if walk.complete()
                    && h.clean()
                    && h.current().any(|p| p.audiences.contains(&a)) =>
            {
                choices.push(Action::Turn(Turn::Walk(a, Event::Refused(s.binding))));
                choices.push(Action::Turn(Turn::Walk(
                    a,
                    Event::Ended(s.binding, Some(Reason::Restart)),
                )));
            }
            _ if walk.complete() => {}
            _ => choices.extend([Action::Turn(Turn::Walk(a, Event::Trigger)); 3]),
        }
    }
    pick(tc, &choices)
}

// Observe the actual id set and generation by asking for one missing
// witness at a time. Check finality only when every offered pair is
// current, so a missing completion can't stand in for a partial list.
#[derive(Debug, PartialEq, Eq)]
struct Read {
    ids: BTreeSet<AudienceId>,
    generation: u64,
    state: &'static str,
}

fn read(r: &Receiver, m: &History, peer: DeviceId) -> Option<Read> {
    let h = &m.holders[&peer];
    let &link = h.links.first()?;
    let page = h.latest()?;
    let mut ids = BTreeSet::new();
    for &a in m.bodies.keys() {
        assert!(r.trust.witness(a).is_some());
        let mut missing = r.trust.clone();
        missing.lose_body(a);
        if let Some(frame) = r.lists.request(&r.keeper, &missing, link) {
            assert_eq!(frame, Network::Request(a, page.generation));
            ids.insert(a);
        }
    }
    assert_eq!(
        ids,
        h.current()
            .flat_map(|p| p.audiences.iter().copied())
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(r.request(link), None);
    if ids.is_empty()
        || !ids
            .iter()
            .all(|&a| r.pairs[&(peer, a)].in_sync(&r.keeper, &r.trust))
    {
        return None;
    }
    let state = match (r.recovery(), page.last) {
        (Recovery::Complete, true) => "complete",
        (Recovery::Incomplete, false) => "pages",
        (Recovery::Incomplete, true) => {
            assert!(h.current().any(|p| p.partial));
            "partial"
        }
        other => panic!("unexpected list state {other:?}"),
    };
    Some(Read {
        ids,
        generation: page.generation,
        state,
    })
}

fn observe(
    trace: &mut Trace,
    action: Action,
    before: Option<Read>,
    after: Option<Read>,
    r: &mut Receiver,
) {
    let Some(old) = before else { return };
    if let Action::Turn(Turn::Lose(link)) = action {
        assert!(!r.keeper.agreed(link));
        if r.recovery() == Recovery::NoHolder {
            assert_eq!(r.request(link), None);
            assert_eq!(
                r.lists
                    .started_request(link, *old.ids.first().unwrap(), old.generation),
                Err(Reason::Local)
            );
            trace.observed("R", "list", old.state, "loseLast", "absent");
            return;
        }
    }
    let Some(now) = after else { return };
    let event = match action {
        Action::Suffix(_, g, _) if old.state == "pages" => {
            assert!(g < old.generation);
            assert_eq!(old, now);
            "obsoleteSuffix"
        }
        Action::Turn(Turn::Lose(_)) if old.state == "pages" => {
            assert_eq!(old, now);
            "loseWithSurvivor"
        }
        Action::Replace => {
            assert!(now.generation > old.generation);
            if !old.ids.is_disjoint(&now.ids) {
                trace.observed("R", "request", "accepted", "listOnly", "accepted");
            }
            match (old.state, now.state) {
                ("pages", "pages") => "newGenerationFirst",
                ("complete" | "partial", "pages") => "replacementFirst",
                ("complete", "complete") if old.ids == now.ids => {
                    trace.observed("R", "recovery", "current", "sameRequirements", "current");
                    return;
                }
                ("complete", "complete")
                    if old.ids.is_subset(&now.ids) && old.ids.len() + 1 == now.ids.len() =>
                {
                    "addBFinal"
                }
                _ => return,
            }
        }
        Action::Next => {
            assert_eq!(old.generation, now.generation);
            assert!(old.ids.is_subset(&now.ids));
            match now.state {
                "pages" => "next",
                "complete" => "cleanFinal",
                "partial" => "partialFinal",
                _ => unreachable!(),
            }
        }
        _ => return,
    };
    trace.observed("R", "list", old.state, event, now.state);
}

pub(super) fn run(
    tc: &TestCase,
    trace: &mut Trace,
    rd: &mut Trace,
    peer: DeviceId,
    bodies: BTreeMap<AudienceId, DmBody>,
    turns: usize,
) -> Receiver {
    let (mut r, mut m) = start(bodies);
    let ids: Vec<_> = m.bodies.keys().copied().collect();
    for i in 0..turns + turns / 2 {
        let known = m.witnesses.len() == ids.len();
        let action = if known {
            lists(tc, &m, peer)
        } else if i >= turns / 2 {
            let unknown: Vec<_> = ids
                .iter()
                .copied()
                .filter(|a| !m.witnesses.contains_key(a))
                .collect();
            Action::Turn(Turn::Learn(pick(tc, &unknown)))
        } else {
            requests(tc, &m, peer)
        };
        let h = &m.holders[&peer];
        let before = if known && h.live.is_none() && h.failed.is_empty() {
            read(&r, &m, peer)
        } else {
            None
        };
        let previous = r.recovery();
        match action {
            Action::Turn(turn) => step(tc, trace, rd, &mut r, &mut m, peer, turn),
            Action::Finish(s) => completion::finish(tc, trace, rd, &mut r, &mut m, s),
            Action::Repeat(link) => {
                // Two scheduling decisions for one offer. A duplicate
                // page on the wire would be a discontinuity instead.
                let x = m.holders.get_mut(&peer).unwrap().live.as_mut().unwrap();
                assert_eq!(r.request(link), None);
                assert_eq!(
                    r.lists.started_request(link, x.id, x.generation),
                    Err(Reason::Local)
                );
                assert_eq!(r.request(link), None);
                x.duplicate = true;
            }
            Action::Suffix(link, g, previous) => {
                let p = ListPage {
                    previous: Some(previous),
                    ..empty(INITIAL.0, g)
                };
                r.lists.receive_page(&r.keeper, link, p).unwrap();
            }
            Action::Replace | Action::Next => {
                let next = matches!(action, Action::Next);
                let link = if next {
                    h.carrier().unwrap()
                } else {
                    pick(tc, &h.links)
                };
                let generation = h
                    .pages
                    .last()
                    .map_or(1, |(_, p)| p.generation + u64::from(!next));
                let previous_id = if next {
                    h.latest().unwrap().audiences.last().copied()
                } else {
                    None
                };
                let available = &ids[ids.partition_point(|&a| Some(a) <= previous_id)..];
                let audiences = if known {
                    let n = if !next
                        && h.clean()
                        && h.current().flat_map(|p| &p.audiences).count() == 1
                    {
                        pick(tc, &[1, 1, 2, 2, 2, 3])
                    } else {
                        pick(tc, &[1, 1, 1, 2, 3])
                    }
                    .min(available.len());
                    available[..n].to_vec()
                } else {
                    let omitted = h.live.map(|x| x.id).or_else(|| match m.due(peer) {
                        Some(Network::Request(a, _)) => Some(a),
                        _ => None,
                    });
                    ids.iter()
                        .copied()
                        .filter(|&a| Some(a) != omitted)
                        .collect()
                };
                let last = !known
                    || audiences.len() == available.len()
                    || if h.clean() {
                        tc.draw(gs::booleans())
                    } else {
                        pick(tc, &[false, false, true])
                    };
                let p = ListPage {
                    previous: previous_id,
                    audiences,
                    last,
                    partial: pick(tc, &[false, false, false, true]),
                    ..empty(INITIAL.0, generation)
                };
                let missing =
                    known && !h.clean() && p.last && !p.partial && !p.audiences.is_empty();
                if missing {
                    assert_eq!(
                        r.lists.recovery(&r.keeper, &r.trust, &BTreeMap::new()),
                        Recovery::Incomplete
                    );
                }
                receive(trace, rd, &mut r, &mut m, link, p);
                if missing && r.recovery() == Recovery::Complete {
                    assert_eq!(
                        r.lists.recovery(&r.keeper, &r.trust, &BTreeMap::new()),
                        Recovery::Incomplete
                    );
                    trace.observed("R", "recovery", "incomplete", "missingPair", "incomplete");
                }
            }
        }
        r.check(&m);
        let h = &m.holders[&peer];
        if known && h.live.is_none() && h.failed.is_empty() {
            let after = read(&r, &m, peer);
            if previous == Recovery::Incomplete && matches!(action, Action::Replace | Action::Next)
            {
                if let Some(now) = &after {
                    let event = match now.state {
                        "pages" if h.current().all(|p| !p.partial) => Some("missingFinal"),
                        "partial" => Some("partial"),
                        _ => None,
                    };
                    if let Some(event) = event {
                        trace.observed("R", "recovery", "incomplete", event, "incomplete");
                    }
                }
            }
            observe(trace, action, before, after, &mut r);
        }
    }
    r
}
