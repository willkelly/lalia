//! Files of messages, and films for the player. See `doc/design/files.md`.
use lalia_pictures::Shape;

use super::*;

pub(super) fn file_key(
    session_id: u64,
    key: FileKeyDto,
) -> Result<(Arc<SessionRuntime>, FileKey), String> {
    let (rt, chat) = session_and_aud(session_id, "chat_id", &key.chat_id_hex)?;
    let feature = match key.feature {
        FeatureDto::Chat => FeatureLabel::Chat,
        FeatureDto::Notes => FeatureLabel::Notes,
        FeatureDto::Folders => FeatureLabel::Folders,
        FeatureDto::Personal => FeatureLabel::Personal,
    };
    let item = hex::decode(&key.item).map_err(|_| "invalid item id")?;
    let part = key.part;
    Ok((
        rt,
        FileKey {
            chat,
            feature,
            item,
            part,
        },
    ))
}

/// Take a copy of a file, to be sent with the next message of this chat. It
/// answers once the copy is complete and safe. Place and camera data of a
/// picture stay out unless `original`. None, and nothing waits, if they cannot
/// be removed.
///
/// It waits under this `number`, which came from `do_next_draft_file`. A disk
/// that does not answer can hold this up for as long as it likes, so it is
/// async, and `do_remove_draft_file` leaves the file out meanwhile.
pub async fn do_add_draft_file(
    session_id: u64,
    number: u32,
    chat_id_hex: String,
    path: String,
    original: bool,
) -> Result<Option<DraftFileDto>, ApiError> {
    let (rt, chat) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    let add = rt
        .node
        .add_draft_file(number, chat, FeatureLabel::Chat, path.into(), original);
    let added = until_closed(&rt, add).await?;
    Ok(added.map(|file| draft(number, file)))
}

/// The number for a file that a person has just chosen. Files wait in the
/// order of their numbers.
pub fn do_next_draft_file(session_id: u64) -> Result<u32, ApiError> {
    let rt = get_session(session_id)?;
    let number = runtime().block_on(rt.node.next_draft_file());
    Ok(number.map_err(|e| e.to_string())?)
}

/// A file that is as it was chosen, as `do_look_before_send` says. Nobody else
/// makes one, except whoever closes Lalia while the disk does not answer: then
/// the message is saved with its files, and without that look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookedFileDto {
    pub file: DraftFileDto,
}

/// Whether these `files` can go with a message: one that waited where the person has
/// it may have changed since. Its disk may not answer, so this is async and
/// ends with the session.
pub async fn do_look_before_send(
    session_id: u64,
    files: Vec<DraftFileDto>,
) -> Result<Vec<LookedFileDto>, ApiError> {
    let rt = get_session(session_id)?;
    let named = files.iter().map(|waits| waits.file.clone()).collect();
    let named = attachments(named)?.unwrap_or_default().into_iter();
    let named = named.map(|f| (f.blob_hash, f.name)).collect();
    until_closed(&rt, rt.node.look_before_send(named)).await?;
    Ok(files
        .into_iter()
        .map(|file| LookedFileDto { file })
        .collect())
}

/// What a disk that does not answer can hold up ends with the session.
async fn until_closed<T, E: std::fmt::Display>(
    rt: &SessionRuntime,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, ApiError> {
    let mut closed = rt.closed_tx.subscribe();
    tokio::select! {
        done = work => Ok(done.map_err(|e| format!("{e:#}"))?),
        _ = closed.wait_for(|&closed| closed) => Err("closed".to_owned().into()),
    }
}

/// The same for a picture from the clipboard: JPEG, PNG, WebP, GIF, or BMP,
/// which becomes a PNG. The name gets the ending of what is sent.
pub fn do_add_draft_picture(
    session_id: u64,
    number: u32,
    chat_id_hex: String,
    name: String,
    bytes: Vec<u8>,
) -> Result<DraftFileDto, ApiError> {
    let (rt, chat) = session_and_aud(session_id, "chat_id", &chat_id_hex)?;
    let add = rt
        .node
        .add_draft_picture(number, chat, FeatureLabel::Chat, name, bytes);
    let added = runtime().block_on(add).map_err(|e| format!("{e:#}"))?;
    Ok(draft(number, added))
}

/// The pixels of a file, at most `side` wide and high. None if it is no
/// picture that we show, or if this device does not have it.
pub async fn do_picture(
    session_id: u64,
    file: FileRefDto,
    side: u32,
) -> Result<Option<PictureDto>, ApiError> {
    let rt = get_session(session_id)?;
    let hash = BlobHash::from_bytes(parse_hex32("file", &file.hash_hex)?);
    let picture = until_closed(&rt, rt.node.picture(hash, file.size, side)).await?;
    Ok(picture.map(|(frame, motion)| {
        let motion = motion.map(|motion| MovingPicture {
            session: Arc::downgrade(&rt),
            motion,
        });
        PictureDto::frame(frame, motion)
    }))
}

/// The waiting picture `number` shall be its original, with place and camera
/// data, or the cleaned one. Asking again changes nothing.
pub async fn do_use_original(session_id: u64, number: u32, original: bool) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    until_closed(&rt, rt.node.use_original(number, original)).await
}

/// Also one that is still being read.
pub fn do_remove_draft_file(session_id: u64, number: u32) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let removed = runtime().block_on(rt.node.remove_draft_file(number));
    Ok(removed.map_err(|e| e.to_string())?)
}

/// Where a file shall be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveToDto {
    pub folder: String,
    /// The usual folder. Lalia never shares it. False for one that the person
    /// chose for this file.
    pub is_own: bool,
}

/// Fetch a file, and save it if a place is given. False if the item is not
/// here or names no such file. Asking again changes nothing in what is wanted,
/// but ends every wait that a click can help, such as for a missing folder.
pub async fn do_want_file(
    session_id: u64,
    key: FileKeyDto,
    to: Option<SaveToDto>,
) -> Result<bool, ApiError> {
    let (rt, key) = file_key(session_id, key)?;
    let to = to.map(|SaveToDto { folder, is_own }| SaveTo { folder, is_own });
    // The disk of a chosen folder may never answer.
    let asked = until_closed(&rt, rt.node.want_file(key, to)).await?;
    Ok(asked == Asked::Done)
}

/// The name of a file, as in its row. None as long as its item is not here.
pub async fn do_file_name(session_id: u64, key: FileKeyDto) -> Result<Option<String>, ApiError> {
    let (rt, key) = file_key(session_id, key)?;
    let name = rt.node.posted_name(&key).await;
    Ok(name.map_err(|e| e.to_string())?)
}

/// A small attachment already here, at most 64 KiB. None if the post
/// no longer names this file or the device cannot supply it.
pub async fn do_posted_bytes(
    session_id: u64,
    key: FileKeyDto,
    file: FileRefDto,
) -> Result<Option<Vec<u8>>, ApiError> {
    let (rt, key) = file_key(session_id, key)?;
    let hash = BlobHash::from_bytes(parse_hex32("file", &file.hash_hex)?);
    let read = rt.node.posted_bytes(key, hash, file.size, file.name);
    Ok(until_closed(&rt, read).await?.map(|bytes| bytes.to_vec()))
}

/// A film for the player, which takes it by its number (`src/film.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilmDto {
    pub id: u32,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilmOutcomeDto {
    Ready,
    /// The player left or the session ended before this opening was ready.
    Dropped,
    /// The person cancelled the download or the source went away.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilmOpenDto {
    pub outcome: FilmOutcomeDto,
    /// Only for Ready.
    pub film: Option<FilmDto>,
}

/// How far the player of a film can read on. Its places count bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilmLoadDto {
    /// It waits for bytes now.
    pub waits: bool,
    pub at: u64,
    /// The end of the film, if nothing is missing any more on the way there.
    pub to: u64,
}

/// Ends when this is no longer `known`. None once nobody reads the film.
pub async fn do_film_load(
    session_id: u64,
    id: u32,
    known: Option<FilmLoadDto>,
) -> Result<Option<FilmLoadDto>, ApiError> {
    let Ok(rt) = get_session(session_id) else {
        return Ok(None);
    };
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    {
        let Some((mut loaded, size)) = rt.films.loaded(id) else {
            return Ok(None);
        };
        // Some thousands for a film. Between two of them nobody sees a difference.
        let step = (size / 8192).max(16 << 10);
        let now = |loaded: &lalia_node::film::Loaded| {
            let ahead = loaded.ahead(size);
            let to = match ahead.end == size {
                true => size,
                false => ahead.start.max(ahead.end / step * step),
            };
            FilmLoadDto {
                waits: loaded.waits,
                at: ahead.start,
                to,
            }
        };
        let mut closed = rt.closed_tx.subscribe();
        tokio::select! {
            news = loaded.wait_for(|loaded| known != Some(now(loaded))) => {
                Ok(news.ok().map(|loaded| now(&loaded)))
            }
            _ = closed.wait_for(|&closed| closed) => Ok(None),
        }
    }
    #[cfg(not(any(unix, all(windows, feature = "windows-films"))))]
    {
        let _ = (rt, id, known);
        Ok(None)
    }
}

/// Reserve a number for one click, before any wait for the file.
#[frb(sync)]
pub fn do_prepare_film(session_id: u64, key: FileKeyDto) -> Result<u32, ApiError> {
    let (rt, key) = file_key(session_id, key)?;
    if let Some(ended) = rt.node.ended() {
        return Err(ended.to_string().into());
    }
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    {
        Ok(rt.films.prepare(|id| rt.node.prepare_film(&key, id))?)
    }
    #[cfg(not(any(unix, all(windows, feature = "windows-films"))))]
    {
        let _ = key;
        Err(String::from("films cannot be played on this system yet").into())
    }
}

/// Claim the number once. Fetch the film if need be, until its first bytes
/// are here or this player drops it.
pub async fn do_film(session_id: u64, id: u32) -> Result<FilmOpenDto, ApiError> {
    let rt = get_session(session_id)?;
    if let Some(ended) = rt.node.ended() {
        return Err(ended.to_string().into());
    }
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    {
        use lalia_node::film::FilmSource;
        let (play, mut opening) = rt.films.claim(id)?;
        let key = play.key().clone();
        let dropped = FilmOpenDto {
            outcome: FilmOutcomeDto::Dropped,
            film: None,
        };
        let answer = tokio::select! {
            biased;
            _ = &mut opening.dropped => return Ok(dropped),
            film = play.when_here() => film,
        };
        let film = match answer {
            Ok(Some(film)) => film,
            other => {
                if !opening.stopped() {
                    return Ok(dropped);
                }
                other.map_err(|e| e.to_string())?;
                return Ok(FilmOpenDto {
                    outcome: FilmOutcomeDto::Stopped,
                    film: None,
                });
            }
        };
        let size = film.size();
        let _inside = runtime().enter();
        if !opening.ready(key, film).map_err(|e| e.to_string())? {
            return Ok(dropped);
        }
        Ok(FilmOpenDto {
            outcome: FilmOutcomeDto::Ready,
            film: Some(FilmDto { id, size }),
        })
    }
    #[cfg(not(any(unix, all(windows, feature = "windows-films"))))]
    {
        let _ = id;
        Err(String::from("films cannot be played on this system yet").into())
    }
}

/// Ends with the film. True if its item is gone from the chat, or this device
/// may no longer read it. False if the player or the session closed.
pub async fn do_film_gone(session_id: u64, id: u32) -> Result<bool, ApiError> {
    let Ok(rt) = get_session(session_id) else {
        return Ok(false);
    };
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    {
        let Some(read) = rt.films.read(id) else {
            return Ok(false);
        };
        let mut closed = rt.closed_tx.subscribe();
        tokio::select! {
            _ = rt.node.film_gone(&read.key, read.content) => {}
            _ = read.task => {}
            _ = closed.wait_for(|&closed| closed) => {}
        }
        rt.films.forget(id);
        // A session that closed answers nothing: only the player ended.
        Ok(rt
            .node
            .may_play_file(&read.key, read.content)
            .await
            .is_ok_and(|may| !may))
    }
    #[cfg(not(any(unix, all(windows, feature = "windows-films"))))]
    {
        let _ = (rt, id);
        Ok(false)
    }
}

/// Drops a pending opening or closes a film, unless a player took it.
/// Any number of times.
#[frb(sync)]
pub fn drop_film(session_id: u64, id: u32) {
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    if let Ok(rt) = get_session(session_id) {
        rt.films.release(id);
    }
    #[cfg(not(any(unix, all(windows, feature = "windows-films"))))]
    let _ = (session_id, id);
}

#[cfg(any(unix, all(windows, feature = "windows-films")))]
pub(crate) fn take_film(session_id: u64, id: u32) -> Option<crate::film::Endpoint> {
    get_session(session_id).ok()?.films.take(id)
}

#[cfg(any(unix, all(windows, feature = "windows-films")))]
pub(crate) fn film_subtitles(
    session_id: u64,
    id: u32,
    track: u64,
    place_ns: u64,
    through_ns: u64,
) -> Option<crate::film::Subtitles> {
    let rt = get_session(session_id).ok()?;
    if rt.node.ended().is_some() {
        return None;
    }
    runtime().block_on(rt.films.subtitles(id, track, place_ns, through_ns))
}

/// What files may take on this device, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileRoomDto {
    /// For files of others. None: no limit.
    pub limit: Option<u64>,
    /// What this device sent takes so much beside it, and always stays.
    pub own: u64,
}

pub fn do_file_room(session_id: u64) -> Result<FileRoomDto, ApiError> {
    let rt = get_session(session_id)?;
    let room = runtime().block_on(rt.node.file_room());
    let (limit, own) = room.map_err(|e| e.to_string())?;
    Ok(FileRoomDto { limit, own })
}

pub fn do_set_file_limit(session_id: u64, limit: Option<u64>) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let set = runtime().block_on(rt.node.set_file_limit(limit));
    Ok(set.map_err(|e| e.to_string())?)
}

/// Stop fetching and saving it. What is here stays.
pub fn do_cancel_file(session_id: u64, key: FileKeyDto) -> Result<(), ApiError> {
    let (rt, key) = file_key(session_id, key)?;
    let cancelled = runtime().block_on(rt.node.cancel_file(key));
    Ok(cancelled.map_err(|e| e.to_string())?)
}

/// What a message says of its files.
pub(super) fn attachments(files: Vec<FileRefDto>) -> Result<Option<Vec<AttachmentRef>>, String> {
    let file = |file: FileRefDto| {
        Ok::<_, String>(AttachmentRef {
            blob_hash: BlobHash::from_bytes(parse_hex32("file", &file.hash_hex)?),
            size: file.size,
            name: file.name,
            mime: None,
            blind_ref: None,
            width: file.width,
            height: file.height,
        })
    };
    let files: Vec<_> = files.into_iter().map(file).collect::<Result<_, _>>()?;
    Ok((!files.is_empty()).then_some(files))
}

impl FileRefDto {
    #[frb(ignore)]
    pub(crate) fn new(hash: BlobHash, size: u64, name: &str, shape: Option<(u32, u32)>) -> Self {
        let shape = shape.and_then(|(width, height)| Shape::new(width, height));
        Self {
            hash_hex: hex::encode(hash.as_bytes()),
            size,
            name: clean_name(name),
            width: shape.map(|s| s.width),
            height: shape.map(|s| s.height),
        }
    }

    #[frb(ignore)]
    pub(crate) fn of(file: &FileRef) -> Self {
        Self::new(file.hash, file.size, &file.name, file.shape)
    }
}

fn draft(number: u32, (file, place): (FileRef, Option<lalia_node::PlaceData>)) -> DraftFileDto {
    DraftFileDto {
        number,
        file: FileRefDto::of(&file),
        may_have_place: place == Some(lalia_node::PlaceData::Unknown),
    }
}
