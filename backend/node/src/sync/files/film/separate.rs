//! The menu sees names, not paths to open. A selection holds the original
//! attachment or share and its content, independently of the player's socket.
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Context, Result, ensure};
use lalia_contract::{ChatStatus, ItemStatus, WindowPart, WindowRow};
use lalia_core::{
    Asked, Bytes, FileKey, FileRow, MAX_WINDOW_PAGE_SIZE, Save, film_of, folder_film, unread_film,
    unread_of,
};
use lalia_features::{ChatFeature, ChatItemData};
use lalia_proto::files::{ListedFile, clean_name};
use lalia_proto::ids::BlobHash;
use lalia_proto::sync_gate::FeatureLabel;

use super::{Node, Opening, Own};
use crate::film::subtitles::{
    Choice, Dvd, Error, FILE, Format, Index, Place, SUB, Text, beside, read_text,
};
use crate::sync::State;
use crate::sync::files::{FileState, film_folder, locked};
use crate::sync::folders::walk;
use crate::sync::folders::{Folders, ShareKey, Waited};

#[derive(Clone, Debug)]
enum Source {
    Attachment(FileKey, BlobHash),
    Folder(ShareKey, String, Option<BlobHash>, Option<i64>),
    Own(FileKey, i64),
    Local(PathBuf, Identity),
}

// A replacement can have the same length and modification time. Check
// the name and the handle used for the read against the original file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    place: walk::Place,
    modified: SystemTime,
    size: u64,
}

impl Identity {
    fn named(path: &Path) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            let meta = path.metadata()?;
            Self::of(walk::Place::of(&meta), &meta)
        }
        #[cfg(windows)]
        {
            Self::opened(&walk::open_for_attributes(path)?)
        }
    }

    fn opened(file: &File) -> std::io::Result<Self> {
        Self::of(walk::Place::opened(file)?, &file.metadata()?)
    }

    fn of(place: walk::Place, meta: &std::fs::Metadata) -> std::io::Result<Self> {
        if !meta.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        Ok(Self {
            place,
            modified: meta.modified()?,
            size: meta.len(),
        })
    }

    /// The caller has checked the size against the limit for this use.
    fn read(self, file: &File) -> Result<Option<bytes::Bytes>> {
        use std::io::Read;
        if Self::opened(file)? != self {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(usize::try_from(self.size)?);
        file.take(self.size).read_to_end(&mut bytes)?;
        Ok((bytes.len() as u64 == self.size && Self::opened(file)? == self).then(|| bytes.into()))
    }
}

enum ReadFrom {
    File(FileKey),
    Own(Own),
    Local,
}

enum List {
    Gone,
    Pending,
    Here(Arc<Vec<ListedFile>>),
}

/// Use the writer's share and the reader's copy of that exact list together.
fn current(s: &State, folders: &Folders, key: &ShareKey) -> Result<List> {
    let Some(folder) = film_folder(s, key.0, &key.1)? else {
        return Ok(List::Gone);
    };
    let Some(list) = folder.list else {
        return Ok(List::Pending);
    };
    Ok(folders
        .current_list(key, list.hash)
        .map_or(List::Pending, List::Here))
}

#[derive(Clone, Debug)]
pub struct SubtitleFile {
    pub name: String,
    pub label: String,
    pub format: Format,
    first: Part,
    pictures: Option<Part>,
}

#[derive(Clone, Debug)]
struct Part {
    name: String,
    size: u64,
    source: Source,
}

#[derive(Clone)]
pub struct DvdIndex {
    file: SubtitleFile,
    source: Arc<ReadFrom>,
    index: Arc<Index>,
}

impl DvdIndex {
    pub fn streams(&self) -> impl Iterator<Item = (u8, &str)> {
        self.index.streams()
    }
}

impl SubtitleFile {
    fn new(choice: Choice<'_>, part: impl Fn(usize) -> Part) -> Self {
        let first = part(choice.file);
        Self {
            name: first.name.clone(),
            label: choice.label.to_owned(),
            format: choice.format,
            first,
            pictures: match choice.format {
                Format::VobSub { sub } => Some(part(sub)),
                Format::Srt | Format::WebVtt | Format::Ass | Format::Ssa => None,
            },
        }
    }

    /// Both paths must have come from the same file dialog.
    pub fn local_pair(index: PathBuf, sub: PathBuf) -> Result<Self, Error> {
        let extension = |path: &std::path::Path, ext: &str| {
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(ext))
        };
        if !extension(&index, "idx")
            || !extension(&sub, "sub")
            || index.parent() != sub.parent()
            || !index
                .file_stem()
                .zip(sub.file_stem())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            return Err(Error::Unreadable);
        }
        let part = |path: PathBuf| -> Result<Part, Error> {
            if !path.is_absolute() {
                return Err(Error::Unreadable);
            }
            let identity = Identity::named(&path).map_err(|_| Error::Unreadable)?;
            Ok(Part {
                name: path
                    .file_name()
                    .ok_or(Error::Unreadable)?
                    .to_string_lossy()
                    .into_owned(),
                size: identity.size,
                source: Source::Local(path, identity),
            })
        };
        let first = part(index)?;
        Ok(Self {
            name: first.name.clone(),
            label: String::new(),
            format: Format::VobSub { sub: 1 },
            first,
            pictures: Some(part(sub)?),
        })
    }
}

impl Node {
    /// Only the names. A missing list can arrive long after the film opened.
    pub async fn subtitle_files(&self, film: &FileKey) -> Result<Vec<SubtitleFile>> {
        if film.feature == FeatureLabel::Chat {
            return self.chat_subtitles(film).await;
        }
        // An own film can open from the last look before even the first list
        // is published. Its neighbours are those of the same look.
        if unread_of(film).is_some() {
            let key = film.clone();
            let Some((share, movie, files)) = self
                .input(move |s| {
                    let Some((share, movie)) = crate::sync::files::own_film(s, &key)? else {
                        return Ok(None);
                    };
                    let files = s.store.shared_files(&share.share)?;
                    Ok(Some((share, movie, files)))
                })
                .await?
            else {
                return Ok(Vec::new());
            };
            let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
            return Ok(beside(&movie.path, Place::Folder, &names)
                .into_iter()
                .map(|choice| {
                    SubtitleFile::new(choice, |i| {
                        let f = &files[i];
                        Part {
                            name: f.path.rsplit('/').next().unwrap_or_default().to_owned(),
                            size: f.size,
                            source: Source::Own(
                                unread_film(share.chat, &share.share, &f.path),
                                f.time,
                            ),
                        }
                    })
                })
                .collect());
        }
        let Some((share, hash)) = film_of(film) else {
            return Ok(Vec::new());
        };
        let key = (film.chat, share.to_vec());
        let Some(list) = self.subtitle_list(&key).await? else {
            return Ok(Vec::new());
        };
        let files: Vec<_> = list.iter().filter(|f| !f.newer).map(|f| &f.file).collect();
        let Some(movie) = files.iter().find(|f| f.hash == Some(hash)) else {
            return Ok(Vec::new());
        };
        let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        Ok(beside(&movie.path, Place::Folder, &names)
            .into_iter()
            .map(|choice| {
                SubtitleFile::new(choice, |i| {
                    let f = files[i];
                    Part {
                        name: f.path.rsplit('/').next().unwrap_or_default().to_owned(),
                        size: f.size,
                        source: Source::Folder(key.clone(), f.path.clone(), f.hash, f.date_ms),
                    }
                })
            })
            .collect())
    }

    async fn subtitle_list(&self, key: &ShareKey) -> Result<Option<Arc<Vec<ListedFile>>>> {
        let mut changed = self.watch_files();
        loop {
            changed.borrow_and_update();
            let key = key.clone();
            let folders = self.folders.clone();
            match self.input(move |s| current(s, &folders, &key)).await? {
                List::Gone => return Ok(None),
                List::Here(files) => return Ok(Some(files)),
                List::Pending => changed.changed().await?,
            }
        }
    }

    /// The file table only contains files this device has used. Read the
    /// verified message and at most two pages on either side, newest first.
    async fn chat_neighbours(&self, film: &FileKey) -> Result<Vec<WindowRow>> {
        const { assert!(2 * MAX_WINDOW_PAGE_SIZE == 100) };
        let read = |item: Option<&[u8]>, part: WindowPart<'_>| {
            self.window_with_names::<ChatFeature>(film.chat, item, part, MAX_WINDOW_PAGE_SIZE)
                .map(|w| w.page)
        };
        let mut centre = read(Some(&film.item), WindowPart::Newest)?;
        if !matches!(centre.status, ChatStatus::Ready { .. })
            || !matches!(centre.rows.first(), Some(WindowRow::Item { view, .. }) if view.status == ItemStatus::Shown)
        {
            return Ok(Vec::new());
        }
        let mut at = centre.places.pop().context("missing film position")?;
        let mut before = Some(at.clone());
        // From includes its cursor. The next byte string after a tie is
        // that tie followed by zero, even for posts at the same millisecond.
        at.tie.push(0);
        let mut from = Some(at);
        let mut newer = Vec::new();
        for _ in 0..2 {
            if let Some(cursor) = before {
                tokio::task::yield_now().await;
                let page = read(None, WindowPart::Before(&cursor))?;
                if !matches!(page.status, ChatStatus::Ready { .. }) {
                    return Ok(Vec::new());
                }
                centre.rows.extend(page.rows.into_iter().rev());
                before = page.older_cursor;
            }
            if let Some(cursor) = from {
                tokio::task::yield_now().await;
                let page = read(None, WindowPart::From(&cursor))?;
                if !matches!(page.status, ChatStatus::Ready { .. }) {
                    return Ok(Vec::new());
                }
                newer.extend(page.rows);
                from = page.newer_cursor;
            }
        }
        newer.reverse();
        newer.extend(centre.rows);
        Ok(newer)
    }

    async fn chat_subtitles(&self, film: &FileKey) -> Result<Vec<SubtitleFile>> {
        let mut files = Vec::new();
        let mut movie = None;
        for row in self.chat_neighbours(film).await? {
            let WindowRow::Item { item_key, view, .. } = row else {
                continue;
            };
            if view.status != ItemStatus::Shown {
                continue;
            }
            let data: ChatItemData = lalia_proto::wire::decode(&view.data)?;
            for (part, file) in data.files.into_iter().enumerate() {
                let key = FileKey {
                    chat: film.chat,
                    feature: FeatureLabel::Chat,
                    item: item_key.clone(),
                    part: u32::try_from(part)?,
                };
                let name = clean_name(&file.name);
                if key == *film {
                    movie = Some(name.clone());
                }
                files.push((key, name, file.blob_hash, file.size));
            }
        }
        let Some(movie) = movie else {
            return Ok(Vec::new());
        };
        let names: Vec<_> = files.iter().map(|(_, name, ..)| name.as_str()).collect();
        Ok(beside(&movie, Place::Chat, &names)
            .into_iter()
            .map(|choice| {
                SubtitleFile::new(choice, |i| {
                    let (key, name, hash, size) = &files[i];
                    Part {
                        name: name.clone(),
                        size: *size,
                        source: Source::Attachment(key.clone(), *hash),
                    }
                })
            })
            .collect())
    }

    /// Take the watch at the choice, before the caller starts a task. For
    /// a path without a hash there is no file key until the list arrives.
    fn choose_subtitles(&self, part: &Part) -> Option<Opening> {
        match &part.source {
            Source::Attachment(key, _) => Some(self.files.open_subtitles(key)),
            Source::Folder(share, _, Some(hash), _) => {
                let key = folder_film(share.0, &share.1, *hash);
                Some(self.files.open_subtitles(&key))
            }
            Source::Folder(_, _, None, _) | Source::Own(..) | Source::Local(..) => None,
        }
    }

    /// None if the source was withdrawn. Dropping the future ends just this
    /// use. The choice and its bytes can outlive the player that showed it.
    pub fn read_subtitles<F: Fn(FileState)>(
        self: &Arc<Self>,
        choice: &SubtitleFile,
        status: F,
    ) -> impl Future<Output = Result<Option<Text>, Error>> + use<F> {
        let open = self.choose_subtitles(&choice.first);
        self.clone().read_text_file(choice.clone(), open, status)
    }

    async fn read_text_file(
        self: Arc<Self>,
        choice: SubtitleFile,
        open: Option<Opening>,
        status: impl Fn(FileState),
    ) -> Result<Option<Text>, Error> {
        if choice.first.size > FILE as u64 {
            return Err(Error::TooLarge);
        }
        let Some((source, bytes)) = self
            .subtitle_bytes(&choice.first, open, status)
            .await
            .map_err(|_| Error::Unreadable)?
        else {
            return Ok(None);
        };
        let format = choice.format;
        let text = tokio::task::spawn_blocking(move || read_text(format, &bytes))
            .await
            .map_err(|_| Error::Unreadable)?;
        if !self.same_source(&source, &choice.first).await? {
            return Ok(None);
        }
        text.map(Some)
    }

    pub fn subtitle_index<F: Fn(FileState)>(
        self: &Arc<Self>,
        file: SubtitleFile,
        status: F,
    ) -> impl Future<Output = Result<Option<DvdIndex>, Error>> + use<F> {
        let open = self.choose_subtitles(&file.first);
        self.clone().read_index(file, open, status)
    }

    async fn read_index(
        self: Arc<Self>,
        file: SubtitleFile,
        open: Option<Opening>,
        status: impl Fn(FileState),
    ) -> Result<Option<DvdIndex>, Error> {
        let sub = file.pictures.as_ref().ok_or(Error::Unreadable)?;
        if file.first.size > FILE as u64 || sub.size > SUB as u64 {
            return Err(Error::TooLarge);
        }
        let Some((source, bytes)) = self
            .subtitle_bytes(&file.first, open, status)
            .await
            .map_err(|_| Error::Unreadable)?
        else {
            return Ok(None);
        };
        let size = sub.size as usize;
        let index = tokio::task::spawn_blocking(move || Index::read(&bytes, size))
            .await
            .map_err(|_| Error::Unreadable)??;
        if !self.same_source(&source, &file.first).await? {
            return Ok(None);
        }
        Ok(Some(DvdIndex {
            file,
            source: Arc::new(source),
            index: Arc::new(index),
        }))
    }

    pub fn subtitle_pictures<F: Fn(FileState)>(
        self: &Arc<Self>,
        pair: &DvdIndex,
        status: F,
    ) -> impl Future<Output = Result<Option<Dvd>, Error>> + use<F> {
        let open = pair
            .file
            .pictures
            .as_ref()
            .and_then(|p| self.choose_subtitles(p));
        self.clone().read_pictures(pair.clone(), open, status)
    }

    async fn read_pictures(
        self: Arc<Self>,
        pair: DvdIndex,
        open: Option<Opening>,
        status: impl Fn(FileState),
    ) -> Result<Option<Dvd>, Error> {
        let part = pair.file.pictures.as_ref().ok_or(Error::Unreadable)?;
        // Both can queue for the same disk or input turn. Keep polling the
        // read even while a change to the index is being checked.
        let gone = async {
            let mut changed = self.watch_files();
            loop {
                changed.borrow_and_update();
                if !self.same_source(&pair.source, &pair.file.first).await? {
                    return Ok(None);
                }
                changed.changed().await.map_err(|_| Error::Unreadable)?;
            }
        };
        let read = tokio::select! {
            result = gone => return result,
            result = self.subtitle_bytes(part, open, status) => result.map_err(|_| Error::Unreadable)?,
        };
        let Some((source, bytes)) = read else {
            return Ok(None);
        };
        if !self.same_source(&source, part).await?
            || !self.same_source(&pair.source, &pair.file.first).await?
        {
            return Ok(None);
        }
        Ok(Some(pair.index.clone().pair(bytes)))
    }

    async fn same_source(&self, source: &ReadFrom, part: &Part) -> Result<bool, Error> {
        match source {
            ReadFrom::File(key) => self
                .subtitle_current(key, part)
                .await
                .map_err(|_| Error::Unreadable),
            ReadFrom::Own(own) => Ok(own.piece(0, 0).await.is_ok()),
            ReadFrom::Local => {
                let Source::Local(path, identity) = &part.source else {
                    return Ok(false);
                };
                let (path, identity) = (path.clone(), *identity);
                tokio::task::spawn_blocking(move || Identity::named(&path).ok() == Some(identity))
                    .await
                    .map_err(|_| Error::Unreadable)
            }
        }
    }

    async fn subtitle_current(&self, key: &FileKey, choice: &Part) -> Result<bool> {
        if let Some((share, hash)) = film_of(key) {
            let list = self.subtitle_list(&(key.chat, share.to_vec())).await?;
            return Ok(list.is_some_and(|files| {
                files
                    .iter()
                    .any(|f| !f.newer && f.file.hash == Some(hash) && f.file.size == choice.size)
            }));
        }
        let Source::Attachment(key, hash) = choice.source.clone() else {
            return Ok(false);
        };
        let file = self.input(move |s| s.store.named_file(&key)).await?;
        Ok(file.is_some_and(|f| {
            f.hash == hash && f.size == choice.size && clean_name(&f.name) == choice.name
        }))
    }

    /// One small attachment already on this device. Do not set a watch or
    /// ask for a transfer. The post must name these bytes at both ends.
    pub async fn posted_bytes(
        self: &Arc<Self>,
        key: FileKey,
        hash: BlobHash,
        size: u64,
        name: String,
    ) -> Result<Option<bytes::Bytes>> {
        if key.feature != FeatureLabel::Chat || size > 64 * 1024 {
            return Ok(None);
        }
        let part = Part {
            name,
            size,
            source: Source::Attachment(key.clone(), hash),
        };
        if !self.subtitle_current(&key, &part).await? {
            return Ok(None);
        }
        let Some(row) = self.film_row(&key).await? else {
            return Ok(None);
        };
        if row.file.hash != hash || row.file.size != size {
            return Ok(None);
        }
        let bytes = match (&row.bytes, &row.save) {
            (Bytes::Here | Bytes::Local, _) => self.whole_bytes(&row).await?,
            // Collection can release a received file after saving it. Never
            // treat the saved path itself as proof of what was posted.
            (Bytes::Gone, Save::Done { folder, name }) => {
                let path = Path::new(folder).join(name);
                tokio::task::spawn_blocking(move || -> Result<_> {
                    if !path.is_absolute() || !path.symlink_metadata()?.is_file() {
                        return Ok(None);
                    }
                    let file = open_copy(&path)?;
                    let identity = Identity::opened(&file)?;
                    if identity.size != size {
                        return Ok(None);
                    }
                    identity.read(&file)
                })
                .await??
            }
            _ => return Ok(None),
        };
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        if blake3::hash(&bytes).as_bytes() != hash.as_bytes()
            || !self.subtitle_current(&key, &part).await?
        {
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    async fn whole_bytes(&self, row: &FileRow) -> Result<Option<bytes::Bytes>> {
        if !row.bytes.may_be_read() || !self.is_whole(row).await? {
            return Ok(None);
        }
        let size = row.file.size;
        let bytes = self.files.bytes(row.file.hash, size, 0..size).await?;
        Ok(Some(bytes.context("unavailable")?))
    }

    async fn subtitle_bytes(
        self: &Arc<Self>,
        choice: &Part,
        mut open: Option<Opening>,
        status: impl Fn(FileState),
    ) -> Result<Option<(ReadFrom, bytes::Bytes)>> {
        let size = choice.size;
        let (key, hash) = match &choice.source {
            Source::Local(path, identity) => {
                let (path, identity) = (path.clone(), *identity);
                return tokio::task::spawn_blocking(move || {
                    if Identity::named(&path).ok() != Some(identity) {
                        return Ok(None);
                    }
                    let file = std::fs::File::open(path)?;
                    Ok(identity.read(&file)?.map(|bytes| (ReadFrom::Local, bytes)))
                })
                .await?;
            }
            Source::Attachment(key, hash) => (key.clone(), *hash),
            Source::Own(key, time) => {
                let Some(own) = self.own_film(key).await? else {
                    return Ok(None);
                };
                if (own.1.size, own.1.time) != (size, *time) {
                    return Ok(None);
                }
                let source = self.own_from_disk(key, own).await?;
                let bytes = source.piece(0, u32::try_from(size)?).await?;
                return Ok(Some((ReadFrom::Own(source), bytes)));
            }
            Source::Folder(share, path, known, date) => {
                let hash = if let Some(hash) = known {
                    *hash
                } else {
                    let key = unread_film(share.0, &share.1, path);
                    if let Some(own) = self.own_film(&key).await? {
                        if own.1.size != size
                            || date.is_some_and(|d| d != own.1.time.div_euclid(1_000_000))
                        {
                            return Ok(None);
                        }
                        let source = self.own_from_disk(&key, own).await?;
                        let bytes = source.piece(0, u32::try_from(size)?).await?;
                        return Ok(Some((ReadFrom::Own(source), bytes)));
                    }
                    match self.wait_for_file(share.clone(), path.clone()).await? {
                        Waited::Ready(hash) => {
                            let key = folder_film(share.0, &share.1, hash);
                            open = Some(self.files.open_subtitles(&key));
                            // Before the first hash we have only the original
                            // path, length and date. Bind that entry once.
                            let Some(list) = self.subtitle_list(share).await? else {
                                return Ok(None);
                            };
                            if !list.iter().any(|f| {
                                !f.newer
                                    && f.file.path == *path
                                    && f.file.hash == Some(hash)
                                    && f.file.size == size
                                    && f.file.date_ms == *date
                            }) {
                                return Ok(None);
                            }
                            hash
                        }
                        Waited::Gone => return Ok(None),
                        Waited::Unreadable | Waited::Cancelled => anyhow::bail!("unavailable"),
                    }
                };
                (folder_film(share.0, &share.1, hash), hash)
            }
        };
        // The writer can still run after this future is dropped. Keep its
        // watch alive until the writer has finished marking the row.
        let open = open.context("no watch on a subtitle file")?;
        let mut changed = self.watch_files();
        loop {
            changed.borrow_and_update();
            let writing = open.clone();
            let folders = self.folders.clone();
            let asked = self
                .save_input(move |s| {
                    if writing.cancelled(&s.files) {
                        return Ok(Some(Asked::NotFound));
                    }
                    let key = &writing.film.key;
                    if let Some((share, _)) = film_of(key) {
                        let files = match current(s, &folders, &(key.chat, share.to_vec()))? {
                            List::Pending => return Ok(None),
                            List::Gone => return Ok(Some(Asked::NotFound)),
                            List::Here(files) => files,
                        };
                        let Some(file) = files
                            .iter()
                            .find(|f| !f.newer && f.file.hash == Some(hash) && f.file.size == size)
                        else {
                            return Ok(Some(Asked::NotFound));
                        };
                        s.store.name_folder_film(key, &file.file)?;
                    } else if !s
                        .store
                        .named_file(key)?
                        .is_some_and(|f| f.hash == hash && f.size == size)
                    {
                        return Ok(Some(Asked::NotFound));
                    }
                    s.store.watch_file(key).map(Some)
                })
                .await?;
            match asked {
                Some(Asked::NotFound) => return Ok(None),
                Some(Asked::Done) => break,
                None => changed.changed().await?,
            }
        }
        self.try_files_again().await?;
        loop {
            changed.borrow_and_update();
            if open.cancelled(&self.files) || !self.subtitle_current(&key, choice).await? {
                return Ok(None);
            }
            let Some(row) = self.film_row(&key).await? else {
                return Ok(None);
            };
            if row.file.hash != hash
                || row.file.size != size
                || matches!(row.bytes, Bytes::Barred | Bytes::Gone)
            {
                return Ok(None);
            }
            if let Some(bytes) = self.whole_bytes(&row).await? {
                return Ok((!open.cancelled(&self.files)).then_some((ReadFrom::File(key), bytes)));
            }
            let state = {
                let exchange = self.files.exchange();
                let view = locked(&self.files.view);
                self.files.states(&view, &exchange)(&row)
            };
            ensure!(!matches!(
                state,
                FileState::StoreFault(_)
                    | FileState::Mismatch
                    | FileState::NoAccess
                    | FileState::Moved
                    | FileState::DiskAway
            ));
            status(state);
            changed.changed().await?;
        }
    }
}

#[cfg(unix)]
fn open_copy(path: &Path) -> std::io::Result<File> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;
    File::options()
        .read(true)
        .custom_flags((OFlags::NONBLOCK | OFlags::NOFOLLOW).bits().cast_signed())
        .open(path)
}

#[cfg(windows)]
use walk::open_local as open_copy;
