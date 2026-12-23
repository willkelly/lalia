//! Use the same feature command transaction for every writable audience.
use super::*;
use crate::publish::{self, StageEntryParams};
use crate::{ChatAuthorId, CommandActor, CommandOutcome, CommandRequest, StageError};
use lalia_contract::EventKey;
use lalia_proto::ids::Nonce;
use lalia_proto::sync::Hour;
use lalia_proto::wire::WireError;

impl Node {
    pub async fn command<F: FeatureDef>(
        &self,
        request: CommandRequest<F::Command>,
    ) -> Result<CommandOutcome<F::Refuse>>
    where
        F::Command: Send + 'static,
        F::Refuse: Send + 'static,
    {
        self.input(move |s| s.restage(|s| s.command::<F>(&request)))
            .await
    }
}

impl State {
    pub(super) fn command<F: FeatureDef>(
        &mut self,
        request: &CommandRequest<F::Command>,
    ) -> Result<CommandOutcome<F::Refuse>> {
        let a = request.chat;
        let read = self.store.sync()?;
        let trust = read.trust().clone();
        let actor = CommandActor {
            author: self
                .store
                .local_author()
                .unwrap_or(ChatAuthorId::Device(self.local)),
            device: self.local,
            event_key: EventKey::of(self.signing.as_bytes()),
            action_id: request.action_id.clone(),
        };
        // T2 checks the receipt before access. Only consult these inputs
        // inside its staging callback, so even a revoked author can replay.
        let inputs = read
            .readers(a)
            .and_then(|readers| self.keys().map(|keys| (readers, keys)));
        let mut staging = false;
        let now = self.clock.now_ms();
        let (outcome, committed, result) = self.store.execute_command_tx::<F, _>(
            request,
            &actor,
            now,
            |event_id, plaintext, author_seq| {
                staging = true;
                let (readers, keys) = inputs
                    .as_ref()
                    .map_err(|e| WireError::Decode(e.to_string()))?;
                // The stamp was chosen by the feature transaction.
                let hour = Hour::from_stamp(F::aim(plaintext).1)
                    .ok_or_else(|| WireError::Decode("invalid assigned timestamp".into()))?;
                publish::stage(StageEntryParams {
                    trust: &trust,
                    readers,
                    hour,
                    keys: keys.as_deref(),
                    signing_key: &self.signing,
                    audience_id: a,
                    event_id,
                    feature: F::LABEL,
                    blob_hash: F::command_blob_hash(&request.command),
                    author_seq,
                    stream_id: self.stream_id,
                    plaintext,
                    entropy: os_bytes().map_err(|_| StageError::EntropyUnavailable)?,
                    nonce: Nonce::from_bytes(
                        os_bytes().map_err(|_| StageError::EntropyUnavailable)?,
                    ),
                })
            },
        );
        if let Some(committed) = committed {
            self.after_commit(&result, Some(committed));
        } else if let CommandOutcome::Done {
            device,
            event_id,
            replayed: true,
            ..
        } = &outcome
        {
            self.check_winner(a, *device, *event_id)?;
        } else if staging && let Err(error) = inputs {
            return Err(error);
        }
        Ok(outcome)
    }
}
