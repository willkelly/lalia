//! The private journal owns consent. Opaque third-party copies live
//! separately so expiry, revocation and opting out actually remove them.
use super::*;
use lalia::courier::spool::{MAX_BUDGET, MAX_SEALED, MEMBER_DIR as DIR, Spool, Storage};
use lalia::network_sync::courier::{Courier, Job, Parcel, Response};
use std::{io::Read, path::PathBuf};

const STAGING: &str = ".pending";
const QUARANTINE: usize = 8;

#[derive(PartialEq)]
enum Cleanup {
    Preserve,
    DiscardDamaged,
    Purge,
}

pub(super) fn millis(time: i64) -> u64 {
    u64::try_from(time).unwrap_or_default()
}

pub(super) struct Disk {
    dir: PathBuf,
    genesis: Id,
    key: seal::Key,
}

fn sync(_dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(_dir)?.sync_all()?;
    Ok(())
}

impl Disk {
    fn load(self, local: Id, bytes: usize, cleanup: Cleanup) -> io::Result<(Spool<Self>, bool)> {
        let dir = self.dir.clone();
        match dir.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok((Spool::new(local, self), false));
            }
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_dir() => return Err(invalid("not a courier directory")),
            _ => {}
        }
        let mut spool = Spool::new(local, self);
        let mut warning = false;
        let mut damaged = vec![];
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                // Never follow a symlink or descend into an unexpected
                // directory, but still finish removing the regular files.
                warning = true;
                continue;
            }
            let name = entry.file_name();
            if cleanup == Cleanup::Purge
                || name == STAGING
                || (cleanup == Cleanup::DiscardDamaged
                    && (0..QUARANTINE).any(|i| name == std::ffi::OsStr::new(&format!(".bad-{i}"))))
            {
                fs::remove_file(entry.path())?;
                continue;
            }
            if bytes == 0 {
                return Err(invalid("orphaned courier file"));
            }
            let mut id = [0; 32];
            if !name
                .to_str()
                .is_some_and(|s| hex::decode_to_slice(s, &mut id).is_ok() && hex::encode(id) == s)
            {
                warning = true;
                continue;
            }
            let mut sealed = Vec::new();
            let max = MAX_SEALED;
            fs::File::open(entry.path())?
                .take(u64::try_from(max + 1).map_err(invalid)?)
                .read_to_end(&mut sealed)?;
            let disk = spool.storage();
            let clear = (sealed.len() <= max)
                .then(|| disk.key.open_local_frame(disk.genesis, id, &sealed).ok())
                .flatten();
            let Some(clear) = clear else {
                if cleanup == Cleanup::DiscardDamaged {
                    fs::remove_file(entry.path())?;
                    continue;
                }
                if sealed.len() > max {
                    return Err(invalid("oversized courier file"));
                }
                if damaged.len() == QUARANTINE {
                    return Err(invalid("courier quarantine full"));
                }
                damaged.push(entry.path());
                continue;
            };
            spool.restore(id, &clear, bytes)?;
        }
        // Only quarantine authentication failures. Never reinterpret or
        // remove an authenticated future format. Defer renames until the
        // directory walk is complete and never overwrite an older backup.
        let mut slots = (0..QUARANTINE).map(|n| dir.join(format!(".bad-{n}")));
        for path in damaged {
            let slot = slots
                .find(|p| {
                    p.symlink_metadata()
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                })
                .ok_or_else(|| invalid("courier quarantine full"))?;
            fs::rename(path, slot)?;
            warning = true;
        }
        sync(&dir)?;
        Ok((spool, warning))
    }
}

impl Storage for Disk {
    fn publish(&mut self, name: Id, data: Option<&[u8]>) -> io::Result<()> {
        let path = self.dir.join(hex::encode(name));
        if let Some(data) = data {
            let sealed = self.key.seal_local_frame(self.genesis, name, data)?;
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            match builder.create(&self.dir) {
                Ok(()) => sync(self.dir.parent().ok_or_else(|| invalid("no profile"))?)?,
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && self.dir.symlink_metadata()?.is_dir() => {}
                Err(e) => return Err(e),
            }
            let pending = self.dir.join(STAGING);
            if pending.symlink_metadata().is_ok_and(|m| m.is_file()) {
                fs::remove_file(pending)?;
            }
            let mut file = tempfile::Builder::new()
                .prefix(STAGING)
                .rand_bytes(0)
                .tempfile_in(&self.dir)?;
            file.write_all(&sealed)?;
            file.as_file().sync_all()?;
            file.persist(path)?;
        } else {
            if !self.dir.symlink_metadata()?.is_dir() || !path.symlink_metadata()?.is_file() {
                return Err(invalid("invalid courier deletion path"));
            }
            fs::remove_file(path)?;
        }
        sync(&self.dir)
    }
}

pub(super) struct Couriers {
    pub(super) limit: usize,
    enabled: bool,
    disclosed: bool,
    pub(super) spool: Option<Spool<Disk>>,
    purge: bool,
    warning: bool,
    failed: bool,
}

impl Default for Couriers {
    fn default() -> Self {
        Self {
            limit: 0,
            enabled: true,
            disclosed: false,
            spool: None,
            purge: false,
            warning: false,
            failed: false,
        }
    }
}

use seal::direct::{Setting, dispatch::Withdrawn};

impl Couriers {
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn preferences(&self) -> lalia::network_log::database::CourierPreferences {
        lalia::network_log::database::CourierPreferences {
            limit: self.limit,
            enabled: self.enabled,
            disclosed: self.disclosed,
            purge: self.purge,
        }
    }

    pub(super) fn sending(&self) -> bool {
        self.enabled && self.disclosed
    }

    pub(super) fn storing(&self) -> bool {
        self.limit > 0 && self.spool.is_some()
    }

    pub(super) fn configure(&mut self, setting: Setting) -> std::result::Result<(), Pause> {
        match setting {
            Setting::SetCourier { bytes } if bytes <= MAX_BUDGET => {
                self.limit = bytes;
                self.purge = bytes == 0;
            }
            Setting::UseCouriers { enabled, disclosed } => {
                self.enabled = enabled;
                self.disclosed |= disclosed;
            }
            _ => return Err(Pause::Unsupported),
        }
        Ok(())
    }

    pub(super) fn open(
        &mut self,
        dir: &Path,
        directory: &Directory,
        local: EndpointId,
        key: &SigningKey,
    ) {
        self.reload(
            dir,
            directory,
            local,
            key,
            if self.purge {
                Cleanup::Purge
            } else {
                Cleanup::Preserve
            },
        );
    }

    fn reload(
        &mut self,
        dir: &Path,
        directory: &Directory,
        local: EndpointId,
        key: &SigningKey,
        cleanup: Cleanup,
    ) {
        let disk = Disk {
            dir: dir.join(DIR),
            genesis: directory.genesis(),
            key: seal::Key::courier(key),
        };
        match disk.load(*local.as_bytes(), self.limit, cleanup) {
            Ok((spool, warning)) => {
                self.failed = false;
                self.warning = warning;
                self.spool = Some(spool);
                self.update(|spool| {
                    spool.expire(millis(now()))?;
                    spool.reconcile(&directory.roster)
                });
            }
            Err(error) => self.fail(error),
        }
    }

    fn fail(&mut self, error: io::Error) {
        eprintln!("Courier storage paused: {error}");
        self.failed = true;
        self.spool = None;
    }

    fn update(&mut self, change: impl FnOnce(&mut Spool<Disk>) -> io::Result<()>) {
        if let Some(spool) = &mut self.spool
            && let Err(error) = change(spool)
        {
            self.fail(error);
        }
    }

    pub(super) fn decorate(&self, view: &mut Value) {
        view["use_couriers"] = self.enabled.into();
        view["couriers_disclosed"] = self.disclosed.into();
        if self.warning || self.failed {
            view["courier_warning"] = true.into();
        }
        view["courier_bytes"] = self.limit.into();
        if let Some(spool) = &self.spool {
            view["courier_used"] = spool.used().into();
        }
        if self.failed || self.warning {
            let warning = if self.failed {
                "Courier storage is paused. Check storage and reopen Lalia. If saved copies need a newer format, update Lalia or turn storage off to delete all copies."
            } else {
                "Courier storage skipped damaged or unexpected files. Check network.courier."
            };
            view["network_warning"] = match view["network_warning"].as_str() {
                Some(previous) => format!("{previous} {warning}").into(),
                None => warning.into(),
            };
        }
    }
}

impl Messages {
    pub(in super::super) fn couriers_available(&self) -> bool {
        self.couriers.storing()
    }

    pub(in super::super) fn courier_deadline(&self) -> Option<i64> {
        self.couriers
            .spool
            .as_ref()
            .and_then(Spool::deadline)
            .into_iter()
            .chain(self.dispatch.deadline())
            .min()?
            .try_into()
            .ok()
    }

    pub(in super::super) fn expire_couriers(&mut self, time: i64) {
        self.couriers.update(|spool| spool.expire(millis(time)));
        self.dispatch.expire(millis(time));
    }

    pub(in super::super) fn reconcile_couriers(&mut self, roster: &Roster) {
        self.couriers.update(|spool| spool.reconcile(roster));
    }
}

impl Session<'_> {
    pub(in super::super) fn sync_courier(
        &mut self,
        peer: Id,
        full: bool,
        action: Courier,
    ) -> Result<bool> {
        use lalia::courier::{Route, spool::Admission};
        let roster = &self.directory.roster;
        let live = full && self.direct.ready() && self.read_only().is_none();
        let time = millis(now());
        let service = &mut self.direct.couriers;
        match action {
            Courier::Receive {
                deposit: false,
                parcel,
                ready,
                answer,
            } if live => {
                let (response, changed) = self.pickup(peer, parcel, ready, time)?;
                let _ = answer.send(response);
                return Ok(changed);
            }
            Courier::Receive {
                deposit,
                parcel,
                answer,
                ..
            } => {
                let mut response = Response::Later;
                if live && deposit {
                    if service.limit == 0 || service.spool.is_none() {
                        response = Response::Full;
                    } else if let Some(route) =
                        Route::incoming(roster, peer, *self.local.as_bytes(), &parcel.ticket)
                    {
                        let limit = service.limit;
                        service.update(|spool| {
                            response = match spool.deposit(
                                &route,
                                &parcel.ticket,
                                &parcel.body,
                                time,
                                limit,
                            )? {
                                Admission::Stored | Admission::Duplicate => Response::Stored,
                                Admission::Full => Response::Full,
                                Admission::Invalid => Response::Refused,
                            };
                            Ok(())
                        });
                    } else {
                        response = Response::Refused;
                    }
                }
                let _ = answer.send(response);
                if service.failed {
                    if service.limit != 0 && response == Response::Later {
                        self.history.feed.enable_couriers(false);
                    }
                    return Ok(true);
                }
                if response == Response::Stored {
                    self.history.feed.wake_couriers(false);
                    return Ok(true);
                }
            }
            Courier::Next {
                offer,
                deposit,
                storing,
                parked,
                answer,
            } => {
                let work = service
                    .spool
                    .as_ref()
                    .filter(|_| live && service.limit > 0)
                    .and_then(|s| s.next(roster, peer, offer, &parked, time))
                    .map(|work| {
                        (
                            Job::Offer {
                                position: work.position,
                                ticket: work.id,
                                sender: work.sender,
                            },
                            Parcel {
                                ticket: work.ticket.to_vec(),
                                body: work.body.to_vec(),
                            },
                        )
                    });
                let withdrawn = live && !storing && self.direct.dispatch.advertised(peer);
                if withdrawn {
                    self.direct
                        .save(&mut self.history, &Record::Withdrawn(Withdrawn { peer }))?;
                    self.direct.dispatch.withdraw(peer);
                }
                let next = if live && storing && work.is_none() {
                    self.next_deposit(peer, deposit, time)?
                } else {
                    work
                };
                let _ = answer.send(next);
                return Ok(withdrawn);
            }
            Courier::Result(Job::Deposit { position, ticket }, response) if live => {
                return self.deposit_result(peer, position, ticket, response, time);
            }
            Courier::Result(
                Job::Offer {
                    position, ticket, ..
                },
                Response::Taken | Response::Refused,
            ) if live => {
                let mut changed = false;
                service.update(|spool| {
                    changed = spool.finish(roster, peer, position, ticket, time)?;
                    Ok(())
                });
                if service.failed {
                    self.history.feed.enable_couriers(false);
                }
                return Ok(changed || service.failed);
            }
            Courier::Result(..) => {}
        }
        Ok(false)
    }

    pub(in super::super) fn courier_settings(&mut self, mut command: Value) -> Result<()> {
        if !self.direct.ready() {
            return Err(UNAVAILABLE.into());
        }
        command.as_object_mut().ok_or(UNAVAILABLE)?.remove("seq");
        let previous = &self.direct.couriers;
        let setting = serde_json::from_value(command)?;
        match setting {
            Setting::DiscardDamagedCouriers {} => {
                if previous.limit == 0 {
                    return Err("Courier storage is off.".into());
                }
                self.direct.couriers.reload(
                    self.dir,
                    &self.directory,
                    self.local,
                    &self.key,
                    Cleanup::DiscardDamaged,
                );
                self.history
                    .feed
                    .enable_couriers(self.direct.couriers.storing());
                if self.direct.couriers.failed {
                    return Err("Check courier storage and reopen Lalia.".into());
                }
                return Ok(());
            }
            Setting::SetCourier { bytes } => {
                if bytes > MAX_BUDGET {
                    return Err("Courier storage is limited to 256 MiB.".into());
                }
                if bytes > 0 {
                    if let Some(reason) = self.read_only() {
                        return Err(reason.into());
                    }
                    if bytes
                        < previous
                            .spool
                            .as_ref()
                            .ok_or("Courier storage unavailable.")?
                            .used()
                    {
                        return Err(
                            "Choose at least the space in use or turn courier storage off.".into(),
                        );
                    }
                }
                if bytes == previous.limit && !previous.failed && !previous.warning {
                    return Ok(());
                }
            }
            Setting::UseCouriers { enabled, disclosed } => {
                if enabled == previous.enabled && (!disclosed || previous.disclosed) {
                    return Ok(());
                }
            }
        };
        self.direct
            .save(&mut self.history, &Record::Couriers(setting))?;
        self.direct
            .couriers
            .configure(setting)
            .map_err(|_| UNAVAILABLE)?;
        if matches!(setting, Setting::SetCourier { bytes: 0 }) {
            self.history.feed.enable_couriers(false);
            self.direct
                .couriers
                .open(self.dir, &self.directory, self.local, &self.key);
            if self.direct.couriers.failed {
                return Err(
                    "Courier service stopped. Check storage and reopen to finish cleanup.".into(),
                );
            }
        } else if matches!(setting, Setting::SetCourier { .. }) {
            self.history
                .feed
                .enable_couriers(self.direct.couriers.storing());
        } else {
            self.history.feed.wake_couriers(true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{super::paused::session, properties::profiles};
    use super::*;
    use lalia::courier::{Route, spool::Admission};
    use lalia_core::roster::{Account, Device};

    #[test]
    fn disclosure_is_persistent_and_independent_of_storage_and_sending() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (directory, _) = profiles(root.path())?;
        let dir = root.path().join("reader");
        let open = || session(&dir, directory.clone());
        let mut user = open()?;
        user.apply(json!({"op":"set_courier","bytes":65536}))?;
        for enabled in [false, true] {
            user.apply(json!({"op":"use_couriers","enabled":enabled}))?;
        }
        assert_eq!(user.snapshot(None, None)?["couriers_disclosed"], false);
        user.apply(json!({"op":"use_couriers","enabled":true,"disclosed":true}))?;
        drop(user);
        let mut user = open()?;
        user.apply(json!({"op":"use_couriers","enabled":false}))?;
        let view = user.snapshot(None, None)?;
        assert_eq!(view["couriers_disclosed"], true);
        assert_eq!(view["use_couriers"], false);
        assert_eq!(view["courier_bytes"], 65536);
        #[cfg(target_os = "linux")]
        migration::compare(&user, |db| {
            let restored = migration::stage_and_audit(db, &user)?;
            assert!(restored.couriers.disclosed && !restored.couriers.sending());
            assert_eq!(restored.couriers.limit, 65536);
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn default_off_does_not_authorize_discarding_orphaned_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (directory, _) = profiles(tmp.path())?;
        let dir = tmp.path().join("reader");
        let root = dir.join(DIR);
        fs::create_dir(&root)?;
        let orphan = root.join(hex::encode([9; 32]));
        fs::write(&orphan, b"unverified")?;
        let mut relay = session(&dir, directory.clone())?;
        relay.apply(json!({"op":"use_couriers","enabled":false}))?;
        drop(relay);
        let mut relay = session(&dir, directory)?;
        assert_eq!(fs::read(&orphan)?, b"unverified");
        assert!(relay.snapshot(None, None)?["courier_used"].is_null());
        relay.apply(json!({"op":"set_courier","bytes":0}))?;
        assert!(!orphan.exists());
        Ok(())
    }

    #[test]
    fn opt_in_restores_only_authenticated_files_and_off_resumes_cleanup() -> Result<()> {
        custody(false)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sqlite_restores_charged_custody_until_its_deadline() -> Result<()> {
        custody(true)
    }

    fn custody(sqlite: bool) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (mut directory, writer) = profiles(tmp.path())?;
        let dir = tmp.path().join("reader");
        let root = dir.join(DIR);
        let key = |n| SigningKey::from_bytes(&[n; 32]);
        let recipient = |n| lalia::hpke::Secret::from_bytes([n; 32]).public();
        let reader = key(26).verifying_key().to_bytes();
        let guest = Account::certify_recipients(
            directory.roster.network(),
            &key(6),
            &[Device {
                incarnation: [6; 32],
                endpoint: &key(26),
                signing_key: &key(46),
            }],
            None,
            &[recipient(6)],
            recipient(16),
        )
        .map_err(invalid)?;
        let local = existing_identity(&dir)?.public();
        let (_, founder) = Directory::load(&dir, local)?;
        Arc::make_mut(&mut directory).roster =
            directory.roster.invite(&founder, guest).map_err(invalid)?;
        if sqlite {
            directory.save_names(&dir, &directory.names)?;
            configure_fixture(&dir, &["use-sqlite".into()])?;
            directory = Arc::new(Directory::load(&dir, local)?.0);
        }
        let open = || session(&dir, directory.clone());
        let mut relay = open()?;
        let settings = |bytes: usize| json!({"op":"set_courier","seq":37,"bytes":bytes});
        let snapshot = relay.snapshot(None, None)?;
        assert_eq!(snapshot["courier_bytes"], 0);
        assert_eq!(snapshot["use_couriers"], true);
        assert!(!root.exists());
        for command in [
            settings(MAX_BUDGET + 1),
            json!({"op":"set_courier","bytes":-1}),
            json!({"op":"set_courier","bytes":100,"future":true}),
            json!({"op":"use_couriers","enabled":1}),
        ] {
            assert!(relay.apply(command).is_err());
        }
        relay.apply(settings(8192))?;
        relay.apply(json!({"op":"use_couriers","enabled":false}))?;
        let roster = &directory.roster;
        let route =
            Route::new(roster, *writer.as_bytes(), reader, *relay.local.as_bytes()).unwrap();
        let account = roster
            .stable_account(&roster.active(&reader).unwrap().account)
            .unwrap();
        let text = "private offline fixture";
        let wire = roster
            .sign_direct(writer.as_bytes(), &key(42), account, "row", text, 100)
            .unwrap();
        let time = millis(now());
        let sealed = route.seal(&wire, time)?;
        let ticket = route.ticket(&sealed)?;
        let service = &mut relay.direct.couriers;
        assert_eq!(
            service.spool.as_mut().unwrap().deposit(
                &route,
                &ticket,
                sealed.body(),
                time,
                service.limit
            )?,
            Admission::Stored
        );
        let used = sealed.body().len() + 1024;
        assert!(relay.apply(settings(used - 1)).is_err());
        assert_eq!(relay.snapshot(None, None)?["courier_bytes"], 8192);
        drop(relay);
        let path = fs::read_dir(&root)?.next().unwrap()?.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&root)?.permissions().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        }
        let data = fs::read(&path)?;
        for bytes in [text.as_bytes(), &ticket, sealed.body()] {
            assert!(!data.windows(bytes.len()).any(|w| w == bytes));
        }
        fs::write(root.join(STAGING), b"torn")?;
        let mut relay = open()?;
        let snapshot = relay.snapshot(None, None)?;
        assert_eq!(snapshot["courier_used"], used);
        assert_eq!(snapshot["use_couriers"], false);
        assert!(!snapshot.to_string().contains(text));
        assert!(!root.join(STAGING).exists());
        let work = relay
            .direct
            .couriers
            .spool
            .as_ref()
            .unwrap()
            .next(roster, reader, 0, &BTreeSet::new(), time)
            .unwrap();
        assert_eq!(work.ticket, ticket);
        assert_eq!(work.body, sealed.body());
        if sqlite {
            assert!(relay.apply(settings(used - 1)).is_err());
            let deadline = relay.direct.courier_deadline().unwrap();
            relay.direct.expire_couriers(deadline - 1);
            assert_eq!(relay.snapshot(None, None)?["courier_used"], used);
            relay.direct.expire_couriers(deadline);
            assert!(!path.exists());
            drop(relay);
            let mut relay = open()?;
            let view = relay.snapshot(None, None)?;
            assert_eq!(view["courier_used"], 0);
            assert_eq!(view["courier_bytes"], 8192);
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        migration::compare(&relay, |db| {
            let restored = migration::stage_and_audit(db, &relay)?;
            assert!(restored.couriers.spool.is_none());
            assert_eq!(fs::read(&path)?, data);
            Ok(())
        })?;
        drop(relay);
        let other = root.join(hex::encode([0; 32]));
        fs::copy(&path, &other)?;
        let stray = root.join(".DS_Store");
        fs::write(&stray, b"unrelated")?;
        let subdir = root.join("unexpected");
        fs::create_dir(&subdir)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&path, root.join("link"))?;
        let mut relay = open()?;
        let snapshot = relay.snapshot(None, None)?;
        assert!(
            snapshot["network_warning"]
                .as_str()
                .unwrap()
                .contains("Courier storage")
        );
        assert_eq!(snapshot["courier_used"], used);
        assert!(relay.direct.blocks_known());
        relay.apply(settings(4096))?;
        assert_eq!(fs::read(root.join(".bad-0"))?, data);
        assert_eq!(fs::read(&path)?, data);
        assert!(!other.exists());
        assert!(
            relay
                .apply(json!({"op":"discard_damaged_couriers","future":true}))
                .is_err()
        );
        assert!(root.join(".bad-0").exists());
        relay.apply(json!({"op":"discard_damaged_couriers","seq":42}))?;
        assert!(!root.join(".bad-0").exists());
        assert_eq!(fs::read(&path)?, data);
        assert_eq!(relay.snapshot(None, None)?["courier_used"], used);
        assert!(stray.exists());
        fs::copy(&path, &other)?;
        drop(relay);
        let mut relay = open()?;
        relay.apply(settings(0))?;
        assert!(!path.exists());
        assert!(!stray.exists());
        assert!(!root.join(".bad-0").exists());
        assert!(subdir.is_dir());
        #[cfg(unix)]
        assert!(root.join("link").is_symlink());
        drop(relay);
        // Crash image: the consent update survived but the unlink did not.
        fs::write(&path, &data)?;
        let mut relay = open()?;
        assert!(!path.exists());
        assert_eq!(relay.snapshot(None, None)?["courier_bytes"], 0);
        assert_eq!(relay.snapshot(None, None)?["courier_used"], 0);
        Ok(())
    }
}
