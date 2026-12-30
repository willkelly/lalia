//! Chat commands for Send, draft comparisons and submitted answers.
use super::{AttachmentRef, ChatCommand, Directory, MessageRef, Poll, recipients};

/// Without the directory this leaves out all mentions. Used for draft
/// comparisons and for extension answers, which cannot call other members.
pub(super) fn post_command(
    text: String,
    reply_to: Option<MessageRef>,
    attachments: Option<Vec<AttachmentRef>>,
    names: Option<&Directory>,
    poll: Option<Poll>,
) -> ChatCommand {
    let members = names.map(|names| recipients(&text, names));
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
    names: Option<&Directory>,
) -> ChatCommand {
    ChatCommand::Edit {
        target,
        mentioned_member_ids: names.map(|names| recipients(&text, names)),
        text,
        link_preview: None,
        origin: None,
        base,
    }
}
