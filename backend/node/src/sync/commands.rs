//! Use the same feature command transaction for every writable audience.
use super::*;
use crate::publish::{self, StageEntryParams};
use crate::{ChatAuthorId, CommandActor, CommandOutcome, CommandRequest, StageError};
use lalia_contract::EventKey;
use lalia_core::tx::CommandSource;
use lalia_proto::ids::Nonce;
use lalia_proto::sync::Hour;
use lalia_proto::sync_gate::FeatureLabel;
use lalia_proto::wire::WireError;

/// A fresh command answer needs the same live submission through commit.
/// Called with the writer locked; do not wait for a lock held by a node caller.
pub trait PostingConsent: Send + 'static {
    fn hold(&self) -> Option<impl Sized + '_>;
}

impl Node {
    /// A used post ID cannot request fresh random bytes, even privately.
    pub fn can_draw(&self, chat: AudienceId, id: &str, post: bool) -> Result<bool> {
        let s = self.state.lock()?;
        Ok(!s.store.post_id_used(chat, id)?
            && !s.stopped
            && !s.work.read_failed
            && if post {
                s.can_save(chat)?
            } else {
                app_writer::can_read(s.store.sync()?.trust(), s.local, Some(chat))
            })
    }

    /// Reuse the Chat transaction and its receipt, without an App budget.
    /// None is a lookup only, e.g. after a lost reply.
    pub async fn post_answer(
        &self,
        request: CommandRequest<crate::ChatCommand>,
        consent: Option<impl PostingConsent>,
    ) -> Result<CommandOutcome<crate::ChatRefuse>> {
        ensure!(matches!(request.command, crate::ChatCommand::Post { .. }));
        self.input(move |s| {
            s.restage(|s| {
                if s.store.post_id_used(request.chat, &request.action_id)? {
                    return s.command::<crate::ChatFeature>(&request, &[]);
                }
                let denied = || Ok(CommandOutcome::Refused(CommandRefusal::NoAccess));
                if s.stopped || s.work.read_failed || !s.can_save(request.chat)? {
                    return denied();
                }
                let Some(_guard) = consent.as_ref().and_then(PostingConsent::hold) else {
                    return denied();
                };
                s.command::<crate::ChatFeature>(&request, &[])
            })
        })
        .await
    }

    pub async fn command<F: FeatureDef>(
        &self,
        request: CommandRequest<F::Command>,
    ) -> Result<CommandOutcome<F::Refuse>>
    where
        F::Command: Send + 'static,
        F::Refuse: Send + 'static,
    {
        self.command_with::<F>(request, Vec::new()).await
    }

    /// The same, and the files that wait under these numbers go with it, one
    /// for each that it names.
    pub async fn command_with<F: FeatureDef>(
        &self,
        request: CommandRequest<F::Command>,
        waiting: Vec<u32>,
    ) -> Result<CommandOutcome<F::Refuse>>
    where
        F::Command: Send + 'static,
        F::Refuse: Send + 'static,
    {
        self.input(move |s| s.restage(|s| s.command::<F>(&request, &waiting)))
            .await
    }
}

impl Node {
    /// Write many messages of this device as one signed record, for the import.
    /// The answer names those that were not here yet.
    pub async fn write_page(
        &self,
        chat: AudienceId,
        draft: Vec<(EventId, Vec<u8>)>,
    ) -> Result<Vec<EventId>> {
        self.input(move |s| s.restage(|s| s.write_page(chat, &draft)))
            .await
    }

    /// Write what these commands make as one signed record: new items of an
    /// earlier time, the oldest first. The answer says how many of them are here
    /// now, from the first on. The next ones belong into another page, and one
    /// that is too large for any goes alone: then the answer is 0.
    pub async fn import<F: FeatureDef>(
        &self,
        chat: AudienceId,
        items: Vec<(EventId, F::Command)>,
    ) -> Result<Result<usize, CommandRefusal<F::Refuse>>>
    where
        F::Command: Send + 'static,
        F::Refuse: Send + 'static,
    {
        self.input(move |s| s.restage(|s| s.import::<F>(chat, &items)))
            .await
    }
}

impl State {
    pub(super) fn command<F: FeatureDef>(
        &mut self,
        request: &CommandRequest<F::Command>,
        waiting: &[u32],
    ) -> Result<CommandOutcome<F::Refuse>> {
        self.command_from::<F>(request, waiting, None)
            .map(|(outcome, _)| outcome)
    }

    pub(super) fn command_from<F: FeatureDef>(
        &mut self,
        request: &CommandRequest<F::Command>,
        waiting: &[u32],
        grant: Option<app_writer::Budget<F::Refuse>>,
    ) -> Result<(CommandOutcome<F::Refuse>, Option<u64>)> {
        let a = request.chat;
        let read = self.store.sync()?;
        let trust = read.trust().clone();
        let actor = self.actor(request.action_id.clone());
        // T2 checks the receipt before access. Only consult these inputs
        // inside its staging callback, so even a revoked author can replay.
        let inputs = read
            .readers(a)
            .and_then(|readers| self.keys().map(|keys| (readers, keys)));
        let mut staged = None;
        let mut over_budget = false;
        let mut consulted = false;
        let now = self.clock.now_ms();
        let (outcome, committed, result) = self.store.execute_command_tx::<F, _>(
            request,
            grant
                .as_ref()
                .map_or(CommandSource::Ordinary, app_writer::Budget::source),
            waiting,
            &actor,
            now,
            |event_id, plaintext, author_seq, erase| {
                let stamp = F::aim(plaintext).1;
                consulted = true;
                let (readers, keys) = inputs
                    .as_ref()
                    .map_err(|e| WireError::Decode(e.to_string()))?;
                // The stamp was chosen by the feature transaction.
                let hour = Hour::from_stamp(stamp)
                    .ok_or_else(|| WireError::Decode("invalid assigned timestamp".into()))?;
                let write = publish::stage(StageEntryParams {
                    trust: &trust,
                    readers,
                    hour,
                    keys: keys.as_deref(),
                    signing_key: &self.signing,
                    audience_id: a,
                    event_id,
                    feature: F::LABEL,
                    author_seq,
                    stream_id: self.stream_id,
                    plaintext,
                    erase: grant
                        .as_ref()
                        .map(app_writer::Budget::erase)
                        .unwrap_or_else(|| erase.clone()),
                    entropy: self
                        .entropy
                        .bytes()
                        .map_err(|_| StageError::EntropyUnavailable)?,
                    nonce: Nonce::from_bytes(
                        self.entropy
                            .bytes()
                            .map_err(|_| StageError::EntropyUnavailable)?,
                    ),
                })?;
                if let Some(budget) = &grant {
                    let actual = lalia_proto::seal::signed_content_len(&write.entry.envelope);
                    let limit = usize::try_from(budget.remaining()).unwrap_or(usize::MAX);
                    if actual > limit {
                        over_budget = true;
                        return Err(WireError::RecordTooLarge(crate::RecordTooLarge {
                            actual,
                            limit,
                        })
                        .into());
                    }
                    staged = Some(u64::try_from(actual).unwrap());
                }
                Ok(write)
            },
        );
        if let Some(committed) = committed {
            self.after_commit(&result, Some(committed), None);
            return Ok((outcome, staged));
        } else if over_budget
            && let Some(budget) = grant
            && matches!(
                outcome,
                CommandOutcome::Refused(CommandRefusal::RecordTooLarge(_))
            )
        {
            return Ok((
                CommandOutcome::Refused(CommandRefusal::Feature(budget.full())),
                None,
            ));
        } else if let CommandOutcome::Done {
            device,
            event_id,
            replayed: true,
            ..
        } = &outcome
        {
            self.check_winner(a, *device, *event_id)?;
        } else if consulted && let Err(error) = inputs {
            return Err(error);
        }
        Ok((outcome, None))
    }

    fn actor(&self, action_id: String) -> CommandActor {
        CommandActor {
            author: self
                .store
                .local_author()
                .unwrap_or(ChatAuthorId::Device(self.local)),
            device: self.local,
            event_key: EventKey::of(self.signing.as_bytes()),
            action_id,
        }
    }

    fn import<F: FeatureDef>(
        &mut self,
        a: AudienceId,
        items: &[(EventId, F::Command)],
    ) -> Result<Result<usize, CommandRefusal<F::Refuse>>> {
        let (now, actor) = (self.clock.now_ms(), self.actor(String::new()));
        let mut draft = Vec::new();
        for (event, command) in items {
            match self.store.imported::<F>(&actor, *event, now, command) {
                Ok(payload) => draft.push((*event, payload)),
                Err(why) => return Ok(Err(why)),
            }
        }
        draft.truncate(lalia_core::fitting(&draft));
        self.write_page(a, &draft)?;
        Ok(Ok(draft.len()))
    }

    fn write_page(&mut self, a: AudienceId, draft: &[(EventId, Vec<u8>)]) -> Result<Vec<EventId>> {
        let read = self.store.sync()?;
        let (trust, readers) = (read.trust().clone(), read.readers(a)?);
        let keys = self.keys()?;
        let author = self
            .store
            .local_author()
            .unwrap_or(ChatAuthorId::Device(self.local));
        let event_id = EventId::from_bytes(self.entropy.bytes()?);
        let (entropy, nonce) = (self.entropy.bytes()?, self.entropy.bytes()?);
        let writer = (a, self.local, author);
        let (written, keys, result) = self.store.write_page(writer, event_id, draft, |page| {
            publish::stage(StageEntryParams {
                trust: &trust,
                readers: &readers,
                hour: page.hour,
                keys: keys.as_deref(),
                signing_key: &self.signing,
                audience_id: a,
                event_id,
                feature: FeatureLabel::Page,
                author_seq: page.sequence,
                stream_id: self.stream_id,
                plaintext: &page.packed,
                erase: Default::default(),
                entropy,
                nonce: Nonce::from_bytes(nonce),
            })
        })?;
        self.after_commit(&result, keys, None);
        Ok(written)
    }

    /// The core checked the original under this writer lock. It checks
    /// the same work again on commit, including the signed names.
    pub(super) fn stage_leftover(
        &self,
        plan: &mut TxPlan,
        a: AudienceId,
        edit: lalia_core::sync::Leftover,
    ) -> Result<()> {
        use lalia_proto::chat::{ChatPayload, author_of};
        let read = self.store.sync()?;
        let now = lalia_contract::clock_reading(self.clock.now_ms());
        let payload = lalia_proto::wire::encode(&ChatPayload::Withdraw {
            posted_time_ms: now,
            target: edit.target,
        })?;
        let event_id = EventId::from_bytes(self.entropy.bytes()?);
        let write = publish::stage(StageEntryParams {
            trust: read.trust(),
            readers: &read.readers(a)?,
            hour: Hour::from_stamp(now).context("invalid erase time")?,
            keys: self.keys()?.as_deref(),
            signing_key: &self.signing,
            audience_id: a,
            event_id,
            feature: FeatureLabel::Chat,
            author_seq: edit.sequence,
            stream_id: self.stream_id,
            plaintext: &payload,
            erase: edit.erase,
            entropy: self.entropy.bytes()?,
            nonce: Nonce::from_bytes(self.entropy.bytes()?),
        })
        .map_err(|e| anyhow::anyhow!("cannot erase edit: {e}"))?;
        plan.key_base = write.key_book.as_ref().map(|_| read.key_base());
        plan.key_book = write.key_book;
        plan.shared_records = write.wraps;
        plan.accepted.push((
            FeatureLabel::Chat,
            lalia_contract::AcceptedInput {
                chat: a,
                device: self.local,
                event_id,
                author: author_of(read.trust().roster(), self.local),
                signed_time_ms: Some(now),
                payload,
            },
            write.entry,
        ));
        Ok(())
    }
}
