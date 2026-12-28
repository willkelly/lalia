//! Search in messages, beside the frames of a session. The states are in
//! `doc/design/search.md`.
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use flutter_rust_bridge::frb;
use lalia_node::search::{End, Hit, Pace, Place, Search, Words};
use lalia_node::sync::app::Directory;
use lalia_node::sync::search::Mentions;
use lalia_node::{
    AudienceId, ChatFeature, PersonalCommand, PersonalFeature, UnreadCount, chat_item_key,
    derive_personal_replica_id,
};

use super::{
    AnswerDto, ApiError, ItemRowDto, SessionRuntime, get_session, parse_hex32, parse_message, run,
};
use crate::view::item_row;

/// Find in a loaded window. Each row contains the text and file names to
/// check separately. No session, waiting or reading older messages.
#[frb(sync)]
pub fn match_loaded(query: String, rows: Vec<Vec<String>>) -> Vec<bool> {
    let words = Words::new(&query);
    rows.iter()
        .map(|row| row.iter().any(|text| words.are_in(text)))
        .collect()
}

/// A question, or the wish for more hits of the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDto {
    /// Rises with every call of a session, because calls can arrive in another
    /// order than they were made. The highest one wins.
    pub number: u64,
    /// Split at white space. A message is a hit if it has every word, as a
    /// part of a longer one too. Without a word nothing is searched.
    pub words: String,
    /// Empty: all chats.
    pub chats: Vec<String>,
    pub place: SearchPlaceDto,
    /// Go on from the last answer to the same question. False: begin with the newest message.
    pub more: bool,
}

/// Where the words may stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchPlaceDto {
    Texts,
    /// In the names of the files of a message.
    Files,
    Both,
}

impl From<SearchPlaceDto> for Place {
    fn from(place: SearchPlaceDto) -> Self {
        match place {
            SearchPlaceDto::Texts => Self::Texts,
            SearchPlaceDto::Files => Self::Files,
            SearchPlaceDto::Both => Self::Both,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchStateDto {
    /// There can be older hits. Ask again with `more`.
    More,
    /// The oldest message was searched.
    Done,
    /// A read failed, as `text` says. Asking with `more` tries it again.
    Failed,
}

/// The next hits, newest first.
#[derive(Debug, Clone)]
pub struct SearchPageDto {
    pub state: SearchStateDto,
    pub text: Option<String>,
    /// There can be none, although there are more to come.
    pub hits: Vec<SearchHitDto>,
    /// How many messages this question has looked at.
    pub checked: u32,
    /// Everything after this time was searched. Absent before the first message
    /// and once all is searched.
    pub reached_ms: Option<i64>,
    /// Messages among them that could not be read.
    pub unreadable: u32,
    /// Chats left out, because they are being prepared.
    pub preparing: u32,
}

#[derive(Debug, Clone)]
pub struct SearchHitDto {
    pub chat_id_hex: String,
    /// As a window shows it now.
    pub row: ItemRowDto,
    /// Where the words stand in its text, from left to right, never overlapping.
    /// None if the text was not asked for or does not have them all.
    pub marks: Vec<MarkDto>,
    /// Its files whose names have the words, if names were asked for.
    pub files: Vec<FoundFileDto>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFileDto {
    pub name: String,
    pub marks: Vec<MarkDto>,
}

/// A stretch of a text, counted in UTF-16 units as Dart does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkDto {
    pub start: u32,
    pub end: u32,
}

/// The question of the last answer, and how far it came.
#[frb(ignore)]
#[derive(Clone)]
pub(super) struct Asked {
    words: String,
    chats: Vec<String>,
    place: Place,
    search: Search,
}

/// Look for messages. The answer is empty once the session has closed or a
/// call with a higher number has come. A call without words ends the one before.
pub async fn search_messages(session_id: u64, search: SearchDto) -> Option<SearchPageDto> {
    let rt = get_session(session_id).ok()?;
    let call = search.number;
    let newest = |n: &mut u64| {
        let newer = call > *n;
        *n = call.max(*n);
        newer
    };
    if !rt.searches.send_if_modified(newest) {
        return None;
    }
    let reading = {
        let rt = Arc::clone(&rt);
        tokio::task::spawn_blocking(move || rt.search(call, search))
    };
    // The panic is in the log. What was asked last still stands.
    let answer = reading.await.unwrap_or_else(|error| {
        let failed = SearchStateDto::Failed;
        Some(SearchPageDto::new(failed, Some(error.to_string())))
    });
    answer.filter(|_| rt.waits(call))
}

impl SearchPageDto {
    fn new(state: SearchStateDto, text: Option<String>) -> Self {
        Self {
            state,
            text,
            hits: Vec::new(),
            checked: 0,
            reached_ms: None,
            unreadable: 0,
            preparing: 0,
        }
    }
}

impl SessionRuntime {
    /// Whether somebody still waits for the answer to this call.
    fn waits(&self, call: u64) -> bool {
        !*self.closed_tx.borrow() && *self.searches.borrow() == call
    }

    fn search(&self, call: u64, asked: SearchDto) -> Option<SearchPageDto> {
        let words = Words::new(&asked.words);
        let place = asked.place.into();
        if words.is_empty() {
            return Some(SearchPageDto::new(SearchStateDto::Done, None));
        }
        // Held to the end: one search reads at a time, and a session does not
        // close under it. The one before ends after its turn. If one has
        // panicked, the question of the last answer still stands.
        let mut last = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        if !self.waits(call) {
            return None;
        }
        let same = |last: &&Asked| {
            asked.more
                && (&last.words, &last.chats, last.place) == (&asked.words, &asked.chats, place)
        };
        let before = last.as_ref().filter(same).cloned();
        let mut now = match before {
            Some(before) => before,
            None => {
                // A chat with no such address has no messages either.
                let chats = asked.chats.iter();
                let chats: Vec<_> = chats
                    .filter_map(|chat| {
                        Some(AudienceId::from_bytes(parse_hex32("chat", chat).ok()?))
                    })
                    .collect();
                let search = if chats.is_empty() && !asked.chats.is_empty() {
                    Search::new(words.clone(), place, [])
                } else {
                    self.node.new_search(words.clone(), place, &chats).ok()?
                };
                Asked {
                    words: asked.words,
                    chats: asked.chats,
                    place,
                    search,
                }
            }
        };
        // The app is told of an ended node by its frames.
        let found = (self.node)
            .search::<ChatFeature>(&mut now.search, Pace::default(), || self.waits(call))
            .ok()?;
        let (state, text) = match found.end {
            End::More => (SearchStateDto::More, None),
            End::Done => (SearchStateDto::Done, None),
            End::Failed(error) => (SearchStateDto::Failed, Some(format!("{error:#}"))),
            End::Dropped => return None,
        };
        let number = |n| u32::try_from(n).unwrap_or(u32::MAX);
        let hits = found.hits.into_iter();
        let page = SearchPageDto {
            hits: hits
                .filter_map(|hit| self.hit(hit, &found.directory, &words, place))
                .collect(),
            checked: number(now.search.checked),
            reached_ms: now.search.reached(),
            unreadable: number(now.search.unreadable),
            preparing: number(now.search.preparing),
            ..SearchPageDto::new(state, text)
        };
        // A newer call goes on from the last answer that was given.
        self.waits(call).then(|| {
            *last = Some(now);
            page
        })
    }

    fn found_row(&self, hit: Hit, names: &Directory) -> Option<SearchHitDto> {
        let chat = hit.chat;
        let mut window = self.node.found_window(hit, names).ok()?;
        let (row, at) = (window.page.rows.pop()?, window.page.places.pop()?);
        let (network, member) = (self.network_id, self.member_id);
        let row = item_row::<ChatFeature>(row, &at, &window, network, member, false);
        row.body.chat.as_ref()?;
        Some(SearchHitDto {
            chat_id_hex: hex::encode(chat.as_bytes()),
            row,
            marks: Vec::new(),
            files: Vec::new(),
        })
    }

    fn hit(
        &self,
        hit: Hit,
        names: &Directory,
        words: &Words,
        place: Place,
    ) -> Option<SearchHitDto> {
        let mut hit = self.found_row(hit, names)?;
        let marks = |text: &str| -> Vec<_> {
            let marks = words.marks(text).into_iter();
            marks
                .map(|at| MarkDto {
                    start: at.start,
                    end: at.end,
                })
                .collect()
        };
        let chat = hit.row.body.chat.as_ref()?;
        let in_text = place != Place::Files && words.are_in(&chat.text);
        let named = chat.files.iter().map(|file| &file.name);
        let named = named.filter(|name| place != Place::Texts && words.are_in(name));
        if in_text {
            hit.marks = marks(&chat.text);
        }
        hit.files = named
            .map(|name| FoundFileDto {
                name: name.clone(),
                marks: marks(name),
            })
            .collect();
        Some(hit)
    }
}

#[frb(ignore)]
#[derive(Default)]
pub(super) struct MentionList {
    last: Option<u64>,
    list: Mentions,
}

#[derive(Debug, Clone)]
pub struct MentionPageDto {
    /// A new walk, a changed timeline or an answer the app did not receive.
    pub replace: bool,
    pub hits: Vec<SearchHitDto>,
    pub more: bool,
    /// A chat is being prepared or a message could not be read.
    pub incomplete: bool,
}

#[derive(Debug, Clone)]
pub struct SeenEditDto {
    pub chat_id_hex: String,
    pub item: String,
    pub version: i64,
}

pub(super) fn writer_id(id: &str) -> Result<NonZeroU64, String> {
    id.parse::<NonZeroU64>()
        .ok()
        .filter(|n| n.to_string() == id)
        .ok_or_else(|| "invalid writer ID".to_owned())
}

/// A private filter for mentions. A missing writer withdraws the choice.
pub fn do_set_discord_me(
    session_id: u64,
    op_id: String,
    writer: Option<String>,
) -> Result<AnswerDto, ApiError> {
    let rt = get_session(session_id)?;
    let personal = derive_personal_replica_id(rt.network_id, rt.member_id);
    let command = PersonalCommand::SetDiscordMe(writer.as_deref().map(writer_id).transpose()?);
    run::<PersonalFeature>(
        session_id,
        &hex::encode(personal.as_bytes()),
        op_id,
        command,
    )
}

/// Only the versions actually shown, independently of each writer's mark.
pub fn do_mark_edits_seen(session_id: u64, rows: Vec<SeenEditDto>) -> Result<(), ApiError> {
    let rt = get_session(session_id)?;
    let seen = rows.into_iter().map(|r| {
        let chat = AudienceId::from_bytes(parse_hex32("chat_id", &r.chat_id_hex)?);
        Ok((chat, chat_item_key(parse_message(&r.item)?), r.version))
    });
    rt.node.seen_edits(seen.collect::<Result<_, String>>()?)?;
    Ok(())
}

/// After the first frame, separately from reading windows. Absence can never
/// establish a count of zero. Ordinary arrivals do not cancel a count
/// already under way; the next request accounts for them.
pub async fn mention_count(session_id: u64, revision: u64) -> Result<Option<u32>, String> {
    let Ok(rt) = get_session(session_id) else {
        return Ok(None);
    };
    let reading = Arc::clone(&rt);
    let count = tokio::task::spawn_blocking(move || {
        let rt = reading;
        let mut badge = rt.badge.lock().unwrap_or_else(|e| e.into_inner());
        badge
            .count(&rt.node, revision, |_| !*rt.closed_tx.borrow())
            .map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?;
    if *rt.closed_tx.borrow() {
        return Ok(None);
    }
    match count? {
        Some(UnreadCount::Known(n)) => Ok(Some(u32::try_from(n).map_err(|e| e.to_string())?)),
        _ => Ok(None),
    }
}

/// `number` increases even on closing. `after` names the last answer the
/// screen accepted; without it the list starts at the top. Closing keeps
/// only the positions in this session, and interrupts the reader.
pub async fn list_mentions(
    session_id: u64,
    revision: u64,
    number: u64,
    after: Option<u64>,
    open: bool,
) -> Result<Option<MentionPageDto>, String> {
    let Ok(rt) = get_session(session_id) else {
        return Ok(None);
    };
    if rt.mention_call.fetch_max(number, Ordering::SeqCst) >= number || !open {
        return Ok(None);
    }
    let current = move |rt: &SessionRuntime| {
        !*rt.closed_tx.borrow() && rt.mention_call.load(Ordering::SeqCst) == number
    };
    let reading = Arc::clone(&rt);
    let result = tokio::task::spawn_blocking(move || {
        let rt = reading;
        let mut reader = rt.mentions.lock().unwrap_or_else(|e| e.into_inner());
        if !current(&rt) || *rt.node.watch_state().borrow() != revision {
            return Ok(None);
        }
        // Even a cancelled read may advance cursors. Only a delivered
        // answer can be continued without replaying the hits from the top.
        let more = reader.last.take().is_some_and(|n| Some(n) == after);
        let pace = Pace {
            some: 256,
            none: 4096,
            ..Pace::default()
        };
        let page = reader
            .list
            .page(&rt.node, revision, more, pace, || {
                !*rt.closed_tx.borrow() && rt.mention_call.load(Ordering::SeqCst) == number
            })
            .map_err(|e| format!("{e:#}"))?;
        let Some((replace, found)) = page else {
            return Ok(None);
        };
        let more = match found.end {
            End::More => true,
            End::Done => false,
            End::Failed(e) => return Err(format!("{e:#}")),
            End::Dropped => return Ok(None),
        };
        let mut incomplete = reader.list.incomplete();
        let mut hits = Vec::new();
        for hit in found.hits {
            if let Some(row) = rt.found_row(hit, &found.directory) {
                hits.push(row);
            } else {
                incomplete = true;
            }
        }
        reader.last = Some(number);
        Ok(Some(MentionPageDto {
            replace,
            hits,
            more,
            incomplete,
        }))
    })
    .await
    .map_err(|e| e.to_string())?;
    if current(&rt) { result } else { Ok(None) }
}
