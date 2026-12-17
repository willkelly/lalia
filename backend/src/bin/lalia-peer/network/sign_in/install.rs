//! Publish last and never rebuild a writer from a leftover intent.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Barrier {
    Pinned,
    Published,
}

impl Pending<'_> {
    pub(super) fn install(self, mut barrier: impl FnMut(Barrier) -> Result<()>) -> Result<()> {
        let Phase::Authorized { addition, .. } = &self.intent.phase else {
            return Err("sign-in has not been authorized".into());
        };
        let original = self.request()?.resume_device(addition).map_err(invalid)?;
        let dir = &self.dir;
        let profile = dir.join(PROFILE);
        let published = profile.try_exists()?;
        let mut directory = Directory {
            database_id: None,
            copy_bytes: None,
            roster: original.clone(),
            bind: self.intent.bind,
            relay: Relay::default(),
            routes: BTreeMap::new(),
            names: CurrentNames::default(),
        };
        if published {
            let saved: Profile = read(&profile)?;
            directory.roster = saved
                .directory
                .verify_extending(&original.pin(), original.controls())
                .map_err(invalid)?;
            if fs::read(&profile)? != directory.encoded()? {
                return Err("sign-in profile has changed".into());
            }
        }
        let previous = directory.roster.tip();
        directory.roster = directory
            .roster
            .merge(self.current.directory())
            .map_err(invalid)?;
        let local = existing_identity(dir)?.public();
        let grant = directory.check_local(local, &self.signing)?;
        device_recipient(dir, &directory.roster, local)?;
        if grant.account != self.intent.scope.revision
            || original
                .active(local.as_bytes())
                .is_none_or(|g| g.device != grant.device)
            || original.history_key(&grant.account) != directory.roster.history_key(&grant.account)
            || directory
                .roster
                .signup_device(&grant.account, &grant.device)
        {
            return Err("sign-in device authority has changed".into());
        }
        let encoded = directory.encoded()?;
        // The first write must have one deterministic prefix, even when
        // independent controls arrived while the installer was offline.
        let mut log = self
            .lock
            .open(self.device.endpoint(), original.controls())?;
        let pinned = log.initial_checkpoint()?;
        if published && !pinned {
            return Err("published sign-in lost its control checkpoint".into());
        }
        if !pinned {
            log.pin_initial()?;
            if !log.initial_checkpoint()? {
                return Err("incomplete sign-in control checkpoint".into());
            }
        }
        barrier(Barrier::Pinned)?;
        if !published {
            publish(&profile, stage_initial(&profile, &encoded)?)?;
        } else if previous != directory.roster.tip() {
            stage_initial(&profile, &encoded)?.persist(&profile)?;
            sync_dir(dir)?;
        }
        barrier(Barrier::Published)?;
        fs::remove_file(dir.join(SIGN_IN))?;
        sync_dir(dir)?;
        // From here an interrupted adoption is an ordinary profile open.
        log.adopt(directory.roster.controls())?;
        Ok(())
    }
}
