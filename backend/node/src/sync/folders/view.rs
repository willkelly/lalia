//! What a view of the shared folders shows: search, filter and order over the
//! lists that are here (`doc/design/folders.md` 11.3 to 11.5). Each list is read
//! from its first to its last file, so there is no index that could differ from
//! it, and only the shown part goes to the app.
use std::cmp::Ordering;
use std::collections::HashMap;

use lalia_core::search::Words;
use lalia_core::{FileRow, is_below};
pub use lalia_proto::files::Change;
use lalia_proto::files::{FolderFile, ListedFile};

use super::get::{Pick, Uses};
use super::lists::{KnownShare, ListState, Seen};
use super::*;
use crate::sync::files::FileState;

/// So many files are read before somebody asks whether the answer is still
/// wanted.
const FILES_AT_ONCE: usize = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// What is new since the lists were last seen.
    WhatsNew,
    All,
    /// What this device got out of shared folders.
    Here,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Film,
    Music,
    Picture,
    Document,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Name,
    Size,
    Date,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub place: Place,
    /// Only in this share, and only below `path`.
    pub share: Option<ShareKey>,
    pub path: String,
    pub words: String,
    pub kind: Option<Kind>,
    pub not_here: bool,
    pub order: Order,
    pub descending: bool,
}

/// A question that a person looks at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub question: Question,
    /// So many rows at most.
    pub limit: usize,
}

/// One shared folder, with what its list does not say.
#[derive(Clone, Copy, Debug)]
pub struct Listed<'a> {
    pub key: &'a ShareKey,
    pub known: &'a KnownShare,
    /// It lies on this device.
    pub own: bool,
    pub person: &'a str,
    /// Why the newest list is not here.
    pub why: Option<&'a FileState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub share: ShareKey,
    pub file: FolderFile,
    pub newer: bool,
    pub change: Option<Change>,
    pub own: bool,
    /// This device has another content of it.
    pub older_here: bool,
    pub used: Option<(FileRow, FileState)>,
}

/// A folder right below the place of the question, or a whole share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inside {
    pub share: ShareKey,
    /// Empty for a whole share.
    pub path: String,
    pub files: usize,
    pub bytes: u64,
    /// Of its newest file.
    pub date_ms: Option<i64>,
    pub here: usize,
    pub new_files: usize,
    pub can_get: usize,
    /// The folder itself is new, so no file of it is.
    pub first: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub question: Question,
    /// The folder of the question is no longer shared.
    pub gone: bool,
    pub files: usize,
    pub bytes: u64,
    pub can_get: usize,
    /// As if no kind was chosen.
    pub kinds: BTreeMap<Kind, usize>,
    pub folders: Vec<Inside>,
    pub rows: Vec<Row>,
    /// Folders of the question whose newest list was not searched, and why it
    /// is not here.
    pub missing: Vec<(ShareKey, ListState, Option<FileState>)>,
    /// The lists of others that this answer was made from.
    pub lists: Vec<(ShareKey, BlobHash)>,
}

/// Somebody has asked something newer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outdated;

#[derive(Clone, Copy)]
struct Hit<'a> {
    /// Its place among the shares.
    at: usize,
    share: &'a Listed<'a>,
    path: &'a str,
    size: u64,
    hash: Option<BlobHash>,
    date_ms: Option<i64>,
    newer: bool,
    change: Option<Change>,
    used: Option<&'a (FileRow, FileState)>,
}

/// By the ending, as the files are not here.
pub fn kind_of(path: &str) -> Kind {
    let ending = path.rsplit('.').next().unwrap_or_default();
    match ending.to_ascii_lowercase().as_str() {
        "mkv" | "mp4" | "webm" | "mov" | "avi" => Kind::Film,
        "mp3" | "flac" | "ogg" | "opus" | "m4a" | "wav" => Kind::Music,
        "jpg" | "jpeg" | "png" | "webp" | "gif" => Kind::Picture,
        "pdf" | "txt" | "md" | "epub" | "docx" | "odt" => Kind::Document,
        _ => Kind::Other,
    }
}

/// Small and large letters alike, and numbers as numbers: the length of a
/// number stands before it.
pub fn name_order(name: &str) -> String {
    let mut key = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        if first.is_ascii_digit() {
            let end = rest.find(|c: char| !c.is_ascii_digit());
            let (number, after) = rest.split_at(end.unwrap_or(rest.len()));
            let number = number.trim_start_matches('0');
            let length = u32::try_from(number.len()).ok().and_then(char::from_u32);
            key.push('0');
            key.push(length.unwrap_or(char::MAX));
            key.push_str(number);
            rest = after;
        } else {
            key.extend(first.to_lowercase());
            rest = &rest[first.len_utf8()..];
        }
    }
    key
}

fn last_piece(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Hit<'_> {
    /// Another content of the file came here before the one that is listed now.
    fn older_here(&self) -> bool {
        self.used.is_some_and(|(row, state)| {
            matches!(state, FileState::Saved(_) | FileState::Here)
                && self.change != Some(Change::Gone)
                && self.hash.is_some_and(|hash| hash != row.file.hash)
        })
    }

    fn is_here(&self) -> bool {
        self.share.own
            || !self.older_here()
                && self.used.is_some_and(|(_, state)| {
                    matches!(state, FileState::Saved(_) | FileState::Here)
                })
    }

    /// `Node::check_folder_picks` says so too, or that it is not ready.
    fn can_get(&self) -> bool {
        !self.share.own
            && !self.newer
            && self.change != Some(Change::Gone)
            && (self.used.is_none() || self.older_here())
    }

    fn row(&self) -> Row {
        let older_here = self.older_here();
        Row {
            share: self.share.key.clone(),
            file: FolderFile {
                path: self.path.to_owned(),
                size: self.size,
                hash: self.hash,
                date_ms: self.date_ms,
            },
            newer: self.newer,
            change: self.change,
            own: self.share.own,
            older_here,
            used: self.used.filter(|_| !older_here).cloned(),
        }
    }
}

impl Inside {
    fn new(share: &Listed<'_>, path: &str) -> Self {
        Self {
            share: share.key.clone(),
            path: path.to_owned(),
            files: 0,
            bytes: 0,
            date_ms: None,
            here: 0,
            new_files: 0,
            can_get: 0,
            first: share.is_first(),
        }
    }

    fn add(&mut self, hit: &Hit<'_>) {
        self.files += 1;
        self.bytes = self.bytes.saturating_add(hit.size);
        self.date_ms = self.date_ms.max(hit.date_ms);
        self.here += usize::from(hit.is_here());
        self.new_files += usize::from(hit.change.is_some());
        self.can_get += usize::from(hit.can_get());
    }
}

impl Listed<'_> {
    /// The person has not seen the folder itself.
    fn is_first(&self) -> bool {
        !self.own && self.known.shown.is_some() && self.known.seen == Seen::Nothing
    }

    /// What "What's new" shows of it: its files, or the folder as one line.
    pub fn new_files(&self) -> usize {
        if self.is_first() {
            1
        } else {
            self.known.news().len()
        }
    }

    fn says(&self, path: &str) -> String {
        format!(
            "{}\n{}/{path}",
            self.person,
            clean_name(&self.known.state.name)
        )
    }
}

impl Question {
    fn is_flat(&self, words: &Words) -> bool {
        self.place != Place::All || self.kind.is_some() || self.not_here || !words.is_empty()
    }

    /// What of `path` lies below the place of the question.
    fn rest<'a>(&self, path: &'a str) -> &'a str {
        let rest = path.strip_prefix(self.path.as_str()).unwrap_or(path);
        rest.strip_prefix('/').unwrap_or(rest)
    }

    /// With the `name_order` of both. Equal ones stand in the order of their
    /// names, also when it goes down.
    fn compare(&self, a: &(String, &Hit<'_>), b: &(String, &Hit<'_>)) -> Ordering {
        let ((name_a, a), (name_b, b)) = (a, b);
        let names = || (name_a, a.path).cmp(&(name_b, b.path));
        let order = match self.order {
            Order::Name => names(),
            Order::Size => a.size.cmp(&b.size),
            Order::Date => a.date_ms.cmp(&b.date_ms),
        };
        let order = if self.descending {
            order.reverse()
        } else {
            order
        };
        let shares = match self.place {
            Place::WhatsNew => a.at.cmp(&b.at),
            Place::All | Place::Here => Ordering::Equal,
        };
        shares.then(order).then_with(names).then(a.at.cmp(&b.at))
    }
}

/// Every file of the place that has the words, before the filters.
fn found<'a>(
    shares: &'a [Listed<'a>],
    uses: &'a Uses,
    question: &Question,
    words: &Words,
    is_wanted: &dyn Fn() -> bool,
) -> Result<Vec<Hit<'a>>, Outdated> {
    let mut hits = Vec::new();
    let mut read = 0;
    for (at, share) in shares.iter().enumerate() {
        let of_share = uses.range((share.key.clone(), String::new())..);
        let used: HashMap<&str, &(FileRow, FileState)> = of_share
            .take_while(|((key, _), _)| key == share.key)
            .map(|((_, path), used)| (path.as_str(), used))
            .collect();
        let news = if share.own {
            Vec::new()
        } else {
            share.known.news()
        };
        let changes: HashMap<&str, Change> = news
            .iter()
            .map(|(listed, change)| (listed.file.path.as_str(), *change))
            .collect();
        let mut add = |hit: Hit<'a>| {
            read += 1;
            if read % FILES_AT_ONCE == 0 && !is_wanted() {
                return Err(Outdated);
            }
            let belongs = match question.place {
                Place::All => true,
                Place::WhatsNew => hit.change.is_some(),
                Place::Here => hit.used.is_some(),
            };
            if belongs
                && is_below(hit.path, &question.path)
                && (words.is_empty() || words.are_in(&share.says(hit.path)))
            {
                hits.push(hit);
            }
            Ok(())
        };
        let of_list = |listed: &'a ListedFile| {
            let path = listed.file.path.as_str();
            Hit {
                at,
                share,
                path,
                size: listed.file.size,
                hash: listed.file.hash,
                date_ms: listed.file.date_ms,
                newer: listed.newer,
                change: changes.get(path).copied(),
                used: used.get(path).copied(),
            }
        };
        let files = &share.known.files;
        files.iter().map(of_list).try_for_each(&mut add)?;
        match question.place {
            Place::All => {}
            Place::WhatsNew => {
                let gone = news.iter().filter(|(_, change)| *change == Change::Gone);
                gone.map(|(listed, _)| of_list(listed))
                    .try_for_each(&mut add)?;
            }
            Place::Here => {
                let is_listed = |path: &str| {
                    let at = files.binary_search_by(|f| f.file.path.as_str().cmp(path));
                    at.is_ok()
                };
                let copies = used.iter().filter(|(path, _)| !is_listed(path));
                let copies = copies.map(|(path, used)| Hit {
                    at,
                    share,
                    path,
                    size: used.0.file.size,
                    hash: Some(used.0.file.hash),
                    date_ms: None,
                    newer: false,
                    change: share.known.shown.map(|_| Change::Gone),
                    used: Some(used),
                });
                copies.into_iter().try_for_each(&mut add)?;
            }
        }
    }
    Ok(hits)
}

/// The answer to one question. The shares stand in the order of the sidebar.
pub fn answer(
    shares: &[Listed<'_>],
    uses: &Uses,
    asked: &Asked,
    is_wanted: &dyn Fn() -> bool,
) -> Result<Answer, Outdated> {
    let question = &asked.question;
    let among: Vec<_> = question.among(shares);
    let words = Words::new(&question.words);
    let is_flat = question.is_flat(&words);
    let mut hits = found(&among, uses, question, &words, is_wanted)?;
    hits.retain(|hit| !question.not_here || !hit.is_here());
    let mut kinds = BTreeMap::new();
    for hit in &hits {
        *kinds.entry(kind_of(hit.path)).or_default() += 1;
    }
    hits.retain(|hit| question.is_kind(hit));

    let mut inside: BTreeMap<(usize, String, &str), Inside> = BTreeMap::new();
    if !is_flat && question.share.is_none() {
        for (at, share) in among.iter().enumerate() {
            inside.insert((at, String::new(), ""), Inside::new(share, ""));
        }
    }
    let mut rows = Vec::new();
    for hit in &hits {
        let path = hit.path;
        let rest = question.rest(path);
        let folder = match rest.split_once('/') {
            _ if is_flat => None,
            _ if question.share.is_none() => Some(""),
            Some((name, _)) => Some(&path[..path.len() - rest.len() + name.len()]),
            None => None,
        };
        match folder {
            None => rows.push((name_order(last_piece(path)), hit)),
            Some(folder) => inside
                .entry((hit.at, name_order(last_piece(folder)), folder))
                .or_insert_with(|| Inside::new(hit.share, folder))
                .add(hit),
        }
    }
    if question.place == Place::WhatsNew {
        for (at, share) in question.first_seen(&among, &words) {
            let mut folder = Inside::new(share, "");
            for hit in &whole(at, share, uses, is_wanted)? {
                folder.add(hit);
            }
            inside.insert((at, String::new(), ""), folder);
        }
    }
    if !is_wanted() {
        return Err(Outdated);
    }
    rows.sort_by(|a, b| question.compare(a, b));
    Ok(Answer {
        question: question.clone(),
        gone: question.share.is_some() && among.is_empty(),
        files: hits.len(),
        bytes: (hits.iter()).fold(0, |sum: u64, hit| sum.saturating_add(hit.size)),
        can_get: hits.iter().filter(|hit| hit.can_get()).count(),
        kinds,
        folders: inside.into_values().collect(),
        rows: rows
            .into_iter()
            .take(asked.limit)
            .map(|(_, hit)| hit.row())
            .collect(),
        missing: (among.iter())
            .filter(|share| share.known.list != ListState::Here)
            .map(|share| (share.key.clone(), share.known.list, share.why.cloned()))
            .collect(),
        lists: (among.iter())
            .filter(|share| !share.own)
            .filter_map(|share| Some((share.key.clone(), share.known.shown?)))
            .collect(),
    })
}

/// Everything that fits the question and can be got, also what no answer has
/// shown. A folder that is new itself counts with all that is in it.
pub fn picks(
    shares: &[Listed<'_>],
    uses: &Uses,
    question: &Question,
) -> Result<Vec<Pick>, Outdated> {
    let among = question.among(shares);
    let words = Words::new(&question.words);
    let always = || true;
    let mut hits = found(&among, uses, question, &words, &always)?;
    hits.retain(|hit| question.is_kind(hit));
    if question.place == Place::WhatsNew {
        for (at, share) in question.first_seen(&among, &words) {
            hits.extend(whole(at, share, uses, &always)?);
        }
    }
    hits.retain(Hit::can_get);
    hits.sort_by_key(|hit| hit.at);
    let picks = hits.iter().map(|hit| Pick {
        key: hit.share.key.clone(),
        path: hit.path.to_owned(),
        size: hit.size,
        hash: hit.hash,
    });
    Ok(picks.collect())
}

/// Everything in one folder.
fn whole<'a>(
    at: usize,
    share: &'a Listed<'a>,
    uses: &'a Uses,
    is_wanted: &dyn Fn() -> bool,
) -> Result<Vec<Hit<'a>>, Outdated> {
    let all = Question {
        place: Place::All,
        share: Some(share.key.clone()),
        path: String::new(),
        words: String::new(),
        kind: None,
        not_here: false,
        order: Order::Name,
        descending: false,
    };
    let of_share = std::slice::from_ref(share);
    let mut hits = found(of_share, uses, &all, &Words::new(""), is_wanted)?;
    hits.iter_mut().for_each(|hit| hit.at = at);
    Ok(hits)
}

impl Question {
    fn among<'a>(&self, shares: &[Listed<'a>]) -> Vec<Listed<'a>> {
        let mine = |share: &&Listed<'a>| self.share.as_ref().is_none_or(|key| key == share.key);
        shares.iter().filter(mine).copied().collect()
    }

    fn is_kind(&self, hit: &Hit<'_>) -> bool {
        self.kind.is_none_or(|kind| kind == kind_of(hit.path))
    }

    /// The folders that are new themselves, by their own name and person.
    fn first_seen<'a>(
        &self,
        among: &'a [Listed<'a>],
        words: &Words,
    ) -> Vec<(usize, &'a Listed<'a>)> {
        let fits = |share: &Listed<'_>| share.is_first() && words.are_in(&share.says(""));
        let among = among.iter().enumerate();
        among.filter(|(_, share)| fits(share)).collect()
    }
}

/// The views that are open on the screen.
#[derive(Default)]
pub(super) struct Views {
    asked: BTreeMap<String, Asked>,
    /// The newest answer to each, maybe still to an older question.
    answers: BTreeMap<String, Arc<Answer>>,
}

impl Node {
    /// These views are open now, and no others. Each has a name.
    pub fn show_folder_views(&self, asked: BTreeMap<String, Asked>) {
        let shares = asked.values().filter_map(|a| a.question.share.clone());
        let opened = shares.collect();
        {
            let views = &mut self.folders.view().views;
            views.answers.retain(|name, _| asked.contains_key(name));
            views.asked = asked;
        }
        self.folders.asks.send_modify(|n| *n = n.wrapping_add(1));
        self.open_folders(opened);
    }

    /// What the open views show. One that is missing has no answer yet.
    pub fn folder_answers(&self) -> BTreeMap<String, Arc<Answer>> {
        self.folders.view().views.answers.clone()
    }

    /// Every file that fits the question and can be got.
    pub fn pick_folder_files(&self, question: &Question) -> Result<Vec<Pick>> {
        let shares = self.shares_in_order()?.context("Lalia is starting")?;
        let picks = picks(&listed(&shares), &self.folder_uses(), question);
        picks.map_err(|Outdated| anyhow::anyhow!("nobody waits for this"))
    }

    /// What can be saved where Lalia saves files. None if the disk does not say.
    pub async fn folder_room(&self) -> Option<u64> {
        let folder = self.folders.view().downloads.clone()?;
        let free = apart(move || {
            // It is made with the first file.
            let there = folder.ancestors().find(|at| at.is_dir())?;
            fs4::available_space(there).ok()
        });
        free.await.ok().flatten()
    }

    /// Every folder that is shared now: those of this person first, then by
    /// person and name. None until that is known.
    pub fn shares_in_order(&self) -> Result<Option<Vec<NamedShare>>> {
        let Some(known) = self.known_shares() else {
            return Ok(None);
        };
        let names = self.directory()?;
        let me = names.roster().device_owner(self.local);
        let named = known.into_iter().map(|(key, known, why)| NamedShare {
            mine: Some(known.member) == me,
            own: known.state.device == self.local,
            person: names
                .member_name(known.member)
                .unwrap_or_default()
                .to_owned(),
            key,
            known,
            why,
        });
        let mut shares: Vec<_> = named.collect();
        shares.sort_by_cached_key(|share| {
            let person = (name_order(&share.person), share.known.member);
            let name = name_order(&clean_name(&share.known.state.name));
            (!share.mine, person, name, share.key.clone())
        });
        Ok(Some(shares))
    }

    /// Answers the open views again whenever a question, a list or a file has
    /// changed.
    pub(in crate::sync) fn start_folder_views(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let mut asks = self.folders.asks.subscribe();
        let mut files = self.watch_files();
        self.tasks.spawn(async move {
            loop {
                let ask = *asks.borrow_and_update();
                let changes = *files.borrow_and_update();
                let Some(node) = weak.upgrade() else { return };
                let reader = node.clone();
                let answered = node.tasks.blocking(move || reader.answer_views(ask));
                match answered.await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::error!(?error, "answer a view of the folders"),
                    Err(error) => tracing::error!(%error, "answer a view of the folders"),
                }
                node.folders.has_answered(ask, changes);
                drop(node);
                let woken = tokio::select! {
                    woken = asks.changed() => woken,
                    woken = files.changed() => woken,
                };
                if woken.is_err() {
                    return;
                }
            }
        });
    }

    fn answer_views(&self, ask: u64) -> Result<()> {
        let asked = self.folders.view().views.asked.clone();
        if asked.is_empty() {
            return Ok(());
        }
        let Some(shares) = self.shares_in_order()? else {
            return Ok(());
        };
        let (shares, uses) = (listed(&shares), self.folder_uses());
        let is_wanted = || *self.folders.asks.borrow() == ask;
        for (name, asked) in asked {
            // The newer question is answered in the next turn.
            let Ok(answer) = answer(&shares, &uses, &asked, &is_wanted) else {
                return Ok(());
            };
            let is_new = {
                let views = &mut self.folders.view().views;
                let still = views.asked.get(&name) == Some(&asked);
                let is_new = still && views.answers.get(&name).is_none_or(|old| **old != answer);
                if is_new {
                    views.answers.insert(name, Arc::new(answer));
                }
                is_new
            };
            if is_new {
                self.files.view_changed();
            }
        }
        Ok(())
    }
}

/// A folder that is shared now, for the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedShare {
    pub key: ShareKey,
    pub known: KnownShare,
    /// Shared by this person, maybe on another device.
    pub mine: bool,
    /// It lies on this device.
    pub own: bool,
    pub person: String,
    /// Why the newest list is not here.
    pub why: Option<FileState>,
}

impl NamedShare {
    pub fn listed(&self) -> Listed<'_> {
        Listed {
            key: &self.key,
            known: &self.known,
            own: self.own,
            person: &self.person,
            why: self.why.as_ref(),
        }
    }
}

fn listed(shares: &[NamedShare]) -> Vec<Listed<'_>> {
    shares.iter().map(NamedShare::listed).collect()
}
