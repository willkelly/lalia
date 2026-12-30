//! A direct Hello tells the local UI about a reader, never about rights.
use super::*;
use lalia_proto::ids::MemberId;
use lalia_proto::link::Capabilities;

const MONTH: i64 = 30 * 86_400_000;

#[derive(Clone, Copy)]
pub enum ReaderKind {
    Groups,
    Dated,
    Records,
}

impl ReaderKind {
    fn id(self) -> u64 {
        match self {
            // Old list acknowledgements used Capabilities::LISTS (1).
            // Leave that key reserved, including after a downgrade.
            Self::Groups => Capabilities::GROUPS,
            Self::Dated => Capabilities::DATED,
            // Local acknowledgement only. No Hello capability promises
            // that another device has a reader for an arbitrary format.
            Self::Records => 0,
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct ReaderWarning {
    /// Ask once. A known old device takes precedence over a never-met one.
    pub old: BTreeSet<MemberId>,
    pub unknown: BTreeSet<MemberId>,
    /// Remains visible after acknowledgement, even for old meetings.
    pub inline: BTreeSet<MemberId>,
}

impl ReaderWarning {
    pub fn ask(&self) -> bool {
        !self.old.is_empty() || !self.unknown.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Meetings(BTreeMap<DeviceId, (i64, Option<Capabilities>)>);

impl Meetings {
    pub(super) fn met(&mut self, device: DeviceId, at: i64, list: Option<Capabilities>) {
        self.0.insert(device, (at, list));
    }

    pub(super) fn retain(&mut self, roster: &lalia_proto::roster::RosterState, local: DeviceId) {
        let active = roster.is_device_active(local);
        self.0
            .retain(|&peer, _| active && roster.is_device_active(peer));
    }
}

impl State {
    pub(super) fn reader_warning(
        &self,
        chat: AudienceId,
        kind: ReaderKind,
    ) -> Result<ReaderWarning> {
        let read = self.store.sync()?;
        let trust = read.trust();
        ensure!(
            !self.stopped && chat.is_channel_id() && trust.rights(self.local, chat).reads,
            "Cannot read this channel"
        );
        let roster = trust.roster();
        let ask = !self.store.readers_acknowledged(chat, kind.id())?;
        let now = self.clock.now_ms();
        let mut result = ReaderWarning::default();
        // The person starting or viewing it already has this device.
        let mut supported: BTreeSet<_> = roster.device_owner(self.local).into_iter().collect();
        for device in roster.active_readers(chat) {
            if device == self.local
                || roster.is_bridge_device(device)
                || network::is_house(roster, device)
            {
                continue;
            }
            let Some(member) = roster.device_owner(device) else {
                continue;
            };
            match self.meetings.0.get(&device) {
                Some((at, _)) if matches!(kind, ReaderKind::Records) => {
                    if ask && now.saturating_sub(*at) <= MONTH {
                        result.unknown.insert(member);
                    }
                }
                Some((at, Some(list))) if list.supports(kind.id(), 1) => {
                    if now.saturating_sub(*at) <= MONTH {
                        supported.insert(member);
                    }
                }
                Some((at, _)) => {
                    result.inline.insert(member);
                    if ask && now.saturating_sub(*at) <= MONTH {
                        result.old.insert(member);
                    }
                }
                None if ask => {
                    result.unknown.insert(member);
                }
                None => {}
            }
        }
        result.old.retain(|m| !supported.contains(m));
        result.inline.retain(|m| !supported.contains(m));
        result
            .unknown
            .retain(|m| !supported.contains(m) && !result.old.contains(m));
        Ok(result)
    }
}

impl Node {
    pub fn reader_warning(&self, chat: AudienceId, kind: ReaderKind) -> Result<ReaderWarning> {
        self.state.lock()?.reader_warning(chat, kind)
    }

    /// Only the native Start anyway button calls this. Cancel and a normal
    /// Start without a warning never spend the one acknowledgement.
    pub async fn acknowledge_readers(&self, chat: AudienceId, kind: ReaderKind) -> Result<()> {
        self.input(move |s| {
            if s.reader_warning(chat, kind)?.ask() {
                let before = s.store.observe_state(false);
                s.store.acknowledge_readers(chat, kind.id())?;
                s.store.finish_observation(before, true);
            }
            Ok(())
        })
        .await
    }
}
