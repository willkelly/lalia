//! History-dependent observations. Only the endpoints of a commit are
//! visible, so a transaction touching one slot twice cannot establish the
//! order of contests within it.
use super::*;
use lalia_core::sync::Kind;
use observation::Fact;

type Slot = (AudienceId, DeviceId, EventId);
type WaitKey = (AudienceId, DeviceId, DeviceId);

#[derive(Default)]
pub(super) struct Edges {
    // The current id alone cannot distinguish first admission from
    // replacement or exact repair. Remember the last observed change.
    winners: BTreeMap<Slot, (EntryHash, &'static str)>,
    withdrawn: BTreeMap<EntryHash, (i64, Option<Session>)>,
    // A later proof with the same cut must not inherit a withdrawal.
    removed: BTreeMap<(AudienceId, i64), BTreeSet<EntryHash>>,
    // Intact records that this device listed again itself after their last
    // return from a peer. Only that makes their origin local.
    relisted: BTreeSet<EntryHash>,
}

fn projections(s: &Observed) -> BTreeMap<Slot, EntryHash> {
    let mut out = BTreeMap::new();
    for entry in &s.snapshot.entries {
        if let SnapshotVersion::Entry { entry_hash, .. } = entry.version {
            let row = &s.rows[&entry_hash];
            let (signer, event) = row.slot.unwrap();
            assert_eq!(entry.chat, row.audience.as_bytes());
            assert_eq!(entry.device, signer.as_bytes());
            assert_eq!(entry.event, event.as_bytes());
            assert!(
                out.insert((row.audience, signer, event), entry_hash)
                    .is_none()
            );
        }
    }
    out
}

fn by_slot(s: &Observed, id: EntryHash) -> Option<Slot> {
    let r = s.rows.get(&id)?;
    let (d, e) = r.slot?;
    Some((r.audience, d, e))
}

fn changed_candidates(
    before: &Observed,
    after: &Observed,
    step: &Step,
) -> BTreeMap<Slot, Vec<EntryHash>> {
    let mut inputs = BTreeMap::<Slot, Vec<EntryHash>>::new();
    match step {
        Step::Batch(_, posts, _) => {
            for p in posts {
                inputs
                    .entry((p.input.chat, p.input.device, p.input.event_id))
                    .or_default()
                    .push(p.id());
            }
        }
        Step::Damage(id) => {
            if let Some(slot) = by_slot(before, *id) {
                inputs.insert(slot, vec![*id]);
            }
        }
        Step::Command(_) | Step::Page(Due::Recheck(..)) => {
            for (&id, r) in &after.rows {
                if r.status == Status::Admitted
                    && !before
                        .rows
                        .get(&id)
                        .is_some_and(|old| old.status == r.status)
                {
                    inputs
                        .entry(by_slot(after, id).unwrap())
                        .or_default()
                        .push(id);
                }
            }
        }
        _ => {}
    }
    inputs
}

fn contest(
    before: &Observed,
    after: &Observed,
    old: EntryHash,
    id: EntryHash,
    state: &str,
) -> Option<&'static str> {
    let prior = &before.rows[&old];
    let input = after.rows.get(&id)?;
    let repeat = before.rows.get(&id);
    if old == id {
        return match state {
            "damaged" if !input.damaged => Some("repairCurrent"),
            "repaired" if !input.damaged => Some("duplicate"),
            _ => None,
        };
    }
    if let Some(r) = repeat
        && r.status == Status::Admitted
    {
        return (state == "damaged" && r.damaged && !input.damaged).then_some("repairLoser");
    }
    let a = input.author_seq.unwrap();
    let b = prior.author_seq.unwrap();
    if input.status != Status::Admitted {
        return (repeat.is_none()
            && matches!(state, "first" | "changed")
            && input.status == Status::HeldSeal
            && (a > b || a == b && id < old))
            .then_some("heldBetter");
    }
    match state {
        "damaged" if a > b => Some("higherAdmitted"),
        "damaged" if a < b => Some("lowerAdmitted"),
        "first" | "changed" | "repaired" if a > b => Some("higherSeq"),
        "first" | "changed" if a < b => Some("lowerSeq"),
        "first" | "changed" if id < old => Some("lowerIdAtTie"),
        "first" | "changed" => Some("higherIdAtTie"),
        _ => None,
    }
}

impl Edges {
    pub(super) fn record(
        &mut self,
        t: &mut Trace,
        before: &Observed,
        after: &Observed,
        step: &Step,
        outcomes: &[Outcome],
        wake: &BTreeSet<AudienceId>,
    ) {
        let prior = projections(before);
        let current = projections(after);
        let inputs = changed_candidates(before, after, step);
        for (&slot, &new) in &current {
            let previous = prior.get(&slot).copied();
            let old = self.winners.get(&slot).copied();
            assert_eq!(old.map(|v| v.0), previous);
            let state = old.map_or("empty", |v| v.1);
            let one = match inputs.get(&slot).map(Vec::as_slice) {
                Some([id]) => Some(*id),
                _ => None,
            };
            let now = if after.rows[&new].damaged {
                "damaged"
            } else if previous.is_none() {
                if one == Some(new) { "first" } else { "unknown" }
            } else if previous != Some(new) {
                "changed"
            } else if state == "damaged" {
                "repaired"
            } else {
                state
            };
            self.winners.insert(slot, (new, now));
            let Some(id) = one else { continue };
            if matches!(step, Step::Batch(_, posts, _) if posts.len() == 1)
                && previous == Some(new)
                && id != new
            {
                // Even a higher held version or a repaired loser may
                // change its own storage, but cannot refold the winner.
                assert_eq!(before.snapshot.next_nr, after.snapshot.next_nr);
                assert_eq!(before.snapshot.entries, after.snapshot.entries);
                assert_eq!(before.snapshot.items, after.snapshot.items);
                assert_eq!(before.visible, after.visible);
                assert!(wake.is_empty());
            }
            let event = match (step, previous) {
                (Step::Damage(_), Some(old))
                    if id == old && matches!(state, "first" | "changed" | "repaired") =>
                {
                    Some("damage")
                }
                (Step::Damage(_), _) => None,
                (_, None) if id == new => Some("admit"),
                (_, Some(old)) => contest(before, after, old, id, state),
                _ => None,
            };
            if let Some(event) = event {
                t.observed("S", "winner", state, event, now);
            }
            if let Some(old) = previous
                && old != new
            {
                let r = &before.rows[&old];
                let kept = &after.rows[&old];
                assert_eq!(kept.status, Status::Admitted);
                assert_eq!(kept.delivered, r.delivered);
                t.same("candidate", "admitted", "losesContest");
                if r.delivered {
                    t.same("credit", "delivered", "replaceWinner");
                }
            }
        }
        assert_eq!(self.winners.len(), current.len());
        self.proof_page(t, before, after, step);
        self.origins(t, before, after, step);
        waits(t, before, after, step, outcomes);
        charges(t, before, after, step);
    }

    fn proof_page(&mut self, t: &mut Trace, before: &Observed, after: &Observed, step: &Step) {
        let (a, id) = match step {
            Step::Damage(id) => (before.rows[id].audience, Some(*id)),
            Step::Page(Due::Proof(a)) => (*a, None),
            _ => return,
        };
        let due = Due::Proof(a);
        let Some(job) = before.jobs.get(&due) else {
            return;
        };
        let key = (a, job.position.generation);
        let cut = job.proof.unwrap().cut;
        if let Some(id) = id {
            let r = &before.rows[&id];
            if r.kind == Kind::Entry
                && r.signer == seed_dev(1)
                && !r.delivered
                && r.sequence.is_some_and(|seq| seq <= cut)
            {
                let next = &after.rows[&id];
                assert!(next.damaged && next.sequence.is_none() && !next.delivered);
                assert_eq!(after.jobs[&due], *job);
                self.removed.entry(key).or_default().insert(id);
            }
            return;
        }
        let Some(ids) = self.removed.remove(&key) else {
            return;
        };
        // Small histories fit in one page. Demand a positive witness in
        // the same pass so an implementation skipping the page can't pass.
        assert!(
            after
                .jobs
                .get(&due)
                .is_none_or(|j| j.position.generation != key.1)
        );
        let neighbor = before.rows.iter().any(|(id, r)| {
            r.audience == a
                && r.signer == seed_dev(1)
                && r.kind == Kind::Entry
                && !r.delivered
                && r.sequence.is_some_and(|seq| seq <= cut)
                && after.rows[id].delivered
        });
        for id in ids {
            let old = &before.rows[&id];
            // An intervening Ack can settle this id independently.
            if old.delivered {
                continue;
            }
            assert_eq!(old, &after.rows[&id]);
            if !neighbor {
                continue;
            }
            let event = if old.damaged {
                assert!(old.sequence.is_none());
                "removedBeforePage"
            } else if old.sequence.is_none() {
                assert!(self.withdrawn.contains_key(&id));
                "withdrawnAgain"
            } else if self.relisted.contains(&id) {
                assert!(old.sequence.unwrap() > cut && old.origin.is_none());
                "listedAgain"
            } else {
                assert!(old.sequence.unwrap() > cut && old.origin.is_some());
                "repairedBeyondCut"
            };
            t.same("credit", "unconfirmed", event);
        }
    }

    fn origins(&mut self, t: &mut Trace, before: &Observed, after: &Observed, step: &Step) {
        for (&id, row) in &after.rows {
            let old = before.rows.get(&id);
            if let Some(r) = old
                && let Some(seq) = r.sequence
                && row.sequence.is_none()
            {
                self.withdrawn.insert(id, (seq, r.origin));
            }
            // No peer is offered an own message without a sequence. So the
            // job that lists it is saved, and ends only with it listed.
            if row.kind == Kind::Entry
                && row.signer == seed_dev(1)
                && !row.damaged
                && row.sequence.is_none()
            {
                let due = Due::Inclusion(row.audience, row.signer);
                assert!(
                    after.jobs.contains_key(&due),
                    "an own message stays unlisted"
                );
            }
            let Some(seq) = row.sequence else { continue };
            if old.is_none_or(|r| r.sequence != row.sequence) {
                let intact = old.is_some_and(|r| !r.damaged);
                let listed = match step {
                    Step::Page(Due::Inclusion(a, d)) => (*a, *d) == (row.audience, row.signer),
                    // The job of the first report can run in the same step.
                    Step::Lose(_, ids, early) => *early && ids.contains(&(id, false)),
                    _ => false,
                };
                if intact && listed {
                    self.relisted.insert(id);
                } else {
                    self.relisted.remove(&id);
                }
            }
            let origin = if row.origin.is_some() {
                "peer"
            } else {
                "local"
            };
            // A rotating command also stores local wraps. Count its entry once.
            if old.is_none()
                && row.origin.is_none()
                && row.kind == Kind::Entry
                && matches!(step, Step::Command(_))
            {
                t.observed("S", "inclusion", "absent", "local", "included");
            }
            if matches!(step, Step::Reopen) {
                assert_eq!(old, Some(row));
                t.same("origin", origin, "reopen");
            }
            if let Some((last, original)) = self.withdrawn.remove(&id) {
                assert!(seq > last);
                match (step, original, row.origin) {
                    (Step::Batch(s, _, _), None, Some(peer))
                        if peer == *s && old.unwrap().damaged =>
                    {
                        t.observed("S", "origin", "local", "repairFromPeer", origin);
                    }
                    (Step::Page(Due::Inclusion(a, d)), Some(_), None)
                        if (*a, *d) == (row.audience, row.signer) =>
                    {
                        t.observed("S", "origin", "peer", "relist", origin);
                    }
                    _ => {}
                }
            }
        }
        self.withdrawn.retain(|id, _| after.rows.contains_key(id));
    }
}

// Restrict negative observations to a singleton Ack.
// The turn also checks the exact wake set and the chat token delta.
pub(super) fn primary(t: &mut Trace, before: &Observed, after: &Observed, step: &Step) {
    let Step::Credit(s, ids) = step else { return };
    let [id] = ids.as_slice() else { return };
    let old = &before.rows[id];
    if old.delivered
        || old.damaged
        || old.status != Status::Admitted
        || !before.writers.contains(&(s.audience, s.peer))
    {
        return;
    }
    let slot = by_slot(before, *id).unwrap();
    assert_eq!(slot.0, s.audience);
    let winner = projections(before)[&slot];
    let event = if slot.1 != seed_dev(1) && winner == *id && before.visible.get(id) == Some(&false)
    {
        assert_eq!(old, &after.rows[id]);
        "otherAuthor"
    } else if slot.1 == seed_dev(1) && after.rows[id].delivered {
        if winner != *id && before.visible.get(&winner) == Some(&false) {
            assert_eq!(before.rows[&winner], after.rows[&winner]);
            "nonwinner"
        } else if winner == *id
            && before.blind
            && !before.allowed.contains(&slot.0)
            && before.snapshot.entries.iter().any(|e| {
                matches!(e.version,
                SnapshotVersion::Entry { entry_hash, .. } if entry_hash == winner)
                    && !e.item.is_empty()
            })
        {
            // A real projected primary behind a denied window, not a
            // notice or a key wait which has never had a primary.
            assert!(!before.visible.contains_key(id));
            "hiddenOwn"
        } else {
            return;
        }
    } else {
        return;
    };
    assert_eq!(before.snapshot, after.snapshot);
    assert_eq!(before.visible, after.visible);
    t.same("primary", "unconfirmed", event);
}

// The complete ordered list and record origins have been checked by
// observe. Seek from the preceding live sequence, not from sequence - 1:
// deletions may have left a gap. Read the same id again after the seek.
pub(super) fn seek(t: &mut Trace, store: &CoreStore, seen: &Observed) {
    let db = store.sync().unwrap();
    for a in audiences() {
        let mut live: Vec<_> = seen
            .rows
            .iter()
            .filter(|(_, r)| r.audience == a)
            .filter_map(|(&id, r)| Some((r.sequence?, id, r)))
            .collect();
        live.sort_by_key(|v| v.0);
        for adjacent in live.windows(2) {
            let cursor = adjacent[0].0;
            let (sequence, id, r) = adjacent[1];
            let page = db.inclusions(a, cursor, 1).unwrap();
            assert_eq!(page.len(), 1);
            let found = page[0];
            assert_eq!(
                (found.sequence, found.key.id(), found.origin),
                (sequence, id, r.origin)
            );
            let again = db.record(a, id).unwrap().unwrap();
            assert_eq!((again.sequence, again.origin), (Some(sequence), r.origin));
            t.same(
                "origin",
                if found.origin.is_some() {
                    "peer"
                } else {
                    "local"
                },
                "seekExclusive",
            );
        }
    }
}

fn refused(step: &Step, outcomes: &[Outcome]) -> BTreeSet<WaitKey> {
    let (session, signers): (_, Vec<_>) = match step {
        Step::Batch(s, ps, _) => (s, ps.iter().map(|p| p.input.device).collect()),
        Step::Controls(s, cs) => (s, cs.iter().map(|c| c.env.signer).collect()),
        _ => return BTreeSet::new(),
    };
    assert_eq!(signers.len(), outcomes.len());
    signers
        .into_iter()
        .zip(outcomes)
        .filter_map(|(d, &answer)| {
            (answer == Outcome::RefusedCap).then_some((session.audience, d, session.peer))
        })
        .collect()
}

fn waits(t: &mut Trace, before: &Observed, after: &Observed, step: &Step, outcomes: &[Outcome]) {
    let refusals = refused(step, outcomes);
    for k in &refusals {
        let w = after.waiting[k];
        assert!(w.observed > before.generation);
        let from = if before.waiting.contains_key(k) {
            "waiting"
        } else {
            "clear"
        };
        t.observed("S", "wait", from, "refused", "waiting");
    }
    for (&k, w) in &before.waiting {
        let (a, d, peer) = k;
        assert!(before.full_pairs.contains(&(a, peer)));
        if !after.full_pairs.contains(&(a, peer)) {
            assert!(matches!(
                step,
                Step::Authority { roster: true, .. } | Step::Restage | Step::Dm(_)
            ));
            assert!(!after.waiting.contains_key(&k));
            t.observed("S", "wait", "waiting", "scopeLost", "clear");
            continue;
        }
        if let Step::Complete(s, _, Some(n)) = step
            && (s.audience, s.peer) == (a, peer)
            && w.observed <= *n
            && w.restart.is_none_or(|v| v <= *n)
        {
            assert!(!after.waiting.contains_key(&k));
            t.observed("S", "wait", "waiting", "coveredCleanFull", "clear");
            continue;
        }
        let next = after.waiting[&k];
        if !refusals.contains(&k) {
            assert_eq!(w.observed, next.observed);
        }
        match step {
            Step::Reopen => {
                assert_eq!(*w, next);
                t.same("wait", "waiting", "reopen");
                if w.restart.is_some() {
                    t.same("latch", "due", "reopen");
                }
            }
            Step::Complete(s, _, clean) if s.audience == a => {
                assert_eq!(*w, next);
                if s.peer == peer && clean.is_none() {
                    t.same("wait", "waiting", "incompleteDone");
                } else if s.peer != peer
                    && clean.is_some_and(|n| n >= w.observed && w.restart.is_none_or(|v| v <= n))
                {
                    t.same("wait", "waiting", "otherPeerClean");
                }
            }
            Step::Restart(chat, p) if (*chat, *p) == (a, peer) && w.restart.is_some() => {
                assert_eq!(next.restart, None);
                t.observed("S", "latch", "due", "schedule", "clear");
            }
            _ if next.restart != w.restart => {
                assert!(next.restart.is_some_and(|n| n > before.generation));
                if w.restart.is_some() {
                    t.same("latch", "due", "coalesce");
                } else if matches!(step, Step::Page(Due::Recount(chat, signer)) if (*chat,*signer)==(a,d))
                    && !after.jobs.contains_key(&Due::Recount(a, d))
                {
                    t.observed("S", "latch", "clear", "recountFinished", "due");
                } else if before.rows.iter().any(|(id, r)| {
                    (r.audience, r.signer) == (a, d)
                        && r.charge > 0
                        && after.rows.get(id).is_some_and(|n| n.charge < r.charge)
                }) {
                    t.observed("S", "latch", "clear", "roomFreed", "due");
                } else if matches!(step, Step::Controls(..) | Step::Page(Due::Seals(..)))
                    && after.coverage.iter().any(|(id, sources)| {
                        after
                            .rows
                            .get(id)
                            .is_some_and(|r| (r.audience, r.signer) == (a, d))
                            && sources.iter().any(|source| {
                                !before
                                    .coverage
                                    .get(id)
                                    .is_some_and(|old| old.contains(source))
                            })
                    })
                {
                    t.observed("S", "latch", "clear", "coveringEvidence", "due");
                }
            }
            _ => {}
        }
    }
}

fn charges(t: &mut Trace, before: &Observed, after: &Observed, step: &Step) {
    let inputs: BTreeMap<_, _> = match step {
        Step::Batch(_, posts, _) => posts
            .iter()
            .map(|p| (p.id(), p.envelope.as_bytes().len()))
            .collect(),
        _ => BTreeMap::new(),
    };
    let state = |r: &Fact| if r.charge > 0 { "charged" } else { "none" };
    for (&id, r) in &after.rows {
        let Some(old) = before.rows.get(&id) else {
            let event = match (r.kind, r.charge > 0) {
                (Kind::Entry, true) => "newHeld",
                (Kind::Wrap, true) => "newNonwriterWrap",
                (Kind::Seal, true) => "newNonwriterSeal",
                (Kind::Wrap, false) => "newExemptWrap",
                (Kind::Seal, false) => "newExemptSeal",
                (Kind::Left | Kind::Attestation, false) => "newMembership",
                _ => continue,
            };
            t.observed("S", "charge", "none", event, state(r));
            continue;
        };
        if matches!(step, Step::Reopen) && old.charge > 0 {
            assert_eq!(old.charge, r.charge);
            t.same("charge", "charged", "reopen");
        }
        if let Some(len) = inputs.get(&id) {
            if old.damaged && old.delivered && !r.damaged {
                assert!(r.delivered);
                t.same("credit", "delivered", "repair");
            }
            if old.charge > 0 && !old.damaged {
                assert_eq!(old, r);
                t.same(
                    "charge",
                    "charged",
                    match len.cmp(&old.raw_len) {
                        std::cmp::Ordering::Greater => "longerOuter",
                        std::cmp::Ordering::Less => "shorterOuter",
                        std::cmp::Ordering::Equal => "duplicate",
                    },
                );
            }
        }
        if r.charge == old.charge {
            continue;
        }
        let event = match step {
            Step::Page(Due::Recount(a, d)) if (*a, *d) == (r.audience, r.signer) => {
                match (
                    r.kind,
                    after.full.contains(a),
                    !after.distrusted.contains(&(*a, *d)),
                ) {
                    (Kind::Wrap, false, false) => "writerLostWithoutAccessWrap",
                    (Kind::Seal, false, false) => "writerLostWithoutAccessSeal",
                    (Kind::Wrap, false, true) => "writerRestoredWithoutAccessWrap",
                    (Kind::Seal, false, true) => "writerRestoredWithoutAccessSeal",
                    (Kind::Wrap, true, false) => "writerRevokedWrap",
                    (Kind::Seal, true, false) => "writerRevokedSeal",
                    (Kind::Wrap | Kind::Seal, true, true) => "writerGrant",
                    _ => continue,
                }
            }
            _ => continue,
        };
        t.observed("S", "charge", state(old), event, state(r));
    }
}
