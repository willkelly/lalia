//! Files on their way into the message field, and the pixels of pictures.
use iroh_blobs::api::TempTag;
use lalia_core::{Original, PlaceData};
use lalia_pictures::{
    MAX_BYTES, Pixels, Place, ending, named_like_a_place, pasted, shape, without_place,
};

use super::*;

/// What goes into the store.
enum Source {
    /// Too large for the memory. Judged by its start, which has this hash.
    File(PathBuf, BlobHash),
    Content(Vec<u8>),
}

struct Prepared {
    source: Source,
    shape: Option<(u32, u32)>,
    place: Option<PlaceData>,
    /// Of a cleaned picture that lies on this computer.
    original: Option<Original>,
}

impl Prepared {
    fn of(bytes: Vec<u8>, place: Option<PlaceData>) -> Self {
        Self {
            shape: shape(&bytes).map(|s| (s.width, s.height)),
            source: Source::Content(bytes),
            place,
            original: None,
        }
    }
}

fn hash_of(bytes: &[u8]) -> BlobHash {
    BlobHash::from_bytes(*iroh_blobs::Hash::new(bytes).as_bytes())
}

/// Opening something else could wait for ever.
fn open_plain(path: &Path) -> Result<std::fs::File> {
    ensure!(std::fs::metadata(path)?.is_file(), "not a plain file");
    Ok(std::fs::File::open(path)?)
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
fn start_of(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let file = open_plain(path)?;
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn unknown_place(name: &str) -> Option<PlaceData> {
    named_like_a_place(name).then_some(PlaceData::Unknown)
}

/// None if place data cannot be removed, so the person has to decide.
fn prepare(path: PathBuf, original: bool) -> Result<Option<Prepared>> {
    let bytes = start_of(&path)?;
    let whole = u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_BYTES);
    let place = match without_place(&bytes) {
        Place::Clean => None,
        Place::Unknown => unknown_place(&path.to_string_lossy()),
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
    Ok(Some(if whole {
        Prepared::of(bytes, place)
    } else {
        Prepared {
            source: Source::File(path, hash_of(&bytes)),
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

impl Node {
    /// Copy a file of this computer into the store, to be sent in this chat.
    /// It is durable before the message field shows it. Place and camera data
    /// of a picture stay out unless the person wants the `original`. None if
    /// they cannot be removed: then nothing waits.
    pub async fn add_draft_file(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        path: PathBuf,
        original: bool,
    ) -> Result<Option<(u32, FileRef)>> {
        let raw = path.file_name().context("not a file")?.to_string_lossy();
        let name = clean_name(&raw);
        let prepared = self.tasks.blocking(move || prepare(path, original));
        match prepared.await?? {
            Some(prepared) => self
                .add_draft(chat, feature, name, prepared)
                .await
                .map(Some),
            None => Ok(None),
        }
    }

    /// The same for bytes without a path, from the clipboard or another
    /// program.
    pub async fn add_draft_picture(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<(u32, FileRef)> {
        let made = self.tasks.blocking(move || {
            let small = u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_BYTES);
            ensure!(
                small,
                "This is too large to take without a file. Save it first, then attach the file."
            );
            let bytes = pasted(bytes);
            let (bytes, place) = match without_place(&bytes) {
                Place::Removed(clean) => (clean, Some(PlaceData::Removed)),
                Place::Clean => (bytes, None),
                Place::Unknown => (bytes, unknown_place(&name)),
                Place::MayHold => (bytes, Some(PlaceData::Unknown)),
                Place::Unreadable => {
                    anyhow::bail!("Place and camera data of this picture cannot be removed.")
                }
            };
            Ok((named(&name, &bytes), Prepared::of(bytes, place)))
        });
        let (name, prepared) = made.await??;
        self.add_draft(chat, feature, name, prepared).await
    }

    /// The waiting picture `number` shall be its original, with the place and
    /// camera data, or the cleaned one. Nothing happens if it is that already,
    /// or if it was removed or sent meanwhile.
    pub async fn use_original(&self, number: u32, original: bool) -> Result<()> {
        // In the order in which they came, so the last wish counts. And one
        // large picture at a time is enough.
        let _one = self.files.exchanging.lock().await;
        let found = self.input(move |s| s.store.draft_original(number)).await?;
        let Some((old, known)) = found else {
            return Ok(());
        };
        if (old.hash == known.hash) == original {
            return Ok(());
        }
        let prepared = if original {
            match self.tasks.blocking(move || read_original(&known)).await? {
                Ok(bytes) => Prepared::of(bytes, None),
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
            let store = self.files.store().await?;
            let bytes = store.blobs().get_bytes(blob(old.hash)).await;
            let bytes = bytes.map_err(|error| {
                tracing::warn!(?error, "read a waiting picture");
                self.files.doubt(old.hash);
                anyhow::anyhow!("This device cannot read it from its disk now.")
            })?;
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
        let (_tag, file) = self.keep(old.name, prepared.source, prepared.shape).await?;
        self.input(move |s| s.store.exchange_draft_file(number, old.hash, &file, place))
            .await?;
        Ok(())
    }

    async fn add_draft(
        &self,
        chat: AudienceId,
        feature: FeatureLabel,
        name: String,
        prepared: Prepared,
    ) -> Result<(u32, FileRef)> {
        let Prepared {
            source,
            shape,
            place,
            original,
        } = prepared;
        let (_tag, file) = self.keep(name, source, shape).await?;
        let saved = file.clone();
        let number = self
            .input(move |s| {
                s.store
                    .add_draft_file(chat, feature, &saved, place, original)
            })
            .await?;
        Ok((number, file))
    }

    /// Puts it into the store. The bytes are durable, and stay at least as
    /// long as the tag lives.
    async fn keep(
        &self,
        name: String,
        source: Source,
        shape: Option<(u32, u32)>,
    ) -> Result<(TempTag, FileRef)> {
        // Its comparison with the store must not miss these bytes.
        self.files_ready().await?;
        let needed = match &source {
            Source::Content(bytes) => u64::try_from(bytes.len())?,
            Source::File(path, _) => {
                let path = path.clone();
                let meta = self.tasks.blocking(move || std::fs::metadata(path));
                meta.await??.len()
            }
        };
        self.files.has_room(self, needed).await?;
        let store = self.files.store().await?;
        #[cfg(feature = "test-support")]
        if let Some(change) = self.files.change_before_copy() {
            change();
        }
        let (added, judged) = match source {
            Source::File(path, start) => {
                (store.blobs().add_path(path).temp_tag().await, Some(start))
            }
            Source::Content(bytes) => (store.blobs().add_bytes(bytes).temp_tag().await, None),
        };
        let tag = added.map_err(|e| anyhow::anyhow!("read the file: {e:#}"))?;
        let hash = BlobHash::from_bytes(*tag.hash().as_bytes());
        store.sync_db().await?;
        let size = self.files.whole(hash).await?;
        let size = size.context("Lalia lost this file while it was added. Choose it again.")?;
        if let Some(judged) = judged {
            // It was read a second time for the store.
            let start = if let Some(copy) = self.files.copy_path(hash, size) {
                let start = move || start_of(&copy).map(|start| hash_of(&start));
                self.tasks.blocking(start).await??
            } else {
                let start = 0..size.min(MAX_BYTES + 1);
                let start = store.blobs().export_ranges(blob(hash), start);
                hash_of(&start.concatenate().await?)
            };
            ensure!(start == judged, "This file has changed. Choose it again.");
        }
        let file = FileRef {
            hash,
            size,
            name,
            shape,
        };
        Ok((tag, file))
    }

    /// The pixels of a file that this device has, at most `side` wide and
    /// high. None if it is no picture that we show. An error if this device
    /// has it only in chats that it may no longer read.
    pub async fn picture(&self, hash: BlobHash, size: u64, side: u32) -> Result<Option<Pixels>> {
        // Ask the table: the driver reads a new row only after it was made.
        let mut uses = self.input(move |s| s.store.uses_of_file(hash)).await?;
        uses.retain(|r| r.file.size == size);
        if size > MAX_BYTES || !uses.iter().any(|r| r.bytes.may_be_read()) {
            let barred = uses.iter().any(|r| r.bytes == Bytes::Barred);
            ensure!(!barred, "You can no longer read this chat.");
            return Ok(None);
        }
        // One at a time: each may hold a large picture in memory.
        let _one = self.files.decoding.lock().await;
        let store = self.files.store().await?;
        let bytes = store.blobs().get_bytes(blob(hash)).await;
        let bytes = bytes.map_err(|e| {
            self.files.doubt(hash);
            anyhow::anyhow!("read the file: {e:#}")
        })?;
        let pixels = self
            .tasks
            .blocking(move || lalia_pictures::decode(&bytes, side))
            .await?;
        if pixels.is_some() {
            // Files that nobody has looked at for longest are given up first.
            self.input(move |s| s.store.file_shown(hash)).await?;
        }
        Ok(pixels)
    }
}
