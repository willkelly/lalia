//! A subtitle choice lives as long as the film in the pane, across all
//! players that take turns showing it. Only the subtitle thread sees bytes.
use lalia_node::film::subtitles::{Dvd, Error, Format, Text, read_local};
use lalia_node::sync::files::{DvdIndex, FileState, SubtitleFile};
use tokio::sync::watch;

use super::*;

#[derive(Clone, Debug)]
pub struct SubtitleFileDto {
    pub name: String,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct SubtitleStreamDto {
    pub index: u8,
    pub language: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitleStateDto {
    Loading,
    NobodyOnline,
    NobodyHasIt,
    NoRoom,
    Ready,
    Gone,
    TooLarge,
    Unreadable,
    Indexed,
}

#[frb(ignore)]
#[derive(Default)]
pub(super) struct Openings {
    last: u32,
    open: BTreeMap<u32, SubtitleOpening>,
    closed: bool,
}

struct SubtitleOpening {
    film: FileKey,
    alive: watch::Sender<()>,
    files: Option<Vec<SubtitleFile>>,
    revision: u32,
    choice: Option<Choice>,
}

struct Choice {
    state: watch::Receiver<Progress>,
    read: Option<tokio::task::JoinHandle<()>>,
    pending: Option<Arc<DvdIndex>>,
}

pub(crate) enum Content {
    Text(Format, Text),
    Index(Arc<DvdIndex>),
    Pictures(Dvd),
}

type Progress = (SubtitleStateDto, Option<Arc<Content>>);

impl Drop for Choice {
    fn drop(&mut self) {
        if let Some(read) = &self.read {
            read.abort();
        }
    }
}

impl Openings {
    pub(super) fn close(&mut self) {
        self.closed = true;
        self.open.clear();
    }

    fn opening(&mut self, id: u32) -> Result<&mut SubtitleOpening, String> {
        self.open
            .get_mut(&id)
            .ok_or_else(|| "unknown subtitle opening".to_owned())
    }

    fn choice(&self, id: u32, revision: u32) -> Option<&Choice> {
        let opening = self.open.get(&id)?;
        if opening.revision != revision {
            return None;
        }
        opening.choice.as_ref()
    }
}

fn session(id: u64) -> Result<Arc<SessionRuntime>, ApiError> {
    let rt = get_session(id)?;
    if let Some(ended) = rt.node.ended() {
        return Err(ended.into());
    }
    Ok(rt)
}

/// Reserve the opening before waiting for the list or opening a dialog.
#[frb(sync)]
pub fn do_prepare_subtitles(session_id: u64, key: FileKeyDto) -> Result<u32, ApiError> {
    let (rt, film) = files::file_key(session_id, key)?;
    if let Some(ended) = rt.node.ended() {
        return Err(ended.into());
    }
    let mut all = rt.subtitles.lock().unwrap();
    if all.closed {
        return Err("the session has closed".to_owned().into());
    }
    let id = all.last.checked_add(1).ok_or("too many films".to_owned())?;
    all.last = id;
    all.open.insert(
        id,
        SubtitleOpening {
            film,
            alive: watch::Sender::new(()),
            files: None,
            revision: 0,
            choice: None,
        },
    );
    Ok(id)
}

/// The first list fixes the meaning of each number for this opening.
pub async fn do_subtitle_files(session_id: u64, id: u32) -> Result<Vec<SubtitleFileDto>, ApiError> {
    let rt = session(session_id)?;
    let names = |list: &[SubtitleFile]| {
        list.iter()
            .map(|f| SubtitleFileDto {
                name: f.name.clone(),
                label: f.label.clone(),
            })
            .collect()
    };
    let (film, mut alive) = {
        let mut all = rt.subtitles.lock().unwrap();
        let opening = all.opening(id)?;
        if let Some(list) = &opening.files {
            return Ok(names(list));
        }
        (opening.film.clone(), opening.alive.subscribe())
    };
    let list = tokio::select! {
        biased;
        _ = alive.changed() => return Ok(Vec::new()),
        result = rt.node.subtitle_files(&film) => result.map_err(|e| e.to_string())?,
    };
    let mut all = rt.subtitles.lock().unwrap();
    let Some(opening) = all.open.get_mut(&id) else {
        return Ok(Vec::new());
    };
    Ok(names(opening.files.get_or_insert(list)))
}

/// One-based position in the list, or zero with paths picked in the
/// system dialog. Zero alone releases the pending request.
#[frb(sync)]
pub fn do_choose_subtitle(
    session_id: u64,
    id: u32,
    number: u32,
    local: Option<Vec<String>>,
) -> Result<u32, ApiError> {
    let rt = session(session_id)?;
    let mut all = rt.subtitles.lock().unwrap();
    let opening = all.opening(id)?;
    let revision = opening
        .revision
        .checked_add(1)
        .ok_or("too many choices".to_owned())?;
    let source = match (number.checked_sub(1), local) {
        (Some(index), None) => {
            let file = opening
                .files
                .as_ref()
                .and_then(|list| list.get(index as usize))
                .ok_or("unknown subtitle file".to_owned())?;
            Some(Source::Shared(Box::new(file.clone())))
        }
        (None, Some(paths)) => Some(Source::Local(paths)),
        (None, None) => None,
        _ => return Err("ambiguous subtitle choice".to_owned().into()),
    };
    opening.choice = None;
    opening.revision = revision;
    opening.choice = source.map(|source| source.begin(rt.node.clone()));
    Ok(revision)
}

enum Source {
    Shared(Box<SubtitleFile>),
    Local(Vec<String>),
    Pictures(Arc<DvdIndex>),
}

type Read = std::pin::Pin<Box<dyn Future<Output = Result<Option<Content>, Error>> + Send>>;

impl Source {
    fn read(self, node: Arc<Node>, progress: impl Fn(FileState) + Send + 'static) -> Read {
        let file = match self {
            Source::Shared(file) => *file,
            Source::Pictures(pair) => {
                let read = node.subtitle_pictures(&pair, progress);
                return Box::pin(async move { Ok(read.await?.map(Content::Pictures)) });
            }
            Source::Local(paths) => {
                return Box::pin(async move {
                    let file = match paths.len() {
                        1 => {
                            return tokio::task::spawn_blocking(move || {
                                read_local(paths[0].as_ref())
                            })
                            .await
                            .map_err(|_| Error::Unreadable)?
                            .map(|(format, text)| Some(Content::Text(format, text)));
                        }
                        2 => tokio::task::spawn_blocking(move || {
                            SubtitleFile::local_pair(
                                paths[0].as_str().into(),
                                paths[1].as_str().into(),
                            )
                        })
                        .await
                        .map_err(|_| Error::Unreadable)??,
                        _ => return Err(Error::Unreadable),
                    };
                    Ok(node
                        .subtitle_index(file, progress)
                        .await?
                        .map(|i| Content::Index(Arc::new(i))))
                });
            }
        };
        if matches!(file.format, Format::VobSub { .. }) {
            let read = node.subtitle_index(file, progress);
            Box::pin(async move { Ok(read.await?.map(|i| Content::Index(Arc::new(i)))) })
        } else {
            let read = node.read_subtitles(&file, progress);
            Box::pin(async move { Ok(read.await?.map(|text| Content::Text(file.format, text))) })
        }
    }

    fn begin(self, node: Arc<Node>) -> Choice {
        use SubtitleStateDto as State;
        let pending = match &self {
            Source::Pictures(index) => Some(index.clone()),
            Source::Shared(_) | Source::Local(_) => None,
        };
        let (send, state) = watch::channel((State::Loading, None));
        let updates = send.clone();
        let progress = move |status| {
            let now = match status {
                FileState::NobodyOnline => State::NobodyOnline,
                FileState::NobodyHasIt | FileState::NobodyLeft => State::NobodyHasIt,
                FileState::NoRoom(_) => State::NoRoom,
                FileState::Draft
                | FileState::Fetching { .. }
                | FileState::Waiting
                | FileState::Mismatch
                | FileState::StoreFault(_)
                | FileState::Here
                | FileState::OnlyHere
                | FileState::Moved
                | FileState::DiskAway
                | FileState::Saving
                | FileState::CannotSave(_)
                | FileState::NotThere(_)
                | FileState::Saved(_)
                | FileState::NoAccess
                | FileState::Unreadable
                | FileState::MakingRoom => State::Loading,
            };
            updates.send_replace((now, None));
        };
        let work = self.read(node, progress);
        let read = runtime().spawn(async move {
            let answer = work.await;
            send.send_replace(match answer {
                Ok(Some(content @ Content::Index(_))) => (State::Indexed, Some(Arc::new(content))),
                Ok(Some(content)) => (State::Ready, Some(Arc::new(content))),
                Ok(None) => (State::Gone, None),
                Err(Error::TooLarge) => (State::TooLarge, None),
                Err(Error::Unreadable) => (State::Unreadable, None),
            });
        });
        Choice {
            state,
            read: Some(read),
            pending,
        }
    }
}

/// The stream numbers belong to this index, even when languages repeat.
#[frb(sync)]
pub fn do_subtitle_streams(
    session_id: u64,
    id: u32,
    revision: u32,
) -> Result<Vec<SubtitleStreamDto>, ApiError> {
    let rt = session(session_id)?;
    let all = rt.subtitles.lock().unwrap();
    let choice = all
        .choice(id, revision)
        .ok_or("unknown subtitle choice".to_owned())?;
    let state = choice.state.borrow();
    let Some(Content::Index(index)) = state.1.as_deref() else {
        return Err("no subtitle index".to_owned().into());
    };
    Ok(index
        .streams()
        .map(|(index, language)| SubtitleStreamDto {
            index,
            language: language.to_owned(),
        })
        .collect())
}

/// Start or cancel the second half of a pair. Cancelling keeps the index
/// and any complete answer that already arrived.
#[frb(sync)]
pub fn do_subtitle_pictures(
    session_id: u64,
    id: u32,
    revision: u32,
    wanted: bool,
) -> Result<u32, ApiError> {
    let rt = session(session_id)?;
    let mut all = rt.subtitles.lock().unwrap();
    let choice = all
        .choice(id, revision)
        .ok_or("unknown subtitle choice".to_owned())?;
    let next = revision
        .checked_add(1)
        .ok_or("too many choices".to_owned())?;
    let content = choice.state.borrow().1.clone();
    let replacement = match (wanted, content.as_deref(), &choice.pending) {
        (true, Some(Content::Index(index)), _) => {
            Source::Pictures(index.clone()).begin(rt.node.clone())
        }
        (false, Some(Content::Pictures(_)), _) => return Ok(revision),
        (false, _, Some(index)) => {
            let (_, state) = watch::channel((
                SubtitleStateDto::Indexed,
                Some(Arc::new(Content::Index(index.clone()))),
            ));
            Choice {
                state,
                read: None,
                pending: None,
            }
        }
        _ => return Err("no subtitle pair".to_owned().into()),
    };
    let opening = all.opening(id)?;
    opening.choice = Some(replacement);
    opening.revision = next;
    Ok(next)
}

/// Wait for news. A superseded choice no longer has a state.
pub async fn do_subtitle_state(
    session_id: u64,
    id: u32,
    revision: u32,
    known: Option<SubtitleStateDto>,
) -> Result<Option<SubtitleStateDto>, ApiError> {
    let rt = session(session_id)?;
    let mut state = {
        let all = rt.subtitles.lock().unwrap();
        let Some(choice) = all.choice(id, revision) else {
            return Ok(None);
        };
        choice.state.clone()
    };
    let now = state
        .wait_for(|s| Some(s.0) != known)
        .await
        .ok()
        .map(|s| s.0);
    let all = rt.subtitles.lock().unwrap();
    Ok(all.choice(id, revision).and(now))
}

#[frb(sync)]
pub fn drop_subtitles(session_id: u64, id: u32) {
    if let Ok(rt) = get_session(session_id) {
        rt.subtitles.lock().unwrap().open.remove(&id);
    }
}

pub(crate) fn content(session_id: u64, id: u32, revision: u32) -> Option<Arc<Content>> {
    let rt = session(session_id).ok()?;
    let all = rt.subtitles.lock().unwrap();
    all.choice(id, revision)?.state.borrow().1.clone()
}
