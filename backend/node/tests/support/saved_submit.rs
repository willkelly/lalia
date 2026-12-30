//! Translate test inputs and typed command outcomes at the API boundary.
use super::model::Refusal;
pub use crate::profile;
use lalia_node::{ChatCommand, ChatRefuse, CommandRefusal, CommandRequest};
use lalia_proto::chat::{ChatPayload, Count, MessageRef};
use lalia_proto::ids::{AudienceId, EventId};
pub use profile::common;

#[path = "saved_window.rs"]
pub(super) mod window;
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
        label: Default::default(),
        text,
        reply_to,
        posted_time_ms: 1,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        origin: None,
        sent_ms: None,
        count: Some(Count { now: 1, prev: 0 }),
        poll: None,
    }
}

pub fn request(
    chat: AudienceId,
    action: &str,
    payload: ChatPayload,
) -> CommandRequest<ChatCommand> {
    let command = match payload {
        ChatPayload::Post {
            label,
            text,
            reply_to,
            posted_time_ms,
            attachments,
            link_preview,
            mentioned_member_ids,
            origin: _,
            sent_ms: _,
            count: _,
            poll,
        } => ChatCommand::Post {
            label,
            text,
            reply_to,
            requested_ms: Some(posted_time_ms),
            attachments,
            link_preview,
            mentioned_member_ids,
            poll,
        },
        ChatPayload::Edit {
            target,
            text,
            posted_time_ms: _,
            link_preview,
            mentioned_member_ids,
            origin,
        } => ChatCommand::Edit {
            target,
            text,
            link_preview,
            mentioned_member_ids,
            origin,
            base: None,
        },
        ChatPayload::Withdraw {
            target,
            posted_time_ms: _,
        } => ChatCommand::Delete {
            target,
            for_good: false,
        },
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
        ChatPayload::Vote {
            target, choices, ..
        } => ChatCommand::Vote { target, choices },
        ChatPayload::Close { target, closed, .. } => ChatCommand::Close { target, closed },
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

pub fn refused<R>(why: CommandRefusal<R>, refusal: impl FnOnce(R) -> Refusal) -> Refusal {
    use CommandRefusal::*;
    match why {
        NoAccess => Refusal::Denied,
        NotOpenYet { .. } => Refusal::Preparing,
        NotFound => Refusal::Missing,
        Deleted => Refusal::Deleted,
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
        StoreError(_) | DiskFull => Refusal::Save,
    }
}

pub fn chat_refusal(r: ChatRefuse) -> Refusal {
    match r {
        ChatRefuse::Deleted => Refusal::Deleted,
        ChatRefuse::NotCreator => Refusal::NotCreator,
        ChatRefuse::NotABridge => Refusal::NotABridge,
        ChatRefuse::Reaction => Refusal::Reaction,
        ChatRefuse::Newer => Refusal::Feature("newer text"),
        ChatRefuse::BadPoll => Refusal::Feature("bad poll"),
        ChatRefuse::NotPoll => Refusal::Feature("no poll"),
        ChatRefuse::PollClosed => Refusal::Feature("closed poll"),
        ChatRefuse::BadVote => Refusal::Feature("bad vote"),
        // No command of these histories carries a base.
        ChatRefuse::Changed
        | ChatRefuse::TargetMissing
        | ChatRefuse::NewerPoll
        | ChatRefuse::EncodeFailed => {
            panic!("unexpected feature refusal {r:?}")
        }
    }
}
