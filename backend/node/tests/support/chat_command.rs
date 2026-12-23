//! Chat fixtures use the app's command path with explicit event IDs for scripted histories.
#![allow(dead_code)]

use std::sync::Arc;

use anyhow::{Result, bail};
use lalia_node::sync::Node;
use lalia_node::{
    AudienceId, ChatCommand, ChatFeature, CommandOutcome, CommandRequest, EventId, MessageRef,
    ReactionState,
};

pub async fn command(
    node: &Arc<Node>,
    chat: AudienceId,
    event: EventId,
    command: ChatCommand,
) -> Result<MessageRef> {
    command_with_id(node, chat, event, hex::encode(event.as_bytes()), command).await
}

pub async fn command_with_id(
    node: &Arc<Node>,
    chat: AudienceId,
    event: EventId,
    action_id: String,
    command: ChatCommand,
) -> Result<MessageRef> {
    let request = CommandRequest {
        chat,
        action_id,
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: Some(event),
        command,
    };
    match node.command::<ChatFeature>(request).await? {
        CommandOutcome::Done {
            device, event_id, ..
        } => Ok(MessageRef { device, event_id }),
        CommandOutcome::Refused(reason) => bail!("{reason}"),
    }
}

pub async fn post(
    node: &Arc<Node>,
    chat: AudienceId,
    event: EventId,
    text: String,
    reply: Option<MessageRef>,
    posted_ms: i64,
) -> Result<MessageRef> {
    command(node, chat, event, post_body(text, reply, posted_ms)).await
}

pub fn post_body(text: String, reply: Option<MessageRef>, posted_time_ms: i64) -> ChatCommand {
    ChatCommand::Post {
        text,
        reply_to: reply,
        requested_ms: Some(posted_time_ms),
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
    }
}

/// A message written now. The bodies above are imports with their own time.
pub fn native(text: String, reply: Option<MessageRef>) -> ChatCommand {
    ChatCommand::Post {
        text,
        reply_to: reply,
        requested_ms: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        bridge_author: None,
    }
}

pub fn edit(target: MessageRef, text: String) -> ChatCommand {
    ChatCommand::Edit {
        target,
        text,
        link_preview: None,
    }
}

pub fn withdraw(target: MessageRef) -> ChatCommand {
    ChatCommand::Delete { target }
}

pub fn react(target: MessageRef, emoji: String, desired: ReactionState) -> ChatCommand {
    ChatCommand::React {
        target,
        emoji,
        desired,
    }
}
