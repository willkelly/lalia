//! Reactions travel as ordinary encrypted General history. Receipts
//! belong to the local installation and can change without a new post.
use super::*;
use lalia_core::{
    GENERAL_CHAT, LOCAL,
    history::channel::{Reaction, Reactions},
};
use serde_json::{Value, json};

pub(super) struct Projection {
    tip: Id,
    last: Option<Id>,
    view: Reactions,
}

impl Chat {
    pub(in crate::network) fn react(
        &mut self,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        opid: String,
        change: Reaction,
    ) -> Result<()> {
        if self.position.is_none() {
            return Err(super::super::PAUSED.into());
        }
        let grant = directory
            .local_grant(history.local)
            .ok_or("No permission to react")?;
        let received = now();
        let message = Envelope {
            id: opid,
            chat: GENERAL_CHAT.into(),
            text: "reaction".into(),
            reply: None,
            ts: Some(received),
            extensions: Default::default(),
        };
        let inner = Zeroizing::new(
            self.channel
                .compose_reaction(&directory.roster, &grant, key, &message, change)
                .map_err(|_| "Cannot apply this reaction to that General message.")?,
        );
        self.commit_local(history, directory, key, &inner, received)
    }

    pub(in crate::network) fn decorate_reactions(
        &mut self,
        snapshot: &mut Value,
        directory: &Directory,
        history: &History,
        editable: bool,
    ) -> io::Result<()> {
        let roster = &directory.roster;
        if !roster.general_reactions() {
            self.reactions = None;
            return Ok(());
        }
        let Some(local) = roster
            .historical_account(history.local.as_bytes())
            .and_then(|a| roster.stable_account(&a))
        else {
            return Ok(());
        };
        snapshot["reactions"] = json!(editable && self.position.is_some());
        let tip = roster.tip();
        let last = self.feed.ids().next_back().copied();
        if self
            .reactions
            .as_ref()
            .is_none_or(|p| p.tip != tip || p.last != last)
        {
            self.reactions = Some(Projection {
                tip,
                last,
                view: self.channel.reactions(roster).map_err(invalid)?,
            });
        }
        let view = &self.reactions.as_ref().unwrap().view;
        for row in snapshot["rows"].as_array_mut().unwrap() {
            if row["chat"] != GENERAL_CHAT || !row["gap"].is_null() {
                continue;
            }
            let mut event = [0; 32];
            hex::decode_to_slice(row["event_id"].as_str().unwrap(), &mut event).map_err(invalid)?;
            for (emoji, states) in view.for_post(&event) {
                let mut members = Vec::new();
                let mut pending = false;
                for state in states {
                    pending |= self.unsent(&state.event);
                    if state.want {
                        members.push(if state.account == local {
                            LOCAL.to_owned()
                        } else {
                            hex::encode(state.account)
                        });
                    }
                }
                if pending || !members.is_empty() {
                    row["reactions"][emoji] = json!({"members":members, "pending":pending});
                }
            }
        }
        Ok(())
    }
}
