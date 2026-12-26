//! A posted file for the player, or one of a shared folder, piece by piece from
//! the store. An own file that is not read yet comes from where it lies.
use std::io::{Error, ErrorKind, Result};
use std::ops::Range;
use std::sync::{Arc, Weak};

use anyhow::Context;
use lalia_core::{
    Asked, Bytes, FileKey, FileRow, OwnPath, OwnShare, PathState, SharedFile, unread_of,
};
use lalia_proto::ids::BlobHash;

use super::{Files, locked};
use crate::film::FilmSource;
use crate::sync::{Node, State};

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

/// An own file of a shared folder that has no hash yet
/// (`doc/design/folders.md` 5.6).
struct Own {
    node: Weak<Node>,
    key: FileKey,
    at: OwnPath,
    original: crate::sync::folders::walk::Place,
}

enum Playing {
    Posted(Posted),
    Own(Own),
}

pub(super) fn own_film(s: &State, key: &FileKey) -> anyhow::Result<Option<(OwnShare, SharedFile)>> {
    let Some((share, path)) = unread_of(key) else {
        return Ok(None);
    };
    if !s.store.sync()?.trust().rights(s.local, key.chat).reads {
        return Ok(None);
    }
    s.store.own_file(key.chat, share, path)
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
        if let Some(own) = self.own_film(key).await? {
            return self.own_from_disk(key, own).await.map(Some);
        }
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
                        return Ok(Some(Playing::Posted(film)));
                    }
                    if let Some(fault) = self.files.store_fault() {
                        anyhow::bail!("{fault}");
                    }
                }
            }
            changed.changed().await?;
        }
    }

    /// The own file of a film that goes by its path. None also if this device may
    /// not read the chat.
    async fn own_film(&self, key: &FileKey) -> anyhow::Result<Option<(OwnShare, SharedFile)>> {
        let key = key.clone();
        self.input(move |s| own_film(s, &key)).await
    }

    async fn own_from_disk(
        self: &Arc<Self>,
        key: &FileKey,
        (share, file): (OwnShare, SharedFile),
    ) -> anyhow::Result<Playing> {
        let place = share.place(&file.path);
        let at = OwnPath {
            disk: self.files.disk(&place).await?,
            path: place.to_str().context("not a shared file")?.to_owned(),
            size: file.size,
            time: file.time,
        };
        // Asked before the player begins, because it can say no reason.
        let there = self.files.own_bytes(&at, share.root, None, 0..0).await;
        let (original, _) =
            there.context("This file has changed, or its disk is not there. Look again.")?;
        Ok(Playing::Own(Own {
            node: Arc::downgrade(self),
            key: key.clone(),
            at,
            original,
        }))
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
        match self.film_row(key).await? {
            Some(row) => Ok(row.bytes != Bytes::Barred),
            None => Ok(self.own_film(key).await?.is_some()),
        }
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
    ) -> anyhow::Result<Option<Posted>> {
        let (hash, size) = (row.file.hash, row.file.size);
        {
            let view = locked(&self.files.view);
            if !view.checked || view.faults.is_doubted(hash) {
                return Ok(None);
            }
        }
        // The row says it. What the driver knows can be a moment older, and the
        // store does not have a file that was just sent.
        if row.lies == Some(PathState::There) && !row.stored {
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

impl FilmSource for Playing {
    fn size(&self) -> u64 {
        match self {
            Self::Posted(film) => film.size,
            Self::Own(film) => film.at.size,
        }
    }

    async fn read(&mut self, offset: u64, len: u32) -> Result<impl AsRef<[u8]> + Send> {
        match self {
            Self::Posted(film) => film.piece(offset, len).await,
            Self::Own(film) => film.piece(offset, len).await,
        }
    }
}

impl Own {
    async fn piece(&self, offset: u64, len: u32) -> Result<bytes::Bytes> {
        let Some(node) = self.node.upgrade() else {
            return Err(Error::other("this device is closed"));
        };
        let own = node.own_film(&self.key).await.map_err(Error::other)?;
        let Some((share, file)) = own else {
            return Err(Error::new(ErrorKind::NotFound, "the file is gone"));
        };
        if share.place(&file.path) != std::path::Path::new(&self.at.path)
            || (file.size, file.time) != (self.at.size, self.at.time)
        {
            return Err(Error::other("the file has changed"));
        }
        let end = offset + u64::from(len);
        let read = node
            .files
            .own_bytes(&self.at, share.root, Some(self.original), offset..end);
        let (_, bytes) = read.await.map_err(Error::other)?;
        Ok(bytes.into())
    }
}

impl Posted {
    async fn piece(&mut self, offset: u64, len: u32) -> Result<bytes::Bytes> {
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
