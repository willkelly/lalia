//! A removal commits to particular histories. Sequence is an integrity
//! check along a signed edge, never authority for another post in that slot.
use super::*;

pub(super) type Position = (Id, u64, Id);

/// Match the control's verified conversation before following its detached
/// predecessor. Both full replay and incremental General use these roots.
pub(super) fn tips(
    roster: &Roster,
    conversation: Id,
) -> impl Iterator<Item = (Id, Position, Option<Id>)> + '_ {
    roster.witnessed_tips().filter_map(move |(decision, tip)| {
        let (scope, previous) = tip.link().ok()?;
        (scope == conversation).then(|| (decision, tip.position(), previous))
    })
}

pub(super) fn follows(
    roster: &Roster,
    decision: &Id,
    (device, sequence, event): Position,
    head: Head,
    grant: &PostGrant,
) -> bool {
    (head.device, head.sequence, head.event) == (device, sequence, event)
        && roster.witnessed_grant(decision, grant)
}

enum Missing {
    Tip,
    Predecessor,
}

#[derive(Default)]
pub(super) struct Runs {
    // Each path carries the control whose admission snapshot applies.
    reached: BTreeMap<Position, BTreeSet<Id>>,
    // Snapshots need the open ends, not a walk of every retained chain.
    missing: BTreeMap<Position, Missing>,
    first_receipt: BTreeMap<Id, i64>,
}

impl Runs {
    pub(super) fn paths(&self) -> impl Iterator<Item = (Position, Id)> + '_ {
        self.reached.iter().flat_map(|(&position, decisions)| {
            decisions.iter().map(move |&decision| (position, decision))
        })
    }

    fn held(&mut self, packet: &Packet) {
        // Either a tip or its predecessor can arrive first. Neither
        // should restart a lookup already anchored by the other.
        let first = self
            .first_receipt
            .entry(packet.grant.device)
            .or_insert(packet.received_ms);
        *first = (*first).min(packet.received_ms);
    }

    fn seek<'a>(&'a self, channel: &'a Channel, now: i64) -> impl Iterator<Item = Id> + 'a {
        let mut waiting = None;
        self.missing
            .iter()
            .rev()
            .filter_map(move |(&(device, sequence, id), missing)| {
                if channel.packets.contains_key(&id) || channel.withdrawn.contains_key(&id) {
                    return None;
                }
                if channel.profile == Profile::General
                    || self.first_receipt.get(&device).is_none_or(|received| {
                        now < received.saturating_add(retention::REPLAY_GUARD)
                    })
                {
                    return Some(id);
                }
                // The control already proves a missing tip's link.
                if matches!(missing, Missing::Tip) {
                    return None;
                }
                let first = waiting.get_or_insert_with(|| channel.waiting_prefixes(now));
                first.get(&device).filter(|&&n| n < sequence).map(|_| id)
            })
    }

    pub(super) fn trace(channel: &Channel, roster: &Roster) -> Self {
        let mut result = Self::default();
        for (decision, position, previous) in tips(roster, channel.history.conversation) {
            result.reached.entry(position).or_default().insert(decision);
            if let Some(packet) = channel.packets.get(&position.2) {
                result.held(packet);
            } else {
                // Another decision may need this packet as a predecessor
                // under its own admissions, even with this detached tip.
                result.missing.entry(position).or_insert(Missing::Tip);
            }
            // The tip's verified body-free header is already in the
            // control. Even a peer without its body can fetch its parent.
            result.follow(channel, roster, decision, position, previous, |_| {});
        }
        result
    }

    fn follow(
        &mut self,
        channel: &Channel,
        roster: &Roster,
        decision: Id,
        (device, mut sequence, _): Position,
        mut previous: Option<Id>,
        mut restored: impl FnMut(Id),
    ) {
        while let Some(event) = previous {
            sequence -= 1;
            let position = (device, sequence, event);
            if !self.reached.entry(position).or_default().insert(decision) {
                break;
            }
            let Some(packet) = channel.packets.get(&event) else {
                self.missing.insert(position, Missing::Predecessor);
                break;
            };
            let header = &channel.history.headers[&event];
            if !follows(roster, &decision, position, header.head, &packet.grant) {
                break;
            }
            self.held(packet);
            if header.witness_only {
                restored(event);
            }
            previous = header.previous;
        }
    }

    pub(super) fn permits(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        event: &Id,
        sequence: u64,
        local: bool,
    ) -> bool {
        roster.allows(grant, local, || {
            self.reached
                .get(&(grant.device, sequence, *event))
                .is_some_and(|decisions| {
                    decisions.iter().any(|id| roster.witnessed_grant(id, grant))
                })
        })
    }
}

impl Channel {
    // Only a committed packet at the precise missing position can extend
    // a path. Ordinary traffic from other devices leaves the index intact.
    pub(super) fn extend_runs(&mut self, event: Id, roster: Option<&Roster>) {
        let Some((tip, mut runs)) = self.runs.take() else {
            return;
        };
        let Some(roster) = roster.filter(|r| r.tip() == tip) else {
            return;
        };
        let header = &self.history.headers[&event];
        let position = (header.head.device, header.head.sequence, event);
        if let Some(decisions) = runs.reached.get(&position).cloned() {
            runs.missing.remove(&position);
            runs.held(&self.packets[&event]);
            let mut restored = Vec::new();
            for decision in decisions {
                if roster.witnessed_grant(&decision, &self.packets[&event].grant) {
                    runs.follow(self, roster, decision, position, header.previous, |id| {
                        restored.push(id)
                    });
                }
            }
            for id in restored {
                self.history.headers.get_mut(&id).unwrap().witness_only = false;
            }
        }
        self.runs = OnceLock::from((tip, runs));
    }

    pub(super) fn set_witnessed_parents(&mut self, roster: &Roster) {
        self.runs.take();
        self.relayable.take();
        self.witnessed_parents.clear();
        for (_, tip) in roster.witnessed_tips() {
            if let Ok((conversation, parent)) = tip.link()
                && conversation == self.history.conversation
            {
                self.witnessed_parents
                    .entry(tip.device)
                    .or_default()
                    .extend(parent);
            }
        }
    }

    fn runs(&self, roster: &Roster) -> &Runs {
        &self
            .runs
            .get_or_init(|| (roster.tip(), Runs::trace(self, roster)))
            .1
    }

    // A lower private position can still need a signed bridge. Its number
    // is only a reason to ask; the exact link must still pass `permits`.
    fn waiting_prefixes(&self, now: i64) -> BTreeMap<Id, u64> {
        let mut first = BTreeMap::new();
        for (id, body) in &self.withdrawn {
            let (device, sequence) = match *body {
                PrivateBody::Until {
                    end,
                    device,
                    sequence,
                } if now < end => (device, sequence),
                PrivateBody::Until { .. } => continue,
                PrivateBody::Unsent { .. } => {
                    // An unsent reservation always retains its proof.
                    let head = self.history.headers[id].head;
                    (head.device, head.sequence)
                }
            };
            let earliest = first.entry(device).or_insert(sequence);
            *earliest = (*earliest).min(sequence);
        }
        first
    }

    /// Walk backwards one verified edge at a time. Never treat the numeric
    /// distance from a tip as a list of missing posts.
    /// The first local receipt in the device's witnessed Safe runs starts
    /// the guard. A detached tip alone has no local packet receipt.
    pub fn missing_witnesses_at(&self, roster: &Roster, now: i64) -> impl Iterator<Item = Id> + '_ {
        let current = roster.network() == self.history.network
            && self.runs.get().is_none_or(|(tip, _)| *tip == roster.tip());
        current
            .then(|| self.runs(roster))
            .into_iter()
            .flat_map(move |runs| runs.seek(self, now))
    }

    pub fn permits_event(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        event: &Id,
        sequence: u64,
        local: bool,
    ) -> bool {
        if roster.network() != self.history.network {
            return false;
        }
        if self.runs.get().is_some_and(|(tip, _)| *tip != roster.tip()) {
            return Runs::trace(self, roster).permits(roster, grant, event, sequence, local);
        }
        self.runs(roster)
            .permits(roster, grant, event, sequence, local)
    }

    /// Stage without giving a courier any authority over the signed ID.
    /// Local replay may retain posts made before a later key dispute.
    pub fn stage_roster<'a>(
        &'a mut self,
        roster: &'a Roster,
        wire: &Wire,
        received: i64,
        local: bool,
    ) -> Result<Option<Admission<'a>>, Error> {
        if self.runs.get().is_some_and(|(tip, _)| *tip != roster.tip()) {
            self.runs.take();
        }
        let Some(mut post) = self.stage_known(wire, received, |_, _, _| true)? else {
            return Ok(None);
        };
        if !post.channel.permits_event(
            roster,
            &post.packet.grant,
            &post.id(),
            post.sequence(),
            local,
        ) {
            return Err(Error::Unauthorized);
        }
        post.roster = Some(roster);
        Ok(Some(post))
    }
}
