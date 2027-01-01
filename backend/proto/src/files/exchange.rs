//! Who is asked for a file, who gives it and why it waits. A pure state:
//! nothing here is saved, and a new Link starts with new questions.
//!
//! A question stays open until the asker closes it or the Link ends. The
//! giver keeps the answer up to date, so nobody ever asks twice and there is
//! nothing to wait for by the clock.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use super::notes::{FileId, Note, Outbox};
use crate::ids::{AudienceId, BlobHash, DeviceId};
use crate::trust::Trust;

pub trait Access {
    fn reads(&self, device: DeviceId, chat: AudienceId) -> bool;
    /// All of this network.
    fn devices(&self) -> Vec<DeviceId>;
}

impl<A: Access + ?Sized> Access for std::sync::Arc<A> {
    fn reads(&self, device: DeviceId, chat: AudienceId) -> bool {
        (**self).reads(device, chat)
    }

    fn devices(&self) -> Vec<DeviceId> {
        (**self).devices()
    }
}

impl Access for Trust {
    fn reads(&self, device: DeviceId, chat: AudienceId) -> bool {
        self.rights(device, chat).reads
    }

    fn devices(&self) -> Vec<DeviceId> {
        self.roster().known_devices()
    }
}

/// One life of a Link. The next one with the same device is another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LinkId {
    pub peer: DeviceId,
    number: u64,
}

/// What a linked device can do for a file that I want.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Asked,
    No,
    Yes,
    /// Yes, but its last connection ended without a byte.
    Failed,
    /// The next one did too. It is left alone until something changes: its
    /// answer, a byte from this device, a click, or the Link.
    Silent,
    /// Wrong bytes or a wrong size. Its answers do not change that.
    Wrong,
}

#[derive(Debug, Default)]
struct Linked {
    out: Outbox,
    questions: Questions,
    /// My open questions and the wrong answers, which are final on this Link.
    sources: BTreeMap<FileId, Source>,
    /// The open questions of the peer, with my last answer.
    asked: BTreeMap<FileId, bool>,
}

/// A question can be closed, reopened and closed again while the writer
/// is busy. Only what it has actually taken tells us if a close is due.
#[derive(Debug, Default)]
struct Questions {
    sent: BTreeSet<FileId>,
    closing: BTreeSet<FileId>,
}

impl Questions {
    fn want(&mut self, out: &mut Outbox, file: FileId) {
        self.closing.remove(&file);
        // Ask again on reopening: the previous answer may have been ignored.
        out.push(Note::Want(file));
    }

    fn close(&mut self, out: &mut Outbox, file: FileId) {
        out.drop_question(file);
        if self.sent.contains(&file) {
            self.closing.insert(file);
        }
    }

    fn outgoing(&mut self, out: &mut Outbox) -> Option<Note> {
        // Make room at the peer before handing out any new question.
        if let Some(file) = self.closing.pop_first() {
            self.sent.remove(&file);
            return Some(Note::Enough(file));
        }
        let note = out.pop()?;
        if let Note::Want(file) = note {
            self.sent.insert(file);
        }
        Some(note)
    }
}

/// This many questions of mine are open on one Link. Later ones wait until
/// one is closed.
pub const MAX_OPEN: usize = 4096;
/// A peer may have twice as many: the end of an old question can still be on
/// its way behind a new one.
const MAX_ASKED: usize = 2 * MAX_OPEN;

mod runs;
use runs::Work;
pub use runs::{FileRoute, Grant, PIECE};

#[derive(Debug)]
struct Running {
    fetch: Fetch,
    phase: Phase,
    route: FileRoute,
    work: Work,
    /// Last piece credited since admission, including earlier connections.
    progress: Option<u64>,
    /// The device has said "yes" since the start, so a refusal is outdated.
    renewed: bool,
    /// The disk of the device has not answered it.
    waits: bool,
    /// All its bytes have come.
    saves: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Filling,
    Proving,
    /// Keep the device busy until its task stops, even if the winner
    /// has already finished or failed in the meantime.
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fetch {
    /// A late proof cannot win another attempt on the same Link.
    attempt: u64,
    /// The Link that offered the file. Its end is the end of the fetch: the
    /// device may have started again, and then nobody answers the old one.
    pub link: LinkId,
    pub file: FileId,
    pub size: u64,
    /// A spare source of a large file, after restoring the prefix.
    pub helper: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// All bytes are here and saved.
    Done,
    Refused,
    /// The connection ended, after some bytes or before the first.
    Lost {
        progress: bool,
    },
    Wrong,
    /// This device could not store the bytes. No source is to blame.
    OwnFault,
    /// Nobody wants it any more, another file goes first, or the Link ended.
    Cancelled,
}

/// Why a wanted file is not here yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    Fetching(DeviceId),
    /// Somebody has it, or has not answered yet.
    Waiting,
    /// Every linked device of the chat has said no.
    NobodyHasIt,
    NobodyOnline,
    /// Every other device that may read the chat is linked and has said no.
    NobodyLeft,
    /// Those who have it have something else than the message says.
    Mismatch,
}

/// Why a file is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Turn {
    /// A player needs bytes now. Newer clicks go first, even if their
    /// openings or reads reach the giver in the opposite order.
    Waiting(Reverse<u32>),
    /// A film that somebody watches. Only small files of the next kind go
    /// before it.
    Watched,
    /// The person waits for this one, or sees it.
    First,
    /// Chosen in a shared folder, perhaps with thousands of others.
    Chosen,
    /// House rotates channels on admission. A stream of small posts
    /// must not keep interrupting a larger file.
    House,
    /// It comes because its folder is followed. Nobody clicked on it.
    Followed,
}

/// Files up to this size, 20 MB, go first. Larger pictures are not fetched
/// without a click.
pub const SMALL: u64 = 20_000_000;

impl Turn {
    /// The order for getting room on disk and a turn at the giver.
    pub fn priority(self, size: u64) -> (Self, u8) {
        match self {
            Self::Watched => (Self::First, 1),
            Self::Waiting(_) | Self::House => (self, 0),
            Self::First | Self::Chosen | Self::Followed => (self, if size > SMALL { 2 } else { 0 }),
        }
    }
}

pub struct Exchange<A> {
    local: DeviceId,
    access: A,
    links: BTreeMap<LinkId, Linked>,
    next: u64,
    /// The chats in which this device has a file to give.
    here: BTreeMap<BlobHash, BTreeSet<AudienceId>>,
    /// As `before` says, then in the order in which the person asked.
    wanted: Vec<(FileId, u64, Turn)>,
    /// What each of these devices is asked to have ready. Nothing of it is ever
    /// fetched, whatever the answer (`doc/design/folders.md` 5.6).
    wished: BTreeSet<(DeviceId, FileId)>,
    fetching: BTreeMap<DeviceId, Running>,
    in_call: bool,
    /// Asked for since the last look, and answered with no.
    refused: BTreeSet<BlobHash>,
}

impl<A: Access> Exchange<A> {
    pub fn new(local: DeviceId, access: A) -> Self {
        Self {
            local,
            access,
            links: BTreeMap::new(),
            next: 0,
            here: BTreeMap::new(),
            wanted: Vec::new(),
            wished: BTreeSet::new(),
            fetching: BTreeMap::new(),
            in_call: false,
            refused: BTreeSet::new(),
        }
    }

    /// Both this device and that one may read the chat.
    fn shares(&self, peer: DeviceId, chat: AudienceId) -> bool {
        self.access.reads(self.local, chat) && self.access.reads(peer, chat)
    }

    /// The one rule for giving. The asking device needs a live Link, and
    /// this device must have the file in a chat that both may read.
    pub fn gives(&self, peer: DeviceId, hash: BlobHash) -> bool {
        self.is_linked(peer)
            && self
                .here
                .get(&hash)
                .is_some_and(|chats| chats.iter().any(|&chat| self.shares(peer, chat)))
    }

    /// The chats in which this device may get the file from here.
    pub fn chats_for(&self, peer: DeviceId, hash: BlobHash) -> Vec<AudienceId> {
        let chats = self.here.get(&hash).into_iter().flatten().copied();
        chats.filter(|&chat| self.shares(peer, chat)).collect()
    }

    /// What somebody has newly asked for in vain. It may be back.
    pub fn take_refused(&mut self) -> BTreeSet<BlobHash> {
        std::mem::take(&mut self.refused)
    }

    /// Whether anybody waits for a better answer about this.
    pub fn is_missed(&self, hash: BlobHash) -> bool {
        let mut asked = self.links.values().flat_map(|linked| &linked.asked);
        asked.any(|(file, yes)| file.hash == hash && !yes)
    }

    /// The disk has not answered while this device gets the file, or has now.
    pub fn say_disk(&mut self, peer: DeviceId, hash: BlobHash, waits: bool) {
        for (_, linked) in self.links.iter_mut().filter(|(link, _)| link.peer == peer) {
            let asked = linked
                .asked
                .iter()
                .filter(|(file, yes)| file.hash == hash && **yes);
            for (&file, _) in asked {
                linked.out.push(Note::Disk(file, waits));
            }
        }
    }

    pub fn link_up(&mut self, peer: DeviceId) -> LinkId {
        let number = self.next;
        self.next += 1;
        let link = LinkId { peer, number };
        self.links.insert(link, Linked::default());
        self.ask();
        link
    }

    pub fn link_down(&mut self, link: LinkId) {
        self.links.remove(&link);
    }

    pub fn is_up(&self, link: LinkId) -> bool {
        self.links.contains_key(&link)
    }

    pub fn is_linked(&self, peer: DeviceId) -> bool {
        self.links.keys().any(|h| h.peer == peer)
    }

    /// Everything that this device wants now.
    /// True if it is news.
    pub fn set_wanted(&mut self, mut wanted: Vec<(FileId, u64, Turn)>) -> bool {
        wanted.sort_by_key(before);
        let news = self.wanted != wanted;
        self.wanted = wanted;
        self.ask();
        news
    }

    /// Everything that this device asks others to have ready. True if it is
    /// news.
    pub fn set_wished(&mut self, wished: BTreeSet<(DeviceId, FileId)>) -> bool {
        let news = self.wished != wished;
        self.wished = wished;
        self.ask();
        news
    }

    /// Every open question of a device that may read the chat, if this one
    /// has not got what it asks for.
    pub fn missed(&self) -> Vec<(DeviceId, FileId)> {
        let asked = self.links.iter().flat_map(|(link, linked)| {
            let missed = linked.asked.iter().filter(|(_, yes)| !**yes);
            missed.map(|(&file, _)| (link.peer, file))
        });
        let asked = asked.filter(|(peer, file)| self.shares(*peer, file.chat));
        asked.collect()
    }

    pub fn access(&self) -> &A {
        &self.access
    }

    /// Everything that this device can give now. True if it is news.
    pub fn set_here(&mut self, here: BTreeSet<FileId>) -> bool {
        let before = std::mem::take(&mut self.here);
        for file in here {
            self.here.entry(file.hash).or_default().insert(file.chat);
        }
        self.answer();
        self.here != before
    }

    /// This device cannot give the file now. The next `set_here` tells whether
    /// it can again.
    pub fn withdraw(&mut self, hash: BlobHash) {
        self.here.remove(&hash);
        self.answer();
    }

    pub fn set_access(&mut self, access: A) {
        self.access = access;
        self.answer();
        self.ask();
    }

    fn has(&self, file: FileId) -> bool {
        let chats = self.here.get(&file.hash);
        chats.is_some_and(|chats| chats.contains(&file.chat))
    }

    /// Say again what is no longer true.
    fn answer(&mut self) {
        let mut links = std::mem::take(&mut self.links);
        for (link, linked) in &mut links {
            for (&file, said) in &mut linked.asked {
                let yes = self.has(file) && self.shares(link.peer, file.chat);
                if yes != *said {
                    *said = yes;
                    linked.out.push(Note::Answer(file, yes));
                }
            }
        }
        self.links = links;
    }

    /// Keep the question for a running fetch. A waiting player gets a
    /// question even when thousands are already open. Only an answer
    /// from an eligible source can actually interrupt the fetch.
    fn ask(&mut self) {
        let wanted: BTreeSet<_> = self.wanted.iter().map(|w| w.0).collect();
        let first = self
            .wanted
            .partition_point(|w| matches!(w.2, Turn::Waiting(_)));
        let (waiting, rest) = self.wanted.split_at(first);
        let mut links = std::mem::take(&mut self.links);
        for (link, linked) in &mut links {
            let Linked {
                out,
                sources,
                questions,
                ..
            } = linked;
            let running = self.fetching.get(&link.peer).map(|r| r.fetch.file);
            let running = running.filter(|file| wanted.contains(file));
            let wished = self.wished.iter().filter(|(peer, _)| *peer == link.peer);
            // Displacement of a transfer must not lose its good answer.
            let kept = rest.iter().filter(|w| sources.contains_key(&w.0));
            let order = running
                .into_iter()
                .chain(waiting.iter().map(|w| w.0))
                .chain(wished.map(|(_, file)| *file))
                .chain(kept.map(|w| w.0))
                .chain(rest.iter().map(|w| w.0));
            let mut open = BTreeSet::new();
            let mut new = Vec::new();
            for file in order {
                if sources.get(&file) != Some(&Source::Wrong)
                    && self.shares(link.peer, file.chat)
                    && open.insert(file)
                {
                    if !sources.contains_key(&file) {
                        new.push(file);
                    }
                    if open.len() == MAX_OPEN {
                        break;
                    }
                }
            }
            sources.retain(|&file, source| {
                if *source == Source::Wrong {
                    return wanted.contains(&file) || self.wished.contains(&(link.peer, file));
                }
                if !open.contains(&file) {
                    questions.close(out, file);
                    return false;
                }
                true
            });
            for file in new {
                sources.insert(file, Source::Asked);
                questions.want(out, file);
            }
        }
        self.links = links;
    }

    /// False if the peer asks for more at once than any version of Lalia.
    #[must_use]
    pub fn note(&mut self, link: LinkId, note: Note) -> bool {
        if let Note::Answer(file, true) = note
            && let Some(running) = self.fetching.get_mut(&link.peer)
        {
            running.renewed |= running.fetch.file == file;
        }
        if let Note::Disk(file, waits) = note
            && let Some(running) = self.fetching.get_mut(&link.peer)
            && running.fetch.file == file
        {
            running.waits = waits;
        }
        let yes = match note {
            Note::Want(file) => self.has(file) && self.shares(link.peer, file.chat),
            Note::Answer(_, yes) => yes,
            Note::Enough(_) | Note::Disk(..) => false,
        };
        if let Note::Want(file) = note
            && !yes
            && self.shares(link.peer, file.chat)
        {
            self.refused.insert(file.hash);
        }
        let Some(linked) = self.links.get_mut(&link) else {
            return true;
        };
        match note {
            Note::Want(file) => {
                if linked.asked.len() >= MAX_ASKED && !linked.asked.contains_key(&file) {
                    return false;
                }
                linked.asked.insert(file, yes);
                linked.out.push(Note::Answer(file, yes));
            }
            Note::Enough(file) => {
                linked.asked.remove(&file);
                linked.out.drop_answer(file);
            }
            Note::Disk(..) => {}
            Note::Answer(file, _) => {
                if let Some(source) = linked.sources.get_mut(&file)
                    && *source != Source::Wrong
                {
                    *source = if yes { Source::Yes } else { Source::No };
                }
            }
        }
        true
    }

    /// The next note for this Link.
    pub fn outgoing(&mut self, link: LinkId) -> Option<Note> {
        let linked = self.links.get_mut(&link)?;
        linked.questions.outgoing(&mut linked.out)
    }

    /// How many notes wait for this Link.
    pub fn unsent(&self, link: LinkId) -> usize {
        self.links.get(&link).map_or(0, |linked| {
            linked.out.len() + linked.questions.closing.len()
        })
    }

    /// Give each file a first turn before adding a proof or a range.
    pub fn next_fetch(&mut self, route: impl Fn(DeviceId) -> FileRoute) -> Option<Fetch> {
        let first = self.wanted.iter().filter(|w| !self.fetching(w.0.hash));
        let second = self.wanted.iter().filter(|w| {
            let (file, size, _) = **w;
            let mut same = self
                .fetching
                .values()
                .filter(|r| r.fetch.file.hash == file.hash);
            let Some(r) = same.next() else { return false };
            if r.fetch.file != file || r.fetch.size != size {
                return false;
            }
            if size <= SMALL {
                return r.phase == Phase::Proving && same.next().is_none();
            }
            r.work.restored
                && self
                    .group(file)
                    .all(|other| (!other.work.last || other.waits) && !other.saves)
                && self.group(file).count() < runs::SOURCES
        });
        let (fetch, route) = first.chain(second).find_map(|&(file, size, _)| {
            let helper = size > SMALL && self.fetching(file.hash);
            let candidates = self.links.iter().filter_map(|(&link, linked)| {
                if self.fetching.contains_key(&link.peer) || helper && self.unattended(link.peer) {
                    return None;
                }
                let failed = match linked.sources.get(&file)? {
                    Source::Yes => false,
                    Source::Failed => true,
                    Source::Asked | Source::No | Source::Silent | Source::Wrong => return None,
                };
                let fetch = Fetch {
                    link,
                    file,
                    size,
                    attempt: self.next,
                    helper,
                };
                let path = route(link.peer);
                if helper
                    && (self.yields_to_call(fetch, &path)
                        || self.fetching.values().any(|r| path.competes(&r.route)))
                {
                    return None;
                }
                // Starting what would step aside at once can loop forever.
                self.goes_on(fetch, true).then_some((failed, fetch, path))
            });
            candidates
                .min_by_key(|(failed, _, path)| {
                    (path != &FileRoute::Local, *failed, !path.direct())
                })
                .map(|(_, f, path)| (f, path))
        })?;
        let running = Running {
            fetch,
            route,
            work: Work::new(fetch.helper),
            progress: None,
            phase: if fetch.size > SMALL && !fetch.helper {
                Phase::Filling
            } else {
                Phase::Proving
            },
            renewed: false,
            waits: false,
            saves: false,
        };
        self.next += 1;
        self.fetching.insert(fetch.link.peer, running);
        Some(fetch)
    }

    /// Only the first proof wins a small file. Larger files share the work.
    #[must_use]
    pub fn proved(&mut self, fetch: Fetch) -> bool {
        if !self.is_up(fetch.link) || !self.goes_on(fetch, false) {
            return false;
        }
        let Some(running) = self.fetching.get_mut(&fetch.link.peer) else {
            return false;
        };
        running.phase = Phase::Filling;
        if fetch.size > SMALL {
            running.work.proof = Some(self.next);
            self.next += 1;
            self.share(fetch);
            return true;
        }
        for other in self.fetching.values_mut() {
            if other.fetch.file == fetch.file && other.fetch != fetch {
                other.phase = Phase::Cancelled;
            }
        }
        true
    }

    /// This fetch is past the proof race or restoring a large file.
    pub fn filling(&self, fetch: Fetch) -> bool {
        self.fetching
            .get(&fetch.link.peer)
            .is_some_and(|r| r.fetch == fetch && r.phase == Phase::Filling)
    }

    /// A fetch still runs over a Link that has ended.
    pub fn has_outlived(&self) -> bool {
        self.fetching.values().any(|r| !self.is_up(r.fetch.link))
    }

    /// The fetch from this device has all its bytes and only saves them.
    pub fn saves(&mut self, peer: DeviceId) {
        if let Some(running) = self.fetching.get_mut(&peer) {
            running.saves = true;
        }
    }

    /// Whether a running fetch still has a reason. One that made its file be
    /// here is just ending. If the file came another way, nobody needs the
    /// fetch any more. `starts`: another one may start now.
    pub fn goes_on(&self, fetch: Fetch, starts: bool) -> bool {
        let peer = fetch.link.peer;
        if self
            .fetching
            .get(&peer)
            .is_some_and(|r| r.phase == Phase::Cancelled || r.fetch != fetch)
        {
            return false;
        }
        if self.has(fetch.file) {
            return self.shares(peer, fetch.file.chat)
                && self.fetching.get(&peer).is_some_and(|r| r.saves);
        }
        self.wanted.iter().any(|w| w.0 == fetch.file)
            && self.lacks(fetch.file, peer)
            && !(starts && self.steps_aside(fetch))
    }

    /// If this file is wanted, that device may be asked for it.
    fn lacks(&self, file: FileId, peer: DeviceId) -> bool {
        !self.has(file) && self.shares(peer, file.chat)
    }

    /// A file makes room for one of the same device that goes before it, and
    /// goes on after it. Nothing waits for a file that came by itself.
    fn steps_aside(&self, fetch: Fetch) -> bool {
        let can_give = |file: FileId| {
            self.lacks(file, fetch.link.peer)
                && !self.fetching(file.hash)
                && self.links.iter().any(|(link, linked)| {
                    let source = linked.sources.get(&file);
                    link.peer == fetch.link.peer
                        && matches!(source, Some(Source::Yes | Source::Failed))
                })
        };
        let mine = self.wanted.iter().find(|w| w.0 == fetch.file).map(before);
        let mut earlier = self.wanted.iter().filter(|&w| Some(before(w)) < mine);
        earlier.any(|w| can_give(w.0))
    }

    /// Includes a transfer still syncing its last bytes or recording progress.
    pub fn fetching(&self, hash: BlobHash) -> bool {
        self.fetching.values().any(|r| r.fetch.file.hash == hash)
    }

    /// How many fetches can still affect the store.
    pub fn running(&self) -> usize {
        self.fetching
            .values()
            .filter(|r| r.phase != Phase::Cancelled)
            .count()
    }

    /// No fetch runs, and no answer about a wanted file is on its way.
    pub fn rests(&self) -> bool {
        let asks = |linked: &Linked| {
            let mut sources = self.wanted.iter().filter_map(|w| linked.sources.get(&w.0));
            sources.any(|source| *source == Source::Asked)
        };
        self.fetching.is_empty() && !self.links.values().any(asks)
    }

    pub fn finished(&mut self, peer: DeviceId, outcome: Outcome) {
        let Some(Running {
            fetch,
            renewed,
            phase,
            progress,
            ..
        }) = self.fetching.remove(&peer)
        else {
            return;
        };
        let file = fetch.file;
        let outcome = if phase == Phase::Cancelled {
            Outcome::Cancelled
        } else if progress.is_some() && matches!(outcome, Outcome::Lost { .. }) {
            Outcome::Lost { progress: true }
        } else {
            outcome
        };
        if outcome == Outcome::Done {
            self.wanted.retain(|w| w.0 != file);
        }
        let gave = matches!(outcome, Outcome::Done | Outcome::Lost { progress: true });
        for (_, linked) in self.links.iter_mut().filter(|(h, _)| h.peer == peer) {
            if gave {
                hope(&mut linked.sources);
            }
            let Some(source) = linked.sources.get_mut(&file) else {
                continue;
            };
            *source = match (outcome, *source) {
                (Outcome::Wrong, _) => {
                    // A wrong answer cannot change. Remember it without
                    // spending an open question on it.
                    linked.questions.close(&mut linked.out, file);
                    Source::Wrong
                }
                (_, source) if renewed => source,
                // The answer that says so is on its way.
                (Outcome::Refused, Source::Yes | Source::Failed) => Source::No,
                (Outcome::Lost { progress: false }, Source::Yes) => Source::Failed,
                (Outcome::Lost { progress: false }, Source::Failed) => Source::Silent,
                (_, source) => source,
            };
        }
        // Neither a cancellation nor a wrong answer has to change a row.
        // Refill the place the running question may have held.
        if self.wanted.len() + self.wished.len() >= MAX_OPEN
            && matches!(outcome, Outcome::Wrong | Outcome::Cancelled)
        {
            self.ask();
        }
    }

    /// The person did something that could help.
    pub fn retry(&mut self) {
        for linked in self.links.values_mut() {
            hope(&mut linked.sources);
        }
    }

    /// Whether this device, which gives a file, waits for its own disk.
    pub fn disk_waits(&self, peer: DeviceId) -> bool {
        self.fetching.get(&peer).is_some_and(|r| r.waits)
    }

    pub fn moment(&self, file: FileId) -> Moment {
        if let Some(r) = self
            .fetching
            .values()
            .filter(|r| r.fetch.file == file && r.phase != Phase::Cancelled)
            // Keep showing progress while a helper can fill the file.
            .min_by_key(|r| (r.waits || !r.work.active(), r.fetch.attempt))
        {
            return Moment::Fetching(r.fetch.link.peer);
        }
        let mut moment = Moment::NobodyOnline;
        for (link, linked) in &self.links {
            if !self.shares(link.peer, file.chat) {
                continue;
            }
            match linked.sources.get(&file) {
                None | Some(Source::Asked | Source::Yes | Source::Failed | Source::Silent) => {
                    return Moment::Waiting;
                }
                Some(Source::Wrong) => moment = Moment::Mismatch,
                Some(Source::No) if moment == Moment::NobodyOnline => {
                    moment = Moment::NobodyHasIt;
                }
                Some(Source::No) => {}
            }
        }
        if moment != Moment::Mismatch && self.all_linked(file.chat) {
            moment = Moment::NobodyLeft;
        }
        moment
    }

    fn all_linked(&self, chat: AudienceId) -> bool {
        let mut devices = self.access.devices().into_iter();
        self.access.reads(self.local, chat)
            && devices.all(|d| d == self.local || !self.shares(d, chat) || self.is_linked(d))
    }

    pub fn wanted(&self) -> &[(FileId, u64, Turn)] {
        &self.wanted
    }
}

/// What decides which file is fetched before which.
fn before(&(_, size, turn): &(FileId, u64, Turn)) -> (Turn, u8) {
    turn.priority(size)
}

/// Its connections may work again.
fn hope(sources: &mut BTreeMap<FileId, Source>) {
    for source in sources.values_mut() {
        if matches!(source, Source::Failed | Source::Silent) {
            *source = Source::Yes;
        }
    }
}
