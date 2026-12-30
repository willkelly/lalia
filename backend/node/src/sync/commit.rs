//! Stage against the writer's current snapshot. No task or callback can
//! observe an intermediate authority, including during damage withdrawal.
use super::pairs::Key;
use super::*;
use lalia_core::sync::{Incoming, Leave, Plaintext, Receipt};
use lalia_proto::page::most;
use lalia_proto::sync::{Outcome, Receive, Session};
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody, FeatureLabel};
use lalia_proto::trust::{DmBody, Event, Source, SyncScope};
use lalia_proto::wire::decode;

/// The pair that saves this on its way. Its end speaks for itself.
fn session(action: &Action) -> Option<Key> {
    match action {
        Action::Trust { origin, .. } | Action::Record { origin, .. } => {
            origin.map(|s| (s.peer, s.audience))
        }
        Action::Credit { session, .. } => Some((session.peer, session.audience)),
        Action::Restarted { audience, peer, .. } => Some((*peer, *audience)),
        Action::Leave { .. }
        | Action::Damage(_)
        | Action::Confirm { .. }
        | Action::Share { .. }
        | Action::Page { .. }
        | Action::Complete { .. } => None,
    }
}

fn signing(error: trust::TrustError) -> anyhow::Error {
    anyhow::anyhow!("could not sign membership: {error:?}")
}

impl Node {
    pub async fn apply_roster(&self, envelope: SignedEnvelope) -> Result<Change> {
        self.input(move |s| {
            let event = Event::Roster(envelope);
            s.authority(event, None)
        })
        .await
    }

    /// The first roster of a store. See `TxPlan` for `own_after`.
    pub async fn apply_offer(
        &self,
        envelope: SignedEnvelope,
        own_after: Option<u64>,
    ) -> Result<()> {
        self.input(move |s| {
            s.restage(|s| {
                let event = Event::Roster(envelope.clone());
                let staged = s.store.sync()?.stage(event)?;
                s.commit(TxPlan {
                    sync: Some(Action::Trust {
                        staged,
                        origin: None,
                    }),
                    own_after,
                    ..Default::default()
                })?;
                Ok(())
            })
        })
        .await
    }

    pub async fn create_dm(&self, body: DmBody) -> Result<Change> {
        self.input(move |s| {
            let read = s.store.sync()?;
            let owner = read
                .trust()
                .roster()
                .active_principal(s.local)
                .map_err(|reason| anyhow::anyhow!("{reason}"))?;
            ensure!(body.persons().contains(&owner), "not a participant");
            let audience = body.id();
            // Serialize lookup with creation and Introduce. A temporarily
            // unwitnessed body already identifies the chat. Attestation
            // comes from the ordinary worker or a new Introduce.
            if let Some(saved) = read.trust().body(audience) {
                if audience.is_direct_dm_id() && saved == &body {
                    return Ok(Change::Unchanged);
                }
                return Err(crate::DmError::AudienceIdCollision(audience).into());
            }
            for &person in body.persons() {
                if !read.trust().roster().is_member_active(person) {
                    return Err(crate::DmError::InactiveOrUnknownParticipant(person).into());
                }
            }
            let attestation = trust::sign_attestation(&s.signing, audience).map_err(signing)?;
            let event = Event::Introduce {
                audience,
                body,
                attestation,
                source: Source::Local,
            };
            s.authority(event, None)
        })
        .await
    }

    pub async fn confirm_reader(
        &self,
        audience: AudienceId,
        reader: DeviceId,
    ) -> Result<Confirmation> {
        self.input(move |s| {
            s.restage(|s| {
                Ok(s.apply(Action::Confirm { audience, reader })?
                    .sync
                    .confirmation
                    .expect("Confirm always returns a decision"))
            })
        })
        .await
    }

    pub async fn leave(&self, audience: AudienceId, request: Leave) -> Result<Receipt> {
        self.input(move |s| {
            s.restage(|s| {
                let read = s.store.sync()?;
                if let Some(receipt) = read.receipt(audience, &request)? {
                    return Ok(receipt);
                }
                let envelope = read
                    .trust()
                    .sign_left(&s.signing, audience)
                    .map_err(signing)?;
                let staged = read.stage(Event::DmControl { audience, envelope })?;
                let action = Action::Leave {
                    staged,
                    request: request.clone(),
                };
                Ok(s.apply(action)?
                    .sync
                    .leave_receipt
                    .expect("Leave always returns a receipt"))
            })
        })
        .await
    }
}

/// How many of these records are saved in one commit. The limit counts messages,
/// so that no page holds up what a person does. A page alone is never too much.
fn commit_of(records: &[SignedEnvelope]) -> usize {
    let mut messages = 0;
    let fits = records.iter().take_while(|record| {
        messages += most(feature_of(record));
        messages <= lalia_proto::sync::T
    });
    fits.count().max(1)
}

fn feature_of(record: &SignedEnvelope) -> FeatureLabel {
    (record.domain == DOMAIN_ENTRY)
        .then(|| decode::<EncryptedEntryBody>(&record.payload).ok()?.feature)
        .flatten()
        .unwrap_or(FeatureLabel::Chat)
}

impl State {
    pub(super) fn attest(&mut self, audience: AudienceId) -> Result<()> {
        if self.store.sync()?.trust().needs_attestation(audience) {
            let envelope = trust::sign_attestation(&self.signing, audience).map_err(signing)?;
            self.authority(Event::DmControl { audience, envelope }, None)?;
        }
        Ok(())
    }

    pub(super) fn authority(&mut self, event: Event, origin: Option<Session>) -> Result<Change> {
        self.restage(|s| {
            let staged = s.store.sync()?.stage(event.clone())?;
            // Even an ignored roster can contain warnings worth showing.
            let change = staged.change().clone();
            s.apply(Action::Trust { staged, origin })?;
            Ok(change)
        })
    }

    pub(super) fn receive(&mut self, session: Session, input: Receive) -> Result<Vec<Outcome>> {
        let mut outcomes = Vec::new();
        let mut rest = input.batch.records();
        while !rest.is_empty() {
            let (now, later) = rest.split_at(commit_of(rest));
            outcomes.extend(self.receive_some(session, input.membership, now)?);
            rest = later;
        }
        Ok(outcomes)
    }

    fn receive_some(
        &mut self,
        session: Session,
        membership: bool,
        batch: &[SignedEnvelope],
    ) -> Result<Vec<Outcome>> {
        let audience = session.audience;
        let origin = Some(session);
        self.elsewhere = self.elsewhere || self.is_written_elsewhere(audience, batch)?;
        self.restage(|s| {
            let action = if membership {
                let [envelope] = batch else {
                    bail!("expected one membership record")
                };
                Action::Trust {
                    staged: s.store.sync()?.stage(Event::DmControl {
                        audience,
                        envelope: envelope.clone(),
                    })?,
                    origin,
                }
            } else {
                let keys = s.keys()?;
                let mut records = Vec::with_capacity(batch.len());
                for envelope in batch {
                    let plaintext = (envelope.domain == DOMAIN_ENTRY)
                        .then(|| Self::decrypt(keys.as_deref(), envelope))
                        .transpose()?;
                    records.push(Incoming {
                        envelope: envelope.clone(),
                        plaintext,
                    });
                }
                Action::Record {
                    audience,
                    records,
                    origin,
                }
            };
            Ok(s.apply(action)?.sync.outcomes)
        })
    }

    pub(super) fn decrypt(
        keys: Option<&SenderKeyState>,
        env: &SignedEnvelope,
    ) -> Result<Plaintext> {
        let Some(keys) = keys else {
            return Ok(Plaintext::KeyMissing);
        };
        let body: EncryptedEntryBody = decode(&env.payload)?;
        match keys.decrypt_payload(
            body.network_id,
            body.audience_id,
            env.signer,
            body.key_id,
            body.event_id,
            body.nonce,
            &body.ciphertext,
        ) {
            Ok(data) => Ok(Plaintext::Opened(data)),
            Err(CryptoError::MissingKey) => Ok(Plaintext::KeyMissing),
            Err(CryptoError::DecryptFailed) => Ok(Plaintext::Unavailable),
            Err(error) => bail!("open entry: {error:?}"),
        }
    }

    /// A version that made wrong originals marked good records as damaged.
    /// Save those as if a peer had sent them again.
    pub(super) fn mend_records(&mut self) -> Result<()> {
        let mut at = Default::default();
        while let Some((audience, envelope)) = self.store.sync()?.whole_again(&mut at)? {
            if self
                .store
                .sync()?
                .trust()
                .rights(self.local, audience)
                .syncs
                != SyncScope::Full
            {
                continue;
            }
            let plaintext = (envelope.domain == DOMAIN_ENTRY)
                .then(|| Self::decrypt(self.keys()?.as_deref(), &envelope))
                .transpose()?;
            self.apply(Action::Record {
                audience,
                records: vec![Incoming {
                    envelope,
                    plaintext,
                }],
                origin: None,
            })?;
        }
        Ok(())
    }

    pub(super) fn check_winner(
        &self,
        a: AudienceId,
        d: DeviceId,
        e: EventId,
    ) -> Result<Option<SignedEnvelope>> {
        let read = self.store.sync()?;
        match read.winner(a, d, e)? {
            Some(id) => read.verified(a, id),
            None => Ok(None),
        }
    }

    /// Each pass must remove one more damaged original. An obsolete
    /// report or a failed withdrawal cannot authorize another pass.
    pub(super) fn restage<T>(
        &mut self,
        mut stage: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<T> {
        loop {
            let result = stage(self);
            if let Err(error) = &result
                && self.withdraw(error)?
            {
                continue;
            }
            return result;
        }
    }

    pub(super) fn withdraw(&mut self, error: &anyhow::Error) -> Result<bool> {
        let Some(&report) = error.chain().find_map(|e| e.downcast_ref::<Damaged>()) else {
            return Ok(false);
        };
        Ok(self
            .apply(Action::Damage(report))?
            .sync
            .damaged
            .contains(&report.audience))
    }

    /// A stream reading an original must restart after withdrawal.
    pub(super) fn checked<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.withdraw(error)?;
        }
        result
    }

    pub(super) fn apply(&mut self, action: Action) -> Result<CommitPlanResult> {
        self.commit(TxPlan {
            sync: Some(action),
            ..Default::default()
        })
    }

    pub(super) fn commit(&mut self, mut plan: TxPlan) -> Result<CommitPlanResult> {
        ensure!(!self.stopped, AfterStop("writer stopped"));
        if let Some(Action::Trust { staged, .. } | Action::Leave { staged, .. }) = &plan.sync {
            let trust = staged.trust();
            let roster = trust.roster();
            let mut listed: Vec<_> = roster
                .audience_ids()
                .into_iter()
                .filter(|a| a.is_channel_id())
                .chain(trust.dm_ids())
                .collect();
            listed.sort_unstable();
            if listed.iter().ne(self.store.listed_chats()) {
                plan.listed = Some(listed);
            }
            plan.personal = roster
                .device_owner(self.local)
                .map(|member| crate::derive_personal_replica_id(self.network, member))
                .filter(|&a| trust.rights(self.local, a).reads);
        }
        let result = self.store.commit_tx_plan(&plan)?;
        self.after_commit(&result, None, plan.sync.as_ref().and_then(session));
        Ok(result)
    }

    pub(super) fn after_commit(
        &mut self,
        result: &CommitPlanResult,
        keys: Option<SenderKeyState>,
        by: Option<Key>,
    ) {
        if !result.applied {
            return;
        }
        let effects = &result.sync;
        if let Some(keys) = keys {
            self.cached_keys = Some(Arc::new(keys));
        } else if effects.authority_changed || effects.key_book_changed {
            self.reload_keys();
        }
        if effects.authority_changed {
            self.observer
                .record(|| facts::Observation::Authority(&self.store));
            self.authority_changed(matches!(effects.authority, Some(Change::Roster { .. })));
            self.refresh_all(effects.authority.as_ref());
        }
        self.pair_effects(effects);
        self.saved(result.wrote, by);
        if effects.authority_changed {
            for &a in &result.visible_changed_chats {
                self.reconcile(WorkItem::Access(a));
            }
        }
        if effects.work {
            self.work.notify.notify_one();
        }
        self.progress.send_replace(());
    }

    pub(super) fn authority_changed(&mut self, roster_changed: bool) {
        let read = self.store.sync().expect("sync store");
        let trust = read.trust();
        self.app_grants.observe(trust, self.local);
        self.extension_reads.retain(|&chat, active| {
            active.receiver_count() > 0 && app_writer::can_read(trust, self.local, chat)
        });
        let roster = trust.roster();
        if roster_changed {
            self.meetings.retain(roster, self.local);
            self.keeping.retain(|&peer| {
                roster.is_device_active(self.local) && network::is_house(roster, peer)
            });
        }
        if roster_changed && let Some(run) = self.recovery_run.upgrade() {
            run.observe(roster, self.local);
        }
        if roster_changed && self.devices.configure(roster) {
            self.link_wake.notify_one();
        }
        self.work.attest = trust
            .dm_ids()
            .filter(|&a| trust.needs_attestation(a))
            .collect();
        // A bridge belongs to nobody, and its posts are still its own.
        let author = lalia_proto::chat::author_of(roster, self.local);
        self.trust.send_replace(read.shared_trust());
        self.store.set_local_author(Some(author));
        self.files
            .set_access(self.store.sync().expect("sync store").shared_trust());
        self.work.notify.notify_one();
    }
}
