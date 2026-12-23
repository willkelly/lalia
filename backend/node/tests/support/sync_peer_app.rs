//! The app keeps a page on screen until a commit wakes it. A page that
//! changes without its wake would stay wrong until something else happens.
use super::features::Unread;
use super::*;
use lalia_node::{UnreadCount, WindowPage};
use lalia_proto::sync_gate::FeatureLabel;
use tokio::sync::watch;

type Token = lalia_node::sync::app::TimelineToken;

pub(super) struct App {
    state: watch::Receiver<u64>,
    // The first page of each feature in each room.
    pages: BTreeMap<Room, (Token, BTreeMap<FeatureLabel, WindowPage>)>,
    // The list of chats. Settings and read positions change it as well.
    unread: BTreeMap<Room, UnreadCount>,
    /// What the store held when the page was read, as this test knows it.
    /// Absent if something came while the page was read.
    held: BTreeMap<Room, Unread>,
    /// The same of the page before, with its number. A click can still be on it.
    before: BTreeMap<Room, (i64, Unread)>,
}

impl App {
    pub(super) fn new(node: &Node) -> Self {
        Self {
            state: node.watch_state(),
            pages: BTreeMap::new(),
            unread: BTreeMap::new(),
            held: BTreeMap::new(),
            before: BTreeMap::new(),
        }
    }
}

impl App {
    /// The number that the page on screen carries, and what it could show.
    pub(super) fn shown(&self, r: Room, before: bool) -> Option<(i64, &Unread)> {
        if before {
            return self.before.get(&r).map(|(arrival, held)| (*arrival, held));
        }
        let page = self.pages.get(&r)?.1.get(&FeatureLabel::Chat)?;
        let ready = matches!(page.status, ChatStatus::Ready { .. });
        Some((page.arrival, self.held.get(&r)?)).filter(|_| ready)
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
        let mut pages: BTreeMap<_, _> = (p.app.pages.keys())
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
        let app = &mut self.peers[i].app;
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
