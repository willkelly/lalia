//! A person looks at a chat on one of their devices, down to some row.
use super::*;
use lalia_node::UnreadCount;

impl History {
    /// Whether anything new was seen.
    pub(super) async fn read_to(
        &mut self,
        i: usize,
        r: Room,
        row: Pick,
        [part, before]: [bool; 2],
        totals: &mut Seen,
    ) -> bool {
        let p = &self.peers[i];
        // While the settings prepare, nobody knows what is unread.
        let open = |r: Room| p.model.reads(r, p.seed) && self.features.ready(p, r.a());
        if !open(r) || !open(Personal) {
            return false;
        }
        // The page can be older than what the store has by now.
        let Some((arrival, held)) = p.app.shown(r, before) else {
            return false;
        };
        let mut risen = self.features.look(p, r.a(), arrival, held, row);
        let now = self.features.could_be_unread(p, r.a());
        let old = now
            .iter()
            .any(|(key, counted)| held.get(key) != Some(counted));
        self.features
            .seen
            .many("read an old page", usize::from(old));
        // Each writer has an entry of its own. The app can end between two.
        if part {
            risen.truncate(1);
        }
        for &seen in &risen {
            let event = self.next_event();
            let id = (Personal.a(), self.peers[i].message(event));
            let mark = features::seen(id, r.a(), seen);
            let sent = self.send(i, Personal, Some(event), Ask::Again(&mark, false), totals);
            assert!(sent.await.is_some());
        }
        !risen.is_empty()
    }

    /// The person reads each chat to its end on one device. Then nothing is
    /// unread there, nor on their other device once both have the same.
    pub(super) async fn read_all(&mut self, first: usize, totals: &mut Seen) {
        // Device 2 belongs to somebody else.
        let own: Vec<_> = (0..self.peers.len())
            .filter(|&i| self.peers[i].seed != 2)
            .filter(|&i| self.peers[i].model.writes(Personal, self.peers[i].seed))
            .collect();
        let Some(&at) = own.get(first % own.len().max(1)) else {
            return;
        };
        self.drain(first).await;
        for r in SHARED {
            self.look(at);
            self.read_to(at, r, Pick(0), [false; 2], totals).await;
        }
        self.drain(first).await;
        self.check(true);
        for r in SHARED {
            for p in own.iter().map(|&i| &self.peers[i]) {
                if p.model.reads(r, p.seed) && self.peers[at].model.reads(r, self.peers[at].seed) {
                    let count = p.node.chat_state(r.a()).unwrap().1;
                    let who = (p.seed, self.peers[at].seed);
                    assert_eq!(
                        count,
                        UnreadCount::Known(0),
                        "(at, read by) {who:?} in {r:?}"
                    );
                }
            }
        }
    }
}
