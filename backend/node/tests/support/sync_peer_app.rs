//! The app keeps a page on screen until a commit wakes it. A page that
//! changes without its wake would stay wrong until something else happens.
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
}

impl App {
    pub(super) fn new(node: &Node) -> Self {
        Self {
            state: node.watch_state(),
            pages: BTreeMap::new(),
            unread: BTreeMap::new(),
        }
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
                assert_eq!(page, old, "no wake for {r:?} at peer {seed}");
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
        let mut counts = BTreeMap::new();
        for r in readable {
            let seen = p.node.timeline_token(r.a()).unwrap();
            if p.app.pages.get(&r).is_none_or(|(old, _)| *old != seen) {
                // A page read between two equal tokens is still the page.
                let page = match pages.remove(&r) {
                    Some((before, page)) if before == seen => page,
                    _ => self.pages(p, r),
                };
                fresh.push((r, (seen, page)));
            }
            if r != Personal {
                counts.insert(r, p.node.chat_state(r.a()).unwrap().1);
            }
        }
        let app = &mut self.peers[i].app;
        app.pages.extend(fresh);
        app.unread = counts;
    }
}
