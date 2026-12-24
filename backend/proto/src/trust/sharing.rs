//! Who may get the keys of a private chat. The approvals stand in the roster.
//! Clicks, first devices, devices seen removed and refused approvals are saved.
use super::*;
use crate::roster::DeviceProvenance;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Readers {
    pub eligible: BTreeSet<DeviceId>,
    /// Outstanding prompts on this device.
    pub waiting: BTreeSet<DeviceId>,
}

/// What this device has seen, beside the present roster.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Witnessed {
    /// Clicks, and the first devices of each chat when it began here. They
    /// stay after a removal, as the root of what the device had approved.
    pub confirmed: BTreeSet<(AudienceId, DeviceId)>,
    /// Seen removed. If one is active again, only a new click reaches it.
    pub removed: BTreeSet<DeviceId>,
    /// Approved only after the approver was seen removed.
    pub refused: BTreeSet<DeviceId>,
}

impl Witnessed {
    /// Compare each roster with the one before it.
    pub fn roster(&mut self, before: &RosterState, after: &RosterState) {
        for d in before
            .known_devices()
            .into_iter()
            .chain(after.known_devices())
        {
            let was = before.is_device_active(d);
            let is = after.is_device_active(d);
            if is && !was && self.removed.contains(&d) {
                self.confirmed.retain(|(_, c)| *c != d);
            }
            if !is {
                self.removed.insert(d);
            }
            // An honest signer takes no approval of a removed device.
            if approver(before, d).is_none()
                && approver(after, d)
                    .is_some_and(|by| before.is_known_device(by) && !before.is_device_active(by))
            {
                self.refused.insert(d);
            }
        }
    }
}

fn approver(roster: &RosterState, device: DeviceId) -> Option<DeviceId> {
    if let Some(DeviceProvenance::PrincipalApproved { approver, .. }) =
        roster.device_provenance(device)
    {
        Some(*approver)
    } else {
        None
    }
}

impl Trust {
    /// The first devices of each person in this DM. One that is removed already
    /// is still the root of the devices that it had approved.
    pub fn first_devices(&self, a: AudienceId) -> BTreeSet<DeviceId> {
        let people = self.body(a).into_iter().flat_map(DmBody::persons);
        people
            .flat_map(|&person| self.roster.first_devices(person))
            .collect()
    }

    /// `wrapped(from, to)` supplies existence of an intact effective wrap.
    /// The roster has already checked each reader's encryption key.
    pub fn readers<E>(
        &self,
        a: AudienceId,
        seen: &Witnessed,
        mut wrapped: impl FnMut(DeviceId, DeviceId) -> Result<bool, E>,
    ) -> Result<Readers, E> {
        let mut result = Readers::default();
        let mut frontier = Vec::new();
        // An approval stays when its approver is removed, so a removed device
        // still connects those around it. It gets nothing itself.
        let mut rest = BTreeSet::new();
        for d in self.roster.known_devices() {
            let reads = self.rights(d, a).reads;
            if reads && !a.is_dm_or_personal() {
                result.eligible.insert(d);
            } else if (d == self.local && reads) || seen.confirmed.contains(&(a, d)) {
                frontier.push(d);
            } else {
                rest.insert(d);
            }
        }
        let approves = |by, d| approver(&self.roster, d) == Some(by) && !seen.refused.contains(&d);
        while let Some(from) = frontier.pop() {
            let reads = self.rights(from, a).reads;
            if reads {
                result.eligible.insert(from);
            }
            let mut reached = Vec::new();
            for &to in &rest {
                let to_reads = self.rights(to, a).reads;
                if to_reads && seen.removed.contains(&to) {
                    continue;
                }
                if approves(from, to)
                    || approves(to, from)
                    || (reads && to_reads && wrapped(from, to)?)
                {
                    reached.push(to);
                }
            }
            for d in reached {
                rest.remove(&d);
                frontier.push(d);
            }
        }
        if a.is_dm_or_personal() && self.rights(self.local, a).writes {
            let waiting = rest.into_iter().filter(|&d| self.rights(d, a).reads);
            result.waiting = waiting.collect();
        }
        Ok(result)
    }
}
