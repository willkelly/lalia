//! The oracle retains the history of pages, including those read before
//! disconnect. Reconstruct obligations backwards to the last clean final.
use super::*;
use lalia_proto::sync::ListPage;
use lalia_proto::sync::discovery::{Lists, Recovery, Reply};

#[path = "sync_reducer_discovery/crossings.rs"]
mod crossings;
#[path = "sync_reducer_discovery/offer.rs"]
mod offer;
pub(crate) use offer::OfferingHolder;

#[derive(Clone, Copy, Debug)]
struct Exchange {
    handle: Handle,
    id: AudienceId,
    generation: u64,
    staged: bool,
    // These self-transitions become observable only if this very
    // exchange subsequently produces the expected Introduce.
    established_at: Option<&'static str>,
    lost_carrier: bool,
    duplicate: bool,
}

#[derive(Default)]
struct Holder {
    links: Vec<Handle>,
    start: u8,
    report: u64,
    different: bool,
    pages: Vec<(Handle, ListPage)>,
    // Contact boundary in the append-only history.
    first: usize,
    live: Option<Exchange>,
    retired: Vec<Exchange>,
    failed: BTreeMap<AudienceId, (Reason, Handle)>,
}

impl Holder {
    fn carrier(&self) -> Option<Handle> {
        self.pages[self.first..].last().map(|(h, _)| *h)
    }

    fn latest(&self) -> Option<&ListPage> {
        self.pages[self.first..].last().map(|(_, p)| p)
    }

    fn current(&self) -> impl Iterator<Item = &ListPage> {
        let g = self.latest().map(|p| p.generation);
        self.pages[self.first..]
            .iter()
            .rev()
            .map(|(_, p)| p)
            .take_while(move |p| Some(p.generation) == g)
    }

    fn clean(&self) -> bool {
        self.latest().is_some_and(|p| p.last) && self.current().all(|p| !p.partial)
    }

    fn retained(&self) -> BTreeSet<AudienceId> {
        let mut ids = BTreeSet::new();
        let mut remaining = &self.pages[..];
        while let Some((_, last)) = remaining.last() {
            let i = remaining.partition_point(|(_, p)| p.generation < last.generation);
            let generation = &remaining[i..];
            ids.extend(
                generation
                    .iter()
                    .flat_map(|(_, p)| p.audiences.iter().copied()),
            );
            if last.last && generation.iter().all(|(_, p)| !p.partial) {
                break;
            }
            remaining = &remaining[..i];
        }
        ids
    }

    fn retire(&mut self) {
        if let Some(x) = self.live.take() {
            self.retired.push(x);
        }
    }

    fn disconnect(&mut self) {
        self.retire();
        self.first = self.pages.len();
        self.failed.clear();
    }

    fn active(&self) -> bool {
        !self.links.is_empty() && !self.different
    }
}

type Key = (DeviceId, AudienceId);

#[derive(Default)]
struct Walks {
    starts: Vec<Start>,
    active: Option<Stage>,
}

impl Walks {
    fn current(&self) -> Option<(Start, Stage)> {
        self.active
            .map(|stage| (*self.starts.last().unwrap(), stage))
    }

    fn complete(&self) -> bool {
        matches!(
            self.active,
            Some(Stage::Push {
                complete: true,
                scope: SyncScope::Full
            })
        )
    }
}

struct History {
    holders: BTreeMap<DeviceId, Holder>,
    bodies: BTreeMap<AudienceId, DmBody>,
    witnesses: BTreeMap<AudienceId, BTreeSet<usize>>,
    walks: BTreeMap<Key, Walks>,
}

impl History {
    fn due(&self, peer: DeviceId) -> Option<Network> {
        let h = &self.holders[&peer];
        if h.live.is_some() {
            return None;
        }
        let g = h.latest()?.generation;
        h.current()
            .flat_map(|p| p.audiences.iter())
            .filter(|&a| !self.witnesses.contains_key(a) && !h.failed.contains_key(a))
            .min()
            .map(|&a| Network::Request(a, g))
    }

    fn recovery(&self) -> Recovery {
        let mut online = false;
        for (&peer, h) in &self.holders {
            if h.links.is_empty() {
                continue;
            }
            online = true;
            if !h.clean()
                || h.current()
                    .flat_map(|p| &p.audiences)
                    .any(|&a| !self.walks.get(&(peer, a)).is_some_and(Walks::complete))
            {
                return Recovery::Incomplete;
            }
        }
        if !online {
            return Recovery::NoHolder;
        }
        let covered: BTreeSet<_> = self
            .walks
            .iter()
            .filter_map(|(&(_, a), w)| w.complete().then_some(a))
            .collect();
        if self
            .holders
            .values()
            .filter(|h| h.links.is_empty())
            .all(|h| h.retained().is_subset(&covered))
        {
            Recovery::Complete
        } else {
            Recovery::Incomplete
        }
    }
}

struct Receiver {
    keeper: Keeper,
    lists: Lists,
    trust: Trust,
    pairs: BTreeMap<Key, Pair>,
}

impl Receiver {
    fn recovery(&self) -> Recovery {
        self.lists.recovery(&self.keeper, &self.trust, &self.pairs)
    }

    fn request(&self, link: Handle) -> Option<Network> {
        self.lists.request(&self.keeper, &self.trust, link)
    }

    fn check(&self, m: &History) {
        assert_eq!(self.recovery(), m.recovery());
        assert_eq!(Head::current(&self.trust), Some(INITIAL.0));
        for (&peer, h) in &m.holders {
            let snapshot = self.keeper.snapshot(peer, 0).unwrap();
            assert_eq!(snapshot.links.keys().copied().collect::<Vec<_>>(), h.links);
            assert_eq!(
                snapshot.start,
                (!h.links.is_empty()).then_some([h.start; 16])
            );
            assert_eq!(
                snapshot.report.map(|(n, _)| *n),
                (h.report > 0).then_some(h.report)
            );
            for &link in &h.links {
                assert_eq!(self.keeper.agreed(link), !h.different);
                assert_eq!(self.keeper.offer_roster(link), h.different);
                assert_eq!(self.request(link), m.due(peer));
            }
            for (&a, body) in &m.bodies {
                let signers = m.witnesses.get(&a);
                assert_eq!(self.trust.body(a), signers.map(|_| body));
                assert_eq!(
                    self.trust.needs_attestation(a),
                    signers.is_some_and(|s| !s.contains(&0))
                );
                assert_eq!(
                    self.trust.session(peer, a),
                    if signers.is_some() {
                        SyncScope::Full
                    } else {
                        SyncScope::None
                    }
                );
                assert_eq!(
                    self.lists.suppressed(peer, a),
                    h.failed.get(&a).map(|f| f.0)
                );
            }
        }
        for (key, w) in &m.walks {
            let pair = &self.pairs[key];
            assert_eq!(
                pair.demand(),
                &lalia_proto::sync::pair::Demand::Low {
                    wanted: 0,
                    attempted: 0,
                    local_pending: false,
                }
            );
            assert_eq!(pair.in_sync(&self.keeper, &self.trust), w.complete());
            assert_eq!(pair.newest(), w.starts.last().map(|s| s.binding.id));
            assert_eq!(
                pair.state(),
                w.current()
                    .map_or(State::Idle(Reason::Restart), |(s, stage)| State::Open(
                        s, stage
                    ))
            );
        }
    }

    // Recovery sees genuine Pair completions. This projection only drives
    // L with a ready index, no Want, and no outstanding room observation.
    fn walk(&mut self, m: &mut History, key: Key, event: Event) {
        let (peer, audience) = key;
        let w = m.walks.entry(key).or_default();
        let h = &m.holders[&peer];
        let mut effects = vec![];
        let mut open = false;
        match event {
            Event::Trigger => open = true,
            Event::Lost(link) => {
                if w.current().is_some_and(|(s, _)| s.binding.handle == link) {
                    open = h.active();
                    if !open {
                        w.active = None;
                        effects.push(Effect::Cancel(
                            w.starts.last().unwrap().binding,
                            Reason::Restart,
                        ));
                    }
                }
            }
            Event::Ended(_, Some(Reason::Restart)) => w.active = None,
            Event::Done(_, scope, complete) => w.active = Some(Stage::Push { scope, complete }),
            Event::Refused(_) => {
                w.active = Some(Stage::Push {
                    scope: SyncScope::Full,
                    complete: false,
                })
            }
            other => panic!("unexpected recovery input {other:?}"),
        }
        if open {
            if let Some((s, _)) = w.current() {
                effects.push(Effect::Cancel(s.binding, Reason::Restart));
            }
            let counter = u64::try_from(w.starts.len()).unwrap() + 1;
            let id = Session {
                peer,
                audience,
                start: START,
                counter,
            };
            let s = Start {
                binding: Binding {
                    handle: h.links[0],
                    id,
                },
                head: INITIAL.0,
                cut: 0,
                observed: 0,
            };
            effects.push(Effect::Open(
                s,
                Open {
                    audience,
                    opener: DEVICES[0],
                    start: START,
                    counter,
                    covers: 0,
                },
            ));
            w.starts.push(s);
            w.active = Some(Stage::Walking);
        }
        let pair = self
            .pairs
            .entry(key)
            .or_insert_with(|| Pair::new(&self.keeper, peer, audience));
        let f = Facts {
            keeper: &self.keeper,
            trust: &self.trust,
            ready: Ok(true),
            cut: 0,
            observed: 0,
        };
        assert_eq!(pair.step(&f, event), effects);
        assert_eq!(pair.in_sync(&self.keeper, &self.trust), w.complete());
    }
}

#[derive(Clone, Copy, Debug)]
enum Turn {
    Connect(bool),
    Lose(Handle),
    Presence(Handle, bool, bool),
    Page(Handle, bool),
    OldPage(Handle, usize),
    Gap(Handle, bool),
    Send(Handle),
    Answer(Answer),
    Late(Exchange),
    Learn(AudienceId),
    Walk(AudienceId, Event),
}

#[derive(Clone, Copy, Debug)]
enum Answer {
    Valid,
    Local,
    Invalid,
    WrongId(AudienceId),
}

fn choose(tc: &TestCase, m: &History, peer: DeviceId, defensive: bool) -> Turn {
    let h = &m.holders[&peer];
    if h.links.is_empty() {
        return Turn::Connect(false);
    }
    let link = pick(tc, &h.links);
    let mut turns = vec![
        Turn::Connect(true),
        Turn::Lose(link),
        Turn::Presence(link, false, tc.draw(gs::booleans())),
    ];
    if h.links.len() == 1 {
        turns.extend([Turn::Connect(false); 3]);
    }
    if h.report != 0 {
        turns.push(Turn::Presence(link, true, !h.different));
    }
    if !h.active() {
        turns.extend([Turn::Presence(link, false, false); 5]);
        return pick(tc, &turns);
    }
    turns.extend([Turn::Page(link, true); 3]);
    if let Some(p) = h.latest() {
        if !p.last && h.links.contains(&h.carrier().unwrap()) {
            turns.extend([Turn::Page(h.carrier().unwrap(), false); 4]);
        }
        if let Some(i) = h
            .pages
            .iter()
            .rposition(|(_, old)| old.generation < p.generation)
        {
            let old = h.pages[i].0;
            if h.links.contains(&old) {
                turns.push(Turn::OldPage(old, i));
            }
        }
    }
    if defensive
        && (h.latest().is_none()
            || h.clean()
            || (h.latest().is_some_and(|p| !p.last)
                && h.carrier().is_some_and(|l| h.links.contains(&l))))
    {
        turns.extend([Turn::Gap(link, tc.draw(gs::booleans())); 2]);
    }
    if let Some(x) = h.live {
        turns.extend([Turn::Answer(Answer::Valid); 10]);
        turns.push(Turn::Lose(x.handle));
        turns.push(Turn::Learn(x.id));
        if x.staged && !m.witnesses.contains_key(&x.id) {
            turns.extend([Turn::Answer(Answer::Local); 3]);
        }
        if defensive {
            turns.extend([Turn::Answer(Answer::Invalid); 3]);
            for &a in m.bodies.keys().filter(|&&a| a != x.id) {
                turns.push(Turn::Answer(Answer::WrongId(a)));
            }
        }
    } else if let Some(Network::Request(a, _)) = m.due(peer) {
        turns.extend([Turn::Send(link); 9]);
        turns.push(Turn::Learn(a));
    }
    if !h.retired.is_empty() {
        turns.push(Turn::Late(pick(tc, &h.retired)));
    }
    for &a in m.bodies.keys() {
        if !m.witnesses.contains_key(&a) {
            turns.push(Turn::Learn(a));
        } else if let Some((s, stage)) = m.walks[&(peer, a)].current() {
            turns.push(Turn::Walk(
                a,
                Event::Ended(s.binding, Some(Reason::Restart)),
            ));
            if stage == Stage::Walking {
                turns.extend([Turn::Walk(a, Event::Done(s.binding, SyncScope::Full, true)); 5]);
            } else {
                turns.push(Turn::Walk(a, Event::Refused(s.binding)));
            }
        } else {
            turns.push(Turn::Walk(a, Event::Trigger));
        }
    }
    pick(tc, &turns)
}

fn handle_state(n: usize) -> &'static str {
    ["none", "one", "two"][n]
}

fn recovery_state(r: Recovery) -> &'static str {
    match r {
        Recovery::NoHolder => "unreachable",
        Recovery::Incomplete => "incomplete",
        Recovery::Complete => "current",
    }
}

fn contact(
    trace: &mut Trace,
    rd: &mut Trace,
    r: &mut Receiver,
    m: &mut History,
    peer: DeviceId,
    turn: Turn,
) {
    let h = m.holders.get_mut(&peer).unwrap();
    let before = r.keeper.snapshot(peer, 0).unwrap().links.len();
    let was_active = h.active();
    let old = h.live;
    let due = h.links.first().and_then(|&link| r.request(link));
    let carrier = h.carrier();
    let final_page = h.latest().is_some_and(|p| p.last);
    let event = match turn {
        Turn::Connect(new) => {
            if new || h.start == 0 {
                h.start += 1;
            }
            let replaced = if new {
                std::mem::take(&mut h.links)
            } else {
                vec![]
            };
            if new {
                h.disconnect();
                h.report = 0;
                h.different = false;
            }
            h.links.push(hello(
                &mut r.keeper,
                peer,
                [h.start; 16],
                INITIAL.0,
                &replaced,
            ));
            if new {
                "newStart"
            } else if before == 0 {
                "firstHello"
            } else {
                "sameStartSecond"
            }
        }
        Turn::Lose(link) => {
            r.keeper.ended(link, 0, 0, Failure::Transport);
            h.links.retain(|&l| l != link);
            if h.links.is_empty() {
                h.disconnect();
                h.report = 0;
                h.different = false;
                "loseLast"
            } else {
                if h.live.is_some_and(|x| x.handle == link) {
                    h.retire();
                }
                "loseOne"
            }
        }
        Turn::Presence(link, older, different) => {
            let number = if older { h.report - 1 } else { h.report + 2 };
            let frame = Frame::Presence {
                start: [h.start; 16],
                number,
                devices: BTreeSet::new(),
                version: INITIAL.0.version,
                body_hash: if different { [255; 32] } else { INITIAL.0.hash },
            };
            assert_eq!(r.keeper.report(link, &frame), !older);
            if older {
                "olderPresence"
            } else {
                h.report = number;
                h.different = different;
                if different {
                    h.disconnect();
                }
                "newerPresence"
            }
        }
        other => panic!("unexpected contact {other:?}"),
    };
    r.lists.refresh(&r.keeper, &r.trust, peer).unwrap();
    let after = r.keeper.snapshot(peer, 0).unwrap().links.len();
    trace.observed(
        "R",
        "handle",
        handle_state(before),
        event,
        handle_state(after),
    );
    if let Turn::Lose(link) = turn {
        if let Some(x) = old.filter(|x| x.handle == link) {
            let state = if x.staged { "staged" } else { "sent" };
            if after == 0 && !m.witnesses.contains_key(&x.id) {
                assert_eq!(r.request(link), None);
                trace.observed("R", "request", state, "loseLast", "absent");
            } else if after != 0
                && r.request(h.links[0]) == Some(Network::Request(x.id, x.generation))
            {
                trace.observed("R", "request", state, "loseWithSurvivor", "due");
                if x.staged
                    && final_page
                    && carrier.is_some_and(|l| l == link || h.links.contains(&l))
                {
                    let loss = if carrier == Some(link) {
                        "loseRequestAndCarrier"
                    } else {
                        "loseRequestOnly"
                    };
                    trace.observed("R", "request", state, loss, "due");
                }
            }
        } else if after == 0 && due.is_some() {
            assert_eq!(r.request(link), None);
            trace.observed("R", "request", "due", "loseLast", "absent");
        }
        if after != 0 {
            if final_page
                && carrier == Some(link)
                && let Some(x) = &mut h.live
                && x.staged
            {
                assert_ne!(x.handle, link);
                assert_eq!(r.request(x.handle), None);
                x.lost_carrier = true;
            }
            for (&a, &(reason, failed_link)) in &h.failed {
                assert_eq!(r.lists.suppressed(peer, a), Some(reason));
                match reason {
                    Reason::Protocol => rd.observed(
                        "RD",
                        "request",
                        "suppressed",
                        "loseWithSurvivor",
                        "suppressed",
                    ),
                    Reason::Local if link != failed_link => trace.observed(
                        "R",
                        "request",
                        "localSuppressed",
                        "otherLinkLost",
                        "localSuppressed",
                    ),
                    Reason::Local => {}
                    other => panic!("unexpected suppression {other:?}"),
                }
            }
        }
    }
    let active = h.active();
    let known: Vec<_> = m.witnesses.keys().copied().collect();
    for a in known {
        let key = (peer, a);
        if active && (!was_active || matches!(turn, Turn::Connect(true))) {
            r.walk(m, key, Event::Trigger);
        } else if was_active {
            if let Turn::Lose(link) = turn {
                r.walk(m, key, Event::Lost(link));
            } else if !active && let Some((s, _)) = m.walks[&key].current() {
                r.walk(m, key, Event::Ended(s.binding, Some(Reason::Restart)));
            }
        }
    }
}

fn inventory(
    tc: &TestCase,
    trace: &mut Trace,
    rd: &mut Trace,
    r: &mut Receiver,
    m: &mut History,
    peer: DeviceId,
    turn: Turn,
) {
    let before = r.recovery();
    let h = m.holders.get_mut(&peer).unwrap();
    let next_generation = h.pages.last().map_or(1, |(_, p)| p.generation + 1);
    let (link, new) = match turn {
        Turn::OldPage(link, i) => {
            let due = r.request(link);
            r.lists
                .receive_page(&r.keeper, link, h.pages[i].1.clone())
                .unwrap();
            assert_eq!(r.request(link), due);
            if before == Recovery::Complete {
                assert_eq!(r.recovery(), before);
                trace.observed("R", "list", "complete", "duplicateOldPage", "complete");
            }
            return;
        }
        Turn::Gap(link, missing) => {
            let (link, g, previous, state, event) = match h.latest() {
                None => (
                    link,
                    next_generation,
                    Some(*m.bodies.first_key_value().unwrap().0),
                    "absent",
                    "missingPrefix",
                ),
                Some(p) if p.last => (
                    link,
                    next_generation,
                    Some(*m.bodies.first_key_value().unwrap().0),
                    "complete",
                    "replacementSuffix",
                ),
                Some(p) => {
                    let carrier = h.carrier().unwrap();
                    assert!(h.links.contains(&carrier));
                    let wrong = m
                        .bodies
                        .keys()
                        .find(|a| Some(**a) > p.audiences.last().copied())
                        .copied();
                    let previous = if missing { None } else { wrong };
                    (
                        carrier,
                        p.generation,
                        previous,
                        "pages",
                        if previous.is_none() {
                            "missingPrevious"
                        } else {
                            "missingMiddle"
                        },
                    )
                }
            };
            let p = ListPage {
                head: INITIAL.0,
                generation: g,
                previous,
                audiences: vec![],
                last: true,
                partial: false,
            };
            let due = r.request(link);
            assert_eq!(
                r.lists.receive_page(&r.keeper, link, p),
                Err(Reason::Protocol)
            );
            assert_eq!(r.request(link), due);
            assert_eq!(r.recovery(), before);
            // Only name a class when the prior inventory was visible.
            if state == "absent"
                || before == Recovery::Complete
                || (state == "pages" && due.is_some())
            {
                rd.observed("RD", "list", state, event, "protocol");
            }
            return;
        }
        Turn::Page(link, new) => (link, new),
        other => panic!("unexpected page event {other:?}"),
    };
    let previous = if new {
        None
    } else {
        h.latest().unwrap().audiences.last().copied()
    };
    let generation = if new {
        next_generation
    } else {
        h.latest().unwrap().generation
    };
    let choices: Vec<_> = m
        .bodies
        .keys()
        .copied()
        .filter(|&a| Some(a) > previous)
        .collect();
    let size = tc.draw(gs::integers::<usize>().max_value(choices.len()));
    let audiences = if size == 1 {
        vec![pick(tc, &choices)]
    } else {
        choices[..size].to_vec()
    };
    let last = audiences.is_empty() || tc.draw(gs::booleans());
    let partial = tc.draw(gs::integers::<u8>().max_value(3)) == 0;
    let p = ListPage {
        head: INITIAL.0,
        generation,
        previous,
        audiences,
        last,
        partial,
    };
    receive(trace, rd, r, m, link, p);
}

fn receive(
    trace: &mut Trace,
    rd: &mut Trace,
    r: &mut Receiver,
    m: &mut History,
    link: Handle,
    p: ListPage,
) {
    let peer = link.peer;
    let h = m.holders.get_mut(&peer).unwrap();
    let before = r.recovery();
    let old = h.live;
    let due = r.request(link);
    let new = p.previous.is_none();
    let (generation, last, partial) = (p.generation, p.last, p.partial);
    let first = h.latest().is_none();
    let failures = h.failed.clone();
    r.lists.receive_page(&r.keeper, link, p.clone()).unwrap();
    if new {
        h.retire();
        h.failed.clear();
    }
    h.pages.push((link, p.clone()));
    let after = r.request(link);
    if let Some(Network::Request(a, g)) = after {
        assert_eq!(g, generation);
        if new && let Some((reason, _)) = failures.get(&a) {
            assert_eq!(r.lists.suppressed(peer, a), None);
            if *reason == Reason::Local {
                trace.observed("R", "request", "localSuppressed", "replacementOffer", "due");
            } else {
                rd.observed("RD", "request", "suppressed", "newGeneration", "due");
            }
        } else if first && p.audiences.contains(&a) {
            trace.observed(
                "R",
                "request",
                "absent",
                if partial {
                    "partialListOffer"
                } else {
                    "currentUnknown"
                },
                "due",
            );
            if !last {
                trace.observed("R", "list", "absent", "firstNonfinal", "pages");
            }
        }
    }
    if new {
        let retired = old
            .map(|x| (x.id, if x.staged { "staged" } else { "sent" }))
            .or_else(|| match due {
                Some(Network::Request(a, _)) => Some((a, "due")),
                _ => None,
            });
        if let Some((a, state)) = retired
            && !p.audiences.contains(&a)
            && !m.witnesses.contains_key(&a)
            && after.is_some()
        {
            assert_ne!(after, Some(Network::Request(a, generation)));
            // Seeing B due excludes a live exchange, but doesn't exclude
            // a stale A behind B. Ask with every other id witnessed.
            let mut known = r.trust.clone();
            for &other in &p.audiences {
                if known.witness(other).is_none() {
                    trust::step_mut(&mut known, introduction(&m.bodies[&other], 1, peer)).unwrap();
                }
            }
            assert_eq!(r.lists.request(&r.keeper, &known, link), None);
            assert_eq!(r.lists.suppressed(peer, a), None);
            trace.observed("R", "request", state, "newGeneration", "absent");
        }
    }
    let now = r.recovery();
    if first && now == Recovery::Complete {
        trace.observed(
            "R",
            "list",
            "absent",
            if p.audiences.is_empty() {
                "emptyFinal"
            } else {
                "completeFinal"
            },
            "complete",
        );
        if !p.audiences.is_empty() {
            trace.observed("R", "recovery", "incomplete", "listAfterDone", "current");
        }
    }
    if before == Recovery::Complete && now == Recovery::Incomplete && h.clean() {
        trace.observed("R", "recovery", "current", "newRequiredDM", "incomplete");
    }
}

fn commit(
    trace: &mut Trace,
    r: &mut Receiver,
    m: &mut History,
    a: AudienceId,
    signer: usize,
    input: trust::Event,
) {
    let trust::Event::Introduce { attestation, .. } = &input else {
        panic!("expected Introduce")
    };
    let id = record_id(attestation);
    let established = m.witnesses.contains_key(&a);
    let changed = m.witnesses.entry(a).or_default().insert(signer);
    let result = trust::step_mut(&mut r.trust, input).unwrap();
    assert_eq!(
        r.trust.membership_winner(a, DEVICES[signer], None),
        Some(id)
    );
    if changed {
        assert!(
            matches!(result, trust::Change::Dm { audience, availability_changed, replaced: None, .. }
            if audience == a && availability_changed != established)
        );
    } else {
        assert_eq!(result, trust::Change::Unchanged);
    }
    // Only a commit that wrote something shows that the store works.
    let local = |&(why, _): &(Reason, Handle)| why == Reason::Local;
    let stopped = m.holders.values().any(|h| h.failed.values().any(local));
    if changed {
        assert_eq!(r.lists.retry_local(), stopped);
    }
    let peers: Vec<_> = m.holders.keys().copied().collect();
    for peer in peers {
        let h = m.holders.get_mut(&peer).unwrap();
        if changed {
            let failed = std::mem::take(&mut h.failed);
            for (other, why) in failed {
                if !local(&why) {
                    h.failed.insert(other, why);
                } else if other != a {
                    assert_eq!(r.lists.suppressed(peer, other), None);
                    if !m.witnesses.contains_key(&other) {
                        trace.observed("R", "request", "localSuppressed", "unrelatedCommit", "due");
                    }
                }
            }
        }
        r.lists.refresh(&r.keeper, &r.trust, peer).unwrap();
        if !established
            && let Some(x) = &mut h.live
            && x.id == a
        {
            assert_eq!(r.request(x.handle), None);
            x.established_at = Some(if x.staged { "staged" } else { "sent" });
        }
        if h.active() && !established {
            r.walk(m, (peer, a), Event::Trigger);
        }
    }
}

fn exchange(
    tc: &TestCase,
    trace: &mut Trace,
    rd: &mut Trace,
    r: &mut Receiver,
    m: &mut History,
    peer: DeviceId,
    turn: Turn,
) {
    match turn {
        Turn::Send(link) => {
            let Some(Network::Request(a, generation)) = m.due(peer) else {
                panic!("nothing due")
            };
            assert_eq!(r.request(link), Some(Network::Request(a, generation)));
            r.lists.started_request(link, a, generation).unwrap();
            m.holders.get_mut(&peer).unwrap().live = Some(Exchange {
                handle: link,
                id: a,
                generation,
                staged: false,
                established_at: None,
                lost_carrier: false,
                duplicate: false,
            });
            assert_eq!(r.request(link), None);
            trace.observed("R", "request", "due", "send", "sent");
        }
        Turn::Learn(a) => {
            let signer = pick(tc, &[0, 1]);
            let due = m.holders[&peer]
                .links
                .first()
                .is_some_and(|&l| matches!(r.request(l), Some(Network::Request(id, _)) if id == a));
            let input = introduction(&m.bodies[&a], signer, DEVICES[1]);
            commit(trace, r, m, a, signer, input);
            if due {
                assert!(r.trust.witness(a).is_some());
                trace.observed("R", "request", "due", "establishedElsewhere", "accepted");
            }
        }
        Turn::Late(x) => {
            let h = &m.holders[&peer];
            let link = h.links[0];
            let due = r.request(link);
            let suppression = r.lists.suppressed(peer, x.id);
            let witness = r.trust.witness(x.id);
            let frame = if x.staged {
                let env = sign_attestation(&seed_sk(SEEDS[1]), x.id).unwrap();
                Network::Witness(x.id, x.generation, env.as_bytes().to_vec())
            } else {
                Network::Body(x.id, x.generation, m.bodies[&x.id].to_bytes().unwrap())
            };
            assert_eq!(
                r.lists.reply(&r.keeper, &r.trust, x.handle, frame),
                Ok(Reply::Ignored)
            );
            assert_eq!(r.request(link), due);
            assert_eq!(r.lists.suppressed(peer, x.id), suppression);
            assert_eq!(r.trust.witness(x.id), witness);
            if !h.current().any(|p| p.audiences.contains(&x.id))
                && !m.witnesses.contains_key(&x.id)
                && h.live.is_none()
            {
                assert_eq!((suppression, witness), (None, None));
                assert!(!matches!(due, Some(Network::Request(a, _)) if a == x.id));
                trace.observed("R", "request", "absent", "retiredReply", "absent");
            }
        }
        Turn::Answer(answer) => {
            let h = m.holders.get_mut(&peer).unwrap();
            let x = h.live.unwrap();
            let a = x.id;
            let id = if let Answer::WrongId(other) = answer {
                other
            } else {
                a
            };
            let body = &m.bodies[&id];
            let frame = if x.staged {
                let raw = if matches!(answer, Answer::Invalid) {
                    vec![0xff]
                } else {
                    sign_attestation(&seed_sk(SEEDS[1]), id)
                        .unwrap()
                        .as_bytes()
                        .to_vec()
                };
                Network::Witness(id, x.generation, raw)
            } else {
                let raw = if matches!(answer, Answer::Invalid) {
                    vec![0xff]
                } else {
                    body.to_bytes().unwrap()
                };
                Network::Body(id, x.generation, raw)
            };
            let got = r.lists.reply(&r.keeper, &r.trust, x.handle, frame).unwrap();
            if h.failed.contains_key(&id) {
                assert_eq!(got, Reply::Ignored);
            } else if matches!(answer, Answer::Invalid | Answer::WrongId(_)) {
                assert_eq!(got, Reply::Suppressed(a));
                h.failed.insert(a, (Reason::Protocol, x.handle));
                h.live = None;
                assert_eq!(r.lists.suppressed(peer, a), Some(Reason::Protocol));
                // A writer with a cached choice for this very offer must
                // not reclaim it, even when no other exchange is live.
                let due = r.request(x.handle);
                assert_ne!(due, Some(Network::Request(a, x.generation)));
                let late = Network::Body(a, x.generation, m.bodies[&a].to_bytes().unwrap());
                assert_eq!(
                    r.lists.reply(&r.keeper, &r.trust, x.handle, late),
                    Ok(Reply::Ignored)
                );
                assert_eq!(r.lists.suppressed(peer, a), Some(Reason::Protocol));
                assert_eq!(
                    r.lists.started_request(x.handle, a, x.generation),
                    Err(Reason::Local)
                );
                assert_eq!(r.lists.suppressed(peer, a), Some(Reason::Protocol));
                assert_eq!(r.request(x.handle), due);
                rd.observed("RD", "request", "suppressed", "sameOffer", "suppressed");
                if x.staged {
                    let event = if a == id {
                        "invalidWitness"
                    } else {
                        "invalidBinding"
                    };
                    rd.observed("RD", "request", "staged", event, "suppressed");
                } else if a == id {
                    rd.observed("RD", "request", "sent", "invalidBody", "suppressed");
                }
            } else if !x.staged {
                assert_eq!(got, Reply::Staged);
                h.live.as_mut().unwrap().staged = true;
                if x.duplicate {
                    trace.observed("R", "request", "sent", "duplicateOffer", "sent");
                }
                trace.observed("R", "request", "sent", "body", "staged");
            } else {
                let Reply::Introduce(input) = got else {
                    panic!("witness lost: {got:?}")
                };
                assert_eq!(*input, introduction(body, 1, peer));
                h.live = None;
                if matches!(answer, Answer::Local) {
                    // Verify the entire answer, then withhold staged trust.
                    let (_, result) = trust::step(r.trust.clone(), *input);
                    result.unwrap();
                    r.lists.rejected(x.handle, x.generation, a, Reason::Local);
                    h.failed.insert(a, (Reason::Local, x.handle));
                    assert_eq!(r.lists.suppressed(peer, a), Some(Reason::Local));
                    trace.observed(
                        "R",
                        "request",
                        "staged",
                        "localCommitFailure",
                        "localSuppressed",
                    );
                } else {
                    let failed = m.holders[&peer].failed.clone();
                    let known = m.witnesses.get(&a).is_some_and(|s| s.contains(&1));
                    commit(trace, r, m, a, 1, *input);
                    assert!(r.trust.witness(a).is_some());
                    if let Some(state) = x.established_at {
                        trace.observed("R", "request", state, "establishedElsewhere", state);
                    }
                    if x.lost_carrier {
                        trace.observed("R", "request", "staged", "loseOnlyCarrier", "staged");
                    }
                    trace.observed("R", "request", "staged", "validWitness", "accepted");
                    for (other, (reason, _)) in failed {
                        if other != a && reason == Reason::Local && !known {
                            assert_eq!(r.lists.suppressed(peer, other), None);
                            if !m.witnesses.contains_key(&other) {
                                trace.observed(
                                    "R",
                                    "request",
                                    "localSuppressed",
                                    "otherOfferSucceeds",
                                    "due",
                                );
                            }
                        }
                    }
                }
            }
        }
        other => panic!("unexpected exchange {other:?}"),
    }
}

fn start(bodies: BTreeMap<AudienceId, DmBody>) -> (Receiver, History) {
    let trust = trust_for(DEVICES[0]);
    let r = Receiver {
        keeper: keeper(DEVICES[0], &trust),
        lists: Lists::default(),
        trust,
        pairs: BTreeMap::new(),
    };
    let m = History {
        holders: DEVICES[2..]
            .iter()
            .map(|&peer| (peer, Holder::default()))
            .collect(),
        bodies,
        witnesses: BTreeMap::new(),
        walks: BTreeMap::new(),
    };
    r.check(&m);
    (r, m)
}

fn run(tc: TestCase, trace: &mut Trace, defensive: bool) {
    // A scripted history cannot contribute to the ordinary ledger.
    let mut discard = Trace::default();
    let (trace, rd) = if defensive {
        (&mut discard, trace)
    } else {
        (trace, &mut discard)
    };
    let base = u32::from(tc.draw(gs::integers::<u16>()));
    let (mut r, mut m) = start(
        (base..base + 3)
            .map(group)
            .map(|body| (body.id(), body))
            .collect(),
    );
    let focus = pick(&tc, &DEVICES[2..]);
    let turns = tc.draw(gs::integers::<usize>().min_value(28).max_value(64));
    for _ in 0..turns {
        let peer = pick(&tc, &[focus, focus, DEVICES[2], DEVICES[3]]);
        let turn = choose(&tc, &m, peer, defensive);
        step(&tc, trace, rd, &mut r, &mut m, peer, turn);
    }
    if !defensive {
        let mut member = crossings::run(&tc, trace, rd, focus, m.bodies, turns);
        let holder = *DEVICES[2..].iter().find(|&&d| d != focus).unwrap();
        let writer = OfferingHolder::new(holder, &group(base + 3));
        offer::cross(&tc, trace, &mut member, focus, writer);
    }
}

fn step(
    tc: &TestCase,
    trace: &mut Trace,
    rd: &mut Trace,
    r: &mut Receiver,
    m: &mut History,
    peer: DeviceId,
    turn: Turn,
) {
    let before = r.recovery();
    match turn {
        Turn::Connect(_) | Turn::Presence(..) | Turn::Lose(_) => {
            contact(trace, rd, r, m, peer, turn)
        }
        Turn::Page(..) | Turn::Gap(..) | Turn::OldPage(..) => {
            inventory(tc, trace, rd, r, m, peer, turn)
        }
        Turn::Send(_) | Turn::Answer(_) | Turn::Learn(_) | Turn::Late(_) => {
            exchange(tc, trace, rd, r, m, peer, turn)
        }
        Turn::Walk(a, event) => r.walk(m, (peer, a), event),
    }
    r.check(m);
    let after = r.recovery();
    let event = match (before, turn, after) {
        (Recovery::NoHolder, Turn::Connect(_), Recovery::Incomplete) => "contact",
        (_, Turn::Lose(_), Recovery::NoHolder) => "lastHolderLost",
        (Recovery::Incomplete, Turn::Walk(a, Event::Done(..)), Recovery::Complete) => {
            if m.holders[&peer].current().any(|p| p.audiences.contains(&a)) {
                "doneAfterList"
            } else {
                "completeElsewhere"
            }
        }
        (Recovery::Complete, Turn::Walk(_, Event::Refused(_)), Recovery::Incomplete) => {
            "pushRefusal"
        }
        (Recovery::Complete, Turn::Walk(_, Event::Ended(..)), Recovery::Incomplete) => {
            "interruption"
        }
        _ => return,
    };
    trace.observed(
        "R",
        "recovery",
        recovery_state(before),
        event,
        recovery_state(after),
    );
}

#[test]
fn connected_and_retained_offers() {
    evidence::histories("discovery", 100, |tc, trace| run(tc, trace, false));
}

#[test]
fn discontinuities_and_bad_replies() {
    evidence::histories("discovery_defensive", 100, |tc, trace| run(tc, trace, true));
}

fn empty(head: Head, generation: u64) -> ListPage {
    ListPage {
        head,
        generation,
        previous: None,
        audiences: vec![],
        last: true,
        partial: false,
    }
}

#[test]
fn interrupted_inventory_survives_until_covered_or_withdrawn() {
    evidence::histories("retained_offers", 100, |tc, trace| {
        let mut trust = trust_for(DEVICES[0]);
        let mut k = keeper(DEVICES[0], &trust);
        let mut lists = Lists::default();
        let mut pairs = BTreeMap::new();
        let index = pick(&tc, &[2, 3]);
        let (absent, survivor) = (DEVICES[index], DEVICES[5 - index]);
        let first = hello(&mut k, absent, START, INITIAL.0, &[]);
        lists.refresh(&k, &trust, absent).unwrap();
        let other = hello(&mut k, survivor, START, INITIAL.0, &[]);
        lists.refresh(&k, &trust, survivor).unwrap();
        // A complete generation, a partial final, and two interrupted
        // generations. Vary the subset; only the first can say "omitted".
        let base = u32::from(tc.draw(gs::integers::<u16>()));
        let mask = tc.draw(gs::integers::<u8>().min_value(1).max_value(15));
        let pages: Vec<_> = (0u8..4).filter(|i| mask & (1 << i) != 0).collect();
        let mut retained = BTreeMap::new();
        let mut superseded = None;
        let clean_at = tc.draw(gs::integers::<usize>().max_value(pages.len()));
        for i in 0..=pages.len() {
            if i == clean_at {
                lists.receive_page(&k, other, empty(INITIAL.0, 1)).unwrap();
                assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
            }
            if let Some(&kind) = pages.get(i) {
                let body = group(base + u32::from(kind));
                let a = body.id();
                let generation = 1 + u64::from(kind);
                let p = ListPage {
                    audiences: vec![a],
                    last: kind < 2,
                    partial: kind == 1,
                    ..empty(INITIAL.0, generation)
                };
                if kind == 3 && pages.contains(&2) {
                    let earlier = group(base + 2).id();
                    assert_eq!(
                        lists.request(&k, &trust, first),
                        Some(Network::Request(earlier, 3))
                    );
                    assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
                    assert!(!p.audiences.contains(&earlier));
                    superseded = Some(earlier);
                }
                lists.receive_page(&k, first, p).unwrap();
                assert_eq!(
                    lists.request(&k, &trust, first),
                    Some(Network::Request(a, generation))
                );
                assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
                retained.insert(a, body);
            }
        }
        k.ended(first, 0, 0, Failure::Transport);
        lists.refresh(&k, &trust, absent).unwrap();
        assert_eq!(lists.request(&k, &trust, first), None);
        assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
        if let [kind] = pages.as_slice() {
            let event = match *kind {
                0 => "disconnectedOutstanding",
                1 => "disconnectedPartial",
                _ => "disconnectedUnfinished",
            };
            trace.observed("R", "recovery", "incomplete", event, "incomplete");
        }
        let remedy = pick(&tc, &[0, 0, 1, 2, 3]);
        let ids: Vec<_> = retained.keys().copied().collect();
        let unwitnessed = pick(&tc, &ids);
        if tc.draw(gs::booleans()) {
            trust
                .restore_dm(unwitnessed, retained[&unwitnessed].clone(), [], [])
                .unwrap();
            assert_eq!(trust.witness(unwitnessed), None);
            assert_eq!(trust.body(unwitnessed), Some(&retained[&unwitnessed]));
            assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
            if retained.len() == 1 {
                trace.observed(
                    "R",
                    "recovery",
                    "incomplete",
                    "unwitnessedOffered",
                    "incomplete",
                );
            }
        }
        match remedy {
            0 => {
                let mut todo = ids;
                while !todo.is_empty() {
                    let i = tc.draw(gs::integers::<usize>().max_value(todo.len() - 1));
                    let a = todo.remove(i);
                    trust::step_mut(&mut trust, introduction(&retained[&a], 1, survivor)).unwrap();
                    lists.refresh(&k, &trust, survivor).unwrap();
                    let mut pair = Pair::new(&k, survivor, a);
                    let facts = Facts {
                        keeper: &k,
                        trust: &trust,
                        cut: 1,
                        observed: 0,
                        ready: Ok(true),
                    };
                    let binding = Binding {
                        handle: other,
                        id: Session {
                            peer: survivor,
                            audience: a,
                            start: START,
                            counter: 1,
                        },
                    };
                    let s = Start {
                        binding,
                        head: INITIAL.0,
                        cut: 1,
                        observed: 0,
                    };
                    let open = Open {
                        audience: a,
                        opener: DEVICES[0],
                        start: START,
                        counter: 1,
                        covers: 0,
                    };
                    assert_eq!(pair.step(&facts, Event::Trigger), [Effect::Open(s, open)]);
                    assert_eq!(pair.state(), State::Open(s, Stage::Walking));
                    pairs.insert((survivor, a), pair);
                    assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
                    let pair = pairs.get_mut(&(survivor, a)).unwrap();
                    assert!(
                        pair.step(&facts, Event::Done(binding, SyncScope::Full, true))
                            .is_empty()
                    );
                    assert!(pair.in_sync(&k, &trust));
                    let now = lists.recovery(&k, &trust, &pairs);
                    assert_eq!(
                        now,
                        if todo.is_empty() {
                            Recovery::Complete
                        } else {
                            Recovery::Incomplete
                        }
                    );
                    if now == Recovery::Complete {
                        // Only count the earlier unfinished generation
                        // once removing just its completion still blocks
                        // recovery through the connected holder.
                        if let Some(id) = superseded {
                            let key = (survivor, id);
                            let pair = pairs.remove(&key).unwrap();
                            assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
                            pairs.insert(key, pair);
                            assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Complete);
                            trace.observed(
                                "R",
                                "recovery",
                                "incomplete",
                                "supersededUnfinished",
                                "incomplete",
                            );
                        }
                        trace.observed(
                            "R",
                            "recovery",
                            "incomplete",
                            "completeElsewhere",
                            "current",
                        );
                    }
                }
            }
            1 => {
                let link = hello(&mut k, absent, START, INITIAL.0, &[]);
                lists.refresh(&k, &trust, absent).unwrap();
                assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
                lists.receive_page(&k, link, empty(INITIAL.0, 5)).unwrap();
                assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Complete);
                trace.observed(
                    "R",
                    "recovery",
                    "incomplete",
                    "reconnectedOmission",
                    "current",
                );
            }
            _ => {
                let unlist = remedy == 2;
                let (head, env) = roster(
                    2,
                    if unlist {
                        std::slice::from_ref(&survivor)
                    } else {
                        &DEVICES[2..]
                    },
                );
                trust::step_mut(&mut trust, trust::Event::Roster(env)).unwrap();
                assert_eq!(Head::current(&trust), Some(head));
                assert!(k.configure(trust.roster(), |_| true).is_empty());
                for peer in [absent, survivor] {
                    lists.refresh(&k, &trust, peer).unwrap();
                }
                assert!(!k.agreed(other));
                assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
                trace.observed("R", "agreement", "agreed", "newHead", "different");
                if unlist {
                    assert!(!trust.roster().is_known_device(absent));
                    trace.observed(
                        "R",
                        "recovery",
                        "incomplete",
                        "holderUnlisted",
                        "incomplete",
                    );
                }
                assert!(k.report(
                    other,
                    &Frame::Presence {
                        start: START,
                        number: 1,
                        devices: BTreeSet::new(),
                        version: head.version,
                        body_hash: head.hash
                    }
                ));
                lists.refresh(&k, &trust, survivor).unwrap();
                assert!(k.agreed(other));
                assert_eq!(lists.recovery(&k, &trust, &pairs), Recovery::Incomplete);
                lists.receive_page(&k, other, empty(head, 2)).unwrap();
                let result = lists.recovery(&k, &trust, &pairs);
                if unlist {
                    assert_eq!(result, Recovery::Complete);
                    trace.observed(
                        "R",
                        "recovery",
                        "incomplete",
                        "finalAfterUnlisting",
                        "current",
                    );
                } else {
                    assert_eq!(result, Recovery::Incomplete);
                    if retained.len() == 1 && trust.body(unwitnessed).is_none() {
                        trace.observed(
                            "R",
                            "recovery",
                            "incomplete",
                            "unknownOffered",
                            "incomplete",
                        );
                    }
                }
            }
        }
    });
}
