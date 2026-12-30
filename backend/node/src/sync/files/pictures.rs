//! Files on their way into the message field, and the pixels of pictures.
use bytes::Bytes as Buffer;
use iroh_blobs::api::{self, RequestError, TempTag};
use lalia_core::{Chosen, Original, OwnPath, PlaceData};
use lalia_pictures::{
    Frame, MAX_BYTES, Motion, Place, ending, named_like_a_place, pasted, shape, without_place,
};
use lalia_proto::files::SMALL;
use tokio::sync::OwnedRwLockReadGuard;

use super::in_place::open_plain;
use super::*;

/// What goes into the store, if it does not stay where it is.
pub(super) enum Source {
    /// Too large for the memory. Judged by its start, which has this hash.
    File(PathBuf, BlobHash),
    Content(Buffer),
}

struct Prepared {
    source: Source,
    /// It is sent as it lies there. Its start has this hash.
    lies: Option<(PathBuf, BlobHash)>,
    shape: Option<(u32, u32)>,
    place: Option<PlaceData>,
    /// Of a cleaned picture that lies on this computer.
    original: Option<Original>,
}

impl Prepared {
    fn of(bytes: Vec<u8>, place: Option<PlaceData>) -> Self {
        Self {
            shape: shape(&bytes).map(|s| (s.width, s.height)),
            source: Source::Content(bytes.into()),
            lies: None,
            place,
            original: None,
        }
    }
}

/// A chosen file is on this disk. While this lives nothing clears it away.
struct Kept {
    file: FileRef,
    at: Option<OwnPath>,
    _tag: Option<TempTag>,
    _placing: Option<OwnedRwLockReadGuard<()>>,
}

fn hash_of(bytes: &[u8]) -> BlobHash {
    BlobHash::from_bytes(*iroh_blobs::Hash::new(bytes).as_bytes())
}

/// The original, if it still has the content that was cleaned. These very
/// bytes are compared, so nothing can change before they are stored.
fn read_original(known: &Original) -> Result<Vec<u8>> {
    use std::io::Read;
    const CHANGED: &str = "This file has changed. To send the original, choose it again.";
    let read = || -> Result<Option<Vec<u8>>> {
        let file = open_plain(&known.path)?;
        if file.metadata()?.len() != known.size {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(known.size + 1).read_to_end(&mut bytes)?;
        Ok((hash_of(&bytes) == known.hash).then_some(bytes))
    };
    read()
        .map_err(|error| {
            let gone = error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound);
            anyhow::anyhow!(if gone {
                "This file is no longer there."
            } else {
                "This file cannot be read."
            })
        })?
        .context(CHANGED)
}

/// All of a file that can be a picture, and enough of any other to see that.
fn start_of(path: &Path, first: impl FnOnce(&[u8]) -> Result<()>) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let mut file = open_plain(path)?.take(MAX_BYTES + 1);
    // Enough for every signature, including three camcorder packets.
    file.by_ref().take(512).read_to_end(&mut bytes)?;
    first(&bytes)?;
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn place_of(name: &str, bytes: &[u8]) -> Place {
    let place = without_place(bytes);
    if place == Place::Unknown && named_like_a_place(name) {
        Place::MayHold
    } else {
        place
    }
}

/// None if place data cannot be removed, so the person has to decide.
fn prepare(
    path: PathBuf,
    original: bool,
    files: Weak<Files>,
    number: u32,
) -> Result<Option<Prepared>> {
    let name = path.to_string_lossy();
    let bytes = start_of(&path, |bytes| {
        // Never try to clean part of a picture. In particular, WebP starts
        // like AVI and WAV.
        let warn = ending(bytes).is_none() && place_of(&name, bytes) == Place::MayHold;
        let rest = {
            let files = files.upgrade().context("closed")?;
            files.warn_if_needed(number, warn)?;
            files.before_read(&path)
        };
        rest();
        Ok(())
    })?;
    let whole = u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_BYTES);
    let place = match place_of(&name, &bytes) {
        Place::Clean | Place::Unknown => None,
        Place::MayHold => Some(PlaceData::Unknown),
        Place::Removed(_) | Place::Unreadable if original => Some(PlaceData::Kept),
        Place::Removed(clean) => {
            let known = Original {
                path,
                hash: hash_of(&bytes),
                size: u64::try_from(bytes.len())?,
            };
            return Ok(Some(Prepared {
                original: Some(known),
                ..Prepared::of(clean, Some(PlaceData::Removed))
            }));
        }
        Place::Unreadable => return Ok(None),
    };
    let start = hash_of(&bytes);
    let lies = Some((path.clone(), start));
    Ok(Some(if whole {
        Prepared {
            lies,
            ..Prepared::of(bytes, place)
        }
    } else {
        Prepared {
            source: Source::File(path, start),
            lies,
            shape: None,
            place,
            original: None,
        }
    }))
}

/// The name says what the bytes are.
fn named(name: &str, bytes: &[u8]) -> String {
    let Some(ending) = ending(bytes) else {
        return clean_name(name);
    };
    let path = Path::new(name);
    let picture = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["bmp", "gif", "jpeg", "jpg", "png", "webp"].contains(&e.to_lowercase().as_str())
    });
    let stem = if picture {
        path.file_stem().unwrap_or_default().to_string_lossy()
    } else {
        name.into()
    };
    clean_name(&format!("{stem}.{ending}"))
}

/// The source may be gone, or the store could no longer open its copy.
fn is_gone(error: &RequestError) -> bool {
    matches!(error, RequestError::Inner { source: api::Error::Io(error), .. }
        if error.kind() == ErrorKind::NotFound)
}

impl Source {
    /// An add that failed before it could give us a tag left no hash either.
    async fn hash(&self, files: &Files, disk: &str) -> Result<iroh_blobs::Hash> {
        match self {
            Self::Content(bytes) => {
                let bytes = bytes.clone();
                Ok(tokio::task::spawn_blocking(move || iroh_blobs::Hash::new(bytes)).await?)
            }
            Self::File(path, _) => {
                let before = files.before_read(path);
                let path = path.clone();
                let read = move || -> std::io::Result<_> {
                    let mut hash = blake3::Hasher::new();
                    hash.update_reader(open_plain(&path)?)?;
                    Ok(iroh_blobs::Hash::from_bytes(*hash.finalize().as_bytes()))
                };
                Ok(files.disks.on(disk, before, read).await??)
            }
        }
    }

    async fn add(&self, files: &Files, store: &FsStore) -> api::RequestResult<TempTag> {
        let tag = match self {
            Self::File(path, _) => store.blobs().add_path(path).temp_tag().await,
            Self::Content(bytes) => store.blobs().add_bytes(bytes.clone()).temp_tag().await,
        }?;
        files.after_add();
        Ok(tag)
    }

    pub(super) async fn copy(&self, files: &Files, disk: &str) -> Result<(TempTag, u64)> {
        let store = files.store().await?;
        files.before_copy();
        let added = self.add(files, store).await;
        self.finish(files, disk, added).await
    }

    /// After the sync a run can no longer take the new copy with the old.
    async fn size(files: &Files, tag: &TempTag) -> Result<Option<u64>> {
        files.store().await?.sync_db().await?;
        files
            .whole(BlobHash::from_bytes(*tag.hash().as_bytes()))
            .await
    }

    pub(super) async fn finish(
        &self,
        files: &Files,
        disk: &str,
        added: api::RequestResult<TempTag>,
    ) -> Result<(TempTag, u64)> {
        let store = files.store().await?;
        let tag = match added {
            Ok(tag) => {
                if let Some(size) = Self::size(files, &tag).await? {
                    return Ok((tag, size));
                }
                tag
            }
            Err(error) if is_gone(&error) => {
                let hash = self.hash(files, disk).await.map_err(read_error)?;
                store.tags().temp_tag(hash).await?
            }
            Err(error) => return Err(read_error(error)),
        };
        // The run that took the copy visits each hash once. A later run
        // sees this tag or protects what was added since it began.
        let again = self.add(files, store).await.map_err(read_error)?;
        ensure!(again.hash() == tag.hash(), in_place::CHANGED);
        let size = Self::size(files, &tag).await?;
        let size = size.context("read the file: the store lost the second copy")?;
        Ok((tag, size))
    }
}

fn read_error(error: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("read the file: {error:#}")
}

impl Files {
    fn warn_if_needed(&self, number: u32, warn: bool) -> Result<()> {
        let mut view = locked(&self.view);
        let reading = view
            .reading
            .get_mut(&number)
            .context("This file was left out.")?;
        if reading.may_have_place != warn {
            reading.may_have_place = warn;
            drop(view);
            self.view_changed();
        }
        Ok(())
    }

    /// A small file never queues behind a large one on the same disk.
    pub(super) async fn choose_turn(
        &self,
        disk: &str,
        size: u64,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.choosing.enter((disk.to_owned(), size > SMALL)).await
    }
}

impl Node {
    /// Copy a file of this computer into the store, to be sent in this chat.
    /// It is durable before the message field shows it. Place and camera data
    /// of a picture stay out unless the person wants the `original`. None if
    /// they cannot be removed: then nothing waits. It waits under this number,
    /// which came from `next_draft_file`.
    pub async fn add_draft_file(
        &self,
        number: u32,
        chat: AudienceId,
        feature: FeatureLabel,
        path: PathBuf,
        original: bool,
    ) -> Result<Option<(FileRef, Option<PlaceData>)>> {
        let raw = path.file_name().context("not a file")?.to_string_lossy();
        let name = clean_name(&raw);
        locked(&self.files.view)
            .reading
            .insert(number, ReadingFile::new(number));
        let added = self.read_draft(number, chat, feature, name, path, original);
        let added = added.await;
        let is_wanted = locked(&self.files.view).reading.remove(&number).is_some();
        self.files.view_changed();
        ensure!(is_wanted, "This file was left out.");
        added
    }

    async fn read_draft(
        &self,
        number: u32,
        chat: AudienceId,
        feature: FeatureLabel,
        name: String,
        path: PathBuf,
        original: bool,
    ) -> Result<Option<(FileRef, Option<PlaceData>)>> {
        let (disk, size) = self.files.disk_and_size(&path).await?;
        let _one = self.files.choose_turn(&disk, size).await;
        let is_wanted = locked(&self.files.view).reading.contains_key(&number);
        ensure!(is_wanted, "This file was left out.");
        let before = self.files.before_read(&path);
        let files = Arc::downgrade(&self.files);
        let read = move || prepare(path, original, files, number);
        let prepared = self.files.disks.on(&disk, before, read);
        let Some(prepared) = prepared.await?? else {
            return Ok(None);
        };
        // A start that looked like text may have been only part of a binary file.
        self.files
            .warn_if_needed(number, prepared.place == Some(PlaceData::Unknown))?;
        self.add_draft(number, chat, feature, name, prepared, &disk)
            .await
            .map(Some)
    }

    /// The same for bytes without a path, from the clipboard or another
    /// program.
    pub async fn add_draft_picture(
        &self,
        number: u32,
        chat: AudienceId,
        feature: FeatureLabel,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<(FileRef, Option<PlaceData>)> {
        let made = self.tasks.blocking(move || {
            let small = u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_BYTES);
            ensure!(
                small,
                "This is too large to take without a file. Save it first, then attach the file."
            );
            let bytes = pasted(bytes);
            let (bytes, place) = match place_of(&name, &bytes) {
                Place::Removed(clean) => (clean, Some(PlaceData::Removed)),
                Place::Clean | Place::Unknown => (bytes, None),
                Place::MayHold => (bytes, Some(PlaceData::Unknown)),
                Place::Unreadable => {
                    anyhow::bail!("Place and camera data of this picture cannot be removed.")
                }
            };
            Ok((named(&name, &bytes), Prepared::of(bytes, place)))
        });
        let (name, prepared) = made.await??;
        self.add_draft(number, chat, feature, name, prepared, "")
            .await
    }

    /// Files wait in the order of these numbers, so a person who chooses
    /// several takes the numbers one after the other.
    pub async fn next_draft_file(&self) -> Result<u32> {
        self.input(|s| s.store.next_draft_file()).await
    }

    /// The waiting picture `number` shall be its original, with the place and
    /// camera data, or the cleaned one. Nothing happens if it is that already,
    /// or if it was removed or sent meanwhile.
    pub async fn use_original(&self, number: u32, original: bool) -> Result<()> {
        // In the order in which they came, so the last wish counts.
        let _one = self.files.exchanging.enter(number).await;
        let found = self.input(move |s| s.store.draft_original(number)).await?;
        let Some((old, known)) = found else {
            return Ok(());
        };
        if (old.hash == known.hash) == original {
            return Ok(());
        }
        let disk = if original {
            self.files.disk(&known.path).await?
        } else {
            String::new()
        };
        let prepared = if original {
            let lies = Some((known.path.clone(), known.hash));
            let before = self.files.before_read(&known.path);
            let read = self
                .files
                .disks
                .on(&disk, before, move || read_original(&known));
            match read.await? {
                Ok(bytes) => Prepared {
                    lies,
                    ..Prepared::of(bytes, None)
                },
                Err(error) => {
                    self.input(move |s| {
                        s.store.forget_original(number);
                        Ok(())
                    })
                    .await?;
                    return Err(error);
                }
            }
        } else {
            let bytes = self.files.bytes(old.hash, old.size, 0..old.size).await;
            let bytes = bytes.map_err(|error| {
                tracing::warn!(?error, "read a waiting picture");
                self.files.doubt(old.hash);
                anyhow::anyhow!("This device cannot read it from its disk now.")
            })?;
            let bytes = bytes.context(in_place::CHANGED)?;
            let cleaned = self.tasks.blocking(move || match without_place(&bytes) {
                Place::Removed(clean) => Some(Prepared::of(clean, None)),
                Place::Clean | Place::MayHold | Place::Unknown | Place::Unreadable => None,
            });
            cleaned
                .await?
                .context("Place and camera data of this picture cannot be removed.")?
        };
        let place = if original {
            PlaceData::Kept
        } else {
            PlaceData::Removed
        };
        let name = old.name;
        let Kept {
            file,
            at,
            _tag,
            _placing,
        } = self
            .keep(
                name,
                prepared.source,
                prepared.lies,
                prepared.shape,
                &disk,
                None,
            )
            .await?;
        self.save_input(move |s| {
            s.store
                .exchange_draft_file(number, old.hash, &file, place, at.as_ref())
        })
        .await?;
        Ok(())
    }

    async fn add_draft(
        &self,
        number: u32,
        chat: AudienceId,
        feature: FeatureLabel,
        name: String,
        prepared: Prepared,
        disk: &str,
    ) -> Result<(FileRef, Option<PlaceData>)> {
        let Prepared {
            source,
            lies,
            shape,
            place,
            original,
        } = prepared;
        let Kept {
            file,
            at,
            _tag,
            _placing,
        } = self
            .keep(name, source, lies, shape, disk, Some(number))
            .await?;
        let saved = file.clone();
        let waits = self
            .save_input(move |s| {
                let chosen = Chosen {
                    place,
                    original,
                    at,
                };
                s.store
                    .add_draft_file(number, chat, feature, &saved, chosen)
            })
            .await?;
        ensure!(waits, "This file was left out.");
        Ok((file, place))
    }

    /// Puts the list of a shared folder into the store, as `keep` does.
    pub(in crate::sync) async fn keep_list(&self, bytes: Vec<u8>) -> Result<(TempTag, u64)> {
        let source = Source::Content(bytes.into());
        let kept = self
            .keep(String::new(), source, None, None, "", None)
            .await?;
        let tag = kept._tag.context("a list is always copied")?;
        Ok((tag, kept.file.size))
    }

    /// Leaves it where it is, or puts it into the store. What it needs is
    /// durable, and stays at least as long as the answer lives.
    async fn keep(
        &self,
        name: String,
        source: Source,
        lies: Option<(PathBuf, BlobHash)>,
        shape: Option<(u32, u32)>,
        disk: &str,
        number: Option<u32>,
    ) -> Result<Kept> {
        // Its comparison with the store must not miss these bytes.
        self.files_ready().await?;
        if let Some((path, start)) = lies
            && let judged = Some((MAX_BYTES + 1, start))
            && let Some(placed) = self.files.leave(path, disk, judged, number).await?
        {
            return Ok(Kept {
                file: FileRef {
                    hash: placed.hash,
                    size: placed.at.size,
                    name,
                    shape,
                },
                at: Some(placed.at),
                _tag: None,
                _placing: Some(placed.guard),
            });
        }
        let needed = match &source {
            Source::Content(bytes) => u64::try_from(bytes.len())?,
            Source::File(path, _) => {
                let path = path.clone();
                let before = self.files.before_read(&path);
                let meta = move || std::fs::metadata(path);
                let meta = self.files.disks.on(disk, before, meta);
                meta.await??.len()
            }
        };
        self.files.has_room(self, needed).await?;
        let (tag, size) = source.copy(&self.files, disk).await?;
        let hash = BlobHash::from_bytes(*tag.hash().as_bytes());
        if let Source::File(_, judged) = source {
            // It was read a second time for the store.
            let start = if let Some(copy) = self.files.copy_path(hash, size) {
                let start = move || start_of(&copy, |_| Ok(())).map(|start| hash_of(&start));
                self.tasks.blocking(start).await??
            } else {
                let start = 0..size.min(MAX_BYTES + 1);
                let store = self.files.store().await?;
                let start = store.blobs().export_ranges(blob(hash), start);
                hash_of(&start.concatenate().await?)
            };
            ensure!(start == judged, in_place::CHANGED);
        }
        let file = FileRef {
            hash,
            size,
            name,
            shape,
        };
        Ok(Kept {
            file,
            at: None,
            _tag: Some(tag),
            _placing: None,
        })
    }

    /// The pixels of a file that this device has, at most `side` wide and
    /// high. None if it is no picture that we show. An error if this device
    /// has it only in chats that it may no longer read.
    pub async fn picture(
        &self,
        hash: BlobHash,
        size: u64,
        side: u32,
    ) -> Result<Option<(Frame, Option<Motion>)>> {
        // Ask the table: the driver reads a new row only after it was made.
        let mut uses = self.input(move |s| s.store.uses_of_file(hash)).await?;
        uses.retain(|r| r.file.size == size);
        if size > MAX_BYTES || !uses.iter().any(|r| r.bytes.may_be_read()) {
            let barred = uses.iter().any(|r| r.bytes == Bytes::Barred);
            ensure!(!barred, "You can no longer read this chat.");
            return Ok(None);
        }
        let disks = if uses.iter().any(|r| r.stored) {
            BTreeSet::new()
        } else {
            let paths = self.files.own_paths(hash).await?.into_iter();
            paths.map(|(at, _)| at.disk).collect()
        };
        let _one = self.files.decoding.enter(disks).await;
        let bytes = self.files.bytes(hash, size, 0..size).await;
        let bytes = bytes.map_err(|e| {
            self.files.doubt(hash);
            read_error(e)
        })?;
        let Some(bytes) = bytes else {
            if uses.iter().any(|r| r.stored) {
                self.files.doubt(hash);
            }
            anyhow::bail!("This device does not have this file any more.");
        };
        let pixels = self
            .tasks
            .blocking(move || lalia_pictures::picture(bytes, side))
            .await?;
        if pixels.is_some() {
            // Files that nobody has looked at for longest are given up first.
            self.save_input(move |s| s.store.file_shown(hash)).await?;
        }
        Ok(pixels)
    }
}
