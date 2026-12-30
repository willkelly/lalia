//! The app keeps a page on screen until a commit wakes it. A page that
//! changes without its wake would stay wrong until something else happens.
//!
//! A look reads all pages again unless nothing can have changed them since the
//! last reading: no other connection has committed to the store, as SQLite
//! itself says (`data_version`), and each chat has the same status. A stalled
//! rebuild is the one thing on a page that is only in memory, and the status
//! names it. The keys and rights that a page needs are loaded from the store.
//! If the loaded keys went wrong by themselves, the next commit would show it,
//! not the next look.
//! Nothing on a page depends on the time alone: no reading of a window asks a
//! clock. A feature that shows or hides a row at a time has to add that to
//! `Read`, or a look after `set_clock` would miss it.
//! The wake and the token are what a look tests, so they never decide this.
//! A restart begins with nothing read, and `commands_loss_and_restart` ends each
//! history with a whole look.
use super::features::Unread;
use super::*;
use lalia_node::{UnreadCount, WindowPage};
use lalia_proto::sync_gate::FeatureLabel;
use tokio::sync::watch;

type Token = lalia_node::sync::app::TimelineToken;

/// The data version of a store, and the status of the chats on screen.
type Read = (i64, BTreeMap<Room, ChatStatus>);

pub(super) struct App {
    state: watch::Receiver<u64>,
    // Never writes, so each commit gives it another data version.
    store: rusqlite::Connection,
    // From just before the last time that all pages were read.
    read: Option<Read>,
    // The first page of each feature in each room.
    pages: BTreeMap<Room, (Token, BTreeMap<FeatureLabel, WindowPage>)>,
    // The list of chats. Settings and read positions change it as well.
    unread: BTreeMap<Room, UnreadCount>,
    /// What the store held when the page was read, as this test knows it.
    /// Absent if something came while the page was read.
    held: BTreeMap<Room, Unread>,
    /// The same of the page before, with its number. A click can still be on it.
    before: BTreeMap<Room, (i64, Unread)>,
    /// Asked at one of the last looks, and not yet read to its end.
    pub(super) search: search::Asked,
}

impl App {
    pub(super) fn new(node: &Node, core: &CoreConfig) -> Self {
        let path = core.path.as_deref().unwrap();
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        Self {
            state: node.watch_state(),
            store: rusqlite::Connection::open_with_flags(path, flags).unwrap(),
            read: None,
            pages: BTreeMap::new(),
            unread: BTreeMap::new(),
            held: BTreeMap::new(),
            before: BTreeMap::new(),
            search: search::Asked::default(),
        }
    }

    /// Whether the store has a line about the preparation of this chat.
    pub(super) fn prepared(&self, r: Room) -> bool {
        let sql = "SELECT EXISTS(SELECT 1 FROM chats WHERE chat=?1)";
        let line = self.store.query_row(sql, [r.a().as_bytes()], |r| r.get(0));
        line.unwrap()
    }
}

impl App {
    pub(super) fn saved_volume(&self, member: u8) -> Option<u8> {
        use lalia_proto::ids::MemberId;
        use rusqlite::OptionalExtension;

        let sql = "SELECT v FROM meta WHERE k='voice_volumes'";
        let row = self.store.query_row(sql, [], |r| r.get::<_, Vec<u8>>(0));
        let bytes = row.optional().unwrap()?;
        let volumes: BTreeMap<MemberId, u8> = minicbor::decode(&bytes).unwrap();
        volumes.get(&seed_member(member)).copied()
    }

    pub(super) fn page(&self, r: Room, feature: FeatureLabel) -> &WindowPage {
        &self.pages[&r].1[&feature]
    }

    /// The person leaves the chat. The next look opens it anew.
    pub(super) fn close(&mut self, r: Room) {
        self.pages.remove(&r);
    }

    /// Somebody has changed the file under this chat, and nobody wakes the app
    /// for that. The next look opens the chat anew and reads its number again.
    pub(super) fn tampered(&mut self, r: Room) {
        self.close(r);
        self.unread.remove(&r);
    }

    /// The next look reads every page, whatever the store says.
    pub(super) fn forget(&mut self) {
        self.read = None;
    }

    /// The number that the page on screen carries, and what it could show.
    pub(super) fn shown(&self, r: Room, before: bool) -> Option<(i64, &Unread)> {
        if before {
            return self.before.get(&r).map(|(arrival, held)| (*arrival, held));
        }
        let page = self.pages.get(&r)?.1.get(&FeatureLabel::Chat)?;
        let ready = matches!(page.status, ChatStatus::Ready { .. });
        ready.then_some((page.arrival, self.held.get(&r)?))
    }
}

impl History {
    fn pages(&self, p: &Peer, r: Room) -> BTreeMap<FeatureLabel, WindowPage> {
        let mut pages = self.features.pages(p, r.a());
        for page in pages.values_mut() {
            // The next row to prepare is no part of the progress shown.
            if let ChatStatus::Preparing { next_nr, .. } = &mut page.status {
                *next_nr = 0;
            }
        }
        pages
    }

    /// Read every page, whatever the store says.
    pub(super) fn look_anew(&mut self) {
        for i in 0..self.peers.len() {
            self.peers[i].app.forget();
            self.look(i);
        }
    }

    pub(super) fn look(&mut self, i: usize) {
        let seed = self.peers[i].seed;
        let readable: BTreeSet<_> = ROOMS
            .into_iter()
            .filter(|&r| !self.unreadable(seed, r))
            .collect();
        let app = &mut self.peers[i].app;
        app.pages.retain(|r, _| readable.contains(r));
        app.unread.retain(|r, _| readable.contains(r));
        app.held.retain(|r, _| readable.contains(r));
        app.before.retain(|r, _| readable.contains(r));
        let p = &self.peers[i];
        let unread = |r: Room| p.node.chat_state(r.a()).unwrap().1;
        let token = |r: Room| p.node.timeline_token(r.a()).unwrap();
        // Before the pages, so that a commit during the reading counts as new.
        let version = p
            .app
            .store
            .pragma_query_value(None, "data_version", |r| r.get(0));
        let status = |r: Room| p.node.chat_state(r.a()).unwrap().0;
        let status = p.app.pages.keys().map(|&r| (r, status(r))).collect();
        let read = Some((version.unwrap(), status));
        let mut pages: BTreeMap<_, _> = (p.app.pages.keys())
            .filter(|_| p.app.read != read)
            .map(|&r| (r, (token(r), self.pages(p, r))))
            .collect();
        let counts: BTreeMap<_, _> = p.app.unread.keys().map(|&r| (r, unread(r))).collect();
        // The commit of anything in those pages has already sent its wake.
        let woken = p.app.state.has_changed().unwrap();
        for (&r, (_, page)) in &pages {
            let (seen, old) = &p.app.pages[&r];
            // No screen shows the settings, so nothing wakes the app for them.
            if (!woken && r != Personal) || *seen == token(r) {
                // What arrives without a change to the page leaves its number.
                let mut page = page.clone();
                for (feature, page) in &mut page {
                    page.arrival = old[feature].arrival;
                }
                assert_eq!(&page, old, "no wake for {r:?} at peer {seed}");
            }
        }
        assert!(
            woken || counts == p.app.unread,
            "no wake for the chat list at peer {seed}: {counts:?} {:?}",
            p.app.unread
        );
        self.peers[i].app.state.borrow_and_update();
        let p = &self.peers[i];
        let mut fresh = Vec::new();
        let mut held = BTreeMap::new();
        let mut counts = BTreeMap::new();
        for r in readable {
            let seen = p.node.timeline_token(r.a()).unwrap();
            if p.app.pages.get(&r).is_none_or(|(old, _)| *old != seen) {
                // A page read between two equal tokens is still the page.
                let page = match pages.remove(&r) {
                    Some((before, page)) if before == seen => page,
                    _ => self.pages(p, r),
                };
                let now = self.features.could_be_unread(p, r.a());
                if p.node.timeline_token(r.a()).unwrap() == seen {
                    held.insert(r, now);
                }
                fresh.push((r, (seen, page)));
            }
            if r != Personal {
                counts.insert(r, p.node.chat_state(r.a()).unwrap().1);
            }
        }
        let Peer { app, node, .. } = &mut self.peers[i];
        app.search.look(node);
        app.read = read;
        for (r, _) in &fresh {
            if let Some((arrival, held)) = app.shown(*r, false) {
                let old = (arrival, held.clone());
                app.before.insert(*r, old);
            }
            app.held.remove(r);
        }
        app.held.extend(held);
        app.pages.extend(fresh);
        app.unread = counts;
    }
}
