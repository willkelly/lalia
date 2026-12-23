//! Each setting occupies one member slot. T4 delivers winning entries in
//! signed order; the last winner supplies the row and its summary effect.
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
    ItemStatus, Reduction, ReductionPlan, SummaryEffect, SummaryEffectFn, SummaryFlag,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::AudienceId;
use lalia_proto::personal::{ItemRef, PersonalPayload, Setting};
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::{decode, encode};

pub struct PersonalFeature;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersonalCommand {
    SetMute(AudienceId, bool),
    SetDim(AudienceId, bool),
    MarkRead(AudienceId, ItemRef),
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
    own: i64,
    data: Vec<u8>,
    effect: Option<SummaryEffect>,
}

const MUTE: &str = "mute";
const DIM: &str = "dim";
const READ: &str = "read";

fn slot(op: &str, chat: AudienceId) -> Vec<u8> {
    [op.as_bytes(), b"/", chat.as_bytes()].concat()
}

impl FeatureDef for PersonalFeature {
    type Command = PersonalCommand;
    type State = PersonalState;
    type Decoded = Option<SummaryEffect>;
    type Refuse = PersonalRefuse;
    const LABEL: FeatureLabel = FeatureLabel::Personal;
    const VIEW_VERSION: u32 = 1;
    const REDUCTION: Option<ReductionPlan<Self::Decoded>> = Some(ReductionPlan {
        roles: &[Reduction::LastPerGroup],
        role: |_| 0,
        group: |_| &[],
    });
    const SUMMARY_EFFECT: Option<SummaryEffectFn<Self::State>> = Some(|state| state.effect.clone());

    fn aim(payload: &[u8]) -> (ItemAim, i64, Self::Decoded) {
        let PersonalPayload { stamp_ms, setting } = match decode(payload) {
            Ok(value) => value,
            Err(_) => {
                let signed_time_ms = PersonalPayload::readable_stamp(payload);
                return (ItemAim::Damaged { signed_time_ms }, 0, None);
            }
        };
        let (op, effect) = match setting {
            Setting::Mute(chat, value) => {
                (MUTE, SummaryEffect::Flag(chat, SummaryFlag::Muted, value))
            }
            Setting::Dim(chat, value) => {
                (DIM, SummaryEffect::Flag(chat, SummaryFlag::Dimmed, value))
            }
            Setting::Read(chat, item) => (READ, SummaryEffect::ReadThrough(chat, item)),
            Setting::Unknown(_) => {
                return (
                    ItemAim::ForwardUnknown {
                        signed_time_ms: Some(stamp_ms),
                    },
                    stamp_ms,
                    None,
                );
            }
        };
        (
            ItemAim::Slot(slot(op, effect.target())),
            stamp_ms,
            Some(effect),
        )
    }

    fn start(_: Option<&ItemEntry<'_, Self::Decoded>>) -> Option<Self::State> {
        Some(PersonalState::default())
    }

    fn add(state: &mut Self::State, entry: &ItemEntry<'_, Self::Decoded>) {
        state.stamp = entry.stamp_ms;
        state.own = entry.stamp_ms.min(entry.received_ms);
        state.data = entry.payload.to_vec();
        state.effect.clone_from(&entry.decoded);
    }

    fn show(state: &Self::State, _: Option<AuthorId>) -> ItemRowView {
        ItemRowView {
            status: ItemStatus::Shown,
            stamp: state.stamp,
            own: state.own,
            time: state.own,
            after: None,
            unread: 0,
            changed: 0,
            data: state.data.clone(),
            text: None,
        }
    }

    fn verify_read_content(plain: &[u8], view: &ItemRowView) -> bool {
        plain == view.data
    }

    fn command_op(cmd: &Self::Command) -> &'static str {
        match cmd {
            PersonalCommand::SetMute(..) => MUTE,
            PersonalCommand::SetDim(..) => DIM,
            PersonalCommand::MarkRead(..) => READ,
        }
    }

    fn command_target(cmd: &Self::Command) -> CommandTarget {
        let (chat, refers) = match cmd {
            PersonalCommand::SetMute(chat, _) | PersonalCommand::SetDim(chat, _) => (*chat, None),
            PersonalCommand::MarkRead(chat, item) => (*chat, Some((*chat, item.clone()))),
        };
        CommandTarget::Slot {
            name: slot(Self::command_op(cmd), chat),
            refers,
        }
    }

    fn command_fingerprint(cmd: &Self::Command) -> Result<Vec<u8>, Self::Refuse> {
        match cmd {
            PersonalCommand::SetMute(_, value) | PersonalCommand::SetDim(_, value) => {
                Ok(vec![u8::from(*value)])
            }
            PersonalCommand::MarkRead(_, item) => {
                encode(item).map_err(|_| PersonalRefuse::Encoding)
            }
        }
    }

    fn decide(
        _: Option<&Self::State>,
        _: Option<&Self::State>,
        context: &CommandContext<'_>,
        cmd: &Self::Command,
    ) -> DecideResult<Self::Refuse> {
        let setting = match cmd {
            PersonalCommand::MarkRead(chat, requested) => {
                let item = match &context.read {
                    Some(lalia_contract::ReadContext {
                        requested_nr,
                        prior: Some((prior, nr)),
                    }) if nr > requested_nr => prior,
                    _ => requested,
                };
                Setting::Read(*chat, item.clone())
            }
            PersonalCommand::SetMute(chat, value) => Setting::Mute(*chat, *value),
            PersonalCommand::SetDim(chat, value) => Setting::Dim(*chat, *value),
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
