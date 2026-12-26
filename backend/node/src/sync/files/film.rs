//! A posted file for the player, or one of a shared folder, piece by piece from the store.
use std::io::{Error, ErrorKind, Result};
use std::ops::Range;
use std::sync::{Arc, Weak};

use lalia_core::{Asked, Bytes, FileKey, FileRow};
use lalia_proto::ids::BlobHash;

use super::{Files, locked};
use crate::film::FilmSource;
use crate::sync::Node;

struct Posted {
    /// Weak: a player must not keep the node open.
    node: Weak<Node>,
    /// Keeps this file in `Files::films` while it plays, so collection keeps
    /// its bytes as long as the item stays and this device may read the chat.
    key: Arc<FileKey>,
    hash: BlobHash,
    size: u64,
    /// The last part that was read from where the file lies.
    part: Option<(u64, bytes::Bytes)>,
}

impl Files {
    /// Why the store cannot be used, unless it is being tried again. A click
    /// and the timer both begin a new try, so an old reason answers no click.
    fn store_fault(&self) -> Option<String> {
        let view = locked(&self.view);
        view.faults.store.clone().filter(|_| view.faults.waits)
    }
}

impl Node {
    /// Fetches a film and gives its bytes once they are here, however long
    /// that takes. None if its item is not in the chat, or goes meanwhile, or
    /// the person stops the download.
    pub async fn film_when_here(
        self: &Arc<Self>,
        key: &FileKey,
    ) -> anyhow::Result<Option<impl FilmSource + use<>>> {
        let mut changed = self.watch_files();
        let open = self.files.films.add(key);
        if let Some(listed) = self.listed_film(key) {
            let film = key.clone();
            self.save_input(move |s| s.store.name_folder_film(&film, &listed))
                .await?;
        }
        if self.want_file(key.clone(), None).await? == Asked::NotFound {
            return Ok(None);
        }
        let mut was_here = false;
        loop {
            changed.borrow_and_update();
            let Some(row) = self.film_row(key).await? else {
                return Ok(None);
            };
            match row.bytes {
                // Only the first read has found out that the person's own file
                // has changed or moved. Others may have it.
                Bytes::Gone if was_here && row.lies.is_some() => {
                    was_here = false;
                    if self.want_file(key.clone(), None).await? == Asked::NotFound {
                        return Ok(None);
                    }
                    continue;
                }
                // Without its bytes only a saved copy is left: the download was
                // stopped.
                Bytes::Barred | Bytes::Gone => return Ok(None),
                // Its row says what it waits for.
                Bytes::Wanted | Bytes::Draft => {}
                Bytes::Here | Bytes::Local => {
                    was_here = true;
                    if let Some(film) = self.film(row, &open).await? {
                        return Ok(Some(film));
                    }
                    if let Some(fault) = self.files.store_fault() {
                        anyhow::bail!("{fault}");
                    }
                }
            }
            changed.changed().await?;
        }
    }

    /// From the table: the driver's rows are a moment older, and a right that
    /// is lost counts at once.
    async fn film_row(&self, key: &FileKey) -> anyhow::Result<Option<FileRow>> {
        let key = key.clone();
        self.input(move |s| s.store.file(&key)).await
    }

    /// Whether the item is still in the chat and this device may read it. The
    /// bytes can be lost all the same: the player hears that by itself.
    pub async fn may_play(&self, key: &FileKey) -> anyhow::Result<bool> {
        let row = self.film_row(key).await?;
        Ok(row.is_some_and(|row| row.bytes != Bytes::Barred))
    }

    /// Ends when a film goes from the chat, or may no longer be read. An error
    /// if this device closes before.
    pub async fn film_gone(&self, key: &FileKey) -> anyhow::Result<()> {
        let mut changed = self.watch_files();
        while self.may_play(key).await? {
            changed.changed().await?;
        }
        Ok(())
    }

    /// The bytes of a row that has them. None if this device cannot read them
    /// now. A film whose item goes ends at the next read.
    async fn film(
        self: &Arc<Self>,
        row: FileRow,
        open: &Arc<FileKey>,
    ) -> anyhow::Result<Option<impl FilmSource + use<>>> {
        let (hash, size) = (row.file.hash, row.file.size);
        {
            let view = locked(&self.files.view);
            if !view.checked || view.faults.is_doubted(hash) {
                return Ok(None);
            }
        }
        if self.files.lies_there(hash) {
            if !self.files.look_at(hash).await? {
                return Ok(None);
            }
        } else {
            self.files.store().await?;
            if !self.files.has_bytes(hash).await {
                return Ok(None);
            }
        }
        Ok(Some(Posted {
            node: Arc::downgrade(self),
            key: open.clone(),
            hash,
            size,
            part: None,
        }))
    }
}

impl Posted {
    async fn may_be_read(&self, node: &Node) -> Result<bool> {
        let row = node.film_row(&self.key).await.map_err(Error::other)?;
        Ok(row.is_some_and(|row| row.file.hash == self.hash && row.bytes.may_be_read()))
    }

    /// A player asks for little at once, and each part is opened and proven
    /// anew.
    async fn read_own(&mut self, node: &Node, range: Range<u64>) -> Result<bytes::Bytes> {
        const PART: u64 = 1 << 20;
        let mut piece = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let start = at / PART * PART;
            let part = match &self.part {
                Some((from, part)) if *from == start => part.clone(),
                _ => {
                    let read = node.files.bytes(self.hash, self.size, start..start + PART);
                    let part = read.await.map_err(Error::other)?;
                    part.ok_or_else(|| Error::new(ErrorKind::NotFound, "the file has changed"))?
                }
            };
            self.part = Some((start, part.clone()));
            let from = (at - start) as usize;
            let to = part.len().min((range.end - start) as usize);
            if from >= to {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            piece.extend_from_slice(&part[from..to]);
            at = start + to as u64;
        }
        Ok(piece.into())
    }
}

impl FilmSource for Posted {
    fn size(&self) -> u64 {
        self.size
    }

    async fn read(&mut self, offset: u64, len: u32) -> Result<impl AsRef<[u8]> + Send> {
        let Some(node) = self.node.upgrade() else {
            return Err(Error::other("this device is closed"));
        };
        if !self.may_be_read(&node).await? {
            return Err(Error::new(ErrorKind::NotFound, "the file is gone"));
        }
        let end = offset + u64::from(len);
        if node.files.lies_there(self.hash) {
            return self.read_own(&node, offset..end).await;
        }
        let piece = node.files.bytes(self.hash, self.size, offset..end).await;
        let piece = match piece.map_err(Error::other) {
            Ok(Some(piece)) if piece.len() == len as usize && !node.files.read_fails() => Ok(piece),
            Ok(_) => Err(ErrorKind::UnexpectedEof.into()),
            Err(error) => Err(error),
        };
        // A file that went since the look was let go: nothing is wrong with it.
        if piece.is_err() && self.may_be_read(&node).await.unwrap_or(false) {
            node.files.doubt(self.hash);
        }
        piece
    }
}
