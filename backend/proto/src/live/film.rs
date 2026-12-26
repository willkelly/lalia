//! The people of a room watch one film together
//! (doc/design/watch-together.md, 2 and 3).
//!
//! Everybody tells the highest step that they have placed on their own clock.
//! Only a press makes a new one. Whoever hears of a higher step takes it once
//! they know how the clock of somebody who tells it differs from theirs.
use std::collections::{BTreeMap, BTreeSet};

use super::{Access, Effect, Here, Live, Place, Sign, Step, TimeAnswer, TimeAsk};
use crate::ids::DeviceId;
use crate::link::Handle;

/// So long an answer counts.
const KEPT_US: i64 = 30_000_000;

/// An answer that was longer on its way could put the film further off than a
/// jump corrects. The next second brings another one.
const WAY_US: i64 = 1_000_000;

/// My other device answers at once, also when it has left the room for me.
/// After so many seconds without an answer the film begins anew.
const PATIENCE: u8 = 5;

/// One join of one device.
type Who = (DeviceId, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Answer {
    /// On my clock.
    came_us: i64,
    /// There and back.
    way_us: i64,
    /// Their clock minus mine.
    ahead_us: i64,
}

/// My other device tells a film that plays, and I have not placed it yet. This
/// stays when that device leaves, which it does as soon as it hears of me.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Brought {
    device: DeviceId,
    here: Here,
    /// Without an answer since that device left.
    seconds: u8,
}

/// The film that I left because this person joined the same room on another
/// device. That one still has to ask my clock where the film is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Left {
    /// The device and its join.
    to: Who,
    place: Place,
    number: u64,
    step: Step,
    began_us: i64,
}

/// What I know of the film in my room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Film {
    /// Its time is on my clock.
    pub step: Step,
    /// So far from where its teller has it can the step lie here: half the way
    /// of the answer that placed it. 0 if I pressed, or if the film stands.
    pub within_us: i64,
    pub sign: Option<Sign>,
    /// My clock counts from here, the moment of my join.
    pub began_us: i64,
    answers: BTreeMap<Who, Vec<Answer>>,
    /// They were asked in this second.
    asked: BTreeSet<Who>,
    brought: Option<Brought>,
}

/// Why my buttons are off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waits {
    /// For an answer from the clock of somebody who tells a higher step.
    Clock,
    /// Somebody's version tells the film in a way that this one cannot follow.
    Newer,
}

enum Next {
    Nothing,
    /// With how far off it can be.
    Take(Step, i64),
    Wait(Waits),
}

impl Film {
    pub(super) fn new(device: DeviceId, join: u64, now_us: i64) -> Self {
        Self {
            step: Step {
                count: 0,
                by: device,
                join,
                playing: false,
                position_ms: 0,
                at_us: 0,
                speed_milli: Some(1000),
            },
            within_us: 0,
            sign: None,
            began_us: now_us,
            answers: BTreeMap::new(),
            asked: BTreeSet::new(),
            brought: None,
        }
    }

    /// My step, with its time on this computer's clock.
    pub fn here(&self) -> Step {
        let at_us = if self.step.playing {
            self.began_us.saturating_add(self.step.at_us)
        } else {
            0
        };
        Step { at_us, ..self.step }
    }

    /// While the speaker stands nothing gets old here, but the film stands too.
    /// The first second after that drops what is too old.
    pub(super) fn second_played(&mut self, now_us: i64) {
        self.asked.clear();
        if let Some(brought) = &mut self.brought {
            brought.seconds = brought.seconds.saturating_add(1);
        }
        let now_us = now_us.saturating_sub(self.began_us);
        for answers in self.answers.values_mut() {
            answers.retain(|a| now_us.saturating_sub(a.came_us) < KEPT_US);
        }
        self.answers.retain(|_, answers| !answers.is_empty());
    }

    /// The answer that took the shortest way is the most exact one.
    fn clock(&self, who: Who) -> Option<Answer> {
        let answers = self.answers.get(&who)?.iter();
        answers.min_by_key(|a| a.way_us).copied()
    }

    /// Nobody checks that I asked: who is in the room can tell any step anyway.
    pub(super) fn answered(&mut self, from: DeviceId, answer: TimeAnswer, now_us: i64) {
        let who = (from, answer.asked);
        let came_us = now_us.saturating_sub(self.began_us);
        let way_us = came_us.saturating_sub(answer.t0_us);
        if !(0..=WAY_US).contains(&way_us) {
            return;
        }
        let middle = answer.t0_us.saturating_add(way_us / 2);
        self.answers.entry(who).or_default().push(Answer {
            came_us,
            way_us,
            ahead_us: answer.t1_us.saturating_sub(middle),
        });
    }

    /// A press of mine, at a time of this computer. After the largest number
    /// nobody can press any more.
    pub(super) fn press(&mut self, mine: Who, press: Press) {
        let (by, join) = mine;
        // A film that nobody has started may only be brought to where somebody
        // watched it alone. That never moves the people of a started one.
        let known = self.step.count.max(u64::from(press.playing));
        let Some(count) = known.checked_add(1) else {
            return;
        };
        let step = Step {
            count,
            by,
            join,
            playing: press.playing,
            position_ms: press.position_ms,
            at_us: if press.playing {
                press.at_us.saturating_sub(self.began_us)
            } else {
                0
            },
            speed_milli: Some(press.speed_milli),
        };
        if step.speed().is_some() {
            self.step = step;
            self.within_us = 0;
        }
    }

    fn next(&self, people: &BTreeMap<DeviceId, &Here>) -> Next {
        let steps = people.iter().filter_map(|(&device, here)| {
            let step = here.film.as_ref()?.step?;
            Some(((device, here.number), step))
        });
        let mut steps: Vec<_> = steps.collect();
        let Some(highest) = steps.iter().map(|(_, step)| step.order()).max() else {
            return if people.is_empty() {
                Next::Nothing
            } else {
                Next::Wait(Waits::Newer)
            };
        };
        if highest <= self.step.order() {
            return Next::Nothing;
        }
        steps.retain(|(_, step)| step.order() == highest);
        if steps.iter().any(|(_, step)| step.speed().is_none()) {
            return Next::Wait(Waits::Newer);
        }
        let placed = steps.iter().filter_map(|&(who, step)| {
            if !step.playing {
                return Some(((false, 0), Step { at_us: 0, ..step }));
            }
            let clock = self.clock(who)?;
            let at_us = step.at_us.saturating_sub(clock.ahead_us);
            // Whoever pressed knows it at first hand.
            let from = (who.0 != step.by, clock.way_us);
            Some((from, Step { at_us, ..step }))
        });
        match placed.min_by_key(|&(from, _)| from) {
            // Rounded up. A step that stands took no answer.
            Some(((_, way_us), step)) => Next::Take(step, way_us - way_us / 2),
            None => Next::Wait(Waits::Clock),
        }
    }
}

/// What a person wants for everyone. The time is on this computer's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub playing: bool,
    pub position_ms: u64,
    pub at_us: i64,
    pub speed_milli: u32,
}

impl Live {
    /// Why nobody can press here now. None also without a film.
    pub fn film_waits(&self, access: &impl Access) -> Option<Waits> {
        let film = self.mine.as_ref()?.film.as_ref()?;
        match film.next(&self.tellers(access)) {
            Next::Wait(why) => Some(why),
            Next::Nothing | Next::Take(..) => None,
        }
    }

    /// Those in my room, and my other device while I bring its film.
    fn tellers(&self, access: &impl Access) -> BTreeMap<DeviceId, &Here> {
        let mut people = self.together(access);
        let film = self.mine.as_ref().and_then(|m| m.film.as_ref());
        if let Some(brought) = film.and_then(|f| f.brought.as_ref()) {
            people.entry(brought.device).or_insert(&brought.here);
        }
        people
    }

    /// Of my own other device, while it tells more than I have. After it has
    /// left, until its clock answers, its Link ends or it is somewhere else.
    fn bring(&self, access: &impl Access) -> Option<Brought> {
        let film = self.mine.as_ref()?.film.as_ref()?;
        let more = |here: &Here| {
            let step = here.film.as_ref().and_then(|film| film.step);
            step.is_some_and(|step| {
                step.playing && step.speed().is_some() && step.order() > film.step.order()
            })
        };
        let me = access.person(self.local)?;
        let own = |device: DeviceId| access.person(device) == Some(me);
        let now = self.together(access).into_iter();
        let now = now.filter(|&(device, here)| own(device) && more(here));
        if let Some((device, here)) = now.max_by_key(|(_, here)| here.number) {
            return Some(Brought {
                device,
                here: here.clone(),
                seconds: 0,
            });
        }
        let still = film.brought.as_ref().filter(|b| {
            let left = self.best(b.device).is_some() && self.heard(b.device).is_none();
            left && own(b.device) && more(&b.here) && b.seconds < PATIENCE
        });
        still.cloned()
    }

    /// What `to` needs from me after I have left my room for it.
    pub(super) fn leave_film(&self, to: DeviceId) -> Option<Left> {
        let mine = self.mine.as_ref()?;
        let film = mine.film.as_ref().filter(|film| film.step.playing)?;
        let left = Left {
            to: (to, self.heard(to)?.number),
            place: mine.place,
            number: mine.number,
            step: film.step,
            began_us: film.began_us,
        };
        self.is_waited_for(&left).then_some(left)
    }

    /// Until the other device has placed the step or a higher one, is in
    /// another join or in none, or its last Link ends.
    pub(super) fn is_waited_for(&self, left: &Left) -> bool {
        let (device, number) = left.to;
        self.heard(device).is_some_and(|here| {
            let step = here.film.as_ref().and_then(|film| film.step);
            here.number == number
                && here.place() == Some(left.place)
                && step.is_some_and(|step| step.order() < left.step.order())
        })
    }

    /// The question to send for `Effect::AskTime`, with the time of now.
    pub fn time_ask(&self, asked: u64, now_us: i64) -> Option<TimeAsk> {
        let mine = self.mine.as_ref()?;
        Some(TimeAsk {
            asker: mine.number,
            asked,
            t0_us: now_us.saturating_sub(mine.film.as_ref()?.began_us),
        })
    }

    /// My clock for somebody who may be in my room. It may not have told me yet
    /// that it is, and it does not matter whether I wait for a clock myself.
    /// My other device may ask after I have left for it.
    pub fn time_answer(
        &self,
        access: &impl Access,
        link: Handle,
        ask: TimeAsk,
        now_us: i64,
    ) -> Option<TimeAnswer> {
        let mine = self.mine.as_ref().filter(|m| m.number == ask.asked);
        let left = self.left.as_ref();
        let left = left.filter(|l| (l.to.0, l.number) == (link.peer, ask.asked));
        let (place, began_us) = mine
            .and_then(|m| Some((m.place, m.film.as_ref()?.began_us)))
            .or(left.map(|l| (l.place, l.began_us)))?;
        access.may(link.peer, place.audience).then(|| TimeAnswer {
            asker: ask.asker,
            asked: ask.asked,
            t0_us: ask.t0_us,
            t1_us: now_us.saturating_sub(began_us),
        })
    }

    /// An answer to another join of mine, or from another one of theirs, says
    /// nothing.
    pub(super) fn time_answered(
        &mut self,
        access: &impl Access,
        from: Handle,
        answer: TimeAnswer,
        now_us: i64,
    ) {
        let teller = self.tellers(access).get(&from.peer).map(|h| h.number);
        let fits = self.links.contains_key(&from) && teller == Some(answer.asked);
        let mine = self.mine.as_mut();
        let Some(mine) = mine.filter(|m| fits && m.number == answer.asker) else {
            return;
        };
        if let Some(film) = &mut mine.film {
            film.answered(from.peer, answer, now_us);
        }
    }

    /// Ask everybody in the room whom I did not ask in this second, and take
    /// the highest step if it can be placed.
    pub(super) fn follow(&mut self, access: &impl Access, effects: &mut Vec<Effect>) {
        let brought = self.bring(access);
        let Some(film) = self.mine.as_mut().and_then(|m| m.film.as_mut()) else {
            return;
        };
        film.brought = brought;
        let people = self.tellers(access);
        let film = self.mine.as_ref().and_then(|m| m.film.as_ref());
        let film = film.expect("still in the room");
        let here: BTreeSet<Who> = people.iter().map(|(&d, h)| (d, h.number)).collect();
        for &(device, number) in here.difference(&film.asked) {
            if let Some((link, _)) = self.best(device) {
                effects.push(Effect::AskTime(link, number));
            }
        }
        let next = film.next(&people);
        let film = self.mine.as_mut().and_then(|m| m.film.as_mut());
        let film = film.expect("still in the room");
        film.answers.retain(|who, _| here.contains(who));
        film.asked = here;
        if let Next::Take(step, within_us) = next {
            film.step = step;
            film.within_us = within_us;
            film.brought = None;
        }
    }
}
