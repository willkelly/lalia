//! Stage against the writer's current snapshot. No task or callback can
//! observe an intermediate authority, including during damage withdrawal.
use super::*;
use lalia_core::sync::{Incoming, Leave, Plaintext, Receipt};
use lalia_proto::sync::{Outcome, Receive, Session};
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody};
use lalia_proto::trust::{DmBody, Event, Source};
use lalia_proto::wire::decode;

fn signing(error: trust::TrustError) -> anyhow::Error {
    anyhow::anyhow!("could not sign membership: {error:?}")
}

impl Node {
    pub async fn apply_roster(&self, envelope: SignedEnvelope) -> Result<Change> {
        self.input(move |s| {
            let event = Event::Roster(envelope);
            s.authority(event, None, s.clock.now_ms())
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
            s.authority(event, None, s.clock.now_ms())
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
                    received_ms: s.clock.now_ms(),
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

impl State {
    pub(super) fn attest(&mut self, audience: AudienceId) -> Result<()> {
        if self.store.sync()?.trust().needs_attestation(audience) {
            let envelope = trust::sign_attestation(&self.signing, audience).map_err(signing)?;
            self.authority(
                Event::DmControl { audience, envelope },
                None,
                self.clock.now_ms(),
            )?;
        }
        Ok(())
    }

    pub(super) fn authority(
        &mut self,
        event: Event,
        origin: Option<Session>,
        received_ms: i64,
    ) -> Result<Change> {
        self.restage(|s| {
            let staged = s.store.sync()?.stage(event.clone())?;
            // Even an ignored roster can contain warnings worth showing.
            let change = staged.change().clone();
            s.apply(Action::Trust {
                staged,
                origin,
                received_ms,
            })?;
            Ok(change)
        })
    }

    pub(super) fn receive(
        &mut self,
        session: Session,
        input: Receive,
        received_ms: i64,
    ) -> Result<Vec<Outcome>> {
        let audience = session.audience;
        let origin = Some(session);
        let batch = input.batch.records();
        self.restage(|s| {
            let action = if input.membership {
                let [envelope] = batch else {
                    bail!("expected one membership record")
                };
                Action::Trust {
                    staged: s.store.sync()?.stage(Event::DmControl {
                        audience,
                        envelope: envelope.clone(),
                    })?,
                    origin,
                    received_ms,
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
                    received_ms,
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

    /// Save the payload of an intact original again if the saved one is
    /// another. True if it was.
    pub(super) fn repair_payload(
        &mut self,
        audience: AudienceId,
        event: EventId,
        envelope: SignedEnvelope,
    ) -> Result<bool> {
        let plaintext = Self::decrypt(self.keys()?.as_deref(), &envelope)?;
        let Plaintext::Opened(right) = plaintext.clone() else {
            return Ok(false);
        };
        let (signer, id) = (
            envelope.signer,
            lalia_proto::seal::entry_envelope_hash(&envelope),
        );
        let saved = (self.store.sync()?).projected(audience, signer, event, id)?;
        let wrong = saved.is_some_and(|(_, saved)| saved != right);
        if wrong {
            self.apply(Action::Record {
                audience,
                records: vec![Incoming {
                    envelope,
                    plaintext: Some(plaintext),
                }],
                origin: None,
                received_ms: self.clock.now_ms(),
            })?;
            // The caller reads again after each repair.
            let saved = (self.store.sync()?).projected(audience, signer, event, id)?;
            ensure!(
                saved.is_some_and(|(_, saved)| saved == right),
                "payload not repaired"
            );
        }
        Ok(wrong)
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
        ensure!(!self.stopped, "writer stopped");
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
        self.after_commit(&result, None);
        Ok(result)
    }

    pub(super) fn after_commit(&mut self, result: &CommitPlanResult, keys: Option<SenderKeyState>) {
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
            self.authority_changed(matches!(effects.authority, Some(Change::Roster { .. })));
            self.refresh_all(effects.authority.as_ref());
        }
        self.work_ready();
        self.pair_effects(effects);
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
        let roster = trust.roster();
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
        let author = roster
            .device_owner(self.local)
            .map(crate::ChatAuthorId::Member);
        self.store.set_local_author(author);
        self.files
            .set_access(self.store.sync().expect("sync store").shared_trust());
        self.work.notify.notify_one();
    }
}
