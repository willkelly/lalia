use super::{Frame, Input, Membership, Phase, PostError, PostSource, Preview, State};
use crate::{
    Ack, Envelope, LOCAL, MAX_ENVELOPE, Peer, SAFE_CHAT, blank, safe::Wire, signed::Digest,
};
use std::sync::Arc;

impl State {
    pub(super) fn check_receive(&self, chat: &str, post: Option<&Envelope>) -> Result<(), Ack> {
        if !self.online() {
            return Err(Ack::Deferred {
                reason: "offline".into(),
            });
        }
        if !self.mode.full_for(chat) && !post.is_some_and(Envelope::is_plain_text) {
            return Err(Ack::Deferred {
                reason: "Safe mode accepts only plain text in its own channel".into(),
            });
        }
        Ok(())
    }
}

impl From<PostError> for Ack {
    fn from(error: PostError) -> Self {
        match error {
            PostError::Deferred(reason) => Self::Deferred {
                reason: reason.into(),
            },
            PostError::Invalid(reason) => Self::Rejected {
                reason: reason.into(),
            },
        }
    }
}

impl Peer {
    pub fn restore(&self, mut saved: State) -> Result<State, &'static str> {
        self.check_chat_author()?;
        saved.paired = Some(Arc::new(self.clone()));
        saved.step(Input::Restarted).map(|(state, _)| state)
    }

    // Peer also describes simulator directories where "will" is a valid
    // endpoint. Only paired chat reserves it for the local author.
    fn check_chat_author(&self) -> Result<(), &'static str> {
        if self.remote == LOCAL {
            return Err("remote endpoint conflicts with the local chat author");
        }
        Ok(())
    }

    pub fn filter(&self, input: &mut Input) {
        if !self.trust_recorder
            && let Input::Handoff {
                response: Some(Ack::Accepted { history, .. }),
                ..
            } = input
        {
            *history = false;
        }
    }

    pub fn check(&self, input: &Input) -> Result<(), &'static str> {
        match input {
            Input::Snapshot => Ok(()),
            Input::Edit { .. } | Input::DocSelection { .. } => Ok(()),
            Input::Submit { message } if self.allows(&message.chat) => {
                if message.id.contains(':') {
                    return Err("paired message IDs cannot contain a colon");
                }
                // The signed wire contains the record once, without its
                // local text projection. Scope::check enforces its limit.
                if message.chat != SAFE_CHAT
                    && serde_json::to_vec(message)
                        .map_err(|_| "invalid message")?
                        .len()
                        > MAX_ENVELOPE
                {
                    return Err("message exceeds 64 KiB");
                }
                Ok(())
            }
            Input::Retry { chat, .. } if self.allows(chat) => Ok(()),
            Input::Preview(preview) if self.allows(&preview.chat) => {
                preview.metadata.check_bounds()?;
                if preview.id.contains(':') {
                    return Err("cannot preview another author's post");
                }
                // The post may have used nearly the entire frame for its ID.
                let frame = Frame::Preview {
                    preview: preview.clone(),
                };
                if serde_json::to_vec(&frame)
                    .map_err(|_| "invalid preview")?
                    .len()
                    > MAX_ENVELOPE
                {
                    return Err("preview exceeds 64 KiB");
                }
                Ok(())
            }
            Input::React {
                chat, msg, emoji, ..
            } if self.allows(chat) => {
                // Reserve the largest possible generation and boolean now.
                // A queued change must remain sendable after reconnect.
                let frame = Frame::Reaction {
                    reaction: Membership {
                        chat: chat.clone(),
                        msg: msg.clone(),
                        emoji: emoji.clone(),
                        want: false,
                        generation: u64::MAX,
                    },
                };
                if serde_json::to_vec(&frame)
                    .map_err(|_| "invalid reaction")?
                    .len()
                    > MAX_ENVELOPE
                {
                    return Err("reaction exceeds 64 KiB");
                }
                Ok(())
            }
            _ => Err("unsupported command or chat outside this pairing"),
        }
    }

    fn target(&self, id: &str) -> Result<String, Ack> {
        if let Some((author, id)) = id.split_once(':') {
            if author == self.local && !id.contains(':') && !blank(id) {
                return Ok(id.into());
            }
        } else if !blank(id) {
            return Ok(format!("{}:{id}", self.remote));
        }
        Err(Ack::Rejected {
            reason: "invalid target or unknown author".into(),
        })
    }

    pub fn receive_reaction(&self, state: &State, change: Membership) -> Result<State, Ack> {
        self.check_chat_author().map_err(PostError::Deferred)?;
        state.check_receive(&change.chat, None)?;
        if !self.allows(&change.chat) || blank(&change.emoji) || change.generation == 0 {
            return Err(Ack::Rejected {
                reason: "invalid reaction or conversation".into(),
            });
        }
        let target = self.target(&change.msg)?;
        let mut next = state.clone();
        let row = next.peer_target(&change.chat, &target)?;
        let reaction = row.reaction(change.emoji).map_err(|reason| Ack::Rejected {
            reason: reason.into(),
        })?;
        if change.generation > reaction.remote_generation {
            reaction.remote_generation = change.generation;
            reaction.set(self.remote.clone(), change.want);
        }
        Ok(next)
    }

    // Unlike replies and reactions, posts and previews must name a row
    // owned by the authenticated sender, never a qualified recipient ID.
    fn remote_id(&self, chat: &str, id: &str) -> Result<String, Ack> {
        self.check_chat_author().map_err(PostError::Deferred)?;
        if !self.allows(chat) {
            return Err(Ack::Rejected {
                reason: "the other side has not added this conversation".into(),
            });
        }
        if blank(id) || id.contains(':') {
            return Err(Ack::Rejected {
                reason: "outside the paired conversation".into(),
            });
        }
        Ok(format!("{}:{id}", self.remote))
    }

    pub fn receive_preview(&self, state: &State, preview: Preview) -> Result<State, Ack> {
        state.check_receive(&preview.chat, None)?;
        let id = self.remote_id(&preview.chat, &preview.id)?;
        let mut next = state.clone();
        let row = next
            .find(&preview.chat, &id)
            .map_err(|reason| Ack::Rejected {
                reason: reason.into(),
            })?;
        if row.author() != self.remote || row.phase != Phase::Received {
            return Err(Ack::Rejected {
                reason: "not the post author".into(),
            });
        }
        row.attach_preview(preview, false)
            .map_err(|reason| Ack::Rejected {
                reason: reason.into(),
            })?;
        Ok(next)
    }

    /// Called only with frames from the configured, authenticated endpoint.
    /// The caller may send Accepted only after persisting the returned state.
    pub fn receive(&self, state: &State, message: Envelope) -> Result<State, Ack> {
        state.check_receive(&message.chat, Some(&message))?;
        if message.chat == SAFE_CHAT {
            self.safe_scope(false)?.check(&message, None)?;
        }
        self.insert_received(state, message)
    }

    /// Verify the original bytes once before projecting the sender's ID.
    pub fn receive_safe(&self, state: &State, wire: Wire) -> Result<State, Ack> {
        let message = wire.verify(self.safe_scope(false)?)?;
        state.check_receive(SAFE_CHAT, Some(&message))?;
        self.insert_received(state, message)
    }

    /// Recheck one saved wire without a connection or delivery receipt.
    /// Opaque statements and verified conflicts stay in the inbox by digest.
    /// Only a successful insertion or replay can retire the saved copy.
    pub fn reopen_safe(&self, state: &mut State, wire: &Wire) -> Result<Option<Digest>, Ack> {
        match wire.clone().open(self.safe_scope(false)?) {
            Ok((message, id)) => Ok(self.insert_remote(state, message).err().map(|_| id)),
            Err(error @ Ack::Deferred { .. }) => self.pending_safe_id(wire).map(Some).ok_or(error),
            Err(error) => Err(error),
        }
    }

    fn insert_received(&self, state: &State, message: Envelope) -> Result<State, Ack> {
        let mut next = state.clone();
        self.insert_remote(&mut next, message)?;
        Ok(next)
    }

    fn insert_remote(&self, state: &mut State, mut message: Envelope) -> Result<(), Ack> {
        message.id = self.remote_id(&message.chat, &message.id)?;
        if let Some(target) = &mut message.reply {
            *target = self.target(target)?;
        }
        state.insert(message, PostSource::Peer(self.remote.clone()))?;
        Ok(())
    }
}
