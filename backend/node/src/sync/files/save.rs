//! The copy for the person. Its name is committed before the file gets it,
//! so after a crash the file under that name is the finished copy.
use std::io::{Error, ErrorKind};
use std::time::SystemTime;

use lalia_proto::files::numbered_name;
use tempfile::TempPath;
use tokio::sync::OwnedMutexGuard;

use super::in_place::apart;
use super::*;
use crate::own_folder::{disk_of_folder, enter, is_loaded, is_there, mark};
use crate::sync::folders::walk::Place;

#[cfg(windows)]
mod windows;

impl Files {
    pub(super) fn start_saves(self: &Arc<Self>, node: &Arc<Node>) {
        let mut view = locked(&self.view);
        let waits = view.faults.waits();
        let rows = view.rows.clone();
        for row in rows.iter() {
            let Save::Asked { folder, name } = &row.save else {
                continue;
            };
            if !row.bytes.may_be_read()
                || waits && view.faults.saves.contains_key(&row.key)
                || view.not_there.contains(folder)
                || !view.saving.insert(row.key.clone())
            {
                continue;
            }
            let (files, row) = (self.clone(), row.clone());
            let (folder, name) = (folder.clone(), name.clone());
            let (at, clicks) = (folder.clone(), view.clicks);
            let weak = Arc::downgrade(node);
            node.tasks.spawn(async move {
                let result = files.save(&weak, &row, folder, name).await;
                let failed = {
                    let view = &mut *locked(&files.view);
                    let saves = &mut view.faults.saves;
                    match &result {
                        Ok(true) => {
                            saves.remove(&row.key);
                            Some(false)
                        }
                        Err(Fault::Folder(error)) => {
                            tracing::warn!(?error, "save a file");
                            let why = format!("{error:#}");
                            saves.insert(row.key.clone(), SaveFault::Refused(why));
                            Some(true)
                        }
                        Err(Fault::Database(error)) => {
                            if is_failure(error) {
                                tracing::warn!(?error, "note a copy");
                            }
                            None
                        }
                        Ok(false) if FolderUse::of(&row.key).is_some() => {
                            saves.insert(row.key.clone(), SaveFault::NotThere);
                            Some(true)
                        }
                        // No fault of this device, so the timer rests. After
                        // a click meanwhile it looks again at once.
                        Ok(false) => {
                            if view.clicks == clicks {
                                view.not_there.insert(at);
                            }
                            saves.remove(&row.key);
                            Some(false)
                        }
                    }
                };
                if let (Some(failed), Some(node)) = (failed, weak.upgrade()) {
                    if failed {
                        node.folder_failed().await;
                    } else {
                        node.folder_worked(1).await;
                    }
                }
                let mut view = locked(&files.view);
                view.saving.remove(&row.key);
                files.exchange_changed();
                drop(view);
            });
        }
    }

    /// The path of a file in its shared folder, if it goes into the one folder
    /// for that. None if the person has chosen another place for it.
    async fn path_inside(
        &self,
        node: &Node,
        row: &FileRow,
        folder: &str,
    ) -> Result<Option<String>, Fault> {
        let Some(FolderUse { share, path, .. }) = FolderUse::of(&row.key) else {
            return Ok(None);
        };
        let loaded = node.file_input(move |s| s.store.loaded_folder(&share));
        Ok(loaded.await?.is_some_and(|at| at == folder).then_some(path))
    }

    /// False if the folder that the person chose is not there, or the one for
    /// the files of a share.
    async fn save(
        self: &Arc<Self>,
        node: &Weak<Node>,
        row: &FileRow,
        folder: String,
        named: Option<String>,
    ) -> Result<bool, Fault> {
        let node = node.upgrade().context("closing")?;
        let dir = PathBuf::from(&folder);
        if let Some(name) = named {
            let (target, size) = (dir.join(&name), row.file.size);
            let there = node
                .tasks
                .blocking(move || std::fs::symlink_metadata(target))
                .await?;
            if there.is_ok_and(|m| m.is_file() && m.len() == size) {
                let key = row.key.clone();
                node.file_input(move |s| s.store.file_saved(&key, &folder, &name))
                    .await?;
                return Ok(true);
            }
        }
        let asked_in = folder.clone();
        let (dir, folder) = match self.path_inside(&node, row, &folder).await? {
            None => (dir, folder),
            Some(path) => {
                // Its mark says that it is the right one, on whatever disk.
                let made = apart(move || {
                    if !is_loaded(&dir) {
                        return Ok(None);
                    }
                    let made = enter(&dir, &path)?;
                    let text = made.to_str().context("a name that is no text")?.to_owned();
                    Ok(Some((made, text)))
                });
                let made: Result<_> = made.await?;
                let Some(inside) = made? else {
                    return Ok(false);
                };
                inside
            }
        };
        let part = dir.join(part_name(&row.key));
        let (made, at) = (dir.clone(), folder.clone());
        let is_own = node
            .file_input(move |s| Ok(s.store.download_folders()?.contains(&at)))
            .await?;
        if !is_own && !self.is_there(&node, &folder).await? {
            return Ok(false);
        }
        let (own, disk) = node
            .tasks
            .blocking(move || {
                if is_own {
                    std::fs::create_dir_all(&made)?;
                }
                // Before the first file, or that one could be shared.
                let own = is_own.then(|| mark(&made)).transpose()?;
                std::io::Result::Ok((own, disk_of_folder(&made)?))
            })
            .await??;
        // Where it really is, in case somebody deletes the mark. A name that
        // is not text cannot be kept.
        if let Some(real) = own.and_then(|real| real.into_os_string().into_string().ok()) {
            node.file_input(move |s| {
                if s.store.download_folders()?.contains(&real) {
                    return Ok(());
                }
                s.store.add_download_folder(&real)
            })
            .await?;
        }
        let path = part.to_str().context("a name that is no text")?.to_owned();
        let disk = disk.and_then(|disk| disk.into_os_string().into_string().ok());
        let turn = self.copying.enter(path.clone()).await;
        // The disk may have gone while we waited for our turn.
        let (old, on) = (part.clone(), disk.clone());
        let gone = node
            .tasks
            .blocking(move || remove_part(&old, on.as_deref()));
        if !gone.await?? {
            return Ok(false);
        }
        let (at, on) = (path.clone(), disk.clone());
        node.file_note(move |s| s.store.begin_copy(&at, on.as_deref()))
            .await?;
        let copied = self.copy(&node, row, (dir, folder), asked_in, part, is_own);
        let copied = copied.await;
        self.clear_part(&node, path, disk, turn).await;
        copied
    }

    /// Write the unfinished copy, and give it its name if the person still
    /// wants it.
    async fn copy(
        self: &Arc<Self>,
        node: &Arc<Node>,
        row: &FileRow,
        (dir, folder): (PathBuf, String),
        mut asked_in: String,
        part: PathBuf,
        is_own: bool,
    ) -> Result<bool, Fault> {
        // Only clear_part checks which disk would lose the file.
        let mut file = TempPath::try_from_path(&part)?;
        file.disable_cleanup(true);
        self.export(node, &row.file, &part).await?;
        // A test can occupy the zone stream after the export has made the part.
        #[cfg(all(test, windows))]
        self.before_copy();
        let source = part.clone();
        node.tasks.blocking(move || finish_part(&source)).await??;
        // The disk may have gone before the part began. From here on only the
        // folder where the part lies can take the name.
        if !is_own && !self.is_there(node, &folder).await? {
            return Ok(false);
        }
        let clean = clean_name(&row.file.name);
        let mut n = 1;
        loop {
            let (from, name) = (dir.clone(), clean.clone());
            let (name, next) = node
                .tasks
                .blocking(move || free_name(&from, &name, n))
                .await??;
            n = next + 1;
            let (key, at, to) = (row.key.clone(), folder.clone(), name.clone());
            let from = std::mem::replace(&mut asked_in, folder.clone());
            let asked = node
                .file_note(move |s| s.store.name_saved_file(&key, &from, &at, &to))
                .await?;
            if !asked {
                return Ok(true);
            }
            let (into, target) = (dir.clone(), dir.join(&name));
            let (copy, files) = (target.clone(), self.clone());
            let moved = node
                .tasks
                .blocking(move || {
                    #[cfg(unix)]
                    let written = Written::of(&file)?;
                    #[cfg(windows)]
                    let written = windows::pin(&file);
                    match file.persist_noclobber(target) {
                        Ok(()) => {
                            files.after_copy();
                            sync_folder(&into).map(|()| Ok(written))
                        }
                        // Somebody took the name just now.
                        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => Ok(Err(e.path)),
                        Err(e) => Err(e.error),
                    }
                })
                .await??;
            let written = match moved {
                Ok(written) => written,
                Err(back) => {
                    file = back;
                    continue;
                }
            };
            let key = row.key.clone();
            let stays = node
                .file_input(move |s| s.store.file_saved(&key, &folder, &name))
                .await?;
            if !stays {
                #[cfg(unix)]
                let removed = node.tasks.blocking(move || take_back(&copy, &written));
                #[cfg(windows)]
                let removed = {
                    let (path, hash) = (copy.clone(), row.file.hash);
                    // Checking the bytes can take as long as the disk likes.
                    apart(move || windows::take_back(&path, written, hash))
                };
                if let Err(error) = removed.await? {
                    tracing::warn!(?error, "remove a cancelled copy");
                    #[cfg(windows)]
                    {
                        locked(&self.view).kept_copy = Some(copy);
                        self.view_changed();
                    }
                }
            }
            return Ok(true);
        }
    }
}

impl Files {
    /// An unfinished copy lies there only while it is written: whoever wrote
    /// it has ended, or did in the last run. While its disk is away it stays
    /// noted, and the next start looks again.
    async fn clear_part(
        &self,
        node: &Node,
        path: String,
        disk: Option<String>,
        turn: OwnedMutexGuard<()>,
    ) {
        let part = PathBuf::from(&path);
        let before = self.before_read(&part);
        // If the node ends, the thread keeps the turn. Otherwise it comes
        // back so nobody can begin a new copy before we forget the old one.
        let gone = apart(move || {
            before();
            (remove_part(&part, disk.as_deref()), turn)
        });
        let cleared: Result<()> = async {
            let (gone, _turn) = gone.await?;
            if gone? {
                // What the database refuses is noted by the node.
                node.input(move |s| s.store.end_copy(&path)).await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = cleared
            && is_failure(&error)
        {
            tracing::warn!(?error, "remove an unfinished copy");
        }
    }

    /// What the last run left when it was stopped in the middle, whether or not
    /// anybody still wants the copy.
    pub(super) fn start_clearing(self: &Arc<Self>, node: &Arc<Node>) {
        locked(&self.view).clearing = true;
        let (files, weak) = (self.clone(), Arc::downgrade(node));
        node.tasks.spawn(async move {
            let Some(node) = weak.upgrade() else { return };
            match node.input(|s| s.store.begun_copies()).await {
                Ok(parts) => {
                    for (path, disk) in parts {
                        let turn = files.copying.enter(path.clone()).await;
                        files.clear_part(&node, path, disk, turn).await;
                    }
                }
                Err(error) if is_failure(&error) => {
                    tracing::warn!(?error, "look for unfinished copies");
                }
                Err(_) => {}
            }
            locked(&files.view).clearing = false;
            files.exchange_changed();
        });
    }

    /// Whether a chosen folder is where it was at the choice. The look has a
    /// thread of its own, so that nothing else waits for its disk.
    async fn is_there(&self, node: &Node, folder: &str) -> Result<bool, Fault> {
        let at = folder.to_owned();
        let disk = node.file_input(move |s| s.store.chosen_disk(&at)).await?;
        let at = PathBuf::from(folder);
        Ok(apart(move || is_there(&at, disk.as_deref())).await??)
    }

    async fn export(self: &Arc<Self>, node: &Node, file: &FileRef, to: &Path) -> Result<()> {
        const PART: u64 = 1 << 20;
        if !self.lies_there(file.hash) {
            let blobs = self.store().await?.blobs();
            let written = blobs.export(blob(file.hash), to).finish();
            return written
                .await
                .map(|_| ())
                .map_err(|e| anyhow::anyhow!("{e:#}"));
        }
        let mut copy = std::fs::File::create(to)?;
        let mut start = 0;
        while start < file.size {
            let bytes = self
                .bytes(file.hash, file.size, start..start + PART)
                .await?;
            let bytes = bytes.context("This file was changed or moved.")?;
            start += PART;
            let written = node.tasks.blocking(move || {
                std::io::Write::write_all(&mut copy, &bytes)?;
                std::io::Result::Ok(copy)
            });
            copy = written.await??;
        }
        Ok(())
    }
}

/// Which file a copy is, and how it was when it was finished.
#[derive(PartialEq, Eq)]
struct Written {
    place: Place,
    size: u64,
    time: SystemTime,
}

#[cfg(unix)]
impl Written {
    fn of(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::symlink_metadata(path)?;
        Ok(Self {
            place: Place::of(&meta),
            size: meta.len(),
            time: meta.modified()?,
        })
    }
}

/// The person has cancelled this copy, but it already had its name, so they can
/// have seen it. It goes only if it is the very file that was written here, and
/// nobody has changed it since. Whatever else lies there is theirs.
#[cfg(unix)]
fn take_back(copy: &Path, written: &Written) -> std::io::Result<()> {
    match Written::of(copy) {
        Ok(now) if now == *written => std::fs::remove_file(copy),
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// True once nothing lies there on the recorded disk. A folder and even
/// a file of the same name can be there while that disk is away.
fn remove_part(part: &Path, disk: Option<&str>) -> Result<bool> {
    let folder = part.parent().context("no folder")?;
    if !is_there(folder, disk)? {
        return Ok(false);
    }
    match std::fs::remove_file(part) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(is_there(folder, disk)?),
        Err(error) => Err(error.into()),
    }
}

/// The same for the same use, so that a later run removes what is left.
fn part_name(key: &FileKey) -> String {
    let mut h = blake3::Hasher::new();
    h.update(key.chat.as_bytes());
    h.update(&key.feature.to_tag().to_be_bytes());
    h.update(&key.part.to_be_bytes());
    h.update(&key.item);
    format!(".lalia-{}.part", &h.finalize().to_hex()[..16])
}

/// The first name from the `n`th on that nothing has yet.
fn free_name(dir: &Path, clean: &str, from: u32) -> std::io::Result<(String, u32)> {
    for n in from..u32::MAX {
        let name = numbered_name(clean, n);
        match std::fs::symlink_metadata(dir.join(&name)) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok((name, n)),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
    }
    Err(Error::other("no free name"))
}

fn finish_part(path: &Path) -> std::io::Result<()> {
    // Windows only syncs a file that is open for writing.
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    #[cfg(windows)]
    mark_from_internet(path, volume_flags(&file)).map_err(|e| {
        let why = format!("Lalia cannot mark this file as coming from the Internet: {e}");
        Error::new(e.kind(), why)
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.metadata()?.permissions().mode();
        file.set_permissions(std::fs::Permissions::from_mode(mode & !0o111))?;
    }
    file.sync_all()
}

/// Ask about the volume holding this part, including behind a mount point.
#[cfg(windows)]
fn volume_flags(file: &std::fs::File) -> Option<u32> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    use std::ptr::null_mut;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumeInformationByHandleW(
            file: RawHandle,
            volume_name: *mut u16,
            volume_name_size: u32,
            serial: *mut u32,
            max_component: *mut u32,
            flags: *mut u32,
            filesystem_name: *mut u16,
            filesystem_name_size: u32,
        ) -> i32;
    }

    let mut flags = 0;
    // SAFETY: The file and the flags output live through the call. All
    // other outputs are optional, with zero lengths for the two names.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    (ok != 0).then_some(flags)
}

/// The zone belongs to the unfinished copy and goes with it to any free
/// name. Never accept an existing stream or put a peer's address in it.
#[cfg(any(windows, test))]
fn mark_from_internet(path: &Path, flags: Option<u32>) -> std::io::Result<()> {
    use std::fs::File;
    use std::io::{Read, Write};

    // Only a positive answer that streams are absent excuses the mark.
    // If the lookup failed, still try the stream and require it to work.
    const FILE_NAMED_STREAMS: u32 = 0x0004_0000;
    if flags.is_some_and(|flags| flags & FILE_NAMED_STREAMS == 0) {
        return Ok(());
    }

    const INTERNET: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    let mut stream = File::create_new(&zone)?;
    stream.write_all(INTERNET)?;
    stream.sync_all()?;
    drop(stream);

    // Read back with the explicit stream type. A provider that took the
    // colon literally and made a separate file must not count as success.
    zone.push(":$DATA");
    let mut found = Vec::new();
    File::open(zone)?
        .take(INTERNET.len() as u64 + 1)
        .read_to_end(&mut found)?;
    if found != INTERNET {
        return Err(Error::other("the Internet zone was not saved"));
    }
    Ok(())
}

/// Windows cannot do this and does not need it.
pub(super) fn sync_folder(dir: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::input_tests::open;
    use std::fs;

    #[test]
    fn a_volume_without_named_streams_needs_no_zone() {
        for flags in [0, 0x0000_0007] {
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("letter.part");
            fs::write(&part, b"letter").unwrap();
            mark_from_internet(&part, Some(flags)).unwrap();
            let zone = dir.path().join("letter.part:Zone.Identifier");
            assert_eq!(fs::read(zone).unwrap_err().kind(), ErrorKind::NotFound);
            assert_eq!(fs::read(part).unwrap(), b"letter");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_refused_zone_stops_the_copy_on_capable_and_unknown_volumes() {
        for flags in [Some(0x0004_0000), Some(0x0004_0007), None] {
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("letter.part");
            let zone = dir.path().join("letter.part:Zone.Identifier");
            fs::write(&part, b"letter").unwrap();
            fs::write(&zone, b"occupied").unwrap();
            assert_eq!(
                mark_from_internet(&part, flags).unwrap_err().kind(),
                ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(zone).unwrap(), b"occupied");
        }
    }

    #[test]
    fn capable_and_unknown_volumes_accept_a_verified_internet_zone() {
        for flags in [Some(0x0004_0007), None] {
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("letter.part");
            let zone = dir.path().join("letter.part:Zone.Identifier");
            fs::write(&part, b"letter").unwrap();
            // On Unix make the two spellings refer to the same bytes.
            #[cfg(unix)]
            std::os::unix::fs::symlink(&zone, dir.path().join("letter.part:Zone.Identifier:$DATA"))
                .unwrap();
            mark_from_internet(&part, flags).unwrap();
            assert_eq!(fs::read(zone).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
            assert_eq!(fs::read(part).unwrap(), b"letter");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_separate_file_or_different_zone_is_no_mark() {
        for flags in [Some(0x0004_0007), None] {
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("letter.part");
            fs::write(&part, b"letter").unwrap();
            // Here the colon is literal. Writing succeeds, but the explicit
            // stream is missing or returns bytes other than those written.
            assert_eq!(
                mark_from_internet(&part, flags).unwrap_err().kind(),
                ErrorKind::NotFound
            );
            fs::remove_file(dir.path().join("letter.part:Zone.Identifier")).unwrap();
            let typed = dir.path().join("letter.part:Zone.Identifier:$DATA");
            fs::write(typed, b"[ZoneTransfer]\r\nZoneId=3\r\n!").unwrap();
            assert!(mark_from_internet(&part, flags).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_internet_zone_is_on_the_part_even_for_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("空.part");
        assert_eq!(finish_part(&part).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

        fs::write(&part, []).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&part).unwrap();
        assert_ne!(volume_flags(&file).unwrap() & 0x0004_0000, 0);
        drop(file);
        finish_part(&part).unwrap();
        let zone = dir.path().join("空.part:Zone.Identifier");
        assert_eq!(fs::read(zone).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
        assert!(fs::read(part).unwrap().is_empty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_refused_internet_zone_allows_saving_elsewhere() {
        use crate::own_folder::make_loaded;
        use crate::sync::relays::tests::peers;
        use lalia_proto::files::FolderFile;
        use lalia_proto::ids::AUDIENCE_TAG_CHANNEL;

        let dir = tempfile::tempdir().unwrap();
        let node = open(&dir.path().join("store.db")).await;
        let mut channel = [1; 32];
        channel[0] = AUDIENCE_TAG_CHANNEL;
        let chat = AudienceId::from_bytes(channel);
        node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
            .await
            .unwrap();
        node.files_ready().await.unwrap();

        // Get an entry of a synthetic list. Supply the verified bytes locally.
        let from = make_loaded(&dir.path().join("downloads"), "shared", "test").unwrap();
        let folder = from.to_str().unwrap().to_owned();
        let bytes = b"what arrived";
        let size = bytes.len() as u64;
        let hash = BlobHash::from_bytes(*blake3::hash(bytes).as_bytes());
        let file = FolderFile {
            path: "letter.txt".into(),
            size,
            hash: Some(hash),
            date_ms: None,
        };
        node.input(move |s| {
            let share = [2; 48];
            s.store.set_loaded_folder(chat, &share, &folder)?;
            s.store.get_folder_files(chat, &share, &[file])
        })
        .await
        .unwrap();
        let key = node.file_table().unwrap().pop().unwrap().key;
        let part = from.join(part_name(&key));
        let mut zone = part.as_os_str().to_owned();
        zone.push(":Zone.Identifier");
        let (send, mut made) = tokio::sync::oneshot::channel();
        node.before_next_copy(move || {
            let occupied = fs::write(zone, b"[ZoneTransfer]\r\nZoneId=0\r\n");
            send.send(occupied).ok();
        });
        let store = node.files.store().await.unwrap();
        let added = store
            .blobs()
            .add_bytes(bytes.to_vec())
            .temp_tag()
            .await
            .unwrap();
        store.sync_db().await.unwrap();
        node.input(move |s| s.store.file_arrived(chat, hash, size))
            .await
            .unwrap();
        drop(added);
        node.files_rest().await.unwrap();
        made.try_recv().unwrap().unwrap();
        let (row, state) = node.files(&[chat]).pop().unwrap();
        assert!(
            matches!(&state, FileState::CannotSave(why) if why.contains("Internet")),
            "{state:?}"
        );
        assert!(matches!(row.save, Save::Asked { name: None, .. }));
        assert!(row.stored);
        assert!(node.files_due().is_some());
        let left = node.input(|s| s.store.begun_copies()).await.unwrap();
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(
            fs::read_dir(&from).unwrap().count(),
            1,
            "only .lalia-loaded"
        );
        assert!(!part.try_exists().unwrap());
        assert!(!from.join("letter.txt").try_exists().unwrap());

        // The same request can finish elsewhere without fetching again.
        let to = dir.path().join("other");
        fs::create_dir(&to).unwrap();
        fs::write(to.join("letter.txt"), b"mine").unwrap();
        let mine = to.join("letter.txt:Zone.Identifier");
        let old = b"[ZoneTransfer]\r\nZoneId=2\r\n";
        fs::write(&mine, old).unwrap();
        let choice = SaveTo {
            folder: to.to_str().unwrap().to_owned(),
            is_own: false,
        };
        assert_eq!(
            node.want_file(key, Some(choice)).await.unwrap(),
            Asked::Done
        );
        node.files_rest().await.unwrap();
        let saved = to.join("letter (2).txt");
        assert_eq!(node.files(&[chat])[0].1, FileState::Saved(saved.clone()));
        assert_eq!(fs::read(saved).unwrap(), bytes);
        let mark = to.join("letter (2).txt:Zone.Identifier");
        assert_eq!(fs::read(mark).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
        assert_eq!(fs::read(to.join("letter.txt")).unwrap(), b"mine");
        assert_eq!(fs::read(mine).unwrap(), old);
        assert_eq!(fs::read_dir(to).unwrap().count(), 2);
        node.shutdown().await.unwrap();
    }

    async fn note(node: &Node, part: &Path, disk: &Path) {
        let path = part.to_str().unwrap().to_owned();
        let disk = disk.to_str().unwrap().to_owned();
        node.input(move |s| s.store.begin_copy(&path, Some(&disk)))
            .await
            .unwrap();
    }

    /// Where a disk was mounted there is a folder on another disk, with
    /// a file of the very same name in it.
    #[tokio::test]
    async fn an_unfinished_copy_waits_for_its_own_disk() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("store.db");
        let part = dir.path().join(".lalia-0123456789abcdef.part");
        let node = open(&db).await;
        node.files_rest().await.unwrap();
        let away = dir.path().canonicalize().unwrap();
        fs::write(&part, "mine").unwrap();
        note(&node, &part, &away).await;
        node.shutdown().await.unwrap();

        let node = open(&db).await;
        node.files_rest().await.unwrap();
        let left = node.input(|s| s.store.begun_copies()).await.unwrap();
        let expected = (part.display().to_string(), Some(away.display().to_string()));
        assert_eq!(
            (fs::read_to_string(&part).ok(), left),
            (Some("mine".into()), vec![expected])
        );
        node.shutdown().await.unwrap();
    }

    /// Ending a node leaves its disk thread running. The next writer of
    /// the same path must wait until that thread has removed the old file.
    #[test]
    fn an_unfinished_copy_keeps_its_turn_after_shutdown() {
        let run = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("store.db");
        let part = dir.path().join(".lalia-0123456789abcdef.part");
        let node = run.block_on(open(&db));
        run.block_on(node.files_rest()).unwrap();
        fs::write(&part, "half").unwrap();
        let disk = disk_of_folder(dir.path()).unwrap().unwrap();
        run.block_on(note(&node, &part, &disk));
        let trust = Arc::new(node.trust().unwrap());
        let holds = node.disk_holds();
        let held = locked(&holds);
        let started = node.only_hung(part.clone(), 0);
        node.files.start_clearing(&node);
        started.recv().unwrap();
        run.block_on(node.shutdown()).unwrap();

        let next = Files::new(Some(&db), node.device_id(), trust);
        run.block_on(async {
            let turn = next.copying.enter(part.display().to_string());
            tokio::pin!(turn);
            tokio::select! {
                biased;
                _ = &mut turn => panic!("a new copy can begin while the old one is being removed"),
                () = std::future::ready(()) => {}
            }
            drop(held);
            let _turn = turn.await;
            assert!(!part.try_exists().unwrap());
        });
    }
}
