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
        label: Default::default(),
        text,
        reply_to: reply,
        requested_ms: Some(posted_time_ms),
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        poll: None,
    }
}

/// A message written now. The bodies above are imports with their own time.
pub fn native(text: String, reply: Option<MessageRef>) -> ChatCommand {
    ChatCommand::Post {
        label: Default::default(),
        text,
        reply_to: reply,
        requested_ms: None,
        attachments: None,
        link_preview: None,
        mentioned_member_ids: None,
        poll: None,
    }
}

pub fn edit(target: MessageRef, text: String) -> ChatCommand {
    ChatCommand::Edit {
        mentioned_member_ids: None,
        target,
        text,
        link_preview: None,
        origin: None,
        base: None,
    }
}

pub fn withdraw(target: MessageRef) -> ChatCommand {
    ChatCommand::Delete {
        target,
        for_good: false,
    }
}

pub fn react(target: MessageRef, emoji: String, desired: ReactionState) -> ChatCommand {
    ChatCommand::React {
        target,
        emoji,
        desired,
    }
}

/// Something else that could have been written, so that a reader who does not
/// compare shows it.
pub fn other_text(payload: Vec<u8>) -> Vec<u8> {
    use lalia_proto::chat::ChatPayload;
    let mut other: ChatPayload = lalia_proto::wire::decode(&payload).unwrap();
    match &mut other {
        ChatPayload::Post { text, .. } | ChatPayload::Edit { text, .. } => {
            text.push_str(" damaged")
        }
        ChatPayload::Withdraw { .. }
        | ChatPayload::Reaction { .. }
        | ChatPayload::Vote { .. }
        | ChatPayload::Close { .. }
        | ChatPayload::Unknown(_) => return [payload, vec![0]].concat(),
    }
    lalia_proto::wire::encode(&other).unwrap()
}

pub fn other_signature(envelope: &[u8]) -> [u8; 64] {
    let envelope = lalia_proto::wire::SignedEnvelope::from_bytes(envelope).unwrap();
    let mut signature: [u8; 64] = *envelope.signature;
    signature[17] ^= 1;
    signature
}
