//! A posted file for the player, or one of a shared folder, piece by piece from
//! the store. An own file that is not read yet comes from where it lies.
use std::io::{Error, ErrorKind, Result};
use std::ops::Range;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use anyhow::Context;
use lalia_contract::ChatStatus;
use lalia_core::{Asked, Bytes, FileKey, FileRow, OwnPath, OwnShare, PathState, SharedFile};
use lalia_proto::ids::BlobHash;

use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
use n0_future::StreamExt;
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;

use super::collect::{OpenFilm, Opening};
use super::fetch::PIECE;
use super::{Aims, Files, Wait, blob, locked};
use crate::film::{FilmSource, Loaded};
use crate::sync::Node;

mod index;
pub use index::FilmIndex;
mod separate;
pub use separate::{DvdIndex, SubtitleFile};

#[cfg(test)]
#[path = "film_tests.rs"]
mod tests;

struct Posted {
    /// Weak: a player must not keep the node open.
    node: Weak<Node>,
    /// Keeps this file in `Files::films` while it plays, so collection keeps
    /// its bytes as long as the item stays and this device may read the chat.
    film: Arc<OpenFilm>,
    click: u32,
    loaded: Arc<watch::Sender<Loaded>>,
    report: fn(Duration, bool),
    aims: watch::Sender<Aims>,
    /// Tells it from another player of the same film.
    player: Arc<()>,
    /// The last index read ends even when another player has the same film.
    open: watch::Sender<()>,
    /// It tells `loaded` what comes.
    _comes: AbortOnDropHandle<()>,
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
    original: crate::sync::folders::walk::Original,
}

enum Playing {
    Posted(Posted),
    Own(Arc<Own>, watch::Sender<()>),
}

impl Files {
    /// Why the store cannot be used, unless it is being tried again. A click
    /// and the timer both begin a new try, so an old reason answers no click.
    fn store_fault(&self) -> Option<String> {
        let view = locked(&self.view);
        view.faults.store.clone().filter(|_| view.faults.waits)
    }

    /// Whether the store's word counts for this file now.
    fn is_trusted(&self, hash: BlobHash) -> bool {
        let view = locked(&self.view);
        view.checked && !view.faults.is_doubted(hash) && !view.collection.holds_back(&hash)
    }

    /// Ends once the store has these bytes. A store that nobody has opened yet,
    /// or that closes, never says so.
    async fn has_come(
        &self,
        hash: BlobHash,
        bytes: Range<u64>,
        mut missing: impl FnMut(),
    ) -> ChunkRanges {
        let wanted = ChunkRanges::bytes(bytes);
        let mut here = ChunkRanges::empty();
        if let Some(store) = self.store.get()
            && let Ok(mut parts) = store.blobs().observe(blob(hash)).stream().await
        {
            while let Some(part) = parts.next().await {
                here |= part.ranges;
                if here.is_superset(&wanted) {
                    return here;
                }
                missing();
            }
        }
        missing();
        std::future::pending().await
    }
}

/// One Play, from the click until the player asks for its bytes.
pub struct FilmClick {
    node: Weak<Node>,
    key: FileKey,
    click: u32,
    open: Option<Opening>,
}

impl FilmClick {
    pub fn key(&self) -> &FileKey {
        &self.key
    }

    pub async fn when_here(self) -> anyhow::Result<Option<impl FilmSource + use<>>> {
        let node = self.node.upgrade().context("this device is closed")?;
        node.open_film(self).await
    }
}

impl Node {
    /// Note Play before giving the work to another thread. An own path
    /// without a hash has no download, watch or close in the file table.
    pub fn prepare_film(self: &Arc<Self>, key: &FileKey, click: u32) -> FilmClick {
        FilmClick {
            node: Arc::downgrade(self),
            key: key.clone(),
            click,
            open: super::unread_of(key)
                .is_none()
                .then(|| self.files.open_film(key)),
        }
    }

    /// Fetches a film and gives it once its first bytes are here, however long
    /// that takes. The others come while it plays. None if its item is not in
    /// the chat, or goes meanwhile, or the person stops the download.
    /// `click` is the order of the opening in this session, assigned before
    /// any asynchronous work. The newest waiting player goes first.
    pub fn film_when_here(
        self: &Arc<Self>,
        key: &FileKey,
        click: u32,
    ) -> impl Future<Output = anyhow::Result<Option<impl FilmSource + use<>>>> + use<> {
        self.prepare_film(key, click).when_here()
    }

    async fn open_film(self: &Arc<Self>, play: FilmClick) -> anyhow::Result<Option<Playing>> {
        let key = &play.key;
        let click = play.click;
        let Some(open) = play.open else {
            let Some(own) = self.own_film(key).await? else {
                return Ok(None);
            };
            let film = self.own_from_disk(key, own).await?;
            return Ok(Some(Playing::Own(Arc::new(film), watch::Sender::new(()))));
        };
        let mut changed = self.watch_files();
        if let Some((share, _)) = lalia_core::film_of(key)
            && let Some(listed) = self.listed_film(key)
        {
            let writing = open.clone();
            let share = share.to_vec();
            self.save_input(move |s| {
                let film = &writing.film.key;
                if !writing.cancelled(&s.files)
                    && super::film_folder(s, film.chat, &share)?.is_some()
                {
                    s.store.name_folder_film(film, &listed)?;
                }
                Ok(())
            })
            .await?;
        }
        let Some(asked) = self.watch_file(&open).await? else {
            return Ok(None);
        };
        if asked == Asked::NotFound {
            // The newest list may not have arrived. There is no source to
            // read yet, but no evidence that the film was removed either.
            if self.may_play(key).await? && !open.cancelled(&self.files) {
                anyhow::bail!("The file is not available yet.");
            }
            return Ok(None);
        }
        let mut was_here = false;
        // Other changes wake this loop too. Keep one place in line across
        // them, and take none if the first piece is already here.
        let mut waiting: Option<Waiting> = None;
        let (hash, size, here) = loop {
            changed.borrow_and_update();
            let Some(row) = self.film_row(key).await? else {
                // This opening still holds its watch. After watch_file
                // succeeded, an explicit Cancel can remove the row even
                // while the source remains. Do not start the download again.
                return Ok(None);
            };
            // A fresh click may already have restored the same row.
            if open.cancelled(&self.files) {
                return Ok(None);
            }
            let (hash, size) = (row.file.hash, row.file.size);
            if waiting.as_ref().is_some_and(|w| w.place.hash != hash) {
                waiting = None;
            }
            let mut may_begin = false;
            match row.bytes {
                // Only the first read has found out that the person's own file
                // has changed or moved. Others may have it.
                Bytes::Gone if was_here && row.lies.is_some() => {
                    was_here = false;
                    if self.watch_file(&open).await? != Some(Asked::Done) {
                        return Ok(None);
                    }
                    continue;
                }
                // Without its bytes only a saved copy is left: the download was
                // stopped.
                Bytes::Barred | Bytes::Gone => return Ok(None),
                // Its row says what it waits for.
                Bytes::Wanted => may_begin = self.files.is_trusted(hash),
                Bytes::Draft => {}
                Bytes::Here | Bytes::Local => {
                    was_here = true;
                    if self.is_whole(&row).await? {
                        break (hash, size, ChunkRanges::all());
                    }
                    if let Some(fault) = self.files.store_fault() {
                        anyhow::bail!("{fault}");
                    }
                }
            }
            let missing = || {
                waiting.get_or_insert_with(|| self.files.wait_for(key, click, hash, 0));
            };
            tokio::select! {
                next = changed.changed() => next?,
                here = self.files.has_come(hash, 0..size.min(PIECE), missing), if may_begin => {
                    break (hash, size, here);
                }
            }
        };
        Ok((!open.cancelled(&self.files)).then(|| self.film(open.film, click, hash, size, here)))
    }

    /// The own file of a film that goes by its path. None also if this device may
    /// not read the chat.
    async fn own_film(&self, key: &FileKey) -> anyhow::Result<Option<(OwnShare, SharedFile)>> {
        let key = key.clone();
        self.input(move |s| super::own_film(s, &key)).await
    }

    async fn own_from_disk(
        self: &Arc<Self>,
        key: &FileKey,
        (share, file): (OwnShare, SharedFile),
    ) -> anyhow::Result<Own> {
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
        Ok(Own {
            node: Arc::downgrade(self),
            key: key.clone(),
            at,
            original,
        })
    }

    async fn watch_file(&self, open: &Opening) -> anyhow::Result<Option<Asked>> {
        let writing = open.clone();
        let asked = self
            .save_input(move |s| {
                if writing.cancelled(&s.files) {
                    return Ok(None);
                }
                s.store.watch_file(&writing.film.key).map(Some)
            })
            .await?;
        if asked.is_some() {
            self.try_files_again().await?;
        }
        Ok(asked)
    }

    /// From the table: the driver's rows are a moment older, and a right that
    /// is lost counts at once.
    async fn film_row(&self, key: &FileKey) -> anyhow::Result<Option<FileRow>> {
        let key = key.clone();
        self.input(move |s| s.store.file(&key)).await
    }

    /// False only when the source of a film is gone or may no longer be read.
    /// A player closing its connection can release the last unfinished watch
    /// before the app asks what happened. That says nothing about its source.
    /// This check never grants access to bytes: each read checks its own row.
    pub async fn may_play(&self, key: &FileKey) -> anyhow::Result<bool> {
        self.may_play_file(key, None).await
    }

    /// After opening, the same part has to name the same bytes. A bridge
    /// can replace one file with another without removing the message.
    pub async fn may_play_file(
        &self,
        key: &FileKey,
        content: Option<(BlobHash, u64)>,
    ) -> anyhow::Result<bool> {
        let film = key.clone();
        let folders = self.folders.clone();
        self.input(move |s| {
            let same = |f: &lalia_contract::FileRef| content.is_none_or(|c| c == (f.hash, f.size));
            if let Some(row) = s.store.file(&film)? {
                return Ok(row.bytes != Bytes::Barred && same(&row.file));
            }
            match s.worker.chat_status(&s.store, film.chat)? {
                ChatStatus::Denied => return Ok(false),
                // The entry itself can be missing until the rebuild ends.
                ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => return Ok(true),
                ChatStatus::Ready { .. } => {}
            }
            let Some((share, hash)) = lalia_core::film_of(&film) else {
                return Ok(s.store.named_file(&film)?.as_ref().is_some_and(same)
                    || super::own_film(s, &film)?.is_some());
            };
            let Some(folder) = super::film_folder(s, film.chat, share)? else {
                return Ok(false);
            };
            let key = (film.chat, share.to_vec());
            Ok(folder
                .list
                .is_none_or(|list| !folders.unlisted(&key, list.hash, hash)))
        })
        .await
    }

    /// Ends when a film goes from the chat, or may no longer be read. An error
    /// if this device closes before.
    pub async fn film_gone(
        &self,
        key: &FileKey,
        content: Option<(BlobHash, u64)>,
    ) -> anyhow::Result<()> {
        let mut changed = self.watch_files();
        while self.may_play_file(key, content).await? {
            changed.changed().await?;
        }
        Ok(())
    }

    /// Whether this device can read a file now that its row says is here.
    async fn is_whole(&self, row: &FileRow) -> anyhow::Result<bool> {
        let hash = row.file.hash;
        {
            let view = locked(&self.files.view);
            if !view.checked || view.faults.is_doubted(hash) {
                return Ok(false);
            }
        }
        // The row says it. What the driver knows can be a moment older, and the
        // store does not have a file that was just sent.
        if row.lies == Some(PathState::There) && !row.stored {
            return self.files.look_at(hash).await;
        }
        self.files.store().await?;
        Ok(self.files.has_bytes(hash).await)
    }

    /// A film whose item goes ends at the next read.
    fn film(
        self: &Arc<Self>,
        film: Arc<OpenFilm>,
        click: u32,
        hash: BlobHash,
        size: u64,
        here: ChunkRanges,
    ) -> Playing {
        // The first read can beat the observer's first report. It never
        // waits for bytes that let the film open in the first place.
        let loaded = Loaded {
            here,
            ..Loaded::all()
        };
        let loaded = Arc::new(watch::Sender::new(loaded));
        let parts = self.files.store.get();
        let parts = parts.map(|store| store.blobs().observe(blob(hash)).stream());
        let come = loaded.clone();
        let comes = tokio::spawn(async move {
            let Some(parts) = parts else { return };
            let Ok(mut parts) = parts.await else { return };
            while let Some(part) = parts.next().await {
                come.send_modify(|loaded| loaded.here |= part.ranges);
            }
        });
        Playing::Posted(Posted {
            node: Arc::downgrade(self),
            film,
            click,
            loaded,
            report: |_, _| {},
            aims: self.files.aims.clone(),
            player: Arc::default(),
            open: watch::Sender::new(()),
            _comes: AbortOnDropHandle::new(comes),
            hash,
            size,
            part: None,
        })
    }
}

/// Dropping the future, including on a replacement seek, ends just this
/// wait. The player's watch can live much longer.
struct Waiting {
    files: Weak<Files>,
    place: Arc<Wait>,
}

impl Files {
    fn wait_for(
        self: &Arc<Self>,
        key: &FileKey,
        click: u32,
        hash: BlobHash,
        offset: u64,
    ) -> Waiting {
        let place = Arc::new(Wait {
            key: key.clone(),
            hash,
            offset,
            click,
        });
        self.aims
            .send_modify(|aims| aims.waiting.push(place.clone()));
        self.turns.send_replace(());
        Waiting {
            files: Arc::downgrade(self),
            place,
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(files) = self.files.upgrade() {
            files.aims.send_modify(|aims| {
                aims.waiting.retain(|w| !Arc::ptr_eq(w, &self.place));
            });
            files.turns.send_replace(());
        }
    }
}

/// While it lives, the player waits for this place.
struct Waits<'a> {
    film: &'a Posted,
    start: Instant,
    ended: bool,
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        let waited = self.start.elapsed();
        self.film.loaded.send_modify(|loaded| loaded.waits = false);
        (self.film.report)(waited, self.ended);
    }
}

impl Drop for Posted {
    fn drop(&mut self) {
        self.aim(None);
    }
}

impl Posted {
    /// A second player may read briefly while the first waits for a seek.
    fn aim(&self, offset: Option<u64>) {
        self.aims.send_if_modified(|aims| {
            let before = aims.place(self.hash);
            let players = aims.reading.entry(self.hash).or_default();
            players.retain(|(_, player)| !Arc::ptr_eq(player, &self.player));
            if let Some(at) = offset {
                players.push((at, self.player.clone()));
            }
            if players.is_empty() {
                aims.reading.remove(&self.hash);
            }
            before != aims.place(self.hash)
        });
    }

    /// Of what is still being fetched the person may read what has come.
    async fn may_be_read(&self, node: &Node) -> Result<bool> {
        may_read(node, &self.film.key, self.hash, self.size).await
    }

    /// Until these bytes are here, or the film goes. Nothing holds the node
    /// meanwhile.
    async fn wait_for(&self, range: &Range<u64>) -> Result<()> {
        let wanted = ChunkRanges::bytes(range.clone());
        let is_here = |loaded: &Loaded| loaded.here.is_superset(&wanted);
        if is_here(&self.loaded.borrow()) {
            return Ok(());
        }
        let gone = || Error::other("this device is closed");
        let node = self.node.upgrade().ok_or_else(gone)?;
        let mut changed = node.watch_files();
        let _waiting = node
            .files
            .wait_for(&self.film.key, self.click, self.hash, range.start);
        drop(node);
        let mut loaded = self.loaded.subscribe();
        self.loaded.send_modify(|loaded| loaded.waits = true);
        let mut waits = Waits {
            film: self,
            start: Instant::now(),
            ended: false,
        };
        loop {
            changed.borrow_and_update();
            let node = self.node.upgrade().ok_or_else(gone)?;
            if !self.may_be_read(&node).await? {
                return Err(Error::new(ErrorKind::NotFound, "the file is gone"));
            }
            drop(node);
            tokio::select! {
                here = loaded.wait_for(is_here) => {
                    waits.ended = here.is_ok();
                    return here.map(drop).map_err(Error::other);
                }
                next = changed.changed() => next.map_err(Error::other)?,
            }
        }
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

async fn may_read(node: &Node, key: &FileKey, hash: BlobHash, size: u64) -> Result<bool> {
    let row = node.film_row(key).await.map_err(Error::other)?;
    Ok(row.is_some_and(|row| {
        let may = row.bytes.may_be_read() || row.bytes == Bytes::Wanted;
        row.file.hash == hash && row.file.size == size && may
    }))
}

impl FilmSource for Playing {
    fn on_wait(&mut self, report: fn(Duration, bool)) {
        if let Self::Posted(film) = self {
            film.report = report;
        }
    }

    fn content(&self) -> Option<(BlobHash, u64)> {
        match self {
            Self::Posted(film) => Some((film.hash, film.size)),
            Self::Own(..) => None,
        }
    }

    fn size(&self) -> u64 {
        match self {
            Self::Posted(film) => film.size,
            Self::Own(film, _) => film.at.size,
        }
    }

    fn loaded(&self) -> watch::Receiver<Loaded> {
        match self {
            Self::Posted(film) => film.loaded.subscribe(),
            Self::Own(_, _) => watch::channel(Loaded::all()).1,
        }
    }

    fn index(&self) -> Option<FilmIndex> {
        Some(FilmIndex::new(self))
    }

    async fn read(&mut self, offset: u64, len: u32) -> Result<impl AsRef<[u8]> + Send> {
        match self {
            Self::Posted(film) => film.piece(offset, len).await,
            Self::Own(film, _) => film.piece(offset, len).await,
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
            .own_bytes(&self.at, share.root, Some(&self.original), offset..end);
        let (_, bytes) = read.await.map_err(Error::other)?;
        Ok(bytes.into())
    }
}

impl Posted {
    async fn piece(&mut self, offset: u64, len: u32) -> Result<bytes::Bytes> {
        let end = offset + u64::from(len);
        self.loaded.send_modify(|loaded| loaded.at = offset);
        // Also if this is here: what comes next is asked for from here on.
        self.aim(Some(offset));
        self.wait_for(&(offset..end)).await?;
        let Some(node) = self.node.upgrade() else {
            return Err(Error::other("this device is closed"));
        };
        if !self.may_be_read(&node).await? {
            return Err(Error::new(ErrorKind::NotFound, "the file is gone"));
        }
        self.loaded.send_modify(|loaded| loaded.at = end);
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
