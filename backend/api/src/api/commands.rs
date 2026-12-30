//! Preparing and running commands, including draft comparisons and submitted answers.
use super::{
    AnswerDto, ApiError, AttachmentRef, AudienceId, ChatCommand, CommandOutcome, CommandRefusal,
    CommandRequest, Directory, FeatureDef, MessageRef, Poll, message_id, recipients, refusal,
    refused, runtime, session_and_aud,
};

pub(super) fn request_of<C>(chat: AudienceId, action_id: String, command: C) -> CommandRequest<C> {
    CommandRequest {
        chat,
        action_id,
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command,
    }
}

pub(super) fn run<F: FeatureDef>(
    session_id: u64,
    chat_id_hex: &str,
    action_id: String,
    command: F::Command,
) -> Result<AnswerDto, ApiError>
where
    F::Command: Send + 'static,
    F::Refuse: crate::error::Reason + Send + 'static,
{
    run_on::<F>(
        session_id,
        chat_id_hex,
        action_id,
        None,
        command,
        Vec::new(),
    )
}

/// `base` is the `changed` of the row that the person saw. The files that wait
/// under the numbers `waiting` go with it.
pub(super) fn run_on<F: FeatureDef>(
    session_id: u64,
    chat_id_hex: &str,
    action_id: String,
    base: Option<i64>,
    command: F::Command,
    waiting: Vec<u32>,
) -> Result<AnswerDto, ApiError>
where
    F::Command: Send + 'static,
    F::Refuse: crate::error::Reason + Send + 'static,
{
    let (rt, chat) = session_and_aud(session_id, "chat_id", chat_id_hex)?;
    let target = F::command_target(&command);
    let permanent = F::erase_post(&command).is_some();
    let request = CommandRequest {
        base_nr: base,
        ..request_of(chat, action_id, command)
    };
    let outcome = runtime()
        .block_on(rt.node.command_with::<F>(request, waiting))
        .map_err(|e| e.to_string())?;
    let (item, entry, nr) = match outcome {
        CommandOutcome::Done {
            device,
            event_id,
            nr,
            ..
        } => (
            Some(target.saved_item(device, event_id)),
            Some(message_id(MessageRef { device, event_id })),
            Some(nr),
        ),
        CommandOutcome::Refused(refusal) => {
            let changed = permanent
                && matches!(
                    refusal,
                    CommandRefusal::NotFound
                        | CommandRefusal::Deleted
                        | CommandRefusal::NoAccess
                        | CommandRefusal::NotOpenYet { .. }
                        | CommandRefusal::Feature(_)
                );
            let mut answer = refused(&rt, refusal);
            if changed {
                let (kind, reason) = refusal::changed_post();
                answer.refusal = Some(kind);
                answer.reason = reason;
            }
            return Ok(answer);
        }
    };
    Ok(AnswerDto {
        state_rev: *rt.node.watch_state().borrow(),
        item: item.map(hex::encode),
        entry,
        nr,
        refusal: None,
        reason: String::new(),
    })
}

/// Without the directory this leaves out all mentions. Used for draft
/// comparisons and for extension answers, which cannot call other members.
pub(super) fn post_command(
    text: String,
    reply_to: Option<MessageRef>,
    attachments: Option<Vec<AttachmentRef>>,
    names: Option<(&str, &Directory)>,
    poll: Option<Poll>,
) -> ChatCommand {
    let members = names.map(|(outside_code, names)| recipients(outside_code, names));
    ChatCommand::Post {
        label: Default::default(),
        text,
        reply_to,
        requested_ms: None,
        attachments,
        link_preview: None,
        mentioned_member_ids: members.filter(|m| !m.is_empty()),
        poll,
    }
}

#[cfg(any(test, feature = "test-support", feature = "installed-extensions"))]
pub(super) fn answer_command(text: String, package: &[u8]) -> Option<ChatCommand> {
    let mut post = post_command(text, None, None, None, None);
    let ChatCommand::Post { label, .. } = &mut post else {
        unreachable!()
    };
    *label = lalia_node::PostLabel::from_package(package)?;
    Some(post)
}

pub(super) fn edit_command(
    target: MessageRef,
    text: String,
    base: Option<[u8; 32]>,
    names: Option<(&str, &Directory)>,
) -> ChatCommand {
    ChatCommand::Edit {
        target,
        mentioned_member_ids: names.map(|(outside_code, names)| recipients(outside_code, names)),
        text,
        link_preview: None,
        origin: None,
        base,
    }
}
