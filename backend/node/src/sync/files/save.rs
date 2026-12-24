//! The copy for the person. Its name is committed before the file gets it,
//! so after a crash the file under that name is the finished copy.
use std::io::{Error, ErrorKind};

use lalia_proto::files::numbered_name;
use tempfile::TempPath;

use super::*;
use crate::own_folder::mark;

impl Files {
    pub(super) fn start_saves(self: &Arc<Self>, node: &Arc<Node>, now: u64) {
        let mut view = locked(&self.view);
        let waits = view.faults.waits(now);
        let rows = view.rows.clone();
        for row in rows.iter() {
            let Save::Asked { folder, name } = &row.save else {
                continue;
            };
            if !row.bytes.may_be_read()
                || waits && view.faults.saves.contains_key(&row.key)
                || !view.saving.insert(row.key.clone())
            {
                continue;
            }
            let (files, row) = (self.clone(), row.clone());
            let (folder, name) = (folder.clone(), name.clone());
            let weak = Arc::downgrade(node);
            let clock = node.driver.clock.clone();
            node.tasks.spawn(async move {
                let result = files.save(&weak, &row, folder, name).await;
                let mut view = locked(&files.view);
                view.saving.remove(&row.key);
                match result {
                    Ok(()) => {
                        view.faults.saves.remove(&row.key);
                        view.faults.over();
                    }
                    Err(error) => {
                        tracing::warn!(?error, "save a file");
                        let reason = format!("{error:#}");
                        view.faults.saves.insert(row.key.clone(), reason);
                        view.faults.failed(clock.now());
                    }
                }
                drop(view);
                files.exchange_changed();
            });
        }
    }

    async fn save(
        &self,
        node: &Weak<Node>,
        row: &FileRow,
        folder: String,
        named: Option<String>,
    ) -> Result<()> {
        let store = self.store().await?;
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
                node.input(move |s| s.store.file_saved(&key, &folder, &name))
                    .await?;
                return Ok(());
            }
        }
        let part = dir.join(part_name(&row.key));
        let (made, old, at) = (dir.clone(), part.clone(), folder.clone());
        let is_own = node
            .input(move |s| Ok(s.store.download_folders()?.contains(&at)))
            .await?;
        let own = node
            .tasks
            .blocking(move || {
                std::fs::create_dir_all(&made)?;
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
            node.input(move |s| {
                if s.store.download_folders()?.contains(&real) {
                    return Ok(());
                }
                s.store.add_download_folder(&real)
            })
            .await?;
        }
        // Removes the file unless it gets its name.
        let mut temp = Some(TempPath::try_from_path(&part)?);
        let written = store.blobs().export(blob(row.file.hash), &part).finish();
        written.await.map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let source = part.clone();
        node.tasks.blocking(move || finish_part(&source)).await??;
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
            let asked = node
                .input(move |s| s.store.name_saved_file(&key, &at, &to))
                .await?;
            if !asked {
                return Ok(());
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
            node.input(move |s| s.store.file_saved(&key, &folder, &name))
                .await?;
            return Ok(());
        }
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
fn sync_folder(dir: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}
