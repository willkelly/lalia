//! Each setting occupies one member slot. T4 delivers winning entries in
//! signed order; the last winner supplies the row and any summary effect.
use std::num::NonZeroU64;

use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, Reduction, ReductionPlan, SummaryEffect, SummaryEffectFn,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::personal::{AlertLevel, PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode, understood};

pub struct PersonalFeature;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersonalCommand {
    /// `Setting::Alert`
    SetAlert(AudienceId, Option<AlertLevel>),
    SetDim(AudienceId, bool),
    /// Seen up to this count of the device.
    MarkRead(AudienceId, DeviceId, i64),
    SetDiscordMe(Option<NonZeroU64>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersonalRefuse {
    Encoding,
}

impl std::fmt::Display for PersonalRefuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Encoding => "This setting could not be saved.",
        })
    }
}

#[derive(Clone, Default)]
pub struct PersonalState {
    stamp: i64,
    data: Vec<u8>,
    effect: Option<SummaryEffect>,
}

const ALERT: &str = "alert";
const DIM: &str = "dim";
const READ: &str = "read";
pub const DISCORD_ME: &str = "discord-me";

fn slot(op: &str, chat: AudienceId) -> Vec<u8> {
    [op.as_bytes(), b"/", chat.as_bytes()].concat()
}

/// Each writing device has a mark of its own, so that two devices of the
/// reader never replace what the other one saw.
fn read_slot(chat: AudienceId, device: DeviceId) -> Vec<u8> {
    [&slot(READ, chat), b"/".as_slice(), device.as_bytes()].concat()
}

impl FeatureDef for PersonalFeature {
    type Command = PersonalCommand;
    type State = PersonalState;
    type Decoded = Option<SummaryEffect>;
    type Refuse = PersonalRefuse;
    const LABEL: FeatureLabel = FeatureLabel::Personal;
    const VIEW_VERSION: u32 = 0x78ceb857;
    const EXTENDS_VIEW: Option<u32> = Some(0x41e82dcf);
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = Some(ReductionPlan {
        roles: &[Reduction::LastPerGroup],
        role: |_| 0,
        group: |_| &[],
    });
    const SUMMARY_EFFECT: Option<SummaryEffectFn<Self::State>> = Some(|state| state.effect.clone());

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        let PersonalPayload { stamp_ms, setting } = match decode(payload) {
            Ok(value) if understood(&value, payload) => value,
            Ok(PersonalPayload { stamp_ms, .. }) => {
                let signed_time_ms = Some(stamp_ms);
                return (
                    ItemAim::Newer {
                        on: None,
                        signed_time_ms,
                    },
                    stamp_ms,
                    None,
                );
            }
            Err(_) => {
                let signed_time_ms = PersonalPayload::readable_stamp(payload);
                return (ItemAim::Damaged { signed_time_ms }, 0, None);
            }
        };
        let (name, effect) = match setting {
            Setting::Alert(chat, level) => (slot(ALERT, chat), SummaryEffect::Alert(chat, level)),
            Setting::Mute(chat, on) => (
                slot(ALERT, chat),
                SummaryEffect::Alert(chat, on.then_some(AlertLevel::Nothing)),
            ),
            Setting::Dim(chat, value) => (slot(DIM, chat), SummaryEffect::Dim(chat, value)),
            Setting::Read(chat, device, count) => (
                read_slot(chat, device),
                SummaryEffect::ReadUpTo(chat, device, count),
            ),
            Setting::DiscordMe(_) => {
                return (
                    ItemAim::Slot(DISCORD_ME.as_bytes().to_vec()),
                    stamp_ms,
                    None,
                );
            }
            Setting::Unknown(_) => {
                return (
                    ItemAim::Newer {
                        on: None,
                        signed_time_ms: Some(stamp_ms),
                    },
                    stamp_ms,
                    None,
                );
            }
        };
        (ItemAim::Slot(name), stamp_ms, Some(effect))
    }

    fn start(_: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        Some(PersonalState::default())
    }

    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        state.stamp = entry.stamp_ms;
        state.data = entry.payload.to_vec();
        state.effect.clone_from(&entry.decoded);
    }

    fn show(state: &Self::State, _: Option<AuthorId>) -> ItemRowView {
        ItemRowView {
            status: ItemStatus::Shown,
            stamp: state.stamp,
            time: state.stamp,
            after: None,
            unread: 0,
            count: None,
            changed: 0,
            data: state.data.clone(),
            text: None,
        }
    }

    fn command_op(cmd: &Self::Command) -> &'static str {
        match cmd {
            PersonalCommand::SetAlert(..) => ALERT,
            PersonalCommand::SetDim(..) => DIM,
            PersonalCommand::MarkRead(..) => READ,
            PersonalCommand::SetDiscordMe(_) => DISCORD_ME,
        }
    }

    fn command_target(cmd: &Self::Command) -> CommandTarget {
        CommandTarget::Slot(match cmd {
            PersonalCommand::SetAlert(chat, _) | PersonalCommand::SetDim(chat, _) => {
                slot(Self::command_op(cmd), *chat)
            }
            PersonalCommand::MarkRead(chat, device, _) => read_slot(*chat, *device),
            PersonalCommand::SetDiscordMe(_) => DISCORD_ME.as_bytes().to_vec(),
        })
    }

    fn command_fingerprint(cmd: &Self::Command) -> Result<Vec<u8>, Self::Refuse> {
        match cmd {
            PersonalCommand::SetAlert(_, level) => {
                encode(level).map_err(|_| PersonalRefuse::Encoding)
            }
            PersonalCommand::SetDim(_, value) => Ok(vec![u8::from(*value)]),
            PersonalCommand::MarkRead(_, _, count) => Ok(count.to_be_bytes().to_vec()),
            PersonalCommand::SetDiscordMe(writer) => {
                encode(writer).map_err(|_| PersonalRefuse::Encoding)
            }
        }
    }

    fn decide(
        now: Option<&Self::State>,
        _: Option<&Self::State>,
        context: &CommandContext<'_>,
        cmd: &Self::Command,
    ) -> DecideResult<Self::Refuse> {
        let setting = match cmd {
            // What was seen once stays seen.
            PersonalCommand::MarkRead(chat, device, count) => {
                let seen = match now.and_then(|state| state.effect.as_ref()) {
                    Some(SummaryEffect::ReadUpTo(_, _, seen)) => *seen,
                    _ => 0,
                };
                Setting::Read(*chat, *device, seen.max(*count))
            }
            PersonalCommand::SetAlert(chat, level) => Setting::Alert(*chat, *level),
            PersonalCommand::SetDim(chat, value) => Setting::Dim(*chat, *value),
            PersonalCommand::SetDiscordMe(writer) => Setting::DiscordMe(*writer),
        };
        match encode(&PersonalPayload {
            stamp_ms: context.stamp_ms,
            setting,
        }) {
            Ok(bytes) => DecideResult::Write(bytes),
            Err(_) => DecideResult::Refuse(PersonalRefuse::Encoding),
        }
    }
}
