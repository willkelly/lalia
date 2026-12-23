//! Private sharing follows today's verified approvals and directed wrap edges.
//! Only local clicks (including first devices) and spent approvals are durable.
use super::*;
use crate::roster::DeviceProvenance;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Readers {
    pub eligible: BTreeSet<DeviceId>,
    /// Outstanding prompts on this device.
    pub waiting: BTreeSet<DeviceId>,
}

impl Trust {
    pub fn first_devices(&self, a: AudienceId) -> impl Iterator<Item = DeviceId> + '_ {
        self.roster.known_devices().into_iter().filter(move |&d| {
            self.rights(d, a).reads
                && self.body(a).is_some()
                && self
                    .roster
                    .device_owner(d)
                    .is_some_and(|person| self.roster.is_sole_initial_member_device(person, d))
        })
    }

    fn approves(&self, from: DeviceId, to: DeviceId) -> bool {
        matches!(self.roster.device_provenance(to),
            Some(DeviceProvenance::PrincipalApproved { approver, .. }) if *approver == from)
    }

    /// `wrapped(from, to)` supplies existence of an intact effective wrap.
    /// The roster has already checked each reader's encryption key.
    pub fn readers<E>(
        &self,
        a: AudienceId,
        confirmed: &BTreeSet<(AudienceId, DeviceId)>,
        spent: &BTreeSet<DeviceId>,
        mut wrapped: impl FnMut(DeviceId, DeviceId) -> Result<bool, E>,
    ) -> Result<Readers, E> {
        let mut result = Readers::default();
        let mut frontier = Vec::new();
        for d in self.roster.known_devices() {
            if !self.rights(d, a).reads {
                continue;
            }
            if a.is_channel_id() || d == self.local || confirmed.contains(&(a, d)) {
                frontier.push(d);
            } else {
                result.waiting.insert(d);
            }
        }
        while let Some(from) = frontier.pop() {
            result.eligible.insert(from);
            let mut reached = Vec::new();
            for &to in &result.waiting {
                if spent.contains(&to) {
                    continue;
                }
                if (!spent.contains(&from) && (self.approves(from, to) || self.approves(to, from)))
                    || wrapped(from, to)?
                {
                    reached.push(to);
                }
            }
            for d in reached {
                result.waiting.remove(&d);
                frontier.push(d);
            }
        }
        if !self.rights(self.local, a).writes {
            result.waiting.clear();
        }
        Ok(result)
    }
}
