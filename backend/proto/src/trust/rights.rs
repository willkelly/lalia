use crate::ids::{AudienceId, DeviceId, EntryHash, MemberId};
use crate::roster::{AudienceKind, DeviceKind, RosterState, audience_kind_of};
use crate::seal;

use super::{Dm, DmBody, Trust};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SyncScope {
    #[default]
    None,
    Controls,
    Full,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Rights {
    pub reads: bool,
    pub writes: bool,
    pub syncs: SyncScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discovery {
    Omit,
    Offer,
    /// Mark the peer's list incomplete without sending the id.
    Partial,
}

/// `device_owner` also returns a person for FIDO key targets. They cannot
/// sign controls, even when the owner is an administrator.
pub(super) fn member(roster: &RosterState, device: DeviceId) -> Option<MemberId> {
    if let Some(DeviceKind::MemberDevice { member_id, .. }) = roster.device_kind(device) {
        Some(*member_id)
    } else {
        None
    }
}

impl DmBody {
    pub(super) fn member_device(&self, roster: &RosterState, device: DeviceId) -> bool {
        member(roster, device).is_some_and(|person| self.contains(person))
    }

    pub(super) fn endpoint(&self, roster: &RosterState, device: DeviceId) -> bool {
        roster.is_blind_peer(device)
            || (roster.is_device_active(device) && self.member_device(roster, device))
    }
}

impl Dm {
    fn witness(&self, roster: &RosterState) -> Option<EntryHash> {
        self.attesters
            .iter()
            .find_map(|(&d, &id)| self.body.member_device(roster, d).then_some(id))
    }

    pub(super) fn available(&self, roster: &RosterState) -> bool {
        self.witness(roster).is_some()
    }

    pub(super) fn departed(&self, roster: &RosterState, person: MemberId) -> bool {
        self.lefts.get(&person).is_some_and(|slots| {
            slots
                .keys()
                .any(|&signer| member(roster, signer) == Some(person))
        })
    }
}

impl Trust {
    /// A missing body or witness can still be supplied by Introduce.
    pub(crate) fn recovery_required(&self, audience: AudienceId) -> bool {
        self.body(audience)
            .is_none_or(|body| body.endpoint(&self.roster, self.local))
    }

    pub fn witness(&self, audience: AudienceId) -> Option<EntryHash> {
        self.dms.get(&audience)?.witness(&self.roster)
    }

    /// Historical author kinds. A seal can establish past authority for
    /// these devices, but cannot turn a non-author into an author.
    pub(super) fn author_kind(&self, device: DeviceId, audience: AudienceId) -> bool {
        match self.roster.device_kind(device) {
            Some(DeviceKind::MemberDevice { .. }) => true,
            Some(DeviceKind::BridgeDevice { .. }) => audience.is_channel_id(),
            Some(
                DeviceKind::BlindPeer | DeviceKind::Fido2Reader { .. } | DeviceKind::Unknown(_),
            )
            | None => false,
        }
    }

    pub fn rights(&self, device: DeviceId, audience: AudienceId) -> Rights {
        let roster = &self.roster;
        if roster.version() == 0 || !roster.is_device_active(device) {
            return Rights::default();
        }
        let dm = match audience_kind_of(audience) {
            AudienceKind::Dm => {
                let Some(dm) = self.dms.get(&audience).filter(|dm| dm.available(roster)) else {
                    return Rights::default();
                };
                Some(dm)
            }
            AudienceKind::Channel | AudienceKind::Personal => {
                if roster.audience_kind(audience).is_none() {
                    return Rights::default();
                }
                None
            }
            AudienceKind::Unknown(_) => return Rights::default(),
        };
        if roster.is_blind_peer(device) {
            return Rights {
                syncs: SyncScope::Full,
                ..Rights::default()
            };
        }
        let Some(dm) = dm else {
            let reads = roster.can_read(device, audience);
            return Rights {
                reads,
                writes: roster.can_author(device, audience),
                syncs: if reads {
                    SyncScope::Full
                } else {
                    SyncScope::None
                },
            };
        };
        let Some(person) = roster.device_owner(device).filter(|&p| dm.body.contains(p)) else {
            return Rights::default();
        };
        let present = !dm.departed(roster, person);
        let node = member(roster, device).is_some();
        Rights {
            reads: present,
            writes: present && node,
            syncs: if !node {
                SyncScope::None
            } else if present {
                SyncScope::Full
            } else {
                SyncScope::Controls
            },
        }
    }

    pub fn session(&self, peer: DeviceId, audience: AudienceId) -> SyncScope {
        if peer == self.local {
            return SyncScope::None;
        }
        self.rights(self.local, audience)
            .syncs
            .min(self.rights(peer, audience).syncs)
    }

    pub fn discovery(&self, peer: DeviceId, audience: AudienceId) -> Discovery {
        let Some(dm) = self.dms.get(&audience) else {
            return Discovery::Omit;
        };
        if self.session(peer, audience) != SyncScope::None {
            Discovery::Offer
        } else if peer != self.local
            && dm.body.endpoint(&self.roster, self.local)
            && self.roster.is_device_active(peer)
            && dm.body.member_device(&self.roster, peer)
            && !dm.available(&self.roster)
        {
            Discovery::Partial
        } else {
            Discovery::Omit
        }
    }

    /// Whether a seal counts. In a DM a device of any original participant can
    /// give it, present or departed, if it may vouch for the target's person:
    /// like every signature it lasts until the device is revoked. Signing a
    /// new one also requires the right to write.
    pub fn can_seal(&self, sealer: DeviceId, audience: AudienceId, target: DeviceId) -> bool {
        if sealer == target
            || member(&self.roster, sealer).is_none()
            || !self.author_kind(target, audience)
        {
            return false;
        }
        match audience_kind_of(audience) {
            AudienceKind::Dm => self.dms.get(&audience).is_some_and(|dm| {
                dm.available(&self.roster)
                    && self.roster.is_device_active(sealer)
                    && dm.body.member_device(&self.roster, sealer)
                    && dm.body.member_device(&self.roster, target)
                    && member(&self.roster, target).is_some_and(|p| self.roster.vouches(sealer, p))
            }),
            AudienceKind::Channel | AudienceKind::Personal => {
                seal::can_seal(&self.roster, sealer, target, audience)
            }
            AudienceKind::Unknown(_) => false,
        }
    }
}
