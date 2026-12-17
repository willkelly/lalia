//! Author-side custody. Choices are a lifetime exposure ledger, distinct
//! from the per-recipient direct outbox. Reopening a prepared choice must
//! assume its first reply could have been lost.
use super::*;
use lalia::{
    courier::{Route, TTL_MS},
    network_sync::courier::{Job, Parcel, Response},
};
use seal::direct::dispatch::{Deposit, Outcome, PAGE, Page, Wrap};
use storage::millis;

struct Exposure {
    positions: std::ops::Range<usize>,
    holder_term: Option<Id>,
    declined: bool,
    stored: bool,
    withdrawn: bool,
}

#[derive(Default)]
struct Choices(BTreeMap<Id, Exposure>);

impl Choices {
    fn available(&self) -> bool {
        self.0.len() < 4 && self.0.values().filter(|s| !s.declined).count() < 2
    }

    fn can_add(&self, peer: &Id) -> bool {
        self.available() && !self.0.contains_key(peer)
    }

    fn reserve(
        &mut self,
        peer: Id,
        holder_term: Option<Id>,
        positions: std::ops::Range<usize>,
    ) -> Option<()> {
        if !self.can_add(&peer) {
            return None;
        }
        self.0.insert(
            peer,
            Exposure {
                positions,
                holder_term,
                declined: false,
                stored: false,
                withdrawn: false,
            },
        );
        Some(())
    }
}

struct Transfer {
    event: Id,
    expires: u64,
    wrap: Wrap,
    body: Arc<Vec<u8>>,
}

#[derive(Default)]
struct Queue {
    next: usize,
    pending: BTreeMap<usize, Transfer>,
}

impl Queue {
    fn cancel(&mut self, slot: &Exposure) {
        for position in slot.positions.clone() {
            self.pending.remove(&position);
        }
    }
}

#[derive(Default)]
pub(super) struct Dispatch {
    // Stable per-session indices; removing a completed ticket must not
    // let an old result refer to a different event.
    jobs: BTreeMap<Id, Queue>,
    choices: BTreeMap<Id, Choices>,
    waiting: BTreeSet<(u64, Id)>,
    deadlines: BTreeSet<(u64, Id)>,
    partial: Option<Page>,
    // Only the first transfer on an uninterrupted live link can prove
    // that a fresh endpoint holds *no* copy. Never restore this flag.
    first: BTreeMap<Id, Id>,
}

impl Dispatch {
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn facts(
        &self,
    ) -> io::Result<impl Iterator<Item = lalia::network_log::database::DispatchFact>> {
        use lalia::network_log::database::DispatchFact as F;
        if !self.first.is_empty() || self.partial.as_ref().is_some_and(|p| !p.more) {
            return Err(invalid(STORAGE));
        }
        let choices = self.choices.iter().flat_map(|(&event, choices)| {
            choices.0.iter().map(move |(&courier, c)| F::Choice {
                event,
                courier,
                term: c.holder_term,
                positions: c.positions.clone(),
                declined: c.declined,
                stored: c.stored,
                withdrawn: c.withdrawn,
            })
        });
        let jobs = self.jobs.iter().flat_map(|(&courier, q)| {
            q.pending.iter().map(move |(&position, j)| F::Job {
                courier,
                position,
                event: j.event,
                expires: j.expires,
                body: *blake3::hash(&j.body).as_bytes(),
                reader: j.wrap.reader,
                ticket: j.wrap.ticket,
                data: *blake3::hash(&j.wrap.data).as_bytes(),
            })
        });
        let partial = self.partial.iter().flat_map(|p| {
            std::iter::once(F::Partial {
                event: p.event,
                courier: p.courier,
                term: p.holder_term,
                expires: p.expires,
                body: *blake3::hash(&p.body).as_bytes(),
            })
            .chain(p.wraps.iter().map(|w| F::Fragment {
                reader: w.reader,
                ticket: w.ticket,
                data: *blake3::hash(&w.data).as_bytes(),
            }))
        });
        Ok(self
            .deadlines
            .iter()
            .map(|&(d, e)| F::Deadline(d, e))
            .chain(self.waiting.iter().map(|&(d, e)| F::Waiting(d, e)))
            .chain(choices)
            .chain(self.jobs.iter().map(|(&c, q)| F::Next(c, q.next)))
            .chain(jobs)
            .chain(partial))
    }

    fn classify(&mut self, peer: Id, ticket: Id, response: Response) -> Option<Outcome> {
        let first = self.first.remove(&peer) == Some(ticket);
        match response {
            Response::Stored => Some(Outcome::Stored),
            Response::Refused | Response::Full if first => Some(Outcome::Declined),
            Response::Refused => Some(Outcome::Refused),
            _ => None,
        }
    }

    pub(super) fn queue(&mut self, event: Id, received: i64) {
        let deadline = millis(received).saturating_add(TTL_MS);
        self.waiting.insert((deadline, event));
        self.deadlines.insert((deadline, event));
    }

    pub(super) fn settled(&mut self, event: Id, received: i64) {
        let key = (millis(received).saturating_add(TTL_MS), event);
        self.waiting.remove(&key);
        self.deadlines.remove(&key);
        self.cancel(event);
        self.choices.remove(&event);
    }

    fn cancel(&mut self, event: Id) {
        if let Some(choices) = self.choices.get(&event) {
            for (peer, slot) in &choices.0 {
                if let Some(queue) = self.jobs.get_mut(peer) {
                    queue.cancel(slot);
                }
            }
        }
    }

    pub(super) fn deadline(&self) -> Option<u64> {
        self.deadlines.first().map(|&(time, _)| time)
    }

    pub(super) fn expire(&mut self, time: u64) {
        while self.deadline().is_some_and(|due| due <= time) {
            if let Some(key) = self.deadlines.pop_first() {
                self.waiting.remove(&key);
                self.cancel(key.1);
            }
        }
    }

    pub(super) fn restore(&mut self, page: Page) -> Option<()> {
        if page.wraps.is_empty() || page.wraps.len() > PAGE {
            return None;
        }
        if !page.body.is_empty() {
            self.partial = Some(page);
        } else {
            let plan = self.partial.as_mut()?;
            if (plan.event, plan.courier, plan.expires, plan.holder_term)
                != (page.event, page.courier, page.expires, page.holder_term)
            {
                return None;
            }
            plan.wraps.extend(page.wraps);
            plan.more = page.more;
        }
        if !self.partial.as_ref()?.more {
            let plan = self.partial.take()?;
            self.install(plan)?;
        }
        Some(())
    }

    fn install(&mut self, plan: Page) -> Option<()> {
        let key = (plan.expires, plan.event);
        if !self.waiting.contains(&key) {
            return None;
        }
        let choices = self.choices.entry(plan.event).or_default();
        let jobs = self.jobs.entry(plan.courier).or_default();
        choices.reserve(
            plan.courier,
            plan.holder_term,
            jobs.next..jobs.next.checked_add(plan.wraps.len())?,
        )?;
        if !choices.available() {
            self.waiting.remove(&key);
        }
        let body = Arc::new(plan.body);
        for wrap in plan.wraps {
            jobs.pending.insert(
                jobs.next,
                Transfer {
                    event: plan.event,
                    expires: plan.expires,
                    wrap,
                    body: body.clone(),
                },
            );
            jobs.next += 1;
        }
        Some(())
    }

    pub(super) fn result(
        &mut self,
        peer: Id,
        position: usize,
        ticket: Id,
        outcome: Outcome,
    ) -> Option<()> {
        let queue = self.jobs.get_mut(&peer)?;
        let job = queue.pending.get(&position)?;
        if job.wrap.ticket != ticket {
            return None;
        }
        let choices = self.choices.get_mut(&job.event)?;
        let slot = choices.0.get_mut(&peer)?;
        if slot.declined {
            return None;
        }
        match outcome {
            Outcome::Stored => {
                slot.stored = true;
                slot.withdrawn = false;
            }
            Outcome::Declined if !slot.stored => {
                slot.declined = true;
                let key = (job.expires, job.event);
                queue.cancel(slot);
                if choices.available() && self.deadlines.contains(&key) {
                    self.waiting.insert(key);
                }
            }
            Outcome::Declined => return None,
            Outcome::Refused => {}
        }
        queue.pending.remove(&position);
        Some(())
    }

    pub(super) fn withdraw(&mut self, peer: Id) {
        for choices in self.choices.values_mut() {
            if let Some(slot) = choices.0.get_mut(&peer) {
                slot.withdrawn = true;
            }
        }
    }

    pub(super) fn advertised(&self, peer: Id) -> bool {
        self.choices.values().any(|choices| {
            choices
                .0
                .get(&peer)
                .is_some_and(|slot| slot.holder_term.is_none() && slot.stored && !slot.withdrawn)
        })
    }

    pub(super) fn decorate(&self, row: &mut Value, entry: &Entry, roster: &Roster, time: u64) {
        let Some(choices) = self.choices.get(&entry.post.event) else {
            return;
        };
        let mut members = choices
            .0
            .iter()
            .filter(|(_, slot)| slot.holder_term.is_none());
        if members.clone().next().is_none() {
            return;
        }
        let deadline = millis(entry.received).saturating_add(TTL_MS);
        let count = members
            .clone()
            .filter(|(peer, slot)| slot.stored && !slot.withdrawn && roster.active(peer).is_some())
            .count();
        if deadline <= time {
            row["courier"] = json!({"state":"expired","count":0});
        } else if count != 0 {
            row["courier"] = json!({"state":"deposited","count":count,"until_ms":deadline});
        } else if members.any(|(_, s)| s.stored || s.declined) {
            row["courier"] = json!({"state":"unavailable","count":0});
        }
    }
}

impl Session<'_> {
    fn offline(&self, reader: Id) -> bool {
        EndpointId::from_bytes(&reader).is_ok_and(|endpoint| {
            self.links.get(&endpoint).is_none_or(|link| {
                link.connection.alpn() != transport::ALPN
                    || link.connection.close_reason().is_some()
            })
        })
    }

    fn eligible_reader(&self, entry: &Entry, reader: Id) -> bool {
        self.offline(reader)
            && self.direct.outgoing.needs_receipt(
                &entry.post.event,
                &reader,
                Destination::Recipient(entry.post.recipient),
            )
    }

    fn prepare(&self, peer: Id, time: u64) -> io::Result<Option<Page>> {
        let roster = &self.directory.roster;
        let local = *self.local.as_bytes();
        let Some(grant) = roster.active(&local) else {
            return Ok(None);
        };
        for &(expires, event) in &self.direct.dispatch.waiting {
            let entry = &self.direct.entries[&event];
            if expires <= time
                || millis(entry.received) > time.saturating_add(86_400_000)
                || !entry.post.matches_writer(&grant)
                || self.direct.restricted().contains(&entry.post.recipient)
                || self
                    .direct
                    .dispatch
                    .choices
                    .get(&event)
                    .is_some_and(|c| !c.can_add(&peer))
            {
                continue;
            }
            let routes = roster
                .active_endpoints()
                .filter(|&(account, reader)| {
                    account == entry.post.recipient && self.eligible_reader(entry, reader)
                })
                .filter_map(|(_, reader)| {
                    Route::new(roster, local, reader, peer).map(|route| (reader, route))
                })
                .collect::<BTreeMap<_, _>>();
            let Some((_, first)) = routes.first_key_value() else {
                continue;
            };
            let sealed = first.seal(
                entry
                    .post
                    .local_wire()
                    .ok_or_else(|| invalid("missing direct text"))?,
                millis(entry.received),
            )?;
            let mut wraps = Vec::new();
            for (reader, route) in routes {
                let data = route.ticket(&sealed)?;
                let ticket = route
                    .verify(&data, time)
                    .ok_or_else(|| invalid("invalid new courier ticket"))?
                    .id();
                wraps.push(Wrap {
                    reader,
                    ticket,
                    data,
                });
            }
            return Ok(Some(Page {
                event,
                courier: peer,
                holder_term: None,
                expires,
                body: sealed.body().to_vec(),
                wraps,
                more: false,
            }));
        }
        Ok(None)
    }

    fn authorized(&self, peer: Id, job: &Transfer, time: u64) -> bool {
        let roster = &self.directory.roster;
        // Historical exposures count against the limit but cannot be
        // revived as member jobs, even if the same endpoint reappears.
        if self.direct.dispatch.choices[&job.event].0[&peer]
            .holder_term
            .is_some()
        {
            return false;
        }
        let entry = &self.direct.entries[&job.event];
        job.expires == millis(entry.received).saturating_add(TTL_MS)
            && roster
                .active(self.local.as_bytes())
                .is_some_and(|grant| entry.post.matches_writer(&grant))
            && Route::new(roster, *self.local.as_bytes(), job.wrap.reader, peer).is_some_and(
                |route| {
                    route.recipient() == entry.post.recipient
                        && route.verify(&job.wrap.data, time).is_some_and(|d| {
                            d.id() == job.wrap.ticket
                                && d.expires() == job.expires
                                && d.matches(&job.body)
                        })
                },
            )
    }

    pub(super) fn next_deposit(
        &mut self,
        peer: Id,
        cursor: usize,
        time: u64,
    ) -> io::Result<Option<(Job, Parcel)>> {
        if !self.direct.couriers.sending() {
            return Ok(None);
        }
        self.direct.dispatch.first.remove(&peer);
        let jobs = self.direct.dispatch.jobs.get(&peer);
        let next = jobs
            .into_iter()
            .flat_map(|q| q.pending.range(cursor..))
            .find(|(_, job)| {
                let entry = &self.direct.entries[&job.event];
                !self.direct.restricted().contains(&entry.post.recipient)
                    && self.eligible_reader(entry, job.wrap.reader)
                    && self.authorized(peer, job, time)
            });
        let (position, job) = if let Some((&position, job)) = next {
            (position, job)
        } else {
            let position = jobs.map_or(0, |q| q.next);
            let Some(plan) = self.prepare(peer, time)? else {
                return Ok(None);
            };
            for page in plan.pages() {
                let record = Record::Dispatch(page);
                self.direct.save(&mut self.history, &record)?;
                let Record::Dispatch(page) = record else {
                    unreachable!()
                };
                self.direct
                    .dispatch
                    .restore(page)
                    .ok_or_else(|| invalid("invalid courier plan"))?;
            }
            let job = &self.direct.dispatch.jobs[&peer].pending[&position];
            if !self.authorized(peer, job, time) {
                return Err(invalid("inconsistent courier plan"));
            }
            self.direct.dispatch.first.insert(peer, job.wrap.ticket);
            (position, job)
        };
        Ok(Some((
            Job::Deposit {
                position,
                ticket: job.wrap.ticket,
            },
            Parcel {
                ticket: job.wrap.data.clone(),
                body: job.body.as_ref().clone(),
            },
        )))
    }

    pub(super) fn deposit_result(
        &mut self,
        peer: Id,
        position: usize,
        ticket: Id,
        response: Response,
        time: u64,
    ) -> Result<bool> {
        let Some(job) = self
            .direct
            .dispatch
            .jobs
            .get(&peer)
            .and_then(|jobs| jobs.pending.get(&position))
        else {
            return Ok(false);
        };
        if job.wrap.ticket != ticket || !self.authorized(peer, job, time) {
            return Ok(false);
        }
        let Some(outcome) = self.direct.dispatch.classify(peer, ticket, response) else {
            return Ok(false);
        };
        self.direct.save(
            &mut self.history,
            &Record::Deposit(Deposit {
                peer,
                position,
                ticket,
                outcome,
            }),
        )?;
        self.direct
            .dispatch
            .result(peer, position, ticket, outcome)
            .ok_or(UNAVAILABLE)?;
        if matches!(outcome, Outcome::Declined) {
            // A free slot permits a new choice, not retries at old ones.
            self.history.feed.wake_couriers(false);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        super::paused::session,
        properties::{profiles, stable},
    };
    use super::*;
    use hegel::{TestCase, generators as gs};
    use lalia_core::roster::{Account, Device, DeviceRequest};

    const EVENT: Id = [7; 32];
    fn page(peer: Id) -> Page {
        Page {
            event: EVENT,
            courier: peer,
            holder_term: None,
            expires: TTL_MS,
            body: vec![1],
            wraps: vec![Wrap {
                reader: [0; 32],
                ticket: peer,
                data: vec![2],
            }],
            more: false,
        }
    }

    fn replay(log: &[(Id, Option<Outcome>)]) -> Dispatch {
        let mut d = Dispatch::default();
        d.queue(EVENT, 0);
        for &(peer, outcome) in log {
            if let Some(outcome) = outcome {
                d.result(peer, 0, peer, outcome).unwrap();
            } else {
                d.restore(page(peer)).unwrap();
            }
        }
        d
    }

    #[test]
    fn a_replayed_plan_must_match_the_body_expiry_and_member_role() -> Result<()> {
        for change in ["body", "expiry", "role"] {
            let tmp = tempfile::tempdir()?;
            let (mut directory, _) = profiles(tmp.path())?;
            let path = tmp.path().join("reader");
            let target = stable(&session(&tmp.path().join("writer"), directory.clone())?);
            let founder = session(&path, directory.clone())?.key;
            let hop = add_courier(&mut directory, &founder, 100)?;
            let mut author = session(&path, directory.clone())?;
            author.apply(json!({"op":"use_couriers","enabled":true,"disclosed":true}))?;
            author.apply(json!({"op":"submit","id":"one","chat":format!("@{}",hex::encode(target)),"text":"synthetic"}))?;
            let time = millis(now());
            let mut plan = author.prepare(hop, time)?.unwrap();
            if change == "role" {
                plan.holder_term = Some([4; 32]);
            } else if change == "expiry" {
                let route = Route::new(
                    &directory.roster,
                    *author.local.as_bytes(),
                    plan.wraps[0].reader,
                    hop,
                )
                .unwrap();
                let wire = author.direct.entries[&plan.event]
                    .post
                    .local_wire()
                    .unwrap();
                let other = route.seal(wire, plan.expires - TTL_MS + 1)?;
                plan.body = other.body().to_vec();
                plan.wraps.truncate(1);
                let wrap = &mut plan.wraps[0];
                wrap.data = route.ticket(&other)?;
                wrap.ticket = route.verify(&wrap.data, time).unwrap().id();
            } else {
                plan.body[0] ^= 1;
            }
            let ticket = plan.wraps[0].ticket;
            author
                .direct
                .save(&mut author.history, &Record::Dispatch(plan))?;
            drop(author);
            let mut author = session(&path, directory.clone())?;
            assert!(author.direct.blocks_known());
            assert_eq!(
                author.direct.dispatch.jobs[&hop].pending[&0].wrap.ticket,
                ticket
            );
            assert!(author.next_deposit(hop, 0, time)?.is_none());
            assert!(!author.deposit_result(hop, 0, ticket, Response::Stored, time)?);
            if change == "role" {
                // An acknowledgement written by an old build must survive
                // migration without advertising custody on the member link.
                author.direct.save(
                    &mut author.history,
                    &Record::Deposit(Deposit {
                        peer: hop,
                        position: 0,
                        ticket,
                        outcome: Outcome::Stored,
                    }),
                )?;
                drop(author);
                let mut author = session(&path, directory)?;
                assert!(!author.direct.dispatch.advertised(hop));
                let row = &author.snapshot(None, None)?["rows"][0];
                assert_eq!(row["status"], "queued");
                assert!(row.get("courier").is_none());
                #[cfg(target_os = "linux")]
                migration::compare(&author, |db| {
                    let restored = migration::stage_and_audit(db, &author)?;
                    let event = restored.outgoing.last(&target).unwrap();
                    let slot = &restored.dispatch.choices[event].0[&hop];
                    assert_eq!(slot.holder_term, Some([4; 32]));
                    assert!(slot.stored);
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    #[test]
    fn partial_pages_never_release_and_completed_pages_freeze_the_device_set() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (mut directory, courier) = profiles(tmp.path())?;
        let dir = tmp.path().join("reader");
        let founder = session(&dir, directory.clone())?.key;
        let key = |n| SigningKey::from_bytes(&[n; 32]);
        let recipient = |n| lalia::hpke::Secret::from_bytes([n; 32]).public();
        let keys: Vec<_> = (100..110).map(|n| (n, key(n), key(n + 20))).collect();
        let devices: Vec<_> = keys
            .iter()
            .map(|(n, endpoint, signing_key)| Device {
                incarnation: [*n; 32],
                endpoint,
                signing_key,
            })
            .collect();
        let root = key(90);
        let guest = Account::certify_recipients(
            directory.roster.network(),
            &root,
            &devices[..9],
            None,
            &(140..149).map(recipient).collect::<Vec<_>>(),
            recipient(150),
        )
        .map_err(invalid)?;
        Arc::make_mut(&mut directory).roster =
            directory.roster.invite(&founder, guest).map_err(invalid)?;
        let reader = EndpointId::from_bytes(&keys[0].1.verifying_key().to_bytes())?;
        let revision = directory.local_grant(reader).unwrap().account;
        let account = directory.roster.stable_account(&revision).unwrap();
        let peer = *courier.as_bytes();
        let mut author = session(&dir, directory.clone())?;
        author.apply(json!({"op":"use_couriers","enabled":true,"disclosed":true}))?;
        author.apply(json!({"op":"submit","id":"x".repeat(256),"chat":format!("@{}",hex::encode(account)),"text":"x".repeat(MAX_TEXT)}))?;
        let event = *author.direct.outgoing.last(&account).unwrap();
        let time = millis(now());
        let plan = author.prepare(peer, time)?.unwrap();
        assert_eq!(plan.wraps.len(), 9);
        let first = plan.pages().next().unwrap();
        assert!(first.more);
        author
            .direct
            .save(&mut author.history, &Record::Dispatch(first))?;
        drop(author);
        let mut author = session(&dir, directory.clone())?;
        assert!(author.direct.blocks_known());
        assert!(author.direct.dispatch.jobs.is_empty());
        #[cfg(target_os = "linux")]
        migration::compare(&author, |db| {
            let restored = migration::stage_and_audit(db, &author)?;
            assert_eq!(restored.dispatch.partial.unwrap().wraps.len(), 8);
            assert!(restored.dispatch.jobs.is_empty());
            Ok(())
        })?;
        let (Job::Deposit { position, ticket }, original) =
            author.next_deposit(peer, 0, time)?.unwrap()
        else {
            panic!()
        };
        assert_eq!(position, 0);
        drop(author);
        let request = DeviceRequest::new(
            directory.roster.pin(),
            revision,
            &devices[9],
            recipient(149),
        )
        .map_err(invalid)?;
        Arc::make_mut(&mut directory).roster = directory
            .roster
            .pair_device(&root, revision, request)
            .map_err(invalid)?;
        let mut author = session(&dir, directory.clone())?;
        assert_eq!(author.direct.dispatch.jobs[&peer].pending.len(), 9);
        // Pairing added a pending control without any intervening traffic.
        // Finish the legacy writer's barrier before freezing the source.
        author.history.log.writer()?.checkpoint()?;
        #[cfg(target_os = "linux")]
        migration::compare(&author, |db| {
            let restored = migration::stage_and_audit(db, &author)?;
            let q = &restored.dispatch.jobs[&peer];
            assert_eq!(q.next, 9);
            assert_eq!(q.pending[&0].wrap.data, original.ticket);
            assert_eq!(*q.pending[&8].body, original.body);
            Ok(())
        })?;
        for pos in 0..9 {
            let (Job::Deposit { position, .. }, parcel) =
                author.next_deposit(peer, pos, time)?.unwrap()
            else {
                panic!()
            };
            assert_eq!(position, pos);
            assert_eq!(parcel.body, original.body);
            if pos == 0 {
                assert_eq!(parcel.ticket, original.ticket);
            }
        }
        assert!(author.next_deposit(peer, 9, time)?.is_none());
        let added = keys[9].1.verifying_key().to_bytes();
        assert_eq!(
            author
                .direct
                .next(
                    &directory.roster,
                    author.local.as_bytes(),
                    account,
                    &added,
                    0
                )
                .unwrap()
                .event,
            event
        );
        author.sync_direct(
            reader,
            true,
            Direct::Accepted {
                event,
                via_courier: false,
            },
        )?;
        assert!(!author.deposit_result(peer, position, ticket, Response::Stored, time)?);
        assert!(author.next_deposit(peer, 0, time)?.is_none());
        drop(author);
        let mut author = session(&dir, directory)?;
        assert!(author.direct.outgoing.sent(&event));
        #[cfg(target_os = "linux")]
        migration::compare(&author, |db| {
            let restored = migration::stage_and_audit(db, &author)?;
            let q = &restored.dispatch.jobs[&peer];
            assert_eq!(q.next, 9);
            assert!(q.pending.is_empty() && restored.dispatch.choices.is_empty());
            Ok(())
        })?;
        assert!(author.next_deposit(peer, 0, time)?.is_none());
        Ok(())
    }

    fn add_courier(directory: &mut Arc<Directory>, founder: &SigningKey, n: u8) -> Result<Id> {
        let key = |seed| SigningKey::from_bytes(&[seed; 32]);
        let endpoint = key(n + 10);
        let guest = Account::certify(
            directory.roster.network(),
            &key(n),
            &[Device {
                incarnation: [n; 32],
                endpoint: &endpoint,
                signing_key: &key(n + 20),
            }],
        )
        .map_err(invalid)?;
        Arc::make_mut(directory).roster =
            directory.roster.invite(founder, guest).map_err(invalid)?;
        Ok(endpoint.verifying_key().to_bytes())
    }

    #[test]
    fn only_a_first_refusal_releases_a_slot_and_four_exposures_are_final() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (mut directory, _) = profiles(tmp.path())?;
        let path = tmp.path().join("reader");
        let writer = tmp.path().join("writer");
        let founder = session(&path, directory.clone())?.key;
        let mut peers = vec![];
        for n in 100..105 {
            peers.push(add_courier(&mut directory, &founder, n)?);
        }
        let open = || session(&path, directory.clone());
        let mut author = open()?;
        let target = stable(&session(&writer, directory.clone())?);
        let chat = format!("@{}", hex::encode(target));
        let submit = |id| json!({"op":"submit","id":id,"chat":chat,"text":"offline"});
        author.apply(submit("one"))?;
        let time = millis(now());
        let next = |author: &mut Session<'_>, peer, cursor| -> Result<_> {
            let (Job::Deposit { position, ticket }, parcel) =
                author.next_deposit(peer, cursor, time)?.unwrap()
            else {
                panic!()
            };
            Ok((position, ticket, parcel))
        };
        // A raw client can post directly but cannot cause even a
        // journaled plan until this profile has seen the disclosure.
        assert!(author.next_deposit(peers[0], 0, time)?.is_none());
        author.apply(json!({"op":"use_couriers","enabled":true}))?;
        assert!(author.next_deposit(peers[0], 0, time)?.is_none());
        assert!(author.direct.dispatch.choices.is_empty());
        author.apply(json!({"op":"use_couriers","enabled":false,"disclosed":true}))?;
        assert!(author.next_deposit(peers[0], 0, time)?.is_none());
        author.apply(json!({"op":"use_couriers","enabled":true}))?;
        for &peer in &peers[..4] {
            let (position, ticket, _) = next(&mut author, peer, 0)?;
            assert!(author.deposit_result(peer, position, ticket, Response::Full, time)?);
            assert!(author.next_deposit(peer, 0, time)?.is_none());
        }
        drop(author);
        let mut author = open()?;
        assert!(author.next_deposit(peers[4], 0, time)?.is_none());
        author.apply(submit("two"))?;
        let time = millis(now());
        let (a, id, first) = next(&mut author, peers[0], 0)?;
        let (_, _, other) = next(&mut author, peers[1], 0)?;
        assert_ne!(first.body, other.body);
        assert_ne!(first.ticket, other.ticket);
        assert!(author.next_deposit(peers[2], 0, time)?.is_none());
        drop(author);
        let mut author = open()?;
        let (position, ticket, retried) = next(&mut author, peers[0], 0)?;
        assert_eq!((position, ticket), (a, id));
        assert_eq!(retried.ticket, first.ticket);
        assert_eq!(retried.body, first.body);
        assert!(!author.deposit_result(peers[0], a, id, Response::Full, time)?);
        assert!(author.next_deposit(peers[2], 0, time)?.is_none());
        let (second, wrap, parcel) = next(&mut author, peers[0], a + 1)?;
        assert_eq!(first.body, parcel.body);
        assert_ne!(first.ticket, parcel.ticket);
        assert!(!author.deposit_result(peers[0], second, id, Response::Stored, time)?);
        assert!(author.deposit_result(peers[0], second, wrap, Response::Stored, time)?);
        let view = author.snapshot(None, None)?;
        assert_eq!(view["rows"][1]["courier"]["count"], 1);
        assert_eq!(view["rows"][1]["status"], "queued");
        drop(author);
        let mut author = open()?;
        assert_eq!(
            author.snapshot(None, None)?["rows"][1]["courier"]["count"],
            1
        );
        assert!(author.next_deposit(peers[2], 0, time)?.is_none());
        assert!(author.next_deposit(peers[0], 0, time + TTL_MS)?.is_none());
        #[cfg(target_os = "linux")]
        migration::compare(&author, |db| {
            let restored = migration::stage_and_audit(db, &author)?;
            assert!(restored.dispatch.waiting.is_empty());
            let q = &restored.dispatch.jobs[&peers[0]];
            assert!(q.pending.contains_key(&a));
            assert!(!q.pending.contains_key(&second));
            assert_eq!(q.next, second + 1);
            Ok(())
        })?;
        Ok(())
    }

    #[hegel::test(test_cases = 1_000)]
    fn sparse_positions_survive_partial_plans_and_late_results(tc: TestCase) {
        // One courier's append log. Model each finished plan as one
        // contiguous allocation, regardless of how many frames it took.
        const PEER: Id = [55; 32];
        enum Change {
            Start(Id),
            Frame(Value),
            Finish(usize, Id, Outcome),
            Settle(Id),
        }
        impl Change {
            fn apply(&self, d: &mut Dispatch) {
                match self {
                    Self::Start(event) => d.queue(*event, 0),
                    Self::Frame(bytes) => d
                        .restore(serde_json::from_value(bytes.clone()).unwrap())
                        .unwrap(),
                    Self::Finish(pos, ticket, outcome) => {
                        d.result(PEER, *pos, *ticket, *outcome).unwrap()
                    }
                    Self::Settle(event) => d.settled(*event, 0),
                }
            }
        }
        let mut d = Dispatch::default();
        let mut log = Vec::new();
        let mut slots = Vec::new();
        let mut pending = BTreeMap::new();
        for n in 1..=tc.draw(gs::integers::<u8>().min_value(3).max_value(8)) {
            let event = [n; 32];
            let count = tc.draw(gs::integers::<u8>().min_value(9).max_value(24));
            let first = slots.len();
            let start = Change::Start(event);
            start.apply(&mut d);
            log.push(start);
            let complete = tc.draw(gs::booleans()) || n <= 2;
            let plan = Page {
                event,
                body: vec![n],
                wraps: (0..count)
                    .map(|i| {
                        let mut ticket = event;
                        ticket[1] = i;
                        if complete {
                            pending.insert(slots.len(), (event, ticket));
                            slots.push((event, ticket));
                        }
                        Wrap {
                            reader: [i; 32],
                            ticket,
                            data: vec![i],
                        }
                    })
                    .collect(),
                ..page(PEER)
            };
            for frame in plan.pages() {
                if !complete && !frame.more {
                    break;
                }
                let more = frame.more;
                let change = Change::Frame(serde_json::to_value(frame).unwrap());
                change.apply(&mut d);
                log.push(change);
                if more {
                    assert_eq!(d.jobs.get(&PEER).map_or(0, |q| q.next), first);
                }
            }
            for _ in 0..3 {
                let pos = tc.draw(gs::integers::<usize>().max_value(slots.len() - 1));
                let (prior, ticket) = slots[pos];
                let change = match tc.draw(gs::integers::<u8>().max_value(4)) {
                    0 => {
                        d = Dispatch::default();
                        for change in &log {
                            change.apply(&mut d);
                        }
                        continue;
                    }
                    1 => {
                        pending.retain(|_, (id, _)| *id != prior);
                        Change::Settle(prior)
                    }
                    action => {
                        let result = if action == 2 {
                            Outcome::Stored
                        } else {
                            Outcome::Refused
                        };
                        if pending.remove(&pos).is_none() {
                            assert!(d.result(PEER, pos, ticket, result).is_none());
                            continue;
                        }
                        Change::Finish(pos, ticket, result)
                    }
                };
                change.apply(&mut d);
                log.push(change);
            }
            let q = &d.jobs[&PEER];
            assert_eq!(q.next, slots.len());
            assert_eq!(q.pending.len(), pending.len());
            for (&pos, job) in &q.pending {
                assert_eq!((job.event, job.wrap.ticket), pending[&pos]);
                assert_eq!(job.body.as_slice(), [job.event[0]]);
            }
        }
    }

    #[hegel::test(test_cases = 1_000)]
    fn uncertain_transfers_never_free_a_slot_even_after_restart(tc: TestCase) {
        let mut log = Vec::new();
        let mut d = replay(&log);
        let mut exposed = BTreeSet::new();
        let mut reserved = BTreeSet::new();
        let mut outstanding = BTreeSet::new();
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(10).max_value(70)) {
            let peer = [tc.draw(gs::integers::<u8>().max_value(6)); 32];
            let action = tc.draw(gs::integers::<u8>().max_value(7));
            if action == 0 {
                d = replay(&log);
                continue;
            }
            let first = !exposed.contains(&peer);
            if first {
                if reserved.len() >= 2 || exposed.len() >= 4 {
                    assert!(!d.waiting.contains(&(TTL_MS, EVENT)));
                    continue;
                }
                exposed.insert(peer);
                reserved.insert(peer);
                outstanding.insert(peer);
                log.push((peer, None));
                d.restore(page(peer)).unwrap();
                d.first.insert(peer, peer);
            } else if outstanding.contains(&peer) {
                d.first.remove(&peer);
            } else {
                assert!(!d.choices[&EVENT].can_add(&peer));
                continue;
            }
            let response = match action {
                1 => Response::Stored,
                2 | 3 => Response::Refused,
                4 | 5 => Response::Full,
                _ => continue, // Reply lost, body may have been stored.
            };
            if first && response != Response::Stored {
                reserved.remove(&peer);
            }
            if response != Response::Full || first {
                outstanding.remove(&peer);
            }
            if let Some(outcome) = d.classify(peer, peer, response) {
                d.result(peer, 0, peer, outcome).unwrap();
                log.push((peer, Some(outcome)));
            }
            assert_eq!(
                d.waiting.contains(&(TTL_MS, EVENT)),
                exposed.len() < 4 && reserved.len() < 2
            );
            for id in &exposed {
                assert_eq!(d.choices[&EVENT].0[id].declined, !reserved.contains(id));
            }
        }
    }
}
