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
                    let written = Written::of(&file)?;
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
                let removed = node.tasks.blocking(move || take_back(&copy, &written));
                if let Err(error) = removed.await? {
                    tracing::warn!(?error, "remove a cancelled copy");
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.metadata()?.permissions().mode();
        file.set_permissions(std::fs::Permissions::from_mode(mode & !0o111))?;
    }
    file.sync_all()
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
