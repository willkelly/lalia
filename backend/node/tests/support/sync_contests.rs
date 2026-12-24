//! Give independent events repeated chances to affect one slot. Normal
//! batches, workers, authority changes, commands and faults continue to
//! run between these draws. No subsequent draw depends on a planned win.
use super::*;

impl History {
    // Reuse local command originals on the relay. A later inclusion of a
    // repaired id must not be credited by the proof for the old inclusion.
    pub(super) fn relay_race(&self, tc: &TestCase, turn: i64) -> Option<Step> {
        let m = &self.model;
        let a = rooms()[1];
        let s = Session {
            peer: seed_dev(3),
            counter: turn.try_into().unwrap(),
            ..session(a)
        };
        if !self.seen.ready.contains(&a) {
            return None;
        }
        let own: Vec<_> = m
            .saved
            .values()
            .filter(|r| {
                r.slot().0 == a
                    && r.slot().1 == seed_dev(1)
                    && !r.delivered
                    && r.status == Status::Admitted
            })
            .collect();
        let choice = tc.draw(gs::integers::<u8>().max_value(9));
        let offer = |r: &model::Saved| Step::Batch(s, vec![r.post.clone()], turn);
        if let Some(damaged) = own.iter().find(|r| r.damaged)
            && choice < 8
        {
            return Some(offer(damaged));
        }
        if let Some((proof, _)) = m.proofs.get(&a) {
            let covered: Vec<_> = own
                .iter()
                .filter(|r| r.inclusion.is_some_and(|(seq, _)| seq <= proof.cut))
                .collect();
            if covered.len() >= 2 && choice < 6 {
                let local = covered.iter().find(|r| r.inclusion.unwrap().1.is_none());
                let target = local
                    .copied()
                    .unwrap_or_else(|| covered[pick(tc, &covered)]);
                return Some(Step::Damage(target.post.id()));
            }
            if choice < 8 {
                return Some(Step::Page(Due::Proof(a)));
            }
        } else if own.len() >= 2 && choice < 7 {
            return Some(Step::Complete(s, m.high[&a], None));
        }
        if !own.is_empty() && choice >= 7 {
            return Some(offer(own[pick(tc, &own)]));
        }
        (!m.roles.blind).then(|| {
            Step::Command(Request {
                a,
                action: format!("relay-{turn}"),
                stamp: turn,
                changed: false,
            })
        })
    }
}

pub(super) struct Focus {
    author: u8,
    event: u64,
}

impl Focus {
    pub(super) fn draw(tc: &TestCase) -> Self {
        Self {
            author: if tc.draw(gs::booleans()) { 1 } else { 2 },
            event: tc.draw(gs::integers::<u64>().min_value(4).max_value(7)),
        }
    }

    pub(super) fn input(&self, h: &History, tc: &TestCase, turn: i64) -> Step {
        let m = &h.model;
        // The sibling can relay either author's originals even when the
        // second author loses write permission in this channel.
        let a = rooms()[1];
        let d = seed_dev(self.author);
        let slot = (a, d, seed_event(self.event));
        let s = Session {
            peer: seed_dev(3),
            counter: u64::try_from(turn).unwrap(),
            ..session(a)
        };
        let authority = |granted, blind: bool| Step::Authority {
            roster: true,
            keys: !blind,
            roles: Roles {
                granted,
                blind,
                unlisted: false,
                revoked: m.roles.revoked && self.author == 1,
                ..m.roles
            },
        };
        let offer = |post| Step::Batch(s, vec![post], 10_000 + turn);
        let winner = m.winners.get(&slot).map(|&(id, _, _)| &m.saved[&id]);
        let rows: Vec<_> = m.saved.values().filter(|r| r.slot() == slot).collect();
        let choice = tc.draw(gs::integers::<u8>().max_value(15));
        if !m.listed(d) {
            return authority(true, false);
        }
        let work: Vec<_> = if h.seen.ready.contains(&a) {
            vec![]
        } else {
            h.seen
                .jobs
                .keys()
                .copied()
                .filter(|job| {
                    matches!(job, Due::Enumerate(_))
                        || matches!(job, Due::Inclusion(chat, _) if *chat == a)
                })
                .collect()
        };
        // A chat that waits only for Share still takes records.
        if !work.is_empty() {
            return Step::Page(work[pick(tc, &work)]);
        }
        if (choice <= 2 || m.roles.blind && choice < 10) && !rows.is_empty() {
            let mut unconfirmed: Vec<_> = rows
                .iter()
                .filter(|r| !r.delivered && r.inclusion.is_some() && r.status == Status::Admitted)
                .collect();
            if let Some(r) = winner
                && !r.delivered
                && !r.damaged
            {
                if m.roles.blind || self.author == 2 {
                    return Step::Credit(s, vec![r.post.id()]);
                }
                if unconfirmed.len() > 1 && tc.draw(gs::booleans()) {
                    unconfirmed.retain(|other| other.post.id() != r.post.id());
                }
            }
            if !unconfirmed.is_empty() {
                return Step::Credit(s, vec![unconfirmed[pick(tc, &unconfirmed)].post.id()]);
            }
        }
        if self.author == 1 && !rows.is_empty() && choice == 3 {
            return Step::Complete(s, m.high[&a], None);
        }
        if let Some(&(proof, _)) = m.proofs.get(&a)
            && choice == 4
        {
            let eligible: Vec<_> = m
                .saved
                .values()
                .filter(|r| {
                    r.slot().0 == a
                        && r.slot().1 == seed_dev(1)
                        && !r.delivered
                        && r.inclusion.is_some_and(|(seq, _)| seq <= proof.cut)
                })
                .collect();
            if eligible.len() > 1 && tc.draw(gs::booleans()) {
                return Step::Damage(eligible[pick(tc, &eligible)].post.id());
            }
            return Step::Page(Due::Proof(a));
        }
        if m.roles.blind || !m.writes(a, d) && winner.is_none() {
            return authority(true, false);
        }
        if let Some(r) = winner {
            let mut losers: Vec<_> = rows
                .iter()
                .filter(|p| p.status == Status::Admitted && p.post.id() != r.post.id())
                .collect();
            match choice {
                5 if self.author == 2 => return authority(!m.roles.granted, false),
                5 => return authority(m.roles.granted, true),
                6 | 7 => {
                    return if r.damaged {
                        offer(r.post.clone())
                    } else {
                        Step::Damage(r.post.id())
                    };
                }
                8..=11 if !losers.is_empty() && (choice < 10 || r.damaged) => {
                    if r.damaged && losers.iter().any(|p| p.damaged) {
                        losers.retain(|p| p.damaged);
                    }
                    let other = losers[pick(tc, &losers)];
                    return if other.damaged {
                        offer(other.post.clone())
                    } else {
                        Step::Damage(other.post.id())
                    };
                }
                10 if !m.writes(a, d) => return authority(true, false),
                12 => return offer(r.post.clone()),
                _ => {}
            }
        } else if let Some(row) = rows.first() {
            if row.damaged {
                return offer(row.post.clone());
            }
            if !m.installed(&row.post) {
                return authority(true, false);
            }
            if h.seen.jobs.contains_key(&Due::Recheck(a, d)) {
                return Step::Page(Due::Recheck(a, d));
            }
        }
        // A fresh signature at equal sequence competes on id. Accept
        // either ordering, including a run of losing ids.
        let sequence = match winner {
            None => tc.draw(gs::integers::<u64>().min_value(2).max_value(9)),
            Some(r) => match tc.draw(gs::integers::<u8>().max_value(5)) {
                n if (n == 0 || r.damaged && n <= 2) && r.post.sequence > 1 => r.post.sequence - 1,
                1..=3 if m.writes(a, d) => r.post.sequence,
                _ => r.post.sequence + 1,
            },
        };
        let stamp = tc.draw(
            gs::integers::<i64>()
                .min_value(-7_200_000)
                .max_value(7_200_000),
        );
        offer(h.fresh(a, self.author, self.event, sequence, stamp, false))
    }
}
