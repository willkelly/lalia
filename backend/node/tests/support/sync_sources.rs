//! Entry lifetimes and the independent sources for each exact seal target.
//! All inputs use the shared writer, including work overtaken before commit.
use super::*;
use lalia_core::sync::Kind;
use observation::Fact;

fn roster(roles: Roles, keys: bool) -> Step {
    Step::Authority {
        roster: true,
        keys,
        roles,
    }
}

impl History {
    pub(super) fn draw_wrap(&self, tc: &TestCase, a: AudienceId, signer: u8, turn: i64) -> Control {
        let recipient = if tc.draw(gs::booleans()) { 1 } else { 3 };
        let key = self
            .all
            .keys
            .iter()
            .find(|k| k.audience_id == a && k.sender_device == seed_dev(2))
            .unwrap();
        let secret = SymmetricKey::from_bytes(*key.key_bytes);
        let env = seal_key_wrap(
            &seed_sk(signer),
            network(),
            a,
            key.sender_device,
            key.key_id,
            &secret,
            seed_dev(recipient),
            seed_enc_pub(recipient),
            std::array::from_fn(|_| tc.draw(gs::integers::<u8>())),
        )
        .unwrap();
        Control {
            a,
            env,
            received: turn,
            fact: ControlFact::Wrap(key.clone(), seed_dev(recipient)),
            inclusion: None,
            damaged: false,
            charge: 0,
        }
    }

    pub(super) fn draw_sources(&self, tc: &TestCase, turn: i64) -> Step {
        let m = &self.model;
        let d = seed_dev(2);
        let [a, b] = rooms();
        let mut roles = m.roles;
        let chat = if !roles.closed && tc.draw(gs::booleans()) {
            a
        } else {
            b
        };
        let s = Session {
            peer: seed_dev(3),
            counter: u64::try_from(turn).unwrap(),
            ..session(chat)
        };
        if m.writes(dm(), seed_dev(1))
            && m.listed(d)
            && tc.draw(gs::integers::<u8>().max_value(4)) == 0
        {
            return self.draw_departed(tc, s, turn);
        }
        if tc.draw(gs::integers::<u8>().max_value(2)) == 0
            && let Some(step) = self.draw_crossing(tc, s, turn)
        {
            return step;
        }
        let choice = tc.draw(gs::integers::<u8>().max_value(23));
        match choice {
            0..=3 => return self.draw_departed(tc, s, turn),
            4..=7 => {
                let pages: Vec<_> = self
                    .seen
                    .jobs
                    .keys()
                    .copied()
                    .filter(|job| match job {
                        Due::Recount(..) | Due::Recheck(..) => true,
                        Due::Seals(a, signer) => *signer == d && *a == chat,
                        _ => false,
                    })
                    .collect();
                if !pages.is_empty() {
                    return Step::Page(pages[pick(tc, &pages)]);
                }
            }
            8 => {
                let held: Vec<_> = m
                    .saved
                    .values()
                    .filter(|r| {
                        r.charge() != 0
                            && !r.damaged
                            && !r.slot().0.is_group_dm_id()
                            && (r.slot().0 == b || !roles.closed)
                            && m.listed(r.slot().1)
                    })
                    .collect();
                if !held.is_empty() {
                    let mut p = held[pick(tc, &held)].post.clone();
                    outer(&mut p);
                    return Step::Batch(
                        Session {
                            audience: p.input.chat,
                            ..s
                        },
                        vec![p],
                        turn,
                    );
                }
            }
            9 => {
                roles.closed = !roles.closed;
                if roles.closed {
                    roles.blind = false;
                }
                return roster(roles, false);
            }
            10 => {
                roles.blind = !roles.blind;
                return roster(roles, !roles.blind && tc.draw(gs::booleans()));
            }
            11 => {
                roles.unlisted = !roles.unlisted;
                return roster(roles, false);
            }
            12 | 13 => {
                roles.granted = !roles.granted;
                roles.unlisted = false;
                roles.revoked = false;
                return roster(
                    roles,
                    roles.granted && !roles.blind && tc.draw(gs::booleans()),
                );
            }
            14 => {
                roles.sealer = match roles.sealer {
                    Sealer::Active => lost_sealer(tc),
                    _ => Sealer::Active,
                };
                return roster(roles, false);
            }
            19 => {
                roles.founder = other_first(tc, roles.founder);
                return roster(roles, false);
            }
            15 if !roles.blind => {
                // Let the ordinary worker stage an opening or take away its
                // authority before it can publish the promotion.
                if roles.granted
                    && self.seen.jobs.contains_key(&Due::Recheck(b, d))
                    && m.saved.values().any(|r| {
                        r.slot().0 == b
                            && r.slot().1 == d
                            && r.status == Status::Key
                            && m.installed(&r.post)
                    })
                {
                    roles.granted = false;
                    return roster(roles, false);
                }
                return Step::Authority {
                    roles,
                    roster: false,
                    keys: true,
                };
            }
            _ => {}
        }
        if roles.unlisted {
            roles.unlisted = false;
            return roster(roles, false);
        }
        let rows: Vec<_> = m
            .saved
            .values()
            .filter(|r| r.slot().0 == chat && r.slot().1 == d)
            .collect();
        if rows.is_empty() || choice == 16 || choice == 17 {
            let event = tc.draw(gs::integers::<u64>().max_value(3));
            let n = if m.frozen.contains_key(&(chat, d)) {
                1
            } else {
                2
            };
            let mut posts: Vec<_> = (1..=n)
                .map(|seq| {
                    let mut p = self.fresh(chat, 2, event, seq, turn, false);
                    if tc.draw(gs::booleans()) {
                        outer(&mut p);
                    }
                    p
                })
                .collect();
            posts.sort_by_key(|p| std::cmp::Reverse(p.rank));
            return Step::Batch(s, posts, turn);
        }
        let focus: Vec<_> = rows
            .iter()
            .copied()
            .filter(|r| {
                let id = r.post.id();
                self.seen.required.contains(&id) || self.seen.coverage.contains_key(&id)
            })
            .collect();
        let pool = if !focus.is_empty() && tc.draw(gs::booleans()) {
            &focus
        } else {
            &rows
        };
        let r = pool[pick(tc, pool)];
        let id = r.post.id();
        if r.damaged {
            return Step::Batch(s, vec![r.post.clone()], turn);
        }
        if choice == 18 && r.inclusion.is_some() {
            return Step::Damage(id);
        }
        let event = r.slot().2;
        let mut pair = (event, id);
        let mut signer = if roles.sealer != Sealer::Unlisted && tc.draw(gs::booleans()) {
            4
        } else {
            3
        };
        if let Some(sources) = self.seen.coverage.get(&id) {
            let choices: Vec<_> = sources.iter().copied().collect();
            let source = choices[pick(tc, &choices)];
            let original = &m.controls[&source];
            match tc.draw(gs::integers::<u8>().max_value(7)) {
                0 => return Step::Damage(source),
                1 => {
                    return Step::Controls(
                        s,
                        vec![Control {
                            received: turn,
                            ..original.clone()
                        }],
                    );
                }
                2 | 3 => {
                    if let Some(other) = rows
                        .iter()
                        .find(|o| o.post.id() != id && !o.damaged && o.slot().2 == event)
                    {
                        pair.1 = other.post.id();
                    }
                }
                4 if original.env.signer == seed_dev(4) => {
                    roles.sealer = lost_sealer(tc);
                    return roster(roles, false);
                }
                _ => {
                    if let Some(&other) = [3, 4, 1].iter().find(|&&n| {
                        m.sealer(chat, seed_dev(n))
                            && !sources
                                .iter()
                                .any(|id| m.controls[id].env.signer == seed_dev(n))
                    }) {
                        signer = other;
                    }
                }
            }
        }
        let mut controls = vec![seal(chat, signer, vec![pair], turn)];
        if tc.draw(gs::booleans()) {
            let wrapper = if signer == 4 && tc.draw(gs::booleans()) {
                4
            } else {
                2
            };
            controls.push(self.draw_wrap(tc, chat, wrapper, turn));
            controls.sort_by_key(|c| std::cmp::Reverse(record_id(&c.env)));
        }
        Step::Controls(s, controls)
    }

    // Bias a subset of the additional draws towards short-lived opportunities.
    // No successor is prescribed: another transaction can always intervene.
    fn draw_crossing(&self, tc: &TestCase, mut s: Session, turn: i64) -> Option<Step> {
        let [a, b] = rooms();
        let m = &self.model;
        let d = seed_dev(2);
        let roles = m.roles;
        let mut choices = Vec::new();
        for &due in self.seen.jobs.keys() {
            match due {
                Due::Seals(chat, signer)
                    if signer == d
                        && (chat == dm() || roles.blind || roles.founder == First::Other) =>
                {
                    choices.push(Step::Page(due));
                }
                Due::Recount(chat, _) if !self.seen.full.contains(&chat) => {
                    choices.push(Step::Page(due))
                }
                Due::Recheck(chat, signer)
                    if !m.listed(signer)
                        || !self.seen.full.contains(&chat)
                        || self.seen.rows.values().any(|r| {
                            r.audience == chat
                                && r.signer == signer
                                && retained(r)
                                && (r.status == Status::Blind || !m.writes(chat, signer))
                        }) =>
                {
                    choices.push(Step::Page(due));
                }
                _ => {}
            }
        }
        if roles.closed
            && m.controls
                .values()
                .any(|c| c.a == a && c.env.signer == seed_dev(4))
        {
            let sealer = if roles.sealer == Sealer::Active {
                Sealer::Inactive
            } else {
                Sealer::Active
            };
            choices.push(roster(
                Roles {
                    sealer,
                    blind: false,
                    ..roles
                },
                false,
            ));
        }
        if !roles.unlisted {
            let rows: Vec<_> = m
                .saved
                .values()
                .filter(|r| r.slot().0 == b && r.slot().1 == d)
                .collect();
            if roles.granted
                && rows
                    .iter()
                    .any(|r| !r.damaged && r.status == Status::Key && !m.installed(&r.post))
                && !roles.blind
            {
                choices.push(Step::Authority {
                    roles,
                    roster: false,
                    keys: true,
                });
            }
            if roles.granted
                && rows
                    .iter()
                    .any(|r| !r.damaged && (r.status != Status::Key || m.installed(&r.post)))
            {
                choices.push(roster(
                    Roles {
                        granted: false,
                        ..roles
                    },
                    false,
                ));
            }
            if !roles.granted && !roles.blind && !rows.iter().any(|r| r.status == Status::Admitted)
            {
                choices.push(roster(
                    Roles {
                        granted: true,
                        ..roles
                    },
                    tc.draw(gs::booleans()),
                ));
            }
            s.audience = b;
            if !roles.granted && m.frozen.contains_key(&(b, d)) {
                let event = tc.draw(gs::integers::<u64>().max_value(3));
                choices.push(Step::Batch(
                    s,
                    vec![self.fresh(b, 2, event, 1, turn, false)],
                    turn,
                ));
            }
            let mut targets: Vec<_> = rows
                .into_iter()
                .filter(|r| !roles.granted && r.status == Status::Admitted && !roles.blind)
                .collect();
            if !targets.is_empty() {
                let r = targets.swap_remove(pick(tc, &targets));
                let id = r.post.id();
                if r.damaged {
                    choices.push(Step::Batch(s, vec![r.post.clone()], turn));
                } else if let Some(covers) = self.seen.coverage.get(&id) {
                    let sources: Vec<_> = covers.iter().copied().collect();
                    let source = sources[pick(tc, &sources)];
                    choices.push(Step::Damage(source));
                    if m.controls[&source].env.signer == seed_dev(4) {
                        let sealer = lost_sealer(tc);
                        choices.push(roster(Roles { sealer, ..roles }, false));
                    }
                } else {
                    if r.inclusion.is_some() {
                        choices.push(Step::Damage(id));
                    }
                    // Two ways to lose the ability to seal: a blind holder,
                    // or a login beside the confirmed device.
                    let blind = tc.draw(gs::booleans());
                    let founder = if blind { roles.founder } else { First::Other };
                    choices.push(roster(
                        Roles {
                            blind,
                            founder,
                            ..roles
                        },
                        false,
                    ));
                    if roles.sealer == Sealer::Active {
                        choices.push(Step::Controls(
                            s,
                            vec![seal(b, 4, vec![(r.slot().2, id)], turn)],
                        ));
                    }
                }
            }
            if !roles.closed && roles.sealer != Sealer::Unlisted {
                let available: Vec<_> = m
                    .saved
                    .values()
                    .filter(|r| (r.slot().0, r.slot().1) == (a, d) && !r.damaged)
                    .collect();
                if !available.is_empty() {
                    let r = available[pick(tc, &available)];
                    let mut controls = vec![
                        seal(a, 4, vec![(r.slot().2, r.post.id())], turn),
                        self.draw_wrap(tc, a, 4, turn),
                    ];
                    controls.sort_by_key(|c| std::cmp::Reverse(record_id(&c.env)));
                    choices.push(Step::Controls(Session { audience: a, ..s }, controls));
                }
            }
        }
        (!choices.is_empty()).then(|| choices.swap_remove(pick(tc, &choices)))
    }

    fn draw_departed(&self, tc: &TestCase, mut s: Session, turn: i64) -> Step {
        let m = &self.model;
        let a = dm();
        let d = seed_dev(2);
        if !m.writes(a, seed_dev(1)) || !m.listed(d) {
            return self.draw_dm(tc, turn);
        }
        s.audience = a;
        match tc.draw(gs::integers::<u8>().max_value(6)) {
            0 | 1 => {
                let event = tc.draw(gs::integers::<u64>().max_value(3));
                let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(6));
                Step::Batch(s, vec![self.fresh(a, 2, event, seq, turn, false)], turn)
            }
            2 => Step::Dm(Operation::Keys),
            3 if self.seen.jobs.contains_key(&Due::Recheck(a, d)) => Step::Page(Due::Recheck(a, d)),
            4 if let Some((&id, _)) = m
                .controls
                .iter()
                .find(|(_, c)| c.env.signer == d && c.fact.person() == Some(seed_member(2))) =>
            {
                Step::Dm(Operation::LoseSlot(id))
            }
            _ => {
                let n = tc.draw(gs::integers::<u64>().max_value(8));
                Step::Dm(Operation::Left(group::left(
                    2,
                    2,
                    (n > 0).then_some(n),
                    turn,
                )))
            }
        }
    }
}

fn outer(post: &mut Post) {
    let mut raw = post.envelope.as_bytes().to_vec();
    match raw[0] {
        0xa4 => {
            raw[0] = 0xa5;
            raw.extend([23, 1]);
        }
        0xa5 => {
            assert!(raw.ends_with(&[23, 1]));
            raw[0] = 0xa4;
            raw.truncate(raw.len() - 2);
        }
        _ => panic!("unexpected fixture envelope"),
    }
    let changed = SignedEnvelope::from_bytes(&raw).unwrap();
    assert_eq!(record_id(&changed), post.id());
    assert_eq!(changed.as_bytes(), raw);
    post.envelope = changed;
}

#[derive(Default)]
pub(super) struct Crossings {
    // Carry an observed revocation across intervening turns only while
    // the same retained candidate remains intact and the loss persists.
    revoked: BTreeSet<EntryHash>,
    overtaken: BTreeSet<EntryHash>,
    // Credit the observed loss only if the successor actually finishes
    // without signing; discard a generation overtaken in its turn.
    lost_ability: BTreeMap<EntryHash, i64>,
}

pub(super) struct StagedPage {
    due: Due,
    plan: TxPlan,
    targets: Vec<EntryHash>,
}

impl History {
    pub(super) fn before_crossing(&mut self, store: &CoreStore, step: &Step) -> Option<StagedPage> {
        let d = seed_dev(2);
        let due = match step {
            Step::Controls(s, cs)
                if cs.iter().any(|c| {
                    matches!(&c.fact, ControlFact::Seal(pairs) if c.env.signer != seed_dev(1) && self.model.sealer(s.audience, c.env.signer)
                    && pairs.iter().any(|(_, id)| self.seen.required.contains(id)))
                }) =>
            {
                Due::Seals(s.audience, d)
            }
            Step::Authority { roster: true, roles, .. } if !roles.unlisted
                && (roles.blind || roles.founder == First::Other)
                && !roles.granted && !self.seen.required.is_empty() =>
            {
                Due::Seals(rooms()[1], d)
            }
            Step::Authority {
                roster: true,
                roles,
                ..
            } if self.model.roles.granted && !roles.granted && !roles.blind && !roles.unlisted => {
                Due::Recheck(rooms()[1], d)
            }
            _ => return None,
        };
        self.seen.jobs.get(&due)?;
        // Stage exactly the ordinary worker plan. Its proposed effects
        // belong to a disposable model; the store has not committed them.
        let mut proposed = self.model.clone();
        let plan = self.plan(
            store,
            &Step::Page(due),
            &mut proposed,
            &mut vec![],
            &mut vec![],
        );
        let Some(Action::Page { opened, seal, .. }) = &plan.sync else {
            unreachable!()
        };
        let targets: Vec<_> = if let Some(env) = seal {
            let body: HistorySealBody = decode(&env.payload).unwrap();
            body.sealed_entries.into_iter().map(|(_, id)| id).collect()
        } else {
            opened
                .iter()
                .filter_map(|v| {
                    let row = &self.model.saved[&v.id];
                    (row.status == Status::Key && self.model.sources(&row.post).is_empty())
                        .then_some(v.id)
                })
                .collect()
        };
        (!targets.is_empty()).then_some(StagedPage { due, targets, plan })
    }

    pub(super) fn check_crossing(
        &mut self,
        store: &mut CoreStore,
        after: &Observed,
        page: StagedPage,
        t: &mut Trace,
    ) {
        let tokens = audiences().map(|a| store.chat_token(a));
        let prior = &self.seen.jobs[&page.due].position;
        let next = &after.jobs[&page.due].position;
        match page.due {
            Due::Seals(..) if prior == next => {
                // Another device covered at least one requested id without
                // changing the job generation. The old signed subset is stale.
                let covered: Vec<_> = page
                    .targets
                    .into_iter()
                    .filter(|id| after.coverage.contains_key(id))
                    .collect();
                if covered.is_empty() {
                    return; // A refused offer did not change the request.
                }
                assert!(matches!(
                    store.commit_tx_plan(&page.plan),
                    Err(CommitError::Stale)
                ));
                for target in covered {
                    assert_eq!(need(&self.seen, target), "required");
                    assert_eq!(need(after, target), "covered");
                    t.observed(
                        "S",
                        "sealNeed",
                        "required",
                        "coveredBeforeCommit",
                        "covered",
                    );
                }
            }
            Due::Recheck(..) | Due::Seals(..) => {
                assert!(next.generation > prior.generation && next.cursor.is_empty());
                let result = store.commit_tx_plan(&page.plan).unwrap();
                assert!(result.visible_changed_chats.is_empty() && result.assigned_nrs.is_empty());
                let e = result.sync;
                assert!(
                    !e.work
                        && e.outcomes.is_empty()
                        && e.authority.is_none()
                        && e.included.is_empty()
                        && e.ready.is_empty()
                        && e.damaged.is_empty()
                        && e.restart.is_empty()
                        && e.leave_receipt.is_none()
                );
                for id in page.targets {
                    let r = &after.rows[&id];
                    if matches!(page.due, Due::Seals(..)) {
                        assert_eq!(need(&self.seen, id), "required");
                        assert_eq!(need(after, id), "absent");
                        assert!(!after.sealers.contains(&(r.audience, seed_dev(1))));
                        if !after.coverage.contains_key(&id) {
                            self.sources.lost_ability.insert(id, next.generation);
                        }
                        continue;
                    }
                    assert_eq!(r.status, Status::Key);
                    assert!(
                        r.installed
                            && !r.damaged
                            && after.distrusted.contains(&(r.audience, r.signer))
                    );
                    self.sources.overtaken.insert(id);
                }
            }
            _ => unreachable!(),
        }
        assert_eq!(tokens, audiences().map(|a| store.chat_token(a)));
        assert_eq!(
            &observe(store, &self.model, &self.attempted, &self.all),
            after
        );
    }
}

fn multiplicity(n: usize) -> &'static str {
    match n {
        0 => "none",
        1 => "one",
        _ => "many",
    }
}

fn need(s: &Observed, id: EntryHash) -> &'static str {
    let r = &s.rows[&id];
    if s.required.contains(&id) {
        "required"
    } else if !r.damaged
        && r.status == Status::Admitted
        && s.full.contains(&r.audience)
        && s.sealers.contains(&(r.audience, seed_dev(1)))
        && s.distrusted.contains(&(r.audience, r.signer))
        && s.coverage.contains_key(&id)
    {
        "covered"
    } else {
        "absent"
    }
}

fn evidence(
    t: &mut Trace,
    before: &Observed,
    after: &Observed,
    step: &Step,
    answers: &[Outcome],
    id: EntryHash,
) {
    let r = &before.rows[&id];
    if r.damaged || after.rows[&id].damaged {
        return;
    }
    let empty = BTreeSet::new();
    let old = before.coverage.get(&id).unwrap_or(&empty);
    let new = after.coverage.get(&id).unwrap_or(&empty);
    if old.len() > 1
        && old
            .iter()
            .map(|k| before.rows[k].signer)
            .collect::<BTreeSet<_>>()
            .len()
            < 2
    {
        return;
    }
    let received = |original| {
        matches!(step, Step::Controls(s, cs) if s.audience == r.audience
            && cs.iter().zip(answers).any(|(c, answer)| *answer == Outcome::Stored
                && record_id(&c.env) == original))
    };
    // A login writes here, but its seals for others do not count.
    let login = |s: &Observed, k: &EntryHash| {
        let signer = (r.audience, after.rows[k].signer);
        s.writers.contains(&signer) && !s.sealers.contains(&signer)
    };
    let event = match (old.len(), new.len()) {
        (0, 0) => {
            // Saved, and without effect: from a login, or from a device that
            // was removed before its seal came here.
            let Step::Controls(_, cs) = step else {
                return;
            };
            let about = |c: &&Control| {
                matches!(&c.fact, ControlFact::Seal(pairs) if pairs.iter().any(|p| p.1 == id))
                    && received(record_id(&c.env))
            };
            let Some(c) = cs.iter().find(about) else {
                return;
            };
            assert_eq!(before.rows[&id].status, after.rows[&id].status);
            if login(after, &record_id(&c.env)) {
                "sealByLogin"
            } else if !after.writers.contains(&(r.audience, c.env.signer)) {
                "sealAfterRemoval"
            } else {
                return;
            }
        }
        (0, 1..) if before.head != after.head && new.iter().all(|k| login(before, k)) => {
            "sealerConfirmed"
        }
        (0, 1) if received(*new.first().unwrap()) => "firstSource",
        (1, 2)
            if old.is_subset(new)
                && new.difference(old).any(|&source| received(source))
                && after.rows[new.first().unwrap()].signer
                    != after.rows[new.last().unwrap()].signer =>
        {
            "distinctSource"
        }
        (2, 1)
            if new.is_subset(old)
                && old.difference(new).any(|source| {
                    matches!(step, Step::Damage(k) if k == source)
                        || before.head != after.head && after.listed.contains(&r.signer)
                }) =>
        {
            "oneOfTwoLost"
        }
        (1, 0)
            if matches!(step, Step::Damage(k) if old.contains(k))
                || before.head != after.head && after.listed.contains(&r.signer) =>
        {
            "lastSourceLost"
        }
        _ if old == new && !old.is_empty() => {
            if let Some(source) = old.iter().find(|&&k| received(k)) {
                assert_eq!(before.rows[source], after.rows[source]);
                "duplicate"
            } else if after.coverage.iter().any(|(other, sources)| {
                *other != id
                    && after.rows[other].slot == r.slot
                    && after.rows[other].audience == r.audience
                    && !after.rows[other].damaged
                    && sources.iter().any(|&k| {
                        received(k) && !before.coverage.get(other).is_some_and(|v| v.contains(&k))
                    })
            }) {
                "otherTarget"
            } else {
                return;
            }
        }
        _ => return,
    };
    t.observed(
        "S",
        "evidence",
        multiplicity(old.len()),
        event,
        multiplicity(new.len()),
    );
}

// A person who left, on a device that still signs for them.
fn gone(s: &Observed, signer: (AudienceId, DeviceId)) -> bool {
    s.full.contains(&signer.0) && !s.writers.contains(&signer) && !s.distrusted.contains(&signer)
}

fn seal_need(t: &mut Trace, before: &Observed, after: &Observed, step: &Step, id: EntryHash) {
    let old = &before.rows[&id];
    let now = &after.rows[&id];
    let (a, d) = (old.audience, old.signer);
    let local = (a, seed_dev(1));
    let due = Due::Seals(a, d);
    let page = matches!(step, Step::Page(key) if *key == due)
        && before.jobs[&due].position.cursor[..] < old.n.to_be_bytes()[..]
        && !after.jobs.contains_key(&due);
    let from = need(before, id);
    let to = need(after, id);
    if to == "required" && from != "required" {
        let pos = &after.jobs[&due].position;
        assert!(pos.generation > before.generation && pos.cursor.is_empty());
    }
    let emit = |t: &mut Trace, event| t.observed("S", "sealNeed", from, event, to);
    match (from, to) {
        ("absent", "required")
            if old.damaged
                && !now.damaged
                && old.status == Status::Admitted
                && matches!(step, Step::Batch(_, ps, _) if ps.iter().any(|p| p.id() == id)) =>
        {
            emit(t, "repairAdmitted");
        }
        ("absent", "required")
            if !before.distrusted.contains(&(a, d))
                && after.distrusted.contains(&(a, d))
                && before.head != after.head =>
        {
            emit(t, "revoked");
            if after.snapshot.entries.iter().any(|entry| {
                matches!(&entry.version, SnapshotVersion::Entry { entry_hash, .. }
                    if *entry_hash != id && after.rows[entry_hash].audience == a
                        && after.rows[entry_hash].slot == now.slot)
            }) {
                emit(t, "admittedLoser");
            }
        }
        ("absent", "absent")
            if page
                && before.distrusted.contains(&(a, d))
                && before.listed.contains(&d)
                && before.full.contains(&a)
                && !before.coverage.contains_key(&id) =>
        {
            if !before.sealers.contains(&local) {
                if old.status == Status::Admitted && !old.damaged {
                    emit(t, "localCannotSeal");
                }
            } else if old.status == Status::Admitted && old.damaged {
                emit(t, "damagedEntry");
            } else if !old.damaged && old.status == Status::HeldSeal {
                emit(t, "unadmitted");
            }
        }
        ("covered", "covered") if page => {
            assert_eq!(before.coverage[&id], after.coverage[&id]);
            emit(t, "alreadyCovered");
        }
        ("covered", "covered")
            if after.coverage[&id].iter().all(|source| {
                let sealer = (a, after.rows[source].signer);
                !gone(before, sealer) && gone(after, sealer)
            }) =>
        {
            emit(t, "sealerLeft");
        }
        ("covered", "covered")
            if after.coverage[&id].is_subset(&before.coverage[&id])
                && after.coverage[&id].len() < before.coverage[&id].len() =>
        {
            assert!(after.jobs[&due].position.generation > before.generation);
            emit(t, "anotherCoverRemains");
        }
        ("covered", "required") => {
            let sources = &before.coverage[&id];
            if let Step::Damage(source) = step {
                assert!(sources.contains(source) && after.rows[source].damaged);
                emit(t, "sealDamaged");
            } else if before.head != after.head && sources.len() == 1 {
                let source = *sources.first().unwrap();
                let sealer = after.rows[&source].signer;
                assert!(!after.rows[&source].damaged && !after.sealers.contains(&(a, sealer)));
                emit(
                    t,
                    if after.listed.contains(&sealer) {
                        "sealerLost"
                    } else {
                        "sealerUnlisted"
                    },
                );
                if gone(before, (a, sealer)) {
                    emit(t, "departedSealerLost");
                }
            }
        }
        ("required", "covered") if page => {
            let sources = &after.coverage[&id];
            assert_eq!(sources.len(), 1);
            let seal = &after.rows[sources.first().unwrap()];
            assert_eq!(
                (seal.kind, seal.signer, seal.origin),
                (Kind::Seal, local.1, None)
            );
            assert!(seal.sequence.is_some() && !seal.damaged);
            emit(t, "committedSeal");
        }
        ("required", "absent") if matches!(step, Step::Damage(k) if *k == id) => {
            assert!(now.damaged);
            emit(t, "entryDamaged");
        }
        _ => {}
    }
}

fn retained(r: &Fact) -> bool {
    !r.damaged && matches!(r.status, Status::Blind | Status::Key)
}

impl Crossings {
    pub(super) fn record(
        &mut self,
        t: &mut Trace,
        before: &Observed,
        after: &Observed,
        step: &Step,
        answers: &[Outcome],
        m: &Model,
    ) {
        if let Step::Batch(s, posts, _) = step
            && let [p] = posts.as_slice()
            && answers == [Outcome::RefusedCap]
            && let Some(total) = m.frozen.get(&(s.audience, p.input.device))
        {
            let d = p.input.device;
            let a = s.audience;
            assert!(before.jobs.contains_key(&Due::Recount(a, d)));
            assert!(!before.rows.contains_key(&p.id()) && !after.rows.contains_key(&p.id()));
            assert!(after.waiting[&(a, d, s.peer)].observed > before.generation);
            assert!(m.status(p) == Status::HeldSeal);
            let others = before
                .rows
                .values()
                .filter(|r| {
                    r.audience == a && r.slot == Some((d, p.input.event_id)) && r.charge > 0
                })
                .count();
            let bytes = model::charge_bytes(&p.envelope);
            if total.records < m.limits.records
                && total.bytes + bytes <= m.limits.bytes
                && u64::try_from(others).unwrap() < m.limits.per_event
            {
                t.same("candidate", "absent", "recountRefusal");
            }
        }
        if let Step::Controls(_, controls) = step
            && controls
                .iter()
                .any(|c| matches!(c.fact, ControlFact::Wrap(..)))
            && controls
                .iter()
                .any(|c| matches!(c.fact, ControlFact::Seal(_)))
            && answers.iter().all(|a| *a == Outcome::Stored)
            && controls
                .iter()
                .all(|c| !before.rows.contains_key(&record_id(&c.env)))
        {
            assert_eq!(controls.len(), answers.len());
            for c in controls {
                let saved = &after.rows[&record_id(&c.env)];
                assert!(!saved.damaged && saved.sequence.is_some());
            }
            t.observed("S", "batch", "pending", "controls", "committed");
        }
        for (&id, old) in &before.rows {
            if old.kind != Kind::Entry {
                continue;
            }
            let new = &after.rows[&id];
            let writer = (old.audience, old.signer);
            if old.signer == seed_dev(2) {
                evidence(t, before, after, step, answers, id);
                seal_need(t, before, after, step, id);
                let due = Due::Seals(old.audience, old.signer);
                if let Some(&generation) = self.lost_ability.get(&id)
                    && after
                        .jobs
                        .get(&due)
                        .is_none_or(|j| j.position.generation != generation)
                {
                    if matches!(step, Step::Page(k) if *k == due)
                        && before.jobs[&due].position.generation == generation
                    {
                        assert!(!after.jobs.contains_key(&due));
                        assert_eq!(before.rows, after.rows);
                        assert_eq!(before.high, after.high);
                        assert_eq!(need(after, id), "absent");
                        t.observed("S", "sealNeed", "required", "abilityLost", "absent");
                    }
                    self.lost_ability.remove(&id);
                }
            }
            if retained(old)
                && !before.distrusted.contains(&writer)
                && after.distrusted.contains(&writer)
            {
                self.revoked.insert(id);
            }
            if let Step::Page(due @ Due::Recheck(a, d)) = step
                && (*a, *d) == writer
                && !old.damaged
                && old.status != Status::Admitted
                && before.jobs[due].position.cursor.as_slice() < id.as_bytes().as_slice()
                && after
                    .jobs
                    .get(due)
                    .is_none_or(|j| id.as_bytes().as_slice() <= j.position.cursor.as_slice())
            {
                let state = cells::candidate(Some(old));
                let access = before.full.contains(a);
                let listed = before.listed.contains(d);
                if access != listed {
                    assert_eq!(old, new);
                    let charge = if old.charge > 0 { "charged" } else { "none" };
                    t.same(
                        "candidate",
                        state,
                        if access { "unlistedSigner" } else { "noAccess" },
                    );
                    t.same(
                        "charge",
                        charge,
                        if access {
                            "unlistedEntry"
                        } else {
                            "noAccessEntry"
                        },
                    );
                } else if access && old.charge > 0 && old.status == new.status {
                    assert_eq!(old, new);
                    t.same("candidate", state, "stillBlocked");
                } else if retained(old)
                    && new.status == Status::HeldSeal
                    && self.revoked.contains(&id)
                {
                    assert!(after.distrusted.contains(&writer));
                    assert!(old.charge == 0 && new.charge > 0);
                    t.observed(
                        "S",
                        "candidate",
                        state,
                        "signerRevoked",
                        cells::candidate(Some(new)),
                    );
                    t.observed("S", "charge", "none", "writerRevokedRetained", "charged");
                    if self.overtaken.contains(&id) {
                        assert!(old.installed && old.status == Status::Key && new.charge > 0);
                        t.observed(
                            "S",
                            "candidate",
                            state,
                            "promotionLostAuthority",
                            cells::candidate(Some(new)),
                        );
                    }
                }
            }
            if !retained(new)
                || !after.distrusted.contains(&writer)
                || after.coverage.contains_key(&id)
            {
                self.revoked.remove(&id);
            }
            if !self.revoked.contains(&id) || new.status != Status::Key || !new.installed {
                self.overtaken.remove(&id);
            }
        }
    }
}
