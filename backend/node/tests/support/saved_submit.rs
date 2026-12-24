//! Translate test inputs and typed command outcomes at the API boundary.
use super::model::{Answer, Refusal};
use lalia_node::{ChatCommand, ChatRefuse, CommandOutcome, CommandRefusal, CommandRequest};
use lalia_proto::chat::{ChatPayload, Count, MessageRef, ReactionState};
use lalia_proto::ids::{AudienceId, EventId};
#[path = "saved_profile.rs"]
pub mod profile;
pub use profile::common;
use profile::common::seed_dev;

pub const EPOCH: i64 = 100_000;

#[path = "saved_window.rs"]
mod window;
pub fn pages(
    bound: usize,
    limit: usize,
    fetch: impl Fn(Option<&lalia_node::WindowCursor>, usize) -> lalia_node::WindowPage,
) -> lalia_node::WindowPage {
    let page = window::pages(bound, limit, fetch);
    assert!(!page.has_more, "window failed to terminate");
    page
}

pub fn post(text: String, reply_to: Option<MessageRef>) -> ChatPayload {
    ChatPayload::Post {
        text,
        reply_to,
        posted_time_ms: 1,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
        sent_ms: None,
        count: Some(Count { now: 1, prev: 0 }),
    }
}

/// A post that says which one of its device it is.
pub fn numbered(n: i64, text: String) -> ChatPayload {
    let mut body = post(text, None);
    let ChatPayload::Post { count, .. } = &mut body else {
        unreachable!()
    };
    *count = Some(Count { now: n, prev: 0 });
    body
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Act {
    Post,
    Reply,
    Edit(&'static str),
    React(bool),
    Remove,
}

impl Act {
    pub fn payload(self, target: MessageRef) -> ChatPayload {
        self.at(target, 1)
    }
    pub fn at(self, target: MessageRef, posted_time_ms: i64) -> ChatPayload {
        match self {
            Self::Post | Self::Reply => {
                assert_eq!(posted_time_ms, 1);
                post("body".into(), (self == Self::Reply).then_some(target))
            }
            Self::Edit(s) => ChatPayload::Edit {
                target,
                posted_time_ms,
                text: s.into(),
                link_preview: None,
            },
            Self::React(on) => ChatPayload::Reaction {
                target,
                posted_time_ms,
                emoji: "x".into(),
                desired: if on {
                    ReactionState::Present
                } else {
                    ReactionState::Absent
                },
            },
            Self::Remove => ChatPayload::Withdraw {
                target,
                posted_time_ms,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Written(u64),
    Replayed(u64),
    Refused(Refusal),
}

impl Reply {
    pub fn decision(self) -> Answer {
        match self {
            Self::Written(_) => Answer::Write,
            Self::Replayed(_) => Answer::Retry,
            Self::Refused(r) => Answer::Refuse(r),
        }
    }
}

pub fn request(
    chat: AudienceId,
    action: &str,
    payload: ChatPayload,
) -> CommandRequest<ChatCommand> {
    let command = match payload {
        ChatPayload::Post {
            text,
            reply_to,
            posted_time_ms,
            attachments,
            link_preview,
            mentioned_member_ids,
            bridge_author,
            sent_ms: _,
            count: _,
        } => ChatCommand::Post {
            text,
            reply_to,
            requested_ms: Some(posted_time_ms),
            attachments,
            link_preview,
            mentioned_member_ids,
            bridge_author,
        },
        ChatPayload::Edit {
            target,
            text,
            posted_time_ms: _,
            link_preview,
        } => ChatCommand::Edit {
            target,
            text,
            link_preview,
        },
        ChatPayload::Withdraw {
            target,
            posted_time_ms: _,
        } => ChatCommand::Delete { target },
        ChatPayload::Reaction {
            target,
            emoji,
            desired,
            posted_time_ms: _,
        } => ChatCommand::React {
            target,
            emoji,
            desired,
        },
        ChatPayload::Unknown(_) => unreachable!(),
    };
    CommandRequest {
        chat,
        action_id: action.into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command,
    }
}

/// The secret of a fixture device behind the event ids of its commands.
pub fn event_key(device: u8) -> lalia_contract::EventKey {
    lalia_contract::EventKey::of(common::seed_sk(device).as_bytes())
}

/// The event id that the first fixture device gives this request.
pub fn event<F: lalia_contract::FeatureDef>(req: &CommandRequest<F::Command>) -> EventId {
    match lalia_contract::command_identity::<F>(&event_key(1), req) {
        Ok((event, _)) => event,
        Err(_) => panic!("fixture without a fingerprint"),
    }
}

pub fn reply<R>(
    result: CommandOutcome<R>,
    id: EventId,
    refusal: impl FnOnce(R) -> Refusal,
) -> Reply {
    let why = match result {
        CommandOutcome::Done {
            device,
            event_id,
            nr,
            replayed,
        } => {
            assert_eq!((device, event_id), (seed_dev(1), id));
            assert!(nr > 0);
            let nr = u64::try_from(nr).unwrap();
            return if replayed {
                Reply::Replayed(nr)
            } else {
                Reply::Written(nr)
            };
        }
        CommandOutcome::Refused(reason) => reason,
    };
    Reply::Refused(refused(why, refusal))
}

pub fn refused<R>(why: CommandRefusal<R>, refusal: impl FnOnce(R) -> Refusal) -> Refusal {
    use CommandRefusal::*;
    match why {
        NoAccess => Refusal::Denied,
        NotOpenYet { .. } => Refusal::Preparing,
        NotFound => Refusal::Missing,
        Conflict(_) => Refusal::Conflict,
        FromFuture { .. } => Refusal::Future,
        BaseGone { .. } => Refusal::BaseGone,
        FingerprintMismatch => Refusal::Fingerprint,
        StampOverflow => Refusal::StampOverflow,
        RecordTooLarge(lalia_node::RecordTooLarge { actual, limit }) => {
            panic!("small fixture record {actual} exceeds {limit}")
        }
        Staging(error) => panic!("unexpected staging failure: {error}"),
        Failed => panic!("a rule of the feature panicked"),
        Feature(r) => refusal(r),
        StoreError(_) => Refusal::Save,
    }
}

pub fn chat_refusal(r: ChatRefuse) -> Refusal {
    match r {
        ChatRefuse::Deleted => Refusal::Deleted,
        ChatRefuse::NotCreator => Refusal::NotCreator,
        ChatRefuse::Reaction => Refusal::Reaction,
        ChatRefuse::TargetMissing | ChatRefuse::EncodeFailed => {
            panic!("unexpected feature refusal {r:?}")
        }
    }
}
