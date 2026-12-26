//! Attribute a crossing only after both snapshots and the transaction
//! result agree with the model. Inputs carry no coverage annotations.
use super::*;
use history::{Finish, Seen};

type Label = &'static str;
fn bit(value: bool, yes: Label, no: Label) -> Label {
    if value { yes } else { no }
}
fn job(p: Option<&Position>) -> Label {
    match p {
        None => "idle",
        Some(p) if p.cursor.is_empty() => "queued",
        Some(_) => "partial",
    }
}
fn cursor(p: &Position) -> Label {
    if p.cursor.is_empty() {
        "start"
    } else {
        bit(p.partial_share().unwrap().is_some(), "inside", "passed")
    }
}
fn reader(s: &Seen, r: Room, d: u8) -> Label {
    if !s.reads(r, d) {
        "outside"
    } else if s.pure[&r].eligible.contains(&id(d)) {
        "eligible"
    } else {
        bit(s.pure[&r].waiting.contains(&id(d)), "waiting", "silent")
    }
}
fn click(s: &Seen, r: Room, d: u8) -> Label {
    if !s.writes(r) || !s.reads(r, d) {
        "denied"
    } else if s.saved(r, d) {
        "saved"
    } else {
        bit(s.stored[&r].eligible.contains(&id(d)), "reached", "waiting")
    }
}
fn edge(s: &Seen, r: Room, e: u8, d: u8) -> bool {
    s.reaches.iter().any(|(&(a, (to, _, _)), ids)| {
        r == a && to == id(d) && ids.iter().any(|i| s.signers[i] == id(e))
    })
}
struct Pair<'a> {
    input: &'a Input,
    finish: Finish,
    m: &'a Model,
    n: &'a Model,
    b: &'a Seen,
    a: &'a Seen,
}
impl Pair<'_> {
    fn spent(&self, t: &mut Trace, d: u8) {
        let Self { b, a, m, n, .. } = *self;
        let was = b.spent(d);
        let now = a.spent(d);
        let event = match (self.input, self.finish, was, now) {
            (Roster(h), Finish::Rollback, false, false) if m.head.active(d) && !h.active(d) => {
                "rollback"
            }
            (Roster(h), Finish::Stale, false, false) if m.head.active(d) && !h.active(d) => {
                "staleStage"
            }
            (Roster(h), Finish::Apply, false, false)
                if m.head.active(d) && !h.active(d) && h.version < m.head.version =>
            {
                "olderHead"
            }
            (Roster(h), Finish::Apply, false, false)
                if h.version == m.head.version
                    && m.head.active(d)
                    && m.hash == Some(*blake3::hash(&h.signed().payload).as_bytes()) =>
            {
                "duplicateHead"
            }
            (Roster(_), Finish::Apply, false, false)
                if d <= FIDO && m.hash.is_none() && !n.head.listed(d) =>
            {
                "neverListed"
            }
            (Roster(_), Finish::Apply, false, true)
                if m.hash.is_none() && n.head.listed(d) && !n.head.active(d) =>
            {
                "firstHeadInactive"
            }
            (Roster(_), Finish::Apply, false, true) if m.head.active(d) && !n.head.active(d) => {
                bit(n.head.listed(d), "listedToInactive", "listedToAbsent")
            }
            (Roster(_), Finish::Apply, true, true)
                if m.hash != n.hash && !m.head.active(d) && n.head.active(d) =>
            {
                bit(m.head.listed(d), "reactivate", "relist")
            }
            (Roster(_), Finish::Apply, true, true)
                if m.hash != n.hash
                    && !m.head.active(d)
                    && !n.head.active(d)
                    && m.head.listed(d) == n.head.listed(d) =>
            {
                bit(n.head.listed(d), "inactiveAgain", "absentAgain")
            }
            (Depart(_), Finish::Apply, false, false) if b.reads(Group, d) && !a.reads(Group, d) => {
                "dmDeparture"
            }
            (Click(r, x), Finish::Apply, true, true)
                if *x == d && !b.saved(*r, d) && a.saved(*r, d) =>
            {
                "clickHere"
            }
            (Reopen, _, true, true) => "reopen",
            _ => return,
        };
        t.observed(
            "S",
            "share.spent",
            bit(was, "spent", "clear"),
            event,
            bit(now, "spent", "clear"),
        );
    }
    fn facts(&self, t: &mut Trace, r: Room, d: u8) {
        let Self { b, a, m, n, .. } = *self;
        let (old, new) = (b.saved(r, d), a.saved(r, d));
        let seeds = m.seeds.contains(&(r, d));
        let siblings = || {
            DEVICES
                .into_iter()
                .filter(move |&s| s != d && n.head.kind(s).member() == n.head.kind(d).member())
        };
        let event = match (self.input, self.finish, old, new) {
            (Join(room, _), Finish::Rollback, false, false)
                if r == *room
                    && !m.established(r)
                    && m.head.is_first(d)
                    && !b.spent(d)
                    && m.head
                        .kind(d)
                        .member()
                        .is_some_and(|p| r.body().persons().contains(&seed_member(p))) =>
            {
                Some("establishRollback")
            }
            (Join(room, _), Finish::Apply, false, true)
                if *room == r && !m.established(r) && n.seeds.contains(&(r, d)) =>
            {
                Some("establishSole")
            }
            (Join(room, _), Finish::Apply, false, false)
                if *room == r && a.reads(r, d) && matches!(n.head.kind(d), Member(_)) =>
            {
                if m.established(r) {
                    (n.head.is_first(d) && !a.spent(d)).then_some(bit(
                        m.dormant.contains(&r),
                        "bodyReturns",
                        "lateSole",
                    ))
                } else if n.head.is_first(d) && a.spent(d) {
                    Some("spentSole")
                } else if siblings().any(|s| !n.head.active(s)) {
                    Some("revokedSibling")
                } else if siblings().filter(|&s| n.head.approver(s).is_none()).count() == 1 {
                    Some("twoInitial")
                } else {
                    None
                }
            }
            (Roster(_), Finish::Apply, false, false)
                if r == Personal && !b.reads(r, d) && a.reads(r, d) && n.head.is_first(d) =>
            {
                Some("personal")
            }
            (Join(room, _), Finish::Apply, true, true) if r == *room && seeds => {
                Some("repeatIntroduce")
            }
            (Roster(_), Finish::Apply, true, true)
                if seeds
                    && n.head.kind(d).member().is_some()
                    && siblings().any(|s| !m.head.listed(s)) =>
            {
                Some("additionalSibling")
            }
            (Reopen, _, true, true) => Some("reopen"),
            (Roster(_), Finish::Apply, true, false) if !n.head.active(d) => {
                Some(bit(n.head.listed(d), "inactive", "dropped"))
            }
            (Roster(h), Finish::Rollback, true, true) if !seeds && !h.active(d) => {
                Some("headRollback")
            }
            (Roster(_), Finish::Apply, true, true)
                if !seeds
                    && DEVICES
                        .into_iter()
                        .any(|s| s != d && m.head.listed(s) && !n.head.listed(s)) =>
            {
                Some("unrelatedDrop")
            }
            (Click(room, x), Finish::Apply, false, true)
                if *room == r && *x == d && b.spent(d) && m.clicked_before.contains(&(r, d)) =>
            {
                Some("reclick")
            }
            _ => None,
        };
        if let Some(e) = event {
            let axis = if seeds || (!old && e != "reclick") {
                "share.seed"
            } else {
                "share.localFact"
            };
            t.observed(
                "S",
                axis,
                bit(old, "saved", "absent"),
                e,
                bit(new, "saved", "absent"),
            );
        }
        if matches!(self.input, Roster(_))
            && self.finish == Finish::Apply
            && m.clicked_before.contains(&(r, d))
            && !old
            && !new
            && b.spent(d)
            && !m.head.active(d)
            && n.head.active(d)
            && a.reads(r, d)
            && a.writes(r)
            && a.stored[&r].waiting.contains(&id(d))
        {
            if n.head
                .approver(d)
                .is_some_and(|e| !a.spent(e) && a.stored[&r].eligible.contains(&id(e)))
            {
                t.same("share.localFact", "absent", "returnWithApproval");
            }
            if n.effective(r).any(|(i, w)| {
                w.to == d
                    && m.saved.contains_key(&(r, i))
                    && a.stored[&r].eligible.contains(&id(w.by))
            }) {
                t.same("share.localFact", "absent", "returnWithOldWrap");
            }
        }
        let prior = click(b, r, d);
        let after = click(a, r, d);
        let event = match (self.input, self.finish, prior, after) {
            (Reopen, _, "saved", "saved") if !seeds => "reopen",
            (Click(room, x), finish, _, _) if r == *room && d == *x => match (prior, after, finish)
            {
                ("waiting", "waiting", Finish::Rollback) => "rollback",
                ("waiting", "saved", _) if b.spent(d) => "confirmAfterReturn",
                ("waiting", "saved", _) if !b.book.keys.iter().any(|k| k.audience_id == r.a()) => {
                    "confirmWithoutKeys"
                }
                ("waiting", "saved", _) | ("reached", "reached", _) => "confirm",
                ("saved", "saved", _) if !seeds => "repeat",
                ("denied", "denied", _) if b.writes(r) && b.spent(d) && !b.reads(r, d) => {
                    "readerLost"
                }
                ("denied", "denied", _) if !b.writes(r) && b.reads(r, d) && b.spent(W) => {
                    bit(old && !seeds, "repeatAfterWriterLoss", "writerLost")
                }
                _ => return,
            },
            _ => return,
        };
        t.observed("S", "share.click", prior, event, after);
    }
    fn reader(&self, t: &mut Trace, r: Room, d: u8) {
        let Self { b, a, m, n, .. } = *self;
        let (old, new) = (reader(b, r, d), reader(a, r, d));
        let event = match (old, new) {
            ("eligible" | "waiting", "outside") => Some("losesRead"),
            ("waiting", "silent") if b.writes(r) && !a.writes(r) => Some("localWriteLost"),
            ("silent", "waiting") if !b.writes(r) && a.writes(r) => Some("localWriteRegained"),
            ("outside", "eligible") if !r.private() => Some(if a.spent(d) {
                "channelReturn"
            } else if n.head.kind(d) == Bridge {
                "bridgedChannel"
            } else {
                "channelMember"
            }),
            ("outside", "eligible") if r.dm() && d == W => Some("selfDM"),
            ("outside", "eligible") if !m.established(r) && n.seeds.contains(&(r, d)) => {
                Some("firstDM")
            }
            ("outside", "eligible")
                if d == FIDO
                    && !a.spent(d)
                    && n.head
                        .approver(d)
                        .is_some_and(|e| !a.spent(e) && reader(a, r, e) == "eligible")
                    && !n.effective(r).any(|(_, w)| w.to == d) =>
            {
                Some("approvedFidoDM")
            }
            ("outside", "waiting") if d == FIDO && !a.spent(d) => {
                n.head
                    .approver(d)
                    .and_then(|e| match (a.spent(e), reader(a, r, e)) {
                        (true, "eligible") if n.clicks.contains(&(r, e)) => {
                            Some("fidoSpentApprover")
                        }
                        (false, "waiting") => Some("fidoUnreachedApprover"),
                        _ => None,
                    })
            }
            ("outside", "waiting") if r == Personal && d != W => Some("personalSibling"),
            ("outside", "waiting") if r.dm() && d != FIDO => {
                Some(bit(a.spent(d), "readmittedDM", "extraDM"))
            }
            ("outside", "outside") if !m.head.listed(d) && n.head.active(d) => match n.head.kind(d)
            {
                Blind if n.available(r) => Some("blind"),
                Member(4) if n.available(r) => Some("outsider"),
                Bridge if r == Channel => Some("unbridged"),
                Reader(_) if r == Personal => Some("fidoPersonal"),
                Member(1 | 2) if r.dm() && !n.available(r) => Some("unavailableDM"),
                _ => None,
            },
            _ => None,
        };
        if let Some(e) = event {
            t.observed("R", "share.reader", old, e, new);
        }
    }
    fn rejected(&self, t: &mut Trace, d: u8) {
        let Self { b, a, m, n, .. } = *self;
        if !matches!(self.input, Roster(_)) || m.head.claim(d) != Missing {
            return;
        }
        for r in [Direct, Group] {
            if !m.established(r)
                || reader(b, r, d) != "outside"
                || reader(a, r, W) != "eligible"
                || reader(a, r, 2) != "eligible"
            {
                continue;
            }
            let old = reader(b, r, d);
            let new = reader(a, r, d);
            let event = match (n.head.claim(d), new) {
                (Reader(_), "outside") if !n.head.listed(d) => "invalidFidoApproval",
                (Approved(_, e), "waiting") if !n.head.listed(e) => "missingMemberApprover",
                _ => continue,
            };
            t.observed("RD", "share.input", old, event, new);
        }
    }
    fn path(&self, t: &mut Trace, r: Room, d: u8) {
        let Self { b, a, m, n, .. } = *self;
        if !b.reads(r, d) || !a.reads(r, d) {
            return;
        }
        let reached = |s: &Seen, x| s.pure[&r].eligible.contains(&id(x));
        let (old, new) = (reached(b, d), reached(a, d));
        let mut path = |e| {
            t.observed(
                "R",
                "share.path",
                bit(old, "in", "out"),
                e,
                bit(new, "in", "out"),
            )
        };
        if a.spent(d) {
            let e = match *self.input {
                Click(room, x) if x == d && r == room && new && b.writes(r) && a.saved(r, d) => {
                    bit(old, "repeatClick", "freshClick")
                }
                Click(room, x)
                    if x == d
                        && room != r
                        && !old
                        && !new
                        && a.saved(room, d)
                        && !b.saved(room, d) =>
                {
                    "otherAudienceClick"
                }
                Damage(room, w)
                    if r == room
                        && w.to == d
                        && old
                        && new
                        && edge(b, r, w.by, d)
                        && !edge(a, r, w.by, d) =>
                {
                    "wrapLost"
                }
                Roster(_)
                    if !old
                        && !new
                        && m.head.approver(d) != n.head.approver(d)
                        && n.head
                            .approver(d)
                            .is_some_and(|e| reached(a, e) && !a.spent(e)) =>
                {
                    "approvalToReturn"
                }
                Receive(room, ref batch, _)
                    if r == room
                        && !old
                        && !new
                        && batch.len() == 1
                        && batch[0].to == d
                        && reached(a, batch[0].by)
                        && a.roles[&entry_envelope_hash(&batch[0].signed(r))] =>
                {
                    let w = batch[0];
                    let i = entry_envelope_hash(&w.signed(r));
                    match m.saved.get(&(r, i)) {
                        Some(s) if s.damage.is_some() && w.by == W => "restoredOwnWrap",
                        Some(s) if s.damage.is_none() => "oldWrap",
                        None if w.by != W => "newPeerWrap",
                        _ => return,
                    }
                }
                _ => return,
            };
            t.observed(
                "R",
                "share.return",
                bit(old, "in", "out"),
                e,
                bit(new, "in", "out"),
            );
            if e == "newPeerWrap"
                && m.clicked_before.contains(&(r, d))
                && !a.saved(r, d)
                && !b.saved(r, d)
            {
                t.same("share.localFact", "absent", "returnThenNewWrap");
            }
            return;
        }
        let fido_spent = d == FIDO
            && n.head
                .approver(d)
                .is_some_and(|e| a.spent(e) && n.clicks.contains(&(r, e)) && reached(a, e));
        match *self.input {
            Click(room, x) if room == r && x == d && !old && new => {
                path(bit(fido_spent, "fidoClickAfterApproverSpent", "click"))
            }
            Roster(_) if !old && new => {
                if n.head
                    .approver(d)
                    .is_some_and(|e| reached(b, e) && !a.spent(e))
                {
                    path("approvalForward");
                } else if DEVICES
                    .into_iter()
                    .any(|e| reached(b, e) && !a.spent(e) && n.head.approver(e) == Some(d))
                {
                    path("approvalReverse");
                } else if n.head.approver(d).is_some_and(|e| {
                    n.head.approver(W) == Some(e) && !reached(b, e) && reached(a, e)
                }) {
                    path("mixedChain");
                }
            }
            Roster(_)
                if old
                    && !new
                    && m.head
                        .approver(d)
                        .is_some_and(|e| reached(b, e) && reached(a, e))
                    && n.head.approver(d).is_none() =>
            {
                path("loseApproval")
            }
            Roster(_) if !old && !new && m.head.approver(d) != n.head.approver(d) => {
                if let Some(e) = n.head.approver(d) {
                    if a.spent(e) && reached(a, e) && n.clicks.contains(&(r, e)) {
                        t.observed(
                            "R",
                            "share.return",
                            bit(old, "in", "out"),
                            "approvalFromReturn",
                            bit(new, "in", "out"),
                        );
                    } else if !n.head.active(e) && n.head.approver(e) == Some(W) {
                        path("inactiveMiddle");
                    }
                }
            }
            Depart(e)
                if r == Group
                    && old
                    && !new
                    && reached(b, e)
                    && !a.reads(r, e)
                    && edge(b, r, e, d)
                    && edge(a, r, e, d) =>
            {
                path("signerStopsReading")
            }
            Damage(room, w)
                if room == r
                    && w.to == d
                    && old
                    && edge(b, r, w.by, d)
                    && reached(b, w.by)
                    && !edge(a, r, w.by, d) =>
            {
                if !new {
                    path("loseBridge");
                } else if edge(a, r, W, d) && reached(a, W) {
                    path("ownWrapRemains");
                } else if DEVICES
                    .into_iter()
                    .any(|e| reached(a, e) && edge(a, r, e, d))
                {
                    path("alternatePath");
                }
            }
            Receive(room, ref batch, _) if batch.len() == 1 => {
                let w = batch[0];
                let e = w.by;
                if !a.roles[&entry_envelope_hash(&w.signed(room))] {
                    return;
                }
                if room != r {
                    if !old && !new && w.to == d && reached(a, e) && !edge(a, r, e, d) {
                        path("otherAudience");
                    }
                } else if w.to == d {
                    if !old && new && reached(b, e) {
                        path(if fido_spent {
                            "fidoWrapAfterApproverSpent"
                        } else {
                            bit(e == W, "ownWrap", "peerWrap")
                        });
                        if DEVICES.into_iter().any(|x| {
                            x != d
                                && !reached(b, x)
                                && reached(a, x)
                                && edge(b, r, d, x)
                                && edge(b, r, x, d)
                        }) {
                            path("joinCycle");
                        }
                    } else if !old && !new {
                        if !a.reads(r, e) {
                            path("nonreadingSigner");
                        } else if !reached(b, e) && e != d {
                            path(bit(edge(b, r, d, e), "cycleOnly", "unreachedSigner"));
                        }
                    } else if old && new && edge(b, r, e, d) {
                        path("repeatEdge");
                    }
                } else if !old && !new && e == d && reached(b, w.to) {
                    path("reverseWrap");
                } else if !old
                    && new
                    && reached(b, e)
                    && !reached(b, w.to)
                    && DEVICES.into_iter().any(|x| {
                        x != d && edge(b, r, w.to, x) && edge(b, r, x, w.to) && edge(b, r, x, d)
                    })
                {
                    path("joinTail");
                }
            }
            _ => {}
        }
    }
    fn prompt(&self, t: &mut Trace, r: Room, d: u8) {
        let Self { b, a, m, n, .. } = *self;
        let waiting = |s: &Seen| s.stored[&r].waiting.contains(&id(d));
        let (old, new) = (waiting(b), waiting(a));
        let e = match (self.input, old, new) {
            (Reopen, true, true) => "reopen",
            (Reopen, false, false) if n.clicks.contains(&(r, d)) && click(a, r, d) == "saved" => {
                "reopenAfterClick"
            }
            (Click(room, x), true, false) if r == *room && d == *x => "click",
            (Damage(room, w), false, true) if r == *room && w.to == d => "bridgeLost",
            (Damage(room, w), false, false)
                if r == *room
                    && w.to == d
                    && edge(b, r, w.by, d)
                    && !edge(a, r, w.by, d)
                    && DEVICES
                        .into_iter()
                        .any(|e| edge(a, r, e, d) && reader(a, r, e) == "eligible") =>
            {
                "alternatePath"
            }
            (Roster(_), false, false) if !r.private() && !b.reads(r, d) && a.reads(r, d) => {
                "channelGain"
            }
            (Roster(_), false, true) if !b.reads(r, d) && a.reads(r, d) => {
                if b.spent(d) && !m.head.active(d) {
                    bit(m.head.listed(d), "returnInactive", "returnDropped")
                } else {
                    "newReader"
                }
            }
            (_, true, false) if !a.reads(r, d) && a.writes(r) => "readerLost",
            (_, true, false) if a.reads(r, d) && !a.writes(r) => "writerLost",
            (Receive(room, batch, _), true, _)
                if r == *room && batch.len() == 1 && batch[0].to == d =>
            {
                let w = batch[0];
                if !new && w.by != W && edge(a, r, w.by, d) {
                    "peerReaches"
                } else if new && !a.roles[&entry_envelope_hash(&w.signed(r))] {
                    "ineffectiveWrap"
                } else if new && w.by != d && edge(b, r, d, w.by) && edge(a, r, w.by, d) {
                    "unreachedCycle"
                } else {
                    return;
                }
            }
            _ => return,
        };
        t.observed(
            "S",
            "share.prompt",
            bit(old, "on", "off"),
            e,
            bit(new, "on", "off"),
        );
    }
    fn roles(&self, t: &mut Trace, r: Room) {
        let Self { b, a, m, n, .. } = *self;
        if !m.available(r) || !n.available(r) {
            return;
        }
        for (i, w) in m.wraps(r) {
            let (e, s) = (w.by, w.key.0);
            if e == s || e == w.to || s == w.to || m.head.kind(w.to) != n.head.kind(w.to) {
                continue;
            }
            let (was, now) = (b.roles[&i], a.roles[&i]);
            let event = if m.head.kind(e) == n.head.kind(e) && m.head.active(e) == n.head.active(e)
            {
                match (was, now) {
                    (true, true)
                        if r.dm() && m.head.active(s) && n.head.listed(s) && !n.head.active(s) =>
                    {
                        "dmSenderInactive"
                    }
                    (true, true) if !r.dm() && m.head.listed(s) && !n.head.listed(s) => bit(
                        r == Personal,
                        "personalSenderDropped",
                        "channelSenderDropped",
                    ),
                    (true, false) if r.dm() && !n.head.listed(s) => "dmSenderDropped",
                    (true, false) if r.dm() && n.head.kind(s).member() == Some(4) => {
                        "dmSenderWrongOwner"
                    }
                    (false, true) if r.dm() && !m.head.listed(s) => "dmSenderRelisted",
                    _ => continue,
                }
            } else if m.head.kind(s) == n.head.kind(s) && m.head.active(s) == n.head.active(s) {
                match (was, now) {
                    (true, true)
                        if r.dm() && m.head.active(e) && n.head.listed(e) && !n.head.active(e) =>
                    {
                        "dmWrapperInactive"
                    }
                    (true, false) if !n.head.listed(e) => "wrapperDropped",
                    (true, false) if r.dm() && matches!(n.head.kind(e), Blind | Bridge) => {
                        "dmWrapperWrongKind"
                    }
                    (false, true) if !m.head.listed(e) => "wrapperRelisted",
                    _ => continue,
                }
            } else {
                continue;
            };
            t.observed(
                "R",
                "share.role",
                bit(was, "yes", "no"),
                event,
                bit(now, "yes", "no"),
            );
        }
    }
    fn outbound(&self, t: &mut Trace, r: Room) {
        let Self { b, a, m, .. } = *self;
        for k in b
            .book
            .keys
            .iter()
            .filter(|k| k.audience_id == r.a() && k.sender_device == id(W))
        {
            let current = k.is_outbound;
            let after = a
                .book
                .keys
                .iter()
                .find(|x| {
                    x.audience_id == k.audience_id
                        && x.sender_device == k.sender_device
                        && x.key_id == k.key_id
                })
                .unwrap()
                .is_outbound;
            let gain = DEVICES.into_iter().any(|d| !b.reads(r, d) && a.reads(r, d));
            let lost: Vec<_> = DEVICES
                .into_iter()
                .filter(|&d| b.reads(r, d) && !a.reads(r, d))
                .collect();
            let event = match (self.input, self.finish, current, after) {
                (Reopen, _, _, _) => "reopen",
                (Receive(..), Finish::Apply, true, false) => "wrapOfOther",
                (Roster(h), Finish::Rollback, true, true)
                    if DEVICES.into_iter().any(|d| b.reads(r, d) && !h.active(d)) =>
                {
                    "rollback"
                }
                (Roster(_), _, true, false) if lost.len() == 1 => {
                    let d = lost[0];
                    if reader(b, r, d) == "waiting" && !self.m.wraps(r).any(|(_, w)| w.to == d) {
                        "unreachedReaderLost"
                    } else if !self.n.head.active(d) {
                        bit(self.n.head.listed(d), "readerInactive", "readerDropped")
                    } else {
                        continue;
                    }
                }
                (Roster(h), Finish::Apply, true, false)
                    if lost.is_empty() && h.version > m.head.version + 1 =>
                {
                    "missedRoster"
                }
                (Depart(_), _, true, false) if r == Group => "groupDeparture",
                (Roster(_), Finish::Apply, true, true) if gain && lost.is_empty() => "gainReader",
                (Roster(_), Finish::Apply, false, false)
                    if gain
                        && DEVICES
                            .into_iter()
                            .any(|d| b.spent(d) && !b.reads(r, d) && a.reads(r, d)) =>
                {
                    "regainReader"
                }
                (Damage(room, _), _, true, true)
                    if *room == r
                        && lost.is_empty()
                        && !b.stored[&r].eligible.is_subset(&a.stored[&r].eligible) =>
                {
                    "eligibilityOnlyLoss"
                }
                (Click(room, d), _, true, true)
                    if *room == r && !b.saved(r, *d) && a.saved(r, *d) =>
                {
                    "click"
                }
                _ => continue,
            };
            t.observed(
                "S",
                "share.outbound",
                bit(current, "current", "retired"),
                event,
                bit(after, "current", "retired"),
            );
        }
    }
    fn covers(&self, t: &mut Trace, r: Room) {
        let Self { b, a, m, n, .. } = *self;
        // Hold a live, owed tuple fixed across the insertion of a
        // different effective record, varying just one tuple coordinate.
        if let Receive(room, batch, _) = self.input
            && let [w] = batch.as_slice()
            && let Some(before) = b.missing.get(&r)
            && let Some(after) = a.missing.get(&r)
        {
            let i = entry_envelope_hash(&w.signed(*room));
            let actual = w.key.need(w.to);
            if !b.roles.contains_key(&i)
                && a.covers
                    .get(&(*room, actual))
                    .is_some_and(|ids| ids.contains(&i))
            {
                for &need in before {
                    if !after.contains(&need)
                        || a.covers.contains_key(&(r, need))
                        || b.covers.contains_key(&(r, need))
                    {
                        continue;
                    }
                    let event = match (
                        r != *room,
                        need.0 != actual.0,
                        need.1 != actual.1,
                        need.2 != actual.2,
                    ) {
                        (true, false, false, false) => "wrongAudience",
                        (false, true, false, false) => "wrongRecipient",
                        (false, false, true, false) => "wrongSender",
                        (false, false, false, true) => "wrongKey",
                        _ => continue,
                    };
                    t.same("share.cover", "missing", event);
                }
            }
        }
        let tuples: BTreeSet<_> = m
            .wraps(r)
            .chain(n.wraps(r))
            .map(|(_, w)| w.key.need(w.to))
            .collect();
        let empty = BTreeSet::new();
        for need in tuples {
            let old = b.covers.get(&(r, need)).unwrap_or(&empty);
            let new = a.covers.get(&(r, need)).unwrap_or(&empty);
            let event = match (self.input, old.is_empty(), new.is_empty()) {
                (Reopen, false, false) => "reopen",
                (Share(room), true, false) if *room == r && b.missing[&r].contains(&need) => {
                    "localPage"
                }
                (Damage(room, w), false, _)
                    if *room == r
                        && old.contains(&entry_envelope_hash(&w.signed(r)))
                        && new.len() + 1 == old.len() =>
                {
                    bit(new.is_empty(), "damageLast", "loseOne")
                }
                (Receive(room, batch, _), _, _)
                    if *room == r && batch.len() == 1 && batch[0].key.need(batch[0].to) == need =>
                {
                    let w = batch[0];
                    let i = entry_envelope_hash(&w.signed(r));
                    if old.is_empty() && new.contains(&i) && m.saved.contains_key(&(r, i)) {
                        "exactRepair"
                    } else if old.is_empty() && new.contains(&i) && w.by != W {
                        "peerArrival"
                    } else if old.contains(&i) && old == new {
                        "duplicate"
                    } else if !old.is_empty()
                        && new.contains(&i)
                        && old.iter().all(|j| b.signers[j] != id(w.by))
                    {
                        "secondSigner"
                    } else if old.is_empty() && new.is_empty() && !a.roles[&i] {
                        "ineffective"
                    } else {
                        continue;
                    }
                }
                (Roster(_), true, false)
                    if new
                        .iter()
                        .any(|i| !b.trust.roster().is_known_device(a.signers[i])) =>
                {
                    "relist"
                }
                (Roster(_), false, true)
                    if old
                        .iter()
                        .all(|i| !a.trust.roster().is_known_device(b.signers[i])) =>
                {
                    "unlistLast"
                }
                (Roster(_), false, true)
                    if old
                        .iter()
                        .all(|i| a.trust.roster().is_known_device(b.signers[i])) =>
                {
                    "roleLost"
                }
                (Roster(_) | Depart(_), false, false)
                    if old.iter().any(|i| {
                        new.contains(i)
                            && b.trust.rights(b.signers[i], r.a()).reads
                            && !a.trust.rights(a.signers[i], r.a()).reads
                    }) =>
                {
                    "nonreaderSigner"
                }
                _ => continue,
            };
            t.observed(
                "S",
                "share.cover",
                bit(old.is_empty(), "missing", "covered"),
                event,
                bit(new.is_empty(), "missing", "covered"),
            );
        }
    }
    fn cursor(&self, t: &mut Trace, r: Room) {
        let Self { b, a, .. } = *self;
        let (Some(old), Some(new)) = (b.shares.get(&r), a.shares.get(&r)) else {
            return;
        };
        let (was, now) = (cursor(old), cursor(new));
        let partial = old.partial_share().unwrap();
        let mut record = |e| t.observed("S", "share.cursor", was, e, now);
        if old.generation < new.generation && was != "start" && now == "start" {
            record("newGeneration");
            if let Receive(room, batch, _) = self.input
                && *room == r
                && batch.len() > 1
                && let Some((need, _)) = partial
                && !b.covers.contains_key(&(r, need))
                && a.covers.contains_key(&(r, need))
                && !a.stored[&r].eligible.is_subset(&b.stored[&r].eligible)
            {
                record("coverAndNewPath");
            }
            return;
        }
        if old.generation != new.generation {
            return;
        }
        match self.input {
            Reopen if was != "start" && old == new => record("reopen"),
            Share(room) if *room == r && old.cursor != new.cursor && a.pages[&r].total > 0 => {
                let emitted = &b.missing[&r];
                match (was, now) {
                    ("start", "passed") => record("stopBetween"),
                    ("start" | "passed", "inside") => record("stopInside"),
                    ("inside", "passed") => {
                        let (need, signer) = partial.unwrap();
                        if emitted.first() == Some(&need) && !b.covers.contains_key(&(r, need)) {
                            record("resumeMissing");
                        } else if b
                            .covers
                            .get(&(r, need))
                            .is_some_and(|ids| ids.iter().any(|i| b.signers[i] > signer))
                            && !emitted.contains(&need)
                        {
                            record("resumeCovered");
                        }
                    }
                    ("passed", "passed") => {
                        if let Boundary::Passed(prev) = b.pages[&r].start
                            && let Some(&next) = emitted.first()
                            && b.covers
                                .get(&(r, prev))
                                .is_some_and(|ids| ids.iter().any(|i| b.signers[i] == id(W)))
                            && !b.covers.contains_key(&(r, next))
                            && a.covers[&(r, next)].iter().any(|i| a.signers[i] == id(W))
                        {
                            assert!(prev < next);
                            record(if prev.0 != next.0 {
                                "nextReader"
                            } else if prev.1 != next.1 {
                                "nextSender"
                            } else {
                                "nextTuple"
                            });
                        }
                    }
                    _ => {}
                }
            }
            Receive(room, batch, _) if *room == r && batch.len() == 1 && was == "inside" => {
                let (need, signer) = partial.unwrap();
                let w = batch[0];
                let i = entry_envelope_hash(&w.signed(r));
                if b.roles.contains_key(&i) {
                    return;
                }
                let tuple = w.key.need(w.to);
                if old == new {
                    if tuple == need && !a.roles[&i] {
                        record("ineffectiveHere");
                    } else if tuple != need
                        && !b.covers.contains_key(&(r, tuple))
                        && a.covers
                            .get(&(r, tuple))
                            .is_some_and(|ids| ids.contains(&i))
                    {
                        record("coverOther");
                    }
                } else if tuple == need
                    && now == "passed"
                    && !b.covers.contains_key(&(r, need))
                    && a.covers.get(&(r, need)).is_some_and(|ids| ids.contains(&i))
                {
                    assert_ne!(a.signers[&i], signer);
                    record(bit(a.signers[&i] < signer, "coverBehind", "coverAhead"));
                }
            }
            _ => {}
        }
    }
    fn jobs(&self, t: &mut Trace, r: Room) {
        let Self { b, a, m, n, .. } = *self;
        let (old, new) = (b.shares.get(&r), a.shares.get(&r));
        self.cursor(t, r);
        let event = match (self.input, old, new) {
            (Share(room), Some(p), _) if *room == r => {
                let count = b.missing[&r].len();
                let event = match count {
                    0 if new.is_some() => "emptyAdvance",
                    0 => "emptyFinish",
                    1 => "singleton",
                    _ => "several",
                };
                t.observed("S", "share.commit", "staged", event, "committed");
                if count != 0 && new.is_none() {
                    t.observed("S", "share.commit", "staged", "finalOutput", "committed");
                }
                if !p.cursor.is_empty() {
                    if new.is_some() && count == 0 {
                        t.same("share.job", "partial", "noOutput");
                    }
                    t.observed(
                        "S",
                        "share.job",
                        "partial",
                        bit(new.is_some(), "nextNonfinal", "lastPage"),
                        job(new),
                    );
                    return;
                }
                if new.is_some() {
                    t.observed("S", "share.job", "queued", "firstNonfinal", job(new));
                    return;
                }
                let keys = m.keys.keys().filter(|(a, _)| *a == r).count();
                if DEVICES.len() * (keys + 1) + m.saved.len() < 1000 && DEVICES.len() * keys < 256 {
                    self.pick(t, r);
                }
                if !b.writes(r) {
                    bit(m.head.kind(W) == Blind, "blind", "writerGone")
                } else if count != 0 {
                    "singlePage"
                } else if !m.keys.keys().any(|(room, _)| *room == r) {
                    "noKeys"
                } else if m.keys.keys().filter(|(room, _)| *room == r).all(|&(_, k)| {
                    m.head.listed(k.0)
                        && b.stored[&r]
                            .eligible
                            .iter()
                            .all(|&d| b.covers.contains_key(&(r, (d, id(k.0), k.k()))))
                }) {
                    "allCovered"
                } else {
                    return;
                }
            }
            (Reopen, Some(_), Some(_)) => "reopen",
            (input, Some(x), Some(y)) if !x.cursor.is_empty() => match input {
                Install(keys) if keys.iter().any(|(room, _, _)| *room == r) => {
                    bit(x == y, "repeatKey", "newKey")
                }
                Click(room, d) if *room == r && !b.saved(r, *d) && a.saved(r, *d) => "click",
                Roster(_) if b.writes(r) && !a.writes(r) => "writerLoss",
                Damage(room, w)
                    if *room == r
                        && b.covers.contains_key(&(r, w.key.need(w.to)))
                        && !a.covers.contains_key(&(r, w.key.need(w.to))) =>
                {
                    "coverLoss"
                }
                Receive(room, _, _)
                    if *room == r && !a.stored[&r].eligible.is_subset(&b.stored[&r].eligible) =>
                {
                    "newPath"
                }
                Receive(room, batch, _)
                    if *room == r
                        && x == y
                        && batch.len() == 1
                        && b.covers.contains_key(&(r, batch[0].key.need(batch[0].to)))
                        && a.roles.len() > b.roles.len()
                        && a.roles[&entry_envelope_hash(&batch[0].signed(r))] =>
                {
                    "redundantWrap"
                }
                Receive(room, _, _) if *room != r && x == y && a.roles.len() > b.roles.len() => {
                    "otherAudience"
                }
                _ => return,
            },
            (input, Some(x), Some(y)) if x != y => {
                if matches!(input,Receive(room,batch,_) if *room==r && batch.len()>1 && b.stored[&r]!=a.stored[&r])
                {
                    "coalescedBatch"
                } else {
                    "newCause"
                }
            }
            (Click(room, d), None, _) if *room == r && b.writes(r) && b.reads(r, *d) => {
                match click(b, r, *d) {
                    "waiting" => "click",
                    "saved" if m.clicks.contains(&(r, *d)) => "repeatClick",
                    "reached" => "reachedClick",
                    _ => return,
                }
            }
            (Install(keys), None, _) if keys.iter().any(|(room, _, _)| *room == r) => {
                bit(m.keys == n.keys, "repeatKey", "newKey")
            }
            (Damage(room, w), None, _) if *room == r => {
                let i = entry_envelope_hash(&w.signed(r));
                if m.saved[&(r, i)].damage.is_some() {
                    "staleDamage"
                } else if b.roles[&i] {
                    "coverDamage"
                } else {
                    return;
                }
            }
            (Receive(room, batch, _), None, _) if *room == r && batch.len() == 1 => {
                let w = batch[0];
                let i = entry_envelope_hash(&w.signed(r));
                if b.roles.contains_key(&i) {
                    "duplicateWrap"
                } else if !a.roles[&i] {
                    "ineffectiveWrap"
                } else if b.stored[&r] != a.stored[&r] {
                    bit(m.saved.contains_key(&(r, i)), "repairPath", "newPath")
                } else if w.to != w.by
                    && reader(b, r, w.to) == "waiting"
                    && reader(b, r, w.by) == "waiting"
                    && edge(b, r, w.to, w.by)
                {
                    "cycleOnly"
                } else if b.covers.contains_key(&(r, w.key.need(w.to))) {
                    "redundantWrap"
                } else {
                    return;
                }
            }
            (Roster(_) | Depart(_), None, Some(_)) if m.available(r) && n.available(r) => {
                if b.writes(r) != a.writes(r) {
                    bit(a.writes(r), "writerRegain", "writerLoss")
                } else if DEVICES.into_iter().any(|d| b.reads(r, d) && !a.reads(r, d)) {
                    "readerLoss"
                } else if DEVICES.into_iter().any(|d| !b.reads(r, d) && a.reads(r, d)) {
                    "readerGain"
                } else if b.stored[&r] != a.stored[&r] {
                    "eligibilityChange"
                } else if m
                    .keys
                    .keys()
                    .any(|&(room, k)| room == r && !m.head.listed(k.0) && n.head.listed(k.0))
                {
                    "senderRelist"
                } else if m.keys.keys().any(|&(room, k)| {
                    room == r
                        && (m.head.listed(k.0) != n.head.listed(k.0)
                            || m.role(r, W, k, W) != n.role(r, W, k, W))
                }) {
                    "senderChange"
                } else if m.effective(r).any(|(_, w)| !n.head.listed(w.by)) {
                    "coverUnlisted"
                } else if m.effective(r).any(|(i, _)| !a.roles[&i]) {
                    "coverIneffective"
                } else if n
                    .effective(r)
                    .any(|(i, w)| !b.roles[&i] && m.head.kind(w.by) != n.head.kind(w.by))
                {
                    "wrapperChange"
                } else {
                    return;
                }
            }
            _ => return,
        };
        t.observed("S", "share.job", job(old), event, job(new));
    }
    fn pick(&self, t: &mut Trace, r: Room) {
        let Self { b, m, .. } = *self;
        let eligible = &b.stored[&r].eligible;
        // Seen::check queried installation for this absent id as well.
        let absent = Key(W, 99).need(W);
        if b.writes(r)
            && eligible.contains(&id(W))
            && !b.missing[&r].is_empty()
            && !b.covers.contains_key(&(r, absent))
        {
            assert!(!b.missing[&r].contains(&absent));
            t.observed("S", "share.pick", "pending", "noKey", "skip");
        }
        for &(room, k) in m.keys.keys() {
            if room != r {
                continue;
            }
            for d in DEVICES {
                let tuple = k.need(d);
                let owed = b.missing[&r].contains(&tuple);
                let covers = b.covers.get(&(r, tuple));
                let role = m.role(r, W, k, d);
                let listed = m.head.listed(k.0);
                let event = if !b.writes(r) {
                    if !eligible.contains(&id(d))
                        || !listed
                        || covers.is_some()
                        || (!role && m.head.kind(W) != Blind)
                    {
                        continue;
                    }
                    bit(m.head.kind(W) == Blind, "blind", "notWriter")
                } else if !eligible.contains(&id(d)) {
                    if !listed || !role || covers.is_some() || !m.head.listed(d) {
                        continue;
                    }
                    bit(b.reads(r, d), "waiting", "notReader")
                } else if let Some(ids) = covers {
                    if !listed || !role {
                        continue;
                    }
                    if ids
                        .iter()
                        .map(|i| b.signers[i])
                        .collect::<BTreeSet<_>>()
                        .len()
                        > 1
                    {
                        "secondCover"
                    } else {
                        bit(
                            ids.iter().any(|i| b.signers[i] == id(W)),
                            "ownCover",
                            "peerCover",
                        )
                    }
                } else if !listed && role {
                    "unlistedSender"
                } else if listed && !role && r.dm() && m.head.kind(k.0).member() == Some(4) {
                    "localRoleFails"
                } else if !listed || !role {
                    continue;
                } else if m.saved.iter().any(|(&(a, _), s)| {
                    a == r
                        && s.damage.is_some()
                        && s.wrap
                            .is_some_and(|w| w.key.need(w.to) == tuple && m.role(r, w.by, k, d))
                }) {
                    "damagedCover"
                } else if m
                    .wraps(r)
                    .any(|(_, w)| w.key.need(w.to) == tuple && !m.head.listed(w.by))
                {
                    "unlistedCover"
                } else if m.wraps(r).any(|(_, w)| w.key.need(w.to) == tuple) {
                    "ineffectiveCover"
                } else if d == W {
                    "self"
                } else if !m.head.active(k.0) {
                    "listedInactiveSender"
                } else if k.0 != W {
                    "foreignSender"
                } else if !r.private() {
                    "channelHistory"
                } else if m.clicks.contains(&(r, d)) {
                    "privateClick"
                } else if b.covers.keys().any(|&(room, (to, s, key))| {
                    let different = [room != r, to != tuple.0, s != tuple.1, key != tuple.2];
                    different.into_iter().filter(|v| *v).count() == 1
                }) {
                    "otherTuple"
                } else {
                    continue;
                };
                t.observed(
                    "S",
                    "share.pick",
                    "pending",
                    event,
                    bit(owed, "owed", "skip"),
                );
            }
        }
    }
}

pub fn transition(
    t: &mut Trace,
    input: &Input,
    finish: Finish,
    m: &Model,
    n: &Model,
    b: &Seen,
    a: &Seen,
) {
    let pair = Pair {
        input,
        finish,
        m,
        n,
        b,
        a,
    };
    // A refused wrap is not saved, so it is no example of any row below.
    if let Receive(room, batch, _) = input
        && let [w] = batch.as_slice()
        && m.refuses(*room, *w)
    {
        assert_eq!(b.roles, a.roles);
        assert_eq!(b.covers, a.covers);
        assert_eq!(b.stored, a.stored);
        assert_eq!(b.book, a.book);
        assert_eq!(b.shares, a.shares);
        if finish == Finish::Apply {
            t.observed("S", "recount", "pending", "newWrap", "refused");
        }
        return;
    }
    if finish == Finish::Apply {
        if let Metadata(_) = input
            && !m.asks_again(input, n).is_empty()
        {
            t.observed("S", "recount", "pending", "counted", "asksAgain");
        }
        if let Receive(room, batch, peer) = input
            && batch.iter().any(|w| {
                let saved = (*room, entry_envelope_hash(&w.signed(*room)));
                m.refused.contains(&(*room, w.by, *peer))
                    && m.distrusted(*room, w.by)
                    && !m.saved.contains_key(&saved)
                    && n.saved.contains_key(&saved)
            })
        {
            t.observed("S", "recount", "counted", "offeredAgain", "saved");
        }
    }
    // Defensive enrollment inputs stay in RD, including after reopen.
    if DEVICES
        .into_iter()
        .any(|d| n.head.claim(d) != n.head.kind(d))
    {
        if finish == Finish::Apply {
            for d in DEVICES {
                pair.rejected(t, d);
            }
        }
        return;
    }
    for d in DEVICES {
        pair.spent(t, d);
    }
    for r in ROOMS {
        pair.outbound(t, r);
        if finish == Finish::Apply {
            pair.jobs(t, r);
            pair.covers(t, r);
            if matches!(input, Roster(_)) {
                pair.roles(t, r);
            }
        } else if matches!(input,Share(room) if *room==r)
            && finish == Finish::Rollback
            && b.shares.contains_key(&r)
            && b.shares == a.shares
        {
            t.same("share.commit", "staged", "rollback");
        }
        for d in DEVICES {
            if r.private() {
                pair.facts(t, r, d);
            }
            if finish == Finish::Apply {
                pair.reader(t, r, d);
                pair.prompt(t, r, d);
                if r.private() {
                    pair.path(t, r, d);
                }
            }
        }
    }
}
