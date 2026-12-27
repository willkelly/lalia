//! Search in messages: a walk through the lists that a window shows, newest
//! message first, over all chats at once (`doc/design/search.md`). It reads the
//! file on a connection of its own, in short turns, so no save waits for it.
mod words;

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use lalia_contract::{
    ChatStatus, FeatureDef, ItemStatus, WindowCursor, WindowPage, WindowPart, WindowReadError,
    WindowRow, default_item_key,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{AudienceId, NetworkId};
use rusqlite::OpenFlags;

use crate::changes::chat_status;
use crate::db::Connection;
use crate::names;
use crate::ordinary::{self, Spot};
use crate::registry::FeatureRegistry;
use crate::window::{WindowVerifyCtx, query_window_conn};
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

/// A question and how far it has come. A copy goes on from the same place.
#[derive(Clone, Debug)]
pub struct Search {
    words: Words,
    place: Place,
    /// Chats that nobody has looked at yet.
    fresh: Vec<AudienceId>,
    walks: Vec<Walk>,
    /// Messages with the words. They are given out when no chat can bring a newer
    /// one. Of two chats at the same time, the one with the higher id comes first.
    found: BTreeMap<(i64, AudienceId, WindowCursor), Vec<u8>>,
    pub checked: u64,
    /// Messages that no window could show either.
    pub unreadable: u64,
    /// Chats left out, because they are being prepared.
    pub preparing: u64,
}

impl Search {
    pub fn new(words: Words, place: Place, chats: impl IntoIterator<Item = AudienceId>) -> Self {
        Self {
            words,
            place,
            fresh: chats.into_iter().collect(),
            walks: Vec::new(),
            found: BTreeMap::new(),
            checked: 0,
            unreadable: 0,
            preparing: 0,
        }
    }

    /// Whether the words are in the text, or in the name of a file. The names
    /// are only read if that still matters.
    fn fits(
        &self,
        text: Option<&str>,
        names: impl FnOnce() -> Option<Vec<String>>,
    ) -> Result<bool, Unreadable> {
        if self.place != Place::Files && text.is_some_and(|text| self.words.are_in(text)) {
            return Ok(true);
        }
        if self.place == Place::Texts {
            return Ok(false);
        }
        let names = names().ok_or(Unreadable)?;
        Ok(names.iter().any(|name| self.words.are_in(name)))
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
            ChatStatus::Preparing { .. } | ChatStatus::Stalled { .. } => self.preparing += 1,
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
pub struct SearchSource {
    path: PathBuf,
    registry: FeatureRegistry,
    local_author: Option<AuthorId>,
    view_version: u32,
    network: NetworkId,
}

pub struct SearchReader {
    pub(crate) db: Connection,
    of: SearchSource,
    /// The state of the file whose keys are held.
    keys_of: Option<i64>,
}

impl crate::CoreStore {
    pub fn search_source(&self, network: NetworkId) -> Result<SearchSource> {
        let path = self.conn.raw().path().filter(|path| !path.is_empty());
        Ok(SearchSource {
            path: path.context("a store without a file")?.into(),
            registry: self.registry.clone(),
            local_author: self.local_author(),
            view_version: self.view_version(),
            network,
        })
    }
}

impl SearchSource {
    pub fn open(self) -> Result<SearchReader> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::new(rusqlite::Connection::open_with_flags(&self.path, flags)?);
        Ok(SearchReader {
            db,
            of: self,
            keys_of: None,
        })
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
        self.db.health.is_bad()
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
        loop {
            if !go_on() {
                return (hits, End::Dropped);
            }
            match self.turn::<F>(search, pace.turn) {
                Ok(Turn::Read) => {}
                Ok(Turn::Hit(hit)) => hits.push(*hit),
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
        let Self { db, of, keys_of } = self;
        let tx = db.transaction()?;
        // Keys come while it reads. One that is missing beside its message
        // would mean that the store is damaged.
        let saved = Some(tx.query_row("PRAGMA data_version", [], |r| r.get(0))?);
        if *keys_of != saved {
            let book = crate::store::key_book(&tx)?;
            tx.keys.unlock(of.network, &book);
            *keys_of = saved;
        }
        let status = |chat| chat_status(&tx, chat, of.view_version, None);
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
            search.found.pop_last();
            return Ok(match hit {
                Ok(Some(page)) => Turn::Hit(Box::new(Hit { chat, page })),
                Ok(None) => Turn::Read,
                Err(Unreadable) => {
                    search.unreadable += 1;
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
            match of.has::<F>(&tx, chat, spot, search)? {
                Ok(Some(item)) => found.push(((at.place, chat, at), item)),
                Ok(None) => {}
                Err(Unreadable) => unreadable += 1,
            }
        }
        search.found.extend(found);
        search.checked += checked;
        search.unreadable += unreadable;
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

impl SearchSource {
    /// The key of the message, if it has the words. Quick, without the checks
    /// of a window.
    fn has<F: FeatureDef>(
        &self,
        db: &Connection,
        chat: AudienceId,
        spot: Spot,
        search: &Search,
    ) -> Look<Vec<u8>> {
        let fits =
            |status, text: Option<&str>, names: &dyn Fn() -> Option<Vec<String>>| match status {
                ItemStatus::Shown => search.fits(text, names),
                ItemStatus::Deleted => Ok(false),
                ItemStatus::Failed | ItemStatus::Newer | ItemStatus::Damaged => Err(Unreadable),
            };
        let (item, fits) = match spot {
            Spot::Row(row) => {
                let mut stmt = db.prepare(
                    "SELECT i.is_damage,i.item,i.status,t.text,i.data FROM items i LEFT JOIN item_texts t ON t.row=i.row WHERE i.row=?1",
                )?;
                let mut rows = stmt.query([row])?;
                let r = rows.next()?.context("a row of the page")?;
                if r.get(0)? {
                    return Ok(Err(Unreadable));
                }
                let status = ItemStatus::from_i64(r.get(2)?).unwrap_or(ItemStatus::Damaged);
                let text: Option<String> = r.get(3)?;
                let data = r.get_ref(4)?.as_blob()?;
                let fits = fits(status, text.as_deref(), &|| F::file_names(data));
                (names::item_key(db, r.get(1)?)?, fits)
            }
            Spot::Ordinary(nr) => {
                let Some(entry) = ordinary::by_number(db, chat, nr)? else {
                    return Ok(Err(Unreadable));
                };
                let Some(p) = ordinary::view(&self.registry, F::LABEL, &entry, self.local_author)
                else {
                    return Ok(Err(Unreadable));
                };
                let named = || match p.files.is_empty() {
                    true => Some(Vec::new()),
                    false => F::file_names(&p.view.data),
                };
                let item = default_item_key(entry.device, entry.event_id);
                (item, fits(p.view.status, p.view.text.as_deref(), &named))
            }
        };
        Ok(fits.map(|fits| fits.then_some(item)))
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
        let context = WindowVerifyCtx {
            network_id: self.network,
            show_damaged: false,
        };
        let page = query_window_conn::<F>(
            db,
            &self.registry,
            chat,
            status,
            Some(item),
            WindowPart::Newest,
            1,
            self.local_author,
            Some(context),
        );
        let page = match page {
            Ok(page) => page,
            Err(WindowReadError::StoreIntegrity(_)) => return Ok(Err(Unreadable)),
            Err(error @ WindowReadError::Store(_)) => return Err(error.into()),
        };
        ensure!(page.rows.len() <= 1, "one item with several rows");
        Ok(match page.rows.first() {
            Some(WindowRow::Item { view, .. }) => {
                if view.status != ItemStatus::Shown {
                    return Ok(Ok(None));
                }
                let names = || F::file_names(&view.data);
                let fits = search.fits(view.text.as_deref(), names);
                fits.map(|fits| fits.then_some(page))
            }
            Some(WindowRow::NotShown { .. }) => Err(Unreadable),
            None => Ok(None),
        })
    }
}
