//! Classify only externally visible endpoints of the same operation.
//! The state vocabulary is independent of the generation weights.
use super::*;
use lalia_core::sync::{Job, Kind};
use observation::Fact;

pub(super) fn candidate(row: Option<&Fact>) -> &'static str {
    match row.map(|r| r.status) {
        None => "absent",
        Some(Status::Admitted) => "admitted",
        Some(Status::Key) => "key",
        Some(Status::Blind) => "blind",
        Some(Status::HeldSeal) => "held",
        Some(Status::Control) => panic!("not an entry"),
    }
}

fn inclusion(row: Option<&Fact>) -> &'static str {
    match row {
        None => "absent",
        Some(r) if r.sequence.is_some() => "included",
        Some(_) => "excluded",
    }
}

fn progress(j: Option<&Job>) -> &'static str {
    match j {
        None => "idle",
        Some(j) if j.position.cursor.is_empty() => "queued",
        Some(_) => "partial",
    }
}

fn proof(j: Option<&Job>) -> &'static str {
    match j {
        None => "empty",
        Some(j) if j.next.is_some() => "pending",
        Some(_) => "active",
    }
}

fn command(s: &Observed, req: &Request) -> &'static str {
    if s.snapshot
        .sent
        .iter()
        .any(|r| r.chat == req.a.as_bytes() && r.action_id == req.action)
    {
        "saved"
    } else {
        "fresh"
    }
}

fn credit(r: &Fact) -> &'static str {
    if r.delivered {
        "delivered"
    } else {
        "unconfirmed"
    }
}

fn body(s: &Observed) -> &'static str {
    if s.body {
        "intact"
    } else if s.high[&dm()] > 0 {
        "damaged"
    } else {
        "absent"
    }
}

fn departure(s: &Observed) -> &'static str {
    if s.allowed.contains(&dm()) {
        "open"
    } else if s.remaining == 0 {
        "settled"
    } else {
        "closed"
    }
}

fn receipt(s: &Observed) -> &'static str {
    if s.leave.is_some() { "saved" } else { "absent" }
}

fn slot(s: &Observed, key: (DeviceId, Option<MemberId>)) -> &'static str {
    match s.slots.get(&key) {
        Some(Some(_)) => "intact",
        Some(None) => "mark",
        None => "empty",
    }
}

fn projected(s: &Observed, id: EntryHash) -> Option<&lalia_node::SnapshotEntry> {
    s.snapshot
        .entries
        .iter()
        .find(|e| matches!(&e.version,SnapshotVersion::Entry{entry_hash,..} if *entry_hash==id))
}

fn plaintext(r: &Fact, e: &lalia_node::SnapshotEntry) -> &'static str {
    if r.unavailable {
        "unavailable"
    } else if e.stamp.unwrap().div_euclid(3_600_000) != r.hour.unwrap() {
        "mismatch"
    } else {
        "readable"
    }
}

struct Change<'a> {
    before: &'a Observed,
    after: &'a Observed,
    step: &'a Step,
    finish: Finish,
}

// A departure takes rights and sessions. It touches no post, seal or key,
// holds nothing back and leaves no "messages waiting" behind.
pub(super) fn spares_records(old: &Observed, new: &Observed) {
    let records = |s: &Observed| {
        let rows = s.rows.iter();
        rows.filter(|(_, r)| !matches!(r.kind, Kind::Left | Kind::Attestation))
            .count()
    };
    assert_eq!(records(old), records(new));
    for (id, row) in &old.rows {
        if !matches!(row.kind, Kind::Left | Kind::Attestation) {
            assert_eq!(row, &new.rows[id], "a departure changed a record");
        }
    }
    // The person of this device is still there: no work is due either.
    if new.allowed.contains(&dm()) {
        assert_eq!(old.jobs, new.jobs, "a departure made work");
    }
    for (key, wait) in &new.waiting {
        assert_eq!(old.waiting.get(key), Some(wait), "a departure left a wait");
    }
}

impl Change<'_> {
    fn membership(&self, t: &mut Trace) {
        let (old, new) = (self.before, self.after);
        let a = dm();
        let retained_left = old.slots.iter().any(|(key, winner)| {
            key.1.is_some() && winner.is_some() && new.slots.get(key) == Some(winner)
        });
        let changed_body =
            |t: &mut Trace, event| t.observed("S", "body", body(old), event, body(new));
        let changed_receipt =
            |t: &mut Trace, event| t.observed("S", "receipt", receipt(old), event, receipt(new));
        let changed_leave =
            |t: &mut Trace, event| t.observed("S", "leave", departure(old), event, departure(new));
        if self.finish == Finish::Rollback {
            match self.step {
                Step::Dm(Operation::Leave(_)) => changed_receipt(t, "rollback"),
                Step::Dm(Operation::Introduce(_)) if body(old) == "damaged" => {
                    changed_body(t, "restoreRollback")
                }
                Step::Dm(Operation::LoseSlot(id)) if old.rows[id].sequence.is_some() => {
                    t.same("membership", "intact", "rollback")
                }
                _ => {}
            }
            return;
        }
        let undone = matches!(self.step, Step::Dm(Operation::LoseSlot(id)) if old.rows[id].kind == Kind::Left);
        if undone
            || matches!(
                self.step,
                Step::Dm(Operation::Left(_) | Operation::Leave(_))
            )
        {
            spares_records(old, new);
        } else if matches!(self.step, Step::Denied(..)) {
            t.same("scope", "controls", "recordsRefused");
        }
        let axis = |p: Option<MemberId>| if p.is_some() { "left" } else { "attest" };
        match self.step {
            Step::Dm(Operation::Introduce(c) | Operation::Left(c) | Operation::Leave(c)) => {
                let key = (c.env.signer, c.fact.person());
                let id = record_id(&c.env);
                let event = match old.slots.get(&key) {
                    Some(Some(prior)) if *prior == id => "sameId",
                    Some(Some(prior)) if *prior < id => "loser",
                    Some(Some(_)) => "lowerId",
                    _ => "receive",
                };
                t.observed("S", axis(key.1), slot(old, key), event, slot(new, key));
                if let Some(r) = new.rows.get(&id) {
                    assert_eq!(r.charge, 0);
                }
                if !old.body {
                    changed_body(
                        t,
                        if body(old) == "absent" {
                            "introduce"
                        } else {
                            "validIntroduce"
                        },
                    );
                    if retained_left && event == "loser" {
                        changed_body(t, "losingWitnessRestoresLeft");
                    }
                }
                if matches!(self.step, Step::Dm(Operation::Leave(_))) {
                    changed_receipt(t, "leave");
                    changed_leave(
                        t,
                        if old.remaining == 0 {
                            "leaveWithoutOutstanding"
                        } else {
                            "leaveWithOutstanding"
                        },
                    );
                }
            }
            Step::Dm(Operation::LoseBody) => {
                changed_body(t, "damage");
                if retained_left {
                    changed_body(t, "damageWithLeft");
                }
            }
            Step::Dm(Operation::WrongBody) => changed_body(t, "wrongAudience"),
            Step::Dm(Operation::LoseSlot(id)) => {
                let (&key, _) = old.slots.iter().find(|(_, v)| **v == Some(*id)).unwrap();
                t.observed("S", axis(key.1), slot(old, key), "damage", slot(new, key));
            }
            Step::Dm(Operation::StaleSlot(id)) if old.rows[id].sequence.is_some() => {
                t.same("membership", "intact", "staleDamage")
            }
            Step::Dm(Operation::StaleLeave) => changed_receipt(t, "staleBase"),
            Step::Dm(Operation::Replay { changed, stale }) => {
                changed_receipt(
                    t,
                    match (changed, stale) {
                        (true, true) => "staleMismatch",
                        (true, false) => "mismatch",
                        (false, true) => "staleBaseReplay",
                        (false, false) => "matchingDeniedReplay",
                    },
                );
                if !changed {
                    changed_leave(t, "replay");
                }
            }
            Step::Reopen => {
                if body(old) == "damaged" {
                    changed_body(t, "reopen");
                }
                if old.body {
                    for &key in old.slots.keys() {
                        t.observed("S", axis(key.1), slot(old, key), "restore", slot(new, key));
                    }
                }
            }
            Step::Credit(s, ids)
                if s.audience == a
                    && self.finish == Finish::Commit
                    && !old.writers.contains(&(a, s.peer))
                    && old.leave.is_some()
                    && old.remaining > 0
                    && new.remaining == old.remaining
                    && ids.iter().any(|id| {
                        old.rows[id].signer == seed_dev(1) && !old.rows[id].delivered
                    }) =>
            {
                assert_eq!(old, new, "late Ack from a departed peer changed state");
                changed_leave(t, "oldAck");
            }
            Step::Page(Due::Proof(chat))
                if *chat == a && old.leave.is_some() && old.remaining > new.remaining =>
            {
                changed_receipt(t, "remainingFalls");
                changed_leave(
                    t,
                    if new.remaining == 0 {
                        "priorProofLast"
                    } else {
                        "priorProofSome"
                    },
                );
            }
            Step::Page(Due::Proof(chat))
                if *chat == a && old.leave.is_some() && old.remaining > 0 =>
            {
                let cut = old.jobs[&Due::Proof(a)].proof.unwrap().cut;
                if old.rows.iter().any(|(id, r)| {
                    r.audience == a
                        && r.kind == Kind::Entry
                        && r.signer == seed_dev(1)
                        && !r.delivered
                        && r.sequence.is_some_and(|n| n > cut)
                        && !new.rows[id].delivered
                }) {
                    changed_leave(t, "uncoveredId");
                }
            }
            // A retired proof position comes from a committed page. Repeat
            // that exact page after the last proof drained, with an actual
            // count that fell to zero since leave.
            Step::StalePage(Due::Proof(chat), p)
                if *chat == a
                    && p.audience == Some(a)
                    && old.leave.is_some_and(|r| r.unconfirmed > 0)
                    && old.remaining == 0
                    && !old.jobs.contains_key(&Due::Proof(a)) =>
            {
                assert_eq!(old, new);
                changed_leave(t, "duplicateProof");
            }
            _ => {}
        }
    }

    fn payloads(&self, t: &mut Trace) {
        let (old, new) = (self.before, self.after);
        for entry in &new.snapshot.entries {
            let SnapshotVersion::Entry { entry_hash: id, .. } = &entry.version else {
                continue;
            };
            let r = &new.rows[id];
            let a = r.audience;
            if !new.allowed.contains(&a) {
                continue;
            }
            let state = plaintext(r, entry);
            let rebuilt = matches!(self.step,Step::Rebuild(chat) if *chat==a);
            if rebuilt {
                let prev = projected(old, *id).unwrap();
                assert_eq!(prev, entry);
                t.observed(
                    "S",
                    "plaintext",
                    plaintext(&old.rows[id], prev),
                    "rebuild",
                    state,
                );
            } else {
                let (before, event) = match (self.step, old.rows.get(id)) {
                    (Step::Batch(_, posts, _), None) if posts.iter().any(|p| p.id() == *id) => (
                        "absent",
                        match state {
                            "readable" => "directReadable",
                            "mismatch" => "directMismatch",
                            _ => "directUnavailable",
                        },
                    ),
                    (Step::Page(Due::Recheck(chat, d)), Some(prior))
                        if *chat == a
                            && *d == r.signer
                            && prior.status == Status::Key
                            && r.installed =>
                    {
                        (
                            "missing",
                            match state {
                                "readable" => "installReadable",
                                "mismatch" => "installMismatched",
                                _ => "installUnreadable",
                            },
                        )
                    }
                    _ => continue,
                };
                t.observed("S", "plaintext", before, event, state);
            }
            let Some((d, e)) = r.target else {
                continue;
            };
            let Some((&parent, _)) = old.rows.iter().find(|(id, row)| {
                row.audience == a
                    && row.slot == Some((d, e))
                    && !row.damaged
                    && old.visible.contains_key(*id)
            }) else {
                continue;
            };
            // A different input in this batch may have replaced the
            // parent. Only claim preservation of the same visible version.
            if !new.visible.contains_key(&parent) {
                continue;
            }
            assert_eq!(projected(old, parent), projected(new, parent));
            assert_eq!(old.visible[&parent], new.visible[&parent]);
            let nr = projected(old, parent).unwrap().nr;
            let before = old.snapshot.items.iter().find(|i| i.changed == nr).unwrap();
            let after = new.snapshot.items.iter().find(|i| i.changed == nr).unwrap();
            // A run takes the row away when nothing but the message is left of
            // the item (long-history.md, 3). Nobody sees a difference.
            let mut before = before.clone();
            if rebuilt && after.row == -after.changed {
                before.row = after.row;
            }
            assert_eq!(&before, after);
            t.same(
                "aim",
                "healthy",
                if rebuilt {
                    "repeatRebuild"
                } else if r.unavailable {
                    "unavailable"
                } else {
                    "hourMismatch"
                },
            );
        }
    }

    fn batch(&self, t: &mut Trace, posts: &[Post], answers: &[Outcome]) {
        let mut repeat = false;
        let mut repair = false;
        let mut competing = false;
        let mut slots = BTreeSet::new();
        for (p, &answer) in posts.iter().zip(answers) {
            let old = self.before.rows.get(&p.id());
            let new = self.after.rows.get(&p.id());
            let before = candidate(old);
            let after = candidate(new);
            if self.finish != Finish::Commit {
                if old.is_none() && self.finish == Finish::Rollback {
                    t.observed("S", "candidate", before, "rollback", after);
                }
                continue;
            }
            competing |= !slots.insert((p.input.device, p.input.event_id));
            let event = match (old, new) {
                (None, None) => {
                    assert_eq!(answer, Outcome::RefusedCap);
                    if self
                        .before
                        .jobs
                        .contains_key(&Due::Recount(p.input.chat, p.input.device))
                    {
                        // A refusal while already full does not isolate
                        // the recount barrier. Checked with totals in sources.
                        continue;
                    } else {
                        "atCap"
                    }
                }
                (None, Some(r)) => {
                    t.observed("S", "inclusion", inclusion(old), "peer", inclusion(new));
                    match r.status {
                        Status::Admitted => "admissible",
                        Status::HeldSeal => "heldSeal",
                        Status::Blind => "blindRecipient",
                        Status::Key => "missingKey",
                        Status::Control => unreachable!(),
                    }
                }
                (Some(r), Some(_)) if !r.damaged => {
                    assert_eq!(old, new);
                    repeat = true;
                    if r.sequence.is_some() {
                        t.observed(
                            "S",
                            "inclusion",
                            inclusion(old),
                            "duplicate",
                            inclusion(new),
                        );
                    }
                    "duplicate"
                }
                (Some(old_row), Some(new_row)) => {
                    repair = true;
                    assert!(old_row.damaged && !new_row.damaged);
                    if let Some(prev) = projected(self.before, p.id())
                        && let Some(current) = projected(self.after, p.id())
                    {
                        // What it says was not shown while it was damaged.
                        assert!(prev.payload.is_empty());
                        let mut prev = prev.clone();
                        prev.payload.clone_from(&current.payload);
                        assert_eq!(&prev, current);
                    }
                    t.observed(
                        "S",
                        "inclusion",
                        inclusion(old),
                        if self.after.listed.contains(&p.input.device) {
                            "repairListed"
                        } else {
                            "repairUnlisted"
                        },
                        inclusion(new),
                    );
                    continue;
                }
                _ => panic!("lost duplicate"),
            };
            t.observed("S", "candidate", before, event, after);
        }
        let end = if self.finish != Finish::Commit {
            "pending"
        } else if answers.contains(&Outcome::RefusedCap) {
            if !answers
                .windows(2)
                .any(|w| w == [Outcome::RefusedCap, Outcome::Stored])
            {
                return;
            }
            "partial"
        } else {
            "committed"
        };
        let mut emit = |event| t.observed("S", "batch", "pending", event, end);
        match self.finish {
            Finish::Commit if end == "partial" => emit("mixedRefusal"),
            Finish::Commit => {
                if posts.len() == 1 {
                    emit("singleton");
                }
                if posts.len() == 256 {
                    emit("maximum");
                }
                if competing {
                    emit("competing");
                }
                if repeat && repair {
                    emit("repeatAndRepair");
                }
            }
            Finish::Rollback
                if answers.contains(&Outcome::Stored) && answers.contains(&Outcome::RefusedCap) =>
            {
                emit("rollback")
            }
            Finish::Rollback => {}
            Finish::InvalidTail => emit("invalidTail"),
            Finish::Empty => emit("empty"),
            Finish::Oversize => emit("oversize"),
            Finish::DuplicateId => emit("repeatedId"),
        }
    }

    fn jobs(&self, t: &mut Trace) {
        if let Step::Page(Due::Enumerate(d)) = self.step
            && self.finish == Finish::Commit
        {
            let key = Due::Enumerate(*d);
            let mut position = self.before.jobs[&key].position.clone();
            let next = self
                .before
                .rows
                .values()
                .filter(|r| {
                    r.signer == *d && r.audience.as_bytes().as_slice() > position.cursor.as_slice()
                })
                .map(|r| r.audience)
                .min();
            if let Some(a) = next {
                position.cursor = a.as_bytes().to_vec();
                assert_eq!(self.after.jobs[&key].position, position);
                let child = &self.after.jobs[&Due::Inclusion(a, *d)].position;
                assert!(child.cursor.is_empty() && child.generation > self.before.generation);
            } else {
                assert!(!self.after.jobs.contains_key(&key));
                assert_eq!(self.before.generation, self.after.generation);
            }
        }
        if self.finish == Finish::Commit && self.before.head != self.after.head {
            let mut checked = BTreeSet::new();
            for (&id, r) in &self.before.rows {
                let (chat, signer) = (r.audience, r.signer);
                let key = Due::Recheck(chat, signer);
                if r.kind != Kind::Entry
                    || r.status == Status::Admitted
                    || r.damaged
                    || self.before.jobs.contains_key(&key)
                    || !self.after.allowed.contains(&chat)
                    || !self.after.listed.contains(&signer)
                    || !checked.insert(key)
                {
                    continue;
                }
                let event = if !self.before.listed.contains(&signer)
                    && self.before.allowed.contains(&chat)
                {
                    "signerRelisted"
                } else if self.before.listed.contains(&signer)
                    && !self.before.allowed.contains(&chat)
                    && !self.before.blind
                {
                    "accessRestored"
                } else {
                    continue;
                };
                let job = &self.after.jobs[&key];
                assert!(
                    job.position.cursor.is_empty()
                        && job.position.generation > self.before.generation
                );
                assert_eq!(self.after.rows[&id].status, r.status);
                t.observed("S", "job.recheck", "idle", event, "queued");
            }
        }
        let keys: BTreeSet<_> = self
            .before
            .jobs
            .keys()
            .chain(self.after.jobs.keys())
            .copied()
            .collect();
        for key in keys {
            let old = self.before.jobs.get(&key);
            let new = self.after.jobs.get(&key);
            let axis = match key {
                Due::Enumerate(..) => "job.enumerate",
                Due::Inclusion(..) => "job.inclusion",
                Due::Recount(..) => "job.recount",
                Due::Wraps(..) => "job.wraps",
                Due::Proof(_) => "job.proof",
                Due::Recheck(..) => "job.recheck",
                Due::Seals(..) => "job.seals",
            };
            let a = progress(old);
            let b = progress(new);
            let page = matches!(self.step,Step::Page(due) if *due==key);
            let reversed = match key {
                Due::Inclusion(_, d) => {
                    self.before.listed.contains(&d) != self.after.listed.contains(&d)
                }
                Due::Recount(a, d) | Due::Seals(a, d) => {
                    self.before.distrusted.contains(&(a, d))
                        != self.after.distrusted.contains(&(a, d))
                }
                _ => false,
            };
            let event = match (a, b) {
                ("queued", "queued") if matches!(self.step,Step::StalePage(k,p) if *k==key && old.unwrap().position.generation!=p.generation) => {
                    "staleCompletion"
                }
                ("partial", "queued")
                    if reversed
                        && old.unwrap().position.generation < new.unwrap().position.generation
                        && matches!(
                            self.step,
                            Step::Authority { roster: true, .. } | Step::Restage
                        ) =>
                {
                    "reverse"
                }
                ("idle", "queued") => "schedule",
                ("partial", "partial") if matches!(self.step, Step::Reopen) => "reopen",
                ("partial", "partial") if page && self.finish == Finish::Rollback => "rollback",
                ("queued", "partial") if page => "firstNonfinal",
                ("partial", "partial") if page => "nextNonfinal",
                ("queued", "idle") if page => "singlePage",
                ("partial", "idle") if page => "lastPage",
                _ => continue,
            };
            t.observed("S", axis, a, event, b);
        }
    }

    fn proofs(&self, t: &mut Trace) {
        for a in audiences() {
            let key = Due::Proof(a);
            let old = self.before.jobs.get(&key);
            let new = self.after.jobs.get(&key);
            let from = proof(old);
            let to = proof(new);
            let event = match self.step {
                Step::Reopen if old.is_some() => "reopen",
                Step::Complete(s, cut, _) if s.audience == a => {
                    if let Some(j) = old {
                        let best = j.next.or(j.proof).unwrap();
                        match (j.next.is_some(), cut.cmp(&best.cut)) {
                            (true, std::cmp::Ordering::Less) => "lowerPending",
                            (true, std::cmp::Ordering::Equal) => "equalPending",
                            (true, std::cmp::Ordering::Greater) => "higherPending",
                            (false, std::cmp::Ordering::Less) => "lowerCut",
                            (false, std::cmp::Ordering::Equal) => "equalCut",
                            (false, std::cmp::Ordering::Greater) => "greaterCut",
                        }
                    } else if new.is_none() {
                        "nothingToCredit"
                    } else {
                        "qualifying"
                    }
                }
                Step::Page(due) if *due == key && from != to => "finishActive",
                Step::Page(due)
                    if *due == key
                        && from == "active"
                        && old.unwrap().position.cursor < new.unwrap().position.cursor =>
                {
                    "nonfinalPage"
                }
                _ => continue,
            };
            t.observed("S", "proof", from, event, to);
        }
    }

    fn entries(&self, t: &mut Trace) {
        for (&id, old) in &self.before.rows {
            let Some(new) = self.after.rows.get(&id) else {
                let lost =
                    matches!(self.step, Step::Lose(_, lost, _) if lost.contains(&(id, true)));
                assert!(lost || matches!(old.kind, Kind::Attestation | Kind::Left));
                continue;
            };
            let listing_page = matches!(self.step,Step::Page(Due::Inclusion(a,d)) if (*a,*d)==(old.audience,old.signer));
            if old.sequence.is_some() && new.sequence.is_none() && listing_page {
                assert!(!self.after.listed.contains(&old.signer));
                t.observed(
                    "S",
                    "inclusion",
                    inclusion(Some(old)),
                    "unlist",
                    inclusion(Some(new)),
                );
                t.observed(
                    "S",
                    "index",
                    inclusion(Some(old)),
                    "unlistPage",
                    inclusion(Some(new)),
                );
            }
            if old.sequence.is_none() && new.sequence.is_some() && listing_page {
                assert!(self.after.listed.contains(&old.signer));
                assert!(!old.damaged && !new.damaged && new.origin.is_none());
                t.observed(
                    "S",
                    "inclusion",
                    inclusion(Some(old)),
                    "relistIntact",
                    inclusion(Some(new)),
                );
                t.observed(
                    "S",
                    "index",
                    inclusion(Some(old)),
                    "restorePage",
                    inclusion(Some(new)),
                );
            }
            if old.kind != Kind::Entry {
                if matches!(old.kind, Kind::Attestation | Kind::Left) && listing_page {
                    match (old.sequence, new.sequence) {
                        (Some(_), None) => {
                            t.observed("S", "membership", "intact", "unlist", "excluded")
                        }
                        (None, Some(_)) => {
                            t.observed("S", "membership", "excluded", "relist", "intact")
                        }
                        _ => {}
                    }
                }
                continue;
            }
            if old.status == Status::Admitted {
                assert_eq!(new.status, Status::Admitted);
                if !self.before.blind && self.after.blind {
                    t.same("candidate", "admitted", "becomesBlind");
                }
                let writer = (old.audience, old.signer);
                if !self.before.distrusted.contains(&writer)
                    && self.after.distrusted.contains(&writer)
                {
                    t.same("candidate", "admitted", "revoked");
                    if old.delivered {
                        assert!(new.delivered);
                        t.same("credit", "delivered", "revoke");
                    }
                }
            }
            match self.step {
                Step::StaleDamage(target) if *target == id && old.sequence.is_some() => {
                    t.observed(
                        "S",
                        "inclusion",
                        inclusion(Some(old)),
                        "staleReport",
                        inclusion(Some(new)),
                    );
                }
                Step::Reopen => {
                    t.observed(
                        "S",
                        "candidate",
                        candidate(Some(old)),
                        "reopen",
                        candidate(Some(new)),
                    );
                    if old.delivered && self.before.visible.contains_key(&id) {
                        t.observed("S", "primary", credit(old), "reopen", credit(new));
                    }
                }
                Step::Damage(target) if *target == id => {
                    t.observed(
                        "S",
                        "inclusion",
                        inclusion(Some(old)),
                        "damage",
                        inclusion(Some(new)),
                    );
                    if old.delivered {
                        t.observed("S", "credit", credit(old), "damage", credit(new));
                    }
                }
                Step::Credit(s, targets)
                    if s.audience == old.audience
                        && !targets.contains(&id)
                        && old.signer == seed_dev(1)
                        && !old.delivered
                        && targets.iter().any(|k| {
                            !self.before.rows[k].delivered && self.after.rows[k].delivered
                        }) =>
                {
                    assert_eq!(old, new);
                    t.observed("S", "credit", credit(old), "unrelatedAck", credit(new));
                }
                Step::Credit(_, targets)
                    if targets.contains(&id) && (old.delivered || new.delivered) =>
                {
                    t.observed(
                        "S",
                        "credit",
                        credit(old),
                        if old.delivered { "repeat" } else { "storedAck" },
                        credit(new),
                    );
                    if self.before.visible.contains_key(&id) {
                        let event = if old.delivered {
                            "duplicate"
                        } else {
                            "visibleOwn"
                        };
                        t.observed("S", "primary", credit(old), event, credit(new));
                    }
                }
                Step::Page(Due::Proof(_)) if !old.delivered && new.delivered => {
                    t.observed("S", "credit", credit(old), "coveredPage", credit(new));
                }
                Step::Page(Due::Recheck(..)) if old.status != new.status => {
                    if old.sequence.is_some() {
                        t.observed(
                            "S",
                            "inclusion",
                            inclusion(Some(old)),
                            "statusOnly",
                            inclusion(Some(new)),
                        );
                    }
                    let event = match (old.status, new.status) {
                        (Status::Key, Status::Admitted) => Some("keyInstalled"),
                        (Status::Key, Status::Blind) => Some("becomesBlind"),
                        (Status::Blind, Status::Key) => Some("becomesReaderWithoutKey"),
                        (Status::Blind, Status::Admitted) => Some("becomesReaderWithKey"),
                        (Status::HeldSeal, Status::Admitted)
                            if self.after.coverage.contains_key(&id)
                                && self.after.distrusted.contains(&(new.audience, new.signer)) =>
                        {
                            Some("coveredWithKey")
                        }
                        (Status::HeldSeal, Status::Key)
                            if self.after.coverage.contains_key(&id)
                                && self.after.distrusted.contains(&(new.audience, new.signer)) =>
                        {
                            Some("coveredWithoutKey")
                        }
                        (Status::HeldSeal, Status::Blind)
                            if self.after.coverage.contains_key(&id)
                                && self.after.distrusted.contains(&(new.audience, new.signer)) =>
                        {
                            Some("coveredAtBlind")
                        }
                        _ => None,
                    };
                    if let Some(event) = event {
                        t.observed(
                            "S",
                            "candidate",
                            candidate(Some(old)),
                            event,
                            candidate(Some(new)),
                        );
                    }
                    if old.charge > 0 && new.charge == 0 {
                        t.observed("S", "charge", "charged", "promotion", "none");
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) fn record(
    t: &mut Trace,
    before: &Observed,
    after: &Observed,
    step: &Step,
    finish: Finish,
    stale: Option<(bool, bool)>,
    outcomes: &[Outcome],
) {
    let change = Change {
        before,
        after,
        step,
        finish,
    };
    match step {
        Step::Batch(_, posts, _) => change.batch(t, posts, outcomes),
        Step::Credit(_, ids) => {
            let mut already = false;
            let mut foreign = false;
            let mut fresh = 0;
            let mut changed = 0;
            for id in ids {
                let old = &before.rows[id];
                let new = &after.rows[id];
                already |= old.delivered;
                foreign |= old.signer != seed_dev(1);
                fresh += usize::from(old.signer == seed_dev(1) && !old.delivered);
                changed += usize::from(!old.delivered && new.delivered);
            }
            let end = if changed > 0 { "committed" } else { "pending" };
            let mut emit = |event| t.observed("S", "creditBatch", "pending", event, end);
            match finish {
                Finish::Commit if changed > 0 => {
                    assert_eq!(changed, fresh);
                    emit(match ids.len() {
                        1 => "singleton",
                        2..=255 => "several",
                        256 => "maximum",
                        _ => unreachable!(),
                    });
                    if already && foreign {
                        emit("mixed");
                    }
                }
                Finish::Empty => emit("empty"),
                Finish::Oversize => emit("oversize"),
                Finish::DuplicateId => emit("repeatedId"),
                Finish::Rollback if fresh >= 2 => emit("rollback"),
                Finish::Commit | Finish::Rollback => {}
                Finish::InvalidTail => unreachable!(),
            }
        }
        Step::Command(req) => {
            let from = command(before, req);
            let event = if finish == Finish::Rollback {
                "rollback"
            } else if from == "fresh" {
                "commit"
            } else if req.changed {
                "changedRequest"
            } else if before.allowed.contains(&req.a) {
                "replay"
            } else {
                "closedAccessReplay"
            };
            t.observed("S", "command", from, event, command(after, req));
        }
        Step::Reopen if !before.snapshot.sent.is_empty() => t.same("command", "saved", "reopen"),
        Step::Stale => {
            let event = match stale.unwrap() {
                (true, true) => "changedBoth",
                (true, false) => "trustChanged",
                (false, true) => "keyBookChanged",
                (false, false) => return,
            };
            t.same("authority", "stale", event);
        }
        Step::Restage => t.observed("S", "authority", "stale", "restageAndCommit", "current"),
        Step::Authority { .. } => {
            let event = match (before.head != after.head, before.book != after.book) {
                (true, true) => "combined",
                (true, false) => "commitTrust",
                (false, true) => "commitKeys",
                (false, false) if finish == Finish::Rollback => "rollback",
                _ => return,
            };
            t.same("authority", "current", event);
        }
        _ => {}
    }
    change.jobs(t);
    change.membership(t);
    if finish == Finish::Commit {
        change.proofs(t);
        change.entries(t);
        change.payloads(t);
    }
}
