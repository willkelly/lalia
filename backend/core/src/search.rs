//! Search in messages: a walk through the lists that a window shows, newest
//! message first, over all chats at once (`doc/design/search.md`). It reads the
//! file on a connection of its own, in short turns, so no save waits for it.
mod arrivals;
mod parents;
mod unread;
mod words;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use lalia_contract::{
    ChatStatus, FeatureDef, ItemStatus, WindowCursor, WindowPage, WindowPart, WindowReadError,
    WindowRow, default_item_key,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, NetworkId};

use crate::changes::chat_status;
use crate::db::Connection;
use crate::names;
use crate::ordinary::{self, Spot};
use crate::reader::{Reader, Source};
use crate::window::{WindowVerifyCtx, query_window_conn};
use arrivals::Arrivals;
use parents::Missing;
pub use unread::Tally;
pub use words::Words;

/// How much is read before the search looks up again.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// The messages of one turn.
    pub turn: usize,
    /// An answer ends with this many hits,
    pub hits: usize,
    /// or with any hit after this many messages,
    pub some: u64,
    /// or without one after this many.
    pub none: u64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            turn: 256,
            hits: 50,
            some: 1 << 12,
            none: 1 << 16,
        }
    }
}

/// Where the words may stand. All of them have to be in one text or name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Texts,
    /// The names of the files of a message.
    Files,
    Both,
}

/// Where the search stands in one chat.
#[derive(Clone, Debug)]
struct Walk {
    chat: AudienceId,
    /// All messages from here on are read.
    before: WindowCursor,
    /// The time of the next one.
    next: i64,
}

#[derive(Clone, Debug)]
struct Bounds {
    base: i64,
    queued: i64,
}

pub struct Candidate<'a> {
    pub text: Option<&'a str>,
    pub data: &'a [u8],
    pub after: Option<&'a [u8]>,
    pub named: Option<bool>,
}

/// A question about the projected message and, if requested, its parent.
/// `None` means the feature could not read the data.
pub trait Filter: std::fmt::Debug + Send + Sync {
    fn matches(&self, row: &Candidate<'_>, parent: Option<&[u8]>) -> Option<bool>;
    fn needs_parent(&self, _row: &Candidate<'_>, _key: &[u8]) -> bool {
        false
    }
    fn possible_parent(&self, _data: &[u8]) -> bool {
        true
    }
    /// For a saved, shown item only: whose last entry can replace its recipients?
    fn replacement(&self, _data: &[u8]) -> Option<(usize, AuthorId)> {
        None
    }
    fn named(&self, _payload: &[u8]) -> Result<Option<bool>> {
        Ok(None)
    }
}

#[derive(Clone, Debug)]
enum Query {
    Words(Words, Place),
    Data(Arc<dyn Filter>),
}

type Hits = BTreeMap<(i64, AudienceId, WindowCursor), Vec<u8>>;

#[derive(Clone, Debug, Default)]
struct Skipped {
    unreadable: u64,
    preparing: u64,
}

/// A question and how far it has come. A copy goes on from the same place.
#[derive(Clone, Debug)]
pub struct Search {
    query: Query,
    /// Chats that nobody has looked at yet.
    fresh: Vec<AudienceId>,
    walks: Vec<Walk>,
    /// The original walk ignores later messages even if they are backdated.
    bounds: BTreeMap<AudienceId, Bounds>,
    // A finite batch, followed by at least one turn of the original walk
    // or delivery of its hits. Later arrivals wait for the next batch.
    arrivals: Option<Vec<Arrivals>>,
    waiting: BTreeMap<AudienceId, Arrivals>,
    missing: BTreeMap<AudienceId, Missing>,
    /// Messages with the words. They are given out when no chat can bring a newer
    /// one. Of two chats at the same time, the one with the higher id comes first.
    found: Hits,
    /// Only for a list that can be opened again. Keep keys, never previews.
    given: Hits,
    skipped: BTreeMap<AudienceId, Skipped>,
    pub checked: u64,
    /// Messages that no window could show either.
    pub unreadable: u64,
    /// Chats left out, because they are being prepared.
    pub preparing: u64,
}

impl Search {
    pub fn new(words: Words, place: Place, chats: impl IntoIterator<Item = AudienceId>) -> Self {
        Self::start(Query::Words(words, place), chats)
    }

    pub fn matching(filter: Arc<dyn Filter>, chats: impl IntoIterator<Item = AudienceId>) -> Self {
        Self::start(Query::Data(filter), chats)
    }

    fn start(query: Query, chats: impl IntoIterator<Item = AudienceId>) -> Self {
        Self {
            query,
            fresh: chats.into_iter().collect(),
            walks: Vec::new(),
            bounds: BTreeMap::new(),
            arrivals: None,
            waiting: BTreeMap::new(),
            missing: BTreeMap::new(),
            found: BTreeMap::new(),
            given: BTreeMap::new(),
            skipped: BTreeMap::new(),
            checked: 0,
            unreadable: 0,
            preparing: 0,
        }
    }

    /// Start returning the list from the top again. Recheck the hits of
    /// unchanged chats in the same merge as newly discovered ones. For
    /// every other chat that is still listed, start a fresh walk.
    pub fn reopen(
        &mut self,
        filter: Arc<dyn Filter>,
        keep: impl Fn(AudienceId) -> bool,
        fresh: impl IntoIterator<Item = AudienceId>,
    ) {
        self.query = Query::Data(filter);
        self.fresh.retain(|&chat| keep(chat));
        self.fresh.extend(fresh);
        self.walks.retain(|w| keep(w.chat));
        self.bounds.retain(|&chat, _| keep(chat));
        if let Some(batch) = &mut self.arrivals {
            batch.retain(|a| keep(a.chat));
        }
        self.waiting.retain(|&chat, _| keep(chat));
        self.missing.retain(|&chat, _| keep(chat));
        self.found.append(&mut self.given);
        self.found.retain(|(_, chat, _), _| keep(*chat));
        self.skipped.retain(|&chat, _| keep(chat));
        self.unreadable = self.skipped.values().map(|s| s.unreadable).sum();
        self.preparing = self.skipped.values().map(|s| s.preparing).sum();
    }

    /// Freeze the first walk of each chat. Later ordinary messages join
    /// the same ordered hit queue, including any that predate its cursor.
    pub fn follow(&mut self, chat: AudienceId, through: i64) {
        let bounds = self.bounds.entry(chat).or_insert(Bounds {
            base: through,
            queued: through,
        });
        if through <= bounds.queued {
            return;
        }
        self.waiting
            .entry(chat)
            .and_modify(|range| range.through = through)
            .or_insert(Arrivals {
                chat,
                after: bounds.queued,
                through,
            });
        bounds.queued = through;
    }

    /// Revisit only after the frozen walk has finished. Reopening clears
    /// these keys along with the old cursor of each affected chat.
    pub fn repeat(&self) -> impl Iterator<Item = AudienceId> + '_ {
        self.missing.iter().filter_map(|(&chat, missing)| {
            (missing.repeat
                && !self.fresh.contains(&chat)
                && !self.walks.iter().any(|walk| walk.chat == chat)
                && !self
                    .arrivals
                    .iter()
                    .flatten()
                    .any(|range| range.chat == chat))
            .then_some(chat)
        })
    }

    fn missed(&mut self, chat: AudienceId, count: u64) {
        if count > 0 {
            self.unreadable += count;
            self.skipped.entry(chat).or_default().unreadable += count;
        }
    }

    /// All messages after this time are searched.
    pub fn reached(&self) -> Option<i64> {
        let next = self.walks.iter().map(|w| w.next).max();
        next.filter(|_| self.fresh.is_empty())
    }

    /// The chat has ended, or cannot be read.
    fn leave(&mut self, chat: AudienceId) {
        self.walks.retain(|w| w.chat != chat);
    }

    fn close(&mut self, chat: AudienceId, status: &ChatStatus) {
        self.leave(chat);
        self.found.retain(|(_, c, _), _| *c != chat);
        match status {
            ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => {
                self.preparing += 1;
                self.skipped.entry(chat).or_default().preparing += 1;
            }
            ChatStatus::Ready { .. } | ChatStatus::Denied => {}
        }
    }
}

/// Why an answer ends.
#[derive(Debug)]
pub enum End {
    /// There can be more.
    More,
    /// The oldest message is searched.
    Done,
    /// A read failed. The next answer tries it again.
    Failed(anyhow::Error),
    /// Nobody waits for the answer any more.
    Dropped,
}

/// A message with the words, as a window of this item alone shows it.
#[derive(Debug)]
pub struct Hit {
    pub chat: AudienceId,
    pub page: WindowPage,
}

/// What a search needs from the store. It opens the file later, and elsewhere.
pub struct SearchSource(Source);

pub struct SearchReader {
    pub(crate) reader: Reader,
}

impl crate::CoreStore {
    pub fn search_source(&self, network: NetworkId) -> Result<SearchSource> {
        self.read_source(network).map(SearchSource)
    }
}

impl SearchSource {
    pub fn open(self) -> Result<SearchReader> {
        self.0.open().map(|reader| SearchReader { reader })
    }
}

enum Turn {
    Read,
    Hit(Box<Hit>),
    Done,
}

impl SearchReader {
    /// Whether it has met what nobody can trust. An answer may not say so.
    pub fn is_unreadable(&self) -> bool {
        self.reader.is_unreadable()
    }

    /// The next hits, newest first. `go_on` is asked before each turn.
    pub fn answer<F: FeatureDef>(
        &mut self,
        search: &mut Search,
        pace: Pace,
        mut go_on: impl FnMut() -> bool,
    ) -> (Vec<Hit>, End) {
        let mut hits = Vec::new();
        let begun = search.checked;
        if search.arrivals.is_none() && !search.waiting.is_empty() {
            let batch = std::mem::take(&mut search.waiting);
            search.arrivals = Some(batch.into_values().collect());
        }
        loop {
            if !go_on() {
                return (hits, End::Dropped);
            }
            match self.turn::<F>(search, pace.turn) {
                Ok(Turn::Read) => {}
                Ok(Turn::Hit(hit)) => hits.push(*hit),
                Ok(Turn::Done) if !search.waiting.is_empty() => return (hits, End::More),
                Ok(Turn::Done) => return (hits, End::Done),
                Err(error) => return (hits, End::Failed(error)),
            }
            let read = search.checked - begun;
            let enough = if hits.is_empty() {
                read >= pace.none
            } else {
                hits.len() >= pace.hits || read >= pace.some
            };
            if enough {
                return (hits, End::More);
            }
        }
    }

    /// One short read. If it fails, the search stands where it stood.
    fn turn<F: FeatureDef>(&mut self, search: &mut Search, limit: usize) -> Result<Turn> {
        let (of, tx) = self.reader.snapshot()?;
        let status = |chat| chat_status(&tx, chat, of.view_version, None);
        if let Some(batch) = &mut search.arrivals
            && let Some(range) = batch.last_mut()
        {
            let chat = range.chat;
            let status = status(chat)?;
            if !matches!(status, ChatStatus::Ready { .. }) {
                batch.pop();
                search.close(chat, &status);
                return Ok(Turn::Read);
            }
            let page = range.read::<F>(
                of,
                &tx,
                &search.query,
                search.missing.entry(chat).or_default(),
                None,
                limit,
            )?;
            if range.after == range.through {
                batch.pop();
            }
            search.checked += page.checked;
            search.found.extend(page.hits);
            search.missed(chat, page.unreadable);
            return Ok(Turn::Read);
        }
        search.arrivals = None;
        if let Some(&chat) = search.fresh.last() {
            let status = status(chat)?;
            if matches!(status, ChatStatus::Ready { .. }) {
                let top = ordinary::page(&tx, chat, F::LABEL, WindowPart::Newest, 1)?;
                search
                    .walks
                    .extend(top.into_iter().next().map(|(mut top, _)| {
                        let next = top.place;
                        // Just behind the newest message.
                        top.tie.push(0);
                        Walk {
                            chat,
                            before: top,
                            next,
                        }
                    }));
            } else {
                search.close(chat, &status);
            }
            search.fresh.pop();
            return Ok(Turn::Read);
        }
        let newest = search.walks.iter().max_by_key(|w| (w.next, w.chat));
        let first = search.found.last_key_value();
        if let Some((&(time, chat, _), item)) = first
            && newest.is_none_or(|w| (time, chat) >= (w.next, w.chat))
        {
            let status = status(chat)?;
            if !matches!(status, ChatStatus::Ready { .. }) {
                search.close(chat, &status);
                return Ok(Turn::Read);
            }
            let hit = of.check::<F>(&tx, chat, status, item, search)?;
            let (at, key) = search.found.pop_last().context("first search hit")?;
            return Ok(match hit {
                Ok(Some(page)) => {
                    if matches!(search.query, Query::Data(_)) {
                        search.given.insert(at, key);
                    }
                    Turn::Hit(Box::new(Hit { chat, page }))
                }
                Ok(None) => Turn::Read,
                Err(Unreadable) => {
                    search.missed(chat, 1);
                    Turn::Read
                }
            });
        }
        let Some(Walk { chat, before, .. }) = newest.cloned() else {
            return Ok(Turn::Done);
        };
        let status = status(chat)?;
        if !matches!(status, ChatStatus::Ready { .. }) {
            search.close(chat, &status);
            return Ok(Turn::Read);
        }
        let mut page = ordinary::page(&tx, chat, F::LABEL, WindowPart::Before(&before), limit + 1)?;
        let next = page.get(limit).map(|(at, _)| at.place);
        page.truncate(limit);
        let mut found = Vec::new();
        let mut unreadable = 0;
        let checked = u64::try_from(page.len())?;
        let last = page.last().map(|(at, _)| at.clone());
        for (at, spot) in page {
            if let Spot::Ordinary(nr) = &spot
                && search.bounds.get(&chat).is_some_and(|b| *nr > b.base)
            {
                continue;
            }
            match of.has::<F>(
                &tx,
                chat,
                spot,
                &search.query,
                search.missing.entry(chat).or_default(),
            )? {
                Ok(Some(item)) => found.push(((at.place, chat, at), item)),
                Ok(None) => {}
                Err(Unreadable) => unreadable += 1,
            }
        }
        search.found.extend(found);
        search.checked += checked;
        search.missed(chat, unreadable);
        match (last, next) {
            (Some(before), Some(next)) => {
                let walk = search.walks.iter_mut().find(|w| w.chat == chat);
                *walk.context("the walk of a chat")? = Walk { chat, before, next };
            }
            (Some(_) | None, _) => search.leave(chat),
        }
        Ok(Turn::Read)
    }
}

struct Unreadable;

type Look<T> = Result<Result<Option<T>, Unreadable>>;

impl Query {
    fn fits(
        &self,
        row: &Candidate<'_>,
        parent: Option<&[u8]>,
        names: impl FnOnce() -> Option<Vec<String>>,
    ) -> Result<bool, Unreadable> {
        match self {
            Self::Data(filter) => filter.matches(row, parent).ok_or(Unreadable),
            Self::Words(words, place) => {
                if *place != Place::Files && row.text.is_some_and(|text| words.are_in(text)) {
                    return Ok(true);
                }
                if *place == Place::Texts {
                    return Ok(false);
                }
                let names = names().ok_or(Unreadable)?;
                Ok(names.iter().any(|name| words.are_in(name)))
            }
        }
    }
}

impl Source {
    /// The key of the message, if it matches. Quick, without the checks
    /// of a window.
    fn has<F: FeatureDef>(
        &self,
        db: &Connection,
        chat: AudienceId,
        spot: Spot,
        query: &Query,
        missing: &mut Missing,
    ) -> Look<Vec<u8>> {
        let (item, fits) = match spot {
            Spot::Row(row) => {
                let mut stmt = db.prepare(
                    "SELECT i.is_damage,i.item,i.status,t.text,i.data,i.after FROM items i LEFT JOIN item_texts t ON t.row=i.row WHERE i.row=?1",
                )?;
                let mut rows = stmt.query([row])?;
                let r = rows.next()?.context("a row of the page")?;
                if r.get(0)? {
                    return Ok(Err(Unreadable));
                }
                let status = ItemStatus::from_i64(r.get(2)?).unwrap_or(ItemStatus::Damaged);
                match status {
                    ItemStatus::Shown => {}
                    ItemStatus::Deleted => return Ok(Ok(None)),
                    ItemStatus::Failed | ItemStatus::Newer | ItemStatus::Damaged => {
                        return Ok(Err(Unreadable));
                    }
                }
                let text: Option<String> = r.get(3)?;
                let data = r.get_ref(4)?.as_blob()?;
                let after = r.get_ref(5)?.as_blob_or_null()?;
                let item = names::item_key(db, r.get(1)?)?;
                let mut named = None;
                if let Query::Data(filter) = query
                    && let Some(role) = filter.replacement(data)
                {
                    let winner = crate::effective::winner::<F>(db, chat, &item, role, |bytes| {
                        filter.named(bytes)
                    })?;
                    let Some(current) = winner else {
                        return Ok(Err(Unreadable));
                    };
                    named = current;
                }
                let row = Candidate {
                    text: text.as_deref(),
                    data,
                    after,
                    named,
                };
                let fits = self
                    .parent::<F>(db, chat, &row, query, missing)?
                    .and_then(|parent| query.fits(&row, parent.as_deref(), || F::file_names(data)));
                (item, fits)
            }
            Spot::Ordinary(nr) => {
                let Some(entry) = ordinary::by_number(db, chat, nr)? else {
                    return Ok(Err(Unreadable));
                };
                let Some(p) = ordinary::view(&self.registry, F::LABEL, &entry, self.local_author)
                else {
                    return Ok(Err(Unreadable));
                };
                let view = p.view;
                match view.status {
                    ItemStatus::Shown => {}
                    ItemStatus::Deleted => return Ok(Ok(None)),
                    ItemStatus::Failed | ItemStatus::Newer | ItemStatus::Damaged => {
                        return Ok(Err(Unreadable));
                    }
                }
                let named = || match p.files.is_empty() {
                    true => Some(Vec::new()),
                    false => F::file_names(&view.data),
                };
                let item = default_item_key(entry.device, entry.event_id);
                let row = Candidate {
                    text: view.text.as_deref(),
                    data: &view.data,
                    after: view.after.as_deref(),
                    named: None,
                };
                let fits = self
                    .parent::<F>(db, chat, &row, query, missing)?
                    .and_then(|parent| query.fits(&row, parent.as_deref(), named));
                (item, fits)
            }
        };
        Ok(fits.map(|fits| fits.then_some(item)))
    }

    fn verified<F: FeatureDef>(
        &self,
        db: &Connection,
        chat: AudienceId,
        status: ChatStatus,
        item: &[u8],
    ) -> Result<WindowPage, WindowReadError> {
        let context = WindowVerifyCtx {
            network_id: self.network,
            show_damaged: false,
        };
        query_window_conn::<F>(
            db,
            &self.registry,
            chat,
            status,
            Some(item),
            WindowPart::Newest,
            1,
            self.local_author,
            &self.sync,
            Some(context),
        )
    }

    /// The message as a window shows it, if it has the words there too.
    fn check<F: FeatureDef>(
        &self,
        db: &Connection,
        chat: AudienceId,
        status: ChatStatus,
        item: &[u8],
        search: &Search,
    ) -> Look<WindowPage> {
        let page = match self.verified::<F>(db, chat, status, item) {
            Ok(page) => page,
            Err(WindowReadError::StoreIntegrity(_)) => return Ok(Err(Unreadable)),
            Err(error @ WindowReadError::Store(_)) => return Err(error.into()),
        };
        ensure!(page.rows.len() <= 1, "one item with several rows");
        Ok(match page.rows.first() {
            Some(WindowRow::Item {
                view, recipients, ..
            }) => {
                if view.status != ItemStatus::Shown {
                    return Ok(Ok(None));
                }
                let names = || F::file_names(&view.data);
                let row = Candidate {
                    text: view.text.as_deref(),
                    data: &view.data,
                    after: view.after.as_deref(),
                    named: recipients.map(|(_, named)| named),
                };
                let fits = self
                    .parent::<F>(db, chat, &row, &search.query, &mut Missing::default())?
                    .and_then(|parent| search.query.fits(&row, parent.as_deref(), names));
                fits.map(|fits| fits.then_some(page))
            }
            Some(WindowRow::NotShown { .. }) => Err(Unreadable),
            None => Ok(None),
        })
    }
}
