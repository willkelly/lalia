//! Reconstruct author-side obligations before any clock or live route is
//! consulted. Only authenticated frame locators and digests survive here.
use super::*;
use crate::courier::TTL_MS;
use direct::dispatch::{Deposit, Outcome, PAGE, Page, Withdrawn};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

mod storage;
pub(super) use storage::clear;

/// Ordered peer oracle. Body and ticket digests are BLAKE3 over the
/// exact sealed bytes, not a serialization of the decoded fields.
#[derive(Clone, PartialEq, Eq)]
pub enum DispatchFact {
    Deadline(u64, Id),
    Waiting(u64, Id),
    Choice {
        event: Id,
        courier: Id,
        term: Option<Id>,
        positions: Range<usize>,
        declined: bool,
        stored: bool,
        withdrawn: bool,
    },
    Next(Id, usize),
    Job {
        courier: Id,
        position: usize,
        event: Id,
        expires: u64,
        body: Id,
        reader: Id,
        ticket: Id,
        data: Id,
    },
    Partial {
        event: Id,
        courier: Id,
        term: Option<Id>,
        expires: u64,
        body: Id,
    },
    Fragment {
        reader: Id,
        ticket: Id,
        data: Id,
    },
}

#[derive(Default)]
pub(super) struct Dispatch {
    deadlines: BTreeSet<(u64, Id)>,
    waiting: BTreeSet<(u64, Id)>,
    choices: BTreeMap<Id, BTreeMap<Id, Choice>>,
    next: BTreeMap<Id, usize>,
    jobs: BTreeMap<(Id, usize), Job>,
    partial: Option<Partial>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Route {
    event: Id,
    courier: Id,
    term: Option<Id>,
    expires: u64,
}

struct Partial {
    route: Route,
    body: Body,
    wraps: Vec<Wrap>,
}

#[derive(Clone, Copy)]
struct Body {
    ordinal: i64,
    digest: Id,
}

struct Wrap {
    ordinal: i64,
    slot: u8,
    reader: Id,
    ticket: Id,
    digest: Id,
}

struct Choice {
    body: Body,
    expires: u64,
    term: Option<Id>,
    positions: Range<usize>,
    declined: bool,
    stored: bool,
    withdrawn: bool,
}

struct Job {
    event: Id,
    expires: u64,
    body: Id,
    wrap: Wrap,
}

fn available(choices: &BTreeMap<Id, Choice>) -> bool {
    choices.len() < 4 && choices.values().filter(|c| !c.declined).count() < 2
}

fn deadline(received: i64) -> u64 {
    u64::try_from(received)
        .unwrap_or_default()
        .saturating_add(TTL_MS)
}

impl Dispatch {
    pub(super) fn local(&mut self, event: Id, received: i64) {
        let key = (deadline(received), event);
        self.deadlines.insert(key);
        self.waiting.insert(key);
    }

    pub(super) fn settle(&mut self, event: Id, received: i64) -> io::Result<()> {
        let key = (deadline(received), event);
        if !self.deadlines.remove(&key) {
            return Err(invalid());
        }
        self.waiting.remove(&key);
        if let Some(choices) = self.choices.remove(&event) {
            for (courier, choice) in choices {
                for position in choice.positions {
                    self.jobs.remove(&(courier, position));
                }
            }
        }
        Ok(())
    }

    pub(super) fn observe(
        &mut self,
        ordinal: i64,
        frame: &direct::Frame,
        kind: Option<&str>,
    ) -> io::Result<()> {
        match kind {
            Some("dispatch") => {
                let page = Page::deserialize(&frame.record["dispatch"]).map_err(|_| invalid())?;
                self.page(ordinal, page)?;
            }
            Some("deposit") => {
                let result =
                    Deposit::deserialize(&frame.record["deposit"]).map_err(|_| invalid())?;
                self.result(result)?;
            }
            Some("withdrawn") => {
                let Withdrawn { peer } =
                    Withdrawn::deserialize(&frame.record["withdrawn"]).map_err(|_| invalid())?;
                for choices in self.choices.values_mut() {
                    if let Some(choice) = choices.get_mut(&peer) {
                        choice.withdrawn = true;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn page(&mut self, ordinal: i64, page: Page) -> io::Result<()> {
        let route = Route {
            event: page.event,
            courier: page.courier,
            term: page.holder_term,
            expires: page.expires,
        };
        let key = (route.expires, route.event);
        // Legacy replay checks only at installation. The writer can only
        // start or continue a plan while the event is waiting; reject
        // impossible fragments even if a later first page replaces them.
        if !(1..=PAGE).contains(&page.wraps.len()) || !self.waiting.contains(&key) {
            return Err(invalid());
        }
        if !page.body.is_empty() {
            self.partial = Some(Partial {
                route,
                body: Body {
                    ordinal,
                    digest: *blake3::hash(&page.body).as_bytes(),
                },
                wraps: Vec::new(),
            });
        }
        let partial = self
            .partial
            .as_mut()
            .filter(|p| p.route == route)
            .ok_or_else(invalid)?;
        for (slot, wrap) in (0u8..).zip(page.wraps) {
            partial.wraps.push(Wrap {
                ordinal,
                slot,
                reader: wrap.reader,
                ticket: wrap.ticket,
                digest: *blake3::hash(&wrap.data).as_bytes(),
            });
        }
        if page.more {
            return Ok(());
        }
        let Partial { body, wraps, .. } = self.partial.take().ok_or_else(invalid)?;
        let choices = self.choices.entry(route.event).or_default();
        if !available(choices) || choices.contains_key(&route.courier) {
            return Err(invalid());
        }
        let next = self.next.entry(route.courier).or_default();
        let end = next.checked_add(wraps.len()).ok_or_else(invalid)?;
        let positions = *next..end;
        *next = end;
        for (position, wrap) in positions.clone().zip(wraps) {
            self.jobs.insert(
                (route.courier, position),
                Job {
                    event: route.event,
                    expires: route.expires,
                    body: body.digest,
                    wrap,
                },
            );
        }
        choices.insert(
            route.courier,
            Choice {
                body,
                expires: route.expires,
                term: route.term,
                positions,
                declined: false,
                stored: false,
                withdrawn: false,
            },
        );
        if !available(choices) {
            self.waiting.remove(&key);
        }
        Ok(())
    }

    fn result(&mut self, result: Deposit) -> io::Result<()> {
        let Deposit {
            peer,
            position,
            ticket,
            outcome,
        } = result;
        let job = self
            .jobs
            .remove(&(peer, position))
            .filter(|j| j.wrap.ticket == ticket)
            .ok_or_else(invalid)?;
        let choices = self.choices.get_mut(&job.event).ok_or_else(invalid)?;
        let choice = choices.get_mut(&peer).ok_or_else(invalid)?;
        match outcome {
            Outcome::Stored => {
                choice.stored = true;
                choice.withdrawn = false;
            }
            Outcome::Refused => {}
            Outcome::Declined => {
                // Legacy replay checks only stored. The live first-attempt
                // proof is issued solely for the start of the reserved range.
                if choice.stored || position != choice.positions.start {
                    return Err(invalid());
                }
                choice.declined = true;
                for pos in choice.positions.clone() {
                    self.jobs.remove(&(peer, pos));
                }
                let key = (job.expires, job.event);
                if available(choices) && self.deadlines.contains(&key) {
                    self.waiting.insert(key);
                }
            }
        }
        Ok(())
    }

    pub(super) fn facts(&self) -> impl Iterator<Item = DispatchFact> + '_ {
        use DispatchFact as F;
        let choices = self.choices.iter().flat_map(|(&event, choices)| {
            choices.iter().map(move |(&courier, c)| F::Choice {
                event,
                courier,
                term: c.term,
                positions: c.positions.clone(),
                declined: c.declined,
                stored: c.stored,
                withdrawn: c.withdrawn,
            })
        });
        let jobs = self.jobs.iter().map(|(&(courier, position), j)| F::Job {
            courier,
            position,
            event: j.event,
            expires: j.expires,
            body: j.body,
            reader: j.wrap.reader,
            ticket: j.wrap.ticket,
            data: j.wrap.digest,
        });
        let partial = self.partial.iter().flat_map(|p| {
            std::iter::once(F::Partial {
                event: p.route.event,
                courier: p.route.courier,
                term: p.route.term,
                expires: p.route.expires,
                body: p.body.digest,
            })
            .chain(p.wraps.iter().map(|w| F::Fragment {
                reader: w.reader,
                ticket: w.ticket,
                data: w.digest,
            }))
        });
        self.deadlines
            .iter()
            .map(|&(d, e)| F::Deadline(d, e))
            .chain(self.waiting.iter().map(|&(d, e)| F::Waiting(d, e)))
            .chain(choices)
            .chain(self.next.iter().map(|(&c, &n)| F::Next(c, n)))
            .chain(jobs)
            .chain(partial)
    }
}
