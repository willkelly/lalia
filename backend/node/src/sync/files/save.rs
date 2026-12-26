//! The copy for the person. Its name is committed before the file gets it,
//! so after a crash the file under that name is the finished copy.
use std::io::{Error, ErrorKind};

use lalia_proto::files::numbered_name;
use tempfile::TempPath;

use super::in_place::apart;
use super::*;
use crate::own_folder::{enter, is_loaded, is_there, mark};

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
                            tracing::warn!(?error, "note a copy");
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
        let mut asked_in = folder.clone();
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
        let (made, old, at) = (dir.clone(), part.clone(), folder.clone());
        let is_own = node
            .file_input(move |s| Ok(s.store.download_folders()?.contains(&at)))
            .await?;
        if !is_own && !self.is_there(&node, &folder).await? {
            return Ok(false);
        }
        let own = node
            .tasks
            .blocking(move || {
                if is_own {
                    std::fs::create_dir_all(&made)?;
                }
                // Before the first file, or that one could be shared.
                let own = is_own.then(|| mark(&made)).transpose()?;
                // Of a run that did not finish.
                match std::fs::remove_file(old) {
                    Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
                    _ => Ok(own),
                }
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
        // Removes the file unless it gets its name.
        let mut temp = Some(TempPath::try_from_path(&part)?);
        self.export(&node, &row.file, &part).await?;
        let source = part.clone();
        node.tasks.blocking(move || finish_part(&source)).await??;
        // The disk may have gone before the part began. From here on only the
        // folder where the part lies can take the name.
        if !is_own && !self.is_there(&node, &folder).await? {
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
            let file = temp.take().context("the copy was already moved")?;
            let moved = node
                .tasks
                .blocking(move || match file.persist_noclobber(target) {
                    Ok(()) => sync_folder(&into).map(|()| None),
                    // Somebody took the name just now.
                    Err(e) if e.error.kind() == ErrorKind::AlreadyExists => Ok(Some(e.path)),
                    Err(e) => Err(e.error),
                })
                .await??;
            if moved.is_some() {
                temp = moved;
                continue;
            }
            let key = row.key.clone();
            node.file_input(move |s| s.store.file_saved(&key, &folder, &name))
                .await?;
            return Ok(true);
        }
    }
}

impl Files {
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
