//! Foreground security key recovery. Only the caller owns the run. Neither
//! the writer queue nor the background worker retains the reader secret.
use super::*;
use lalia_core::sync::RecoveryCursor;
use lalia_proto::dm::{DmRecoveryError, HmacSecretOutput, verify_fido2_reader};
use lalia_proto::ids::{MemberId, X25519Public};
use lalia_proto::roster::RosterState;
use std::sync::OnceLock;

#[derive(Debug, Default)]
pub struct RecoveredDm {
    pub installed: usize,
    pub already_present: usize,
    pub unreadable_wrap: bool,
}

#[derive(Debug)]
pub struct ReaderReport {
    pub chats: BTreeMap<AudienceId, RecoveredDm>,
    pub recovery: Recovery,
    pub stopped: Option<DmRecoveryError>,
}

pub struct RecoveryRun<'a> {
    node: &'a Node,
    run: Arc<Run>,
}

pub(super) struct Run {
    member: MemberId,
    closed: watch::Receiver<bool>,
    reader: OnceLock<(DeviceId, X25519Public)>,
    revoked: OnceLock<DmRecoveryError>,
}

impl Run {
    /// Observe every committed head, even two between consecutive pages.
    /// Re-adding a device cannot resume a run interrupted by revocation.
    pub(super) fn observe(&self, roster: &RosterState, local: DeviceId) {
        let reason = match roster.active_principal(local) {
            Err(error) => error,
            Ok(owner) if owner != self.member => DmRecoveryError::NotAMemberDevice,
            Ok(owner) => {
                let Some(&(reader, public)) = self.reader.get() else {
                    return;
                };
                if roster.check_reader(owner, reader, public).is_ok() {
                    return;
                }
                DmRecoveryError::ReaderRevoked
            }
        };
        self.revoked.get_or_init(|| reason);
    }

    fn check(&self, s: &State) -> Result<(), DmRecoveryError> {
        if s.stopped || *self.closed.borrow() {
            return Err(DmRecoveryError::Closed);
        }
        let read = s.store.sync().map_err(local_error)?;
        self.observe(read.trust().roster(), s.local);
        match self.revoked.get() {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }
}

fn local_error(error: anyhow::Error) -> DmRecoveryError {
    DmRecoveryError::Local(format!("{error:#}"))
}

impl Node {
    pub fn active_principal(&self, member: MemberId) -> Result<bool> {
        let s = self.state.lock()?;
        Ok(!s.stopped && s.store.sync()?.trust().roster().active_principal(s.local) == Ok(member))
    }

    /// Reserve the run before asking for touch. Dropping the caller on
    /// provider failure releases the reservation without another input.
    pub fn begin_recovery(
        &self,
        member: MemberId,
        closed: watch::Receiver<bool>,
    ) -> Result<RecoveryRun<'_>, DmRecoveryError> {
        let mut s = self.state.lock().map_err(|_| DmRecoveryError::Closed)?;
        if s.recovery_run.upgrade().is_some() {
            return Err(DmRecoveryError::AlreadyRunning);
        }
        let run = Arc::new(Run {
            member,
            closed,
            reader: OnceLock::new(),
            revoked: OnceLock::new(),
        });
        run.check(&s)?;
        s.recovery_run = Arc::downgrade(&run);
        Ok(RecoveryRun { node: self, run })
    }
}

impl RecoveryRun<'_> {
    fn pin(
        &self,
        assertions: Vec<HmacSecretOutput>,
    ) -> Result<(DeviceId, X25519Secret), DmRecoveryError> {
        // Read the head after touch. No pre-touch roster survives that wait.
        let s = self
            .node
            .state
            .lock()
            .map_err(|_| DmRecoveryError::Closed)?;
        self.run.check(&s)?;
        let read = s.store.sync().map_err(local_error)?;
        let mut reason = DmRecoveryError::ReaderKeyMismatch;
        for assertion in assertions {
            match verify_fido2_reader(read.trust().roster(), s.local, assertion) {
                Ok((id, secret)) => {
                    self.run
                        .reader
                        .set((id, secret.public_key()))
                        .expect("one touch");
                    return Ok((id, secret));
                }
                Err(DmRecoveryError::ReaderRevoked) => reason = DmRecoveryError::ReaderRevoked,
                Err(_) => {}
            }
        }
        Err(reason)
    }

    pub async fn recover(
        self,
        assertions: Vec<HmacSecretOutput>,
    ) -> Result<ReaderReport, DmRecoveryError> {
        let (id, secret) = self.pin(assertions)?;
        let secret = Arc::new(secret);
        let mut chats = BTreeMap::<AudienceId, RecoveredDm>::new();
        let mut cursor = RecoveryCursor::default();
        loop {
            let reader = Arc::downgrade(&secret);
            let run = Arc::downgrade(&self.run);
            let turn = self
                .node
                .input(move |s| {
                    let run = run.upgrade().context("recovery cancelled")?;
                    if let Err(reason) = run.check(s) {
                        return Ok(Turn::Stop(s.recovery()?, Some(reason)));
                    }
                    let reader = reader.upgrade().context("recovery cancelled")?;
                    // Withdraw at most one bad original per writer turn.
                    // The next input stages the same page against fresh rights.
                    match s.recover_page(id, &reader, cursor) {
                        Err(error) if s.withdraw(&error)? => Ok(Turn::Skip(cursor)),
                        result => result,
                    }
                })
                .await
                .map_err(|e| {
                    if *self.run.closed.borrow()
                        || self.node.state.lock().map_or(true, |s| s.stopped)
                    {
                        DmRecoveryError::Closed
                    } else {
                        local_error(e)
                    }
                })?;
            match turn {
                Turn::Stop(recovery, stopped) => {
                    if let Some(reason @ (DmRecoveryError::Closed | DmRecoveryError::Local(_))) =
                        stopped
                    {
                        return Err(reason);
                    }
                    return Ok(ReaderReport {
                        chats,
                        recovery,
                        stopped,
                    });
                }
                Turn::Skip(next) => cursor = next,
                Turn::Page {
                    next,
                    audience,
                    installed,
                    unreadable,
                    total,
                } => {
                    cursor = next;
                    let dm = chats.entry(audience).or_default();
                    dm.installed += installed;
                    dm.already_present = total
                        .checked_sub(dm.installed)
                        .context("installed keys disappeared during recovery")
                        .map_err(local_error)?;
                    dm.unreadable_wrap |= unreadable;
                }
            }
        }
    }
}

enum Turn {
    Skip(RecoveryCursor),
    Page {
        next: RecoveryCursor,
        audience: AudienceId,
        installed: usize,
        unreadable: bool,
        total: usize,
    },
    Stop(Recovery, Option<DmRecoveryError>),
}

impl State {
    pub(super) fn recovery(&self) -> Result<Recovery> {
        let result = self.lists.recovery(
            &self.devices.keeper,
            self.store.sync()?.trust(),
            &self.pairs.map,
        );
        self.observer
            .record(|| facts::Observation::Recovery(result));
        Ok(result)
    }

    fn recover_page(
        &mut self,
        reader: DeviceId,
        secret: &X25519Secret,
        cursor: RecoveryCursor,
    ) -> Result<Turn> {
        let Some(page) = self.store.sync()?.recovery_page(reader, cursor)? else {
            return Ok(Turn::Stop(self.recovery()?, None));
        };
        if !page.readable {
            return Ok(Turn::Skip(page.next));
        }
        let a = page.audience;
        let (installed, unreadable) = if page.wraps.is_empty() {
            (0, false)
        } else {
            let mut plan = TxPlan::default();
            let (count, failed) =
                self.stage_wraps(&mut plan, a, page.wraps, Some((reader, secret)))?;
            if count > 0 {
                self.commit(plan)?;
            }
            (count, failed)
        };
        // Sample after this page's commit. The final page includes keys
        // installed by ordinary work between earlier turns.
        let total = self.store.sync()?.installed_count(a);
        Ok(Turn::Page {
            next: page.next,
            audience: a,
            installed,
            unreadable,
            total,
        })
    }
}
