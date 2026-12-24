//! Who is asked for a file, who gives it and why it waits. A pure state:
//! nothing here is saved, and a new Link starts with new questions.
//!
//! A question stays open until the asker closes it or the Link ends. The
//! giver keeps the answer up to date, so nobody ever asks twice and there is
//! nothing to wait for by the clock.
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
    /// My open questions.
    sources: BTreeMap<FileId, Source>,
    /// The open questions of the peer, with my last answer.
    asked: BTreeMap<FileId, bool>,
}

/// This many questions of mine are open on one Link. Later ones wait until
/// one is closed.
pub const MAX_OPEN: usize = 4096;
/// A peer may have twice as many: the end of an old question can still be on
/// its way behind a new one.
const MAX_ASKED: usize = 2 * MAX_OPEN;

#[derive(Clone, Copy, Debug)]
struct Running {
    link: LinkId,
    file: FileId,
    /// The device has said "yes" since the start, so a refusal is outdated.
    renewed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fetch {
    /// The Link that offered the file. Its end is the end of the fetch: the
    /// device may have started again, and then nobody answers the old one.
    pub link: LinkId,
    pub file: FileId,
    pub size: u64,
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
    /// Nobody wants it any more, a small file goes first, or the Link ended.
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

/// Files up to this size, 20 MB, go first. Larger pictures are not fetched
/// without a click.
pub const SMALL: u64 = 20_000_000;

pub struct Exchange<A> {
    local: DeviceId,
    access: A,
    links: BTreeMap<LinkId, Linked>,
    next: u64,
    /// The chats in which this device has a file to give.
    here: BTreeMap<BlobHash, BTreeSet<AudienceId>>,
    /// Small ones first, then in the order in which the person asked.
    wanted: Vec<(FileId, u64)>,
    fetching: BTreeMap<DeviceId, Running>,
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
            fetching: BTreeMap::new(),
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
    pub fn set_wanted(&mut self, mut wanted: Vec<(FileId, u64)>) {
        wanted.sort_by_key(|w| w.1 > SMALL);
        self.wanted = wanted;
        self.ask();
    }

    /// Everything that this device can give now.
    pub fn set_here(&mut self, here: BTreeSet<FileId>) {
        self.here.clear();
        for file in here {
            self.here.entry(file.hash).or_default().insert(file.chat);
        }
        self.answer();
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

    /// Open and close questions, so that they are the wanted files.
    fn ask(&mut self) {
        let wanted: BTreeSet<_> = self.wanted.iter().map(|w| w.0).collect();
        let mut links = std::mem::take(&mut self.links);
        for (link, linked) in &mut links {
            let Linked { out, sources, .. } = linked;
            sources.retain(|&file, _| {
                let open = wanted.contains(&file) && self.shares(link.peer, file.chat);
                if !open {
                    out.push(Note::Enough(file));
                }
                open
            });
            for &(file, _) in &self.wanted {
                if sources.len() < MAX_OPEN
                    && !sources.contains_key(&file)
                    && self.shares(link.peer, file.chat)
                {
                    sources.insert(file, Source::Asked);
                    out.push(Note::Want(file));
                }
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
            running.renewed |= running.file == file;
        }
        let yes = match note {
            Note::Want(file) => self.has(file) && self.shares(link.peer, file.chat),
            Note::Answer(_, yes) => yes,
            Note::Enough(_) => false,
        };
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
        self.links.get_mut(&link)?.out.pop()
    }

    /// How many notes wait for this Link.
    pub fn unsent(&self, link: LinkId) -> usize {
        self.links.get(&link).map_or(0, |linked| linked.out.len())
    }

    /// Start one more fetch: one device at a time for a file, and one file
    /// at a time from a device. One that has not failed comes first.
    pub fn next_fetch(&mut self) -> Option<Fetch> {
        let fetch = self.wanted.iter().find_map(|&(file, size)| {
            // The same bytes for another chat must not come in between.
            let hash = file.hash;
            if self.fetching.values().any(|r| r.file.hash == hash) {
                return None;
            }
            let ready = |wanted: Source| {
                self.links.iter().find(|(link, linked)| {
                    !self.fetching.contains_key(&link.peer)
                        && linked.sources.get(&file) == Some(&wanted)
                })
            };
            let (link, _) = ready(Source::Yes).or_else(|| ready(Source::Failed))?;
            Some(Fetch {
                link: *link,
                file,
                size,
            })
        })?;
        let running = Running {
            link: fetch.link,
            file: fetch.file,
            renewed: false,
        };
        self.fetching.insert(fetch.link.peer, running);
        Some(fetch)
    }

    /// A fetch still runs over a Link that has ended.
    pub fn has_outlived(&self) -> bool {
        self.fetching.values().any(|r| !self.is_up(r.link))
    }

    /// Whether a running fetch still has a reason. One whose file is here is
    /// just ending. `starts`: another one may start now.
    pub fn goes_on(&self, fetch: Fetch, starts: bool) -> bool {
        let wanted = self.wanted.iter().any(|w| w.0 == fetch.file);
        self.shares(fetch.link.peer, fetch.file.chat)
            && (self.has(fetch.file) || wanted && !(starts && self.steps_aside(fetch)))
    }

    /// A large file makes room for a small one of the same device and goes on
    /// after it, so that pictures never wait for a film.
    fn steps_aside(&self, fetch: Fetch) -> bool {
        let can_give = |file: FileId| {
            !self.fetching.values().any(|r| r.file.hash == file.hash)
                && self.links.iter().any(|(link, linked)| {
                    let source = linked.sources.get(&file);
                    link.peer == fetch.link.peer
                        && matches!(source, Some(Source::Yes | Source::Failed))
                })
        };
        let mut small = self.wanted.iter().filter(|w| w.1 <= SMALL);
        fetch.size > SMALL && small.any(|w| can_give(w.0))
    }

    pub fn finished(&mut self, peer: DeviceId, outcome: Outcome) {
        let Some(Running { file, renewed, .. }) = self.fetching.remove(&peer) else {
            return;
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
                (Outcome::Wrong, _) => Source::Wrong,
                (_, source) if renewed => source,
                // The answer that says so is on its way.
                (Outcome::Refused, Source::Yes | Source::Failed) => Source::No,
                (Outcome::Lost { progress: false }, Source::Yes) => Source::Failed,
                (Outcome::Lost { progress: false }, Source::Failed) => Source::Silent,
                (_, source) => source,
            };
        }
    }

    /// The person did something that could help.
    pub fn retry(&mut self) {
        for linked in self.links.values_mut() {
            hope(&mut linked.sources);
        }
    }

    pub fn moment(&self, file: FileId) -> Moment {
        if let Some((&peer, _)) = self.fetching.iter().find(|(_, r)| r.file == file) {
            return Moment::Fetching(peer);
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

    pub fn wanted(&self) -> &[(FileId, u64)] {
        &self.wanted
    }
}

/// Its connections may work again.
fn hope(sources: &mut BTreeMap<FileId, Source>) {
    for source in sources.values_mut() {
        if matches!(source, Source::Failed | Source::Silent) {
            *source = Source::Yes;
        }
    }
}
