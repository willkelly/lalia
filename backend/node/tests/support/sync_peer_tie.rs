//! Two devices change the same item of every feature while they are apart.
//! Neither has seen the other's change, so both get the same stamp.
use super::*;
use features::Pick;

#[derive(Clone, Copy, Debug)]
pub(super) struct Tie(Pick);

/// One device writes an entry of a later version, wherever it may write.
pub(super) fn draw_later(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(proof::after_blocks(changes))
                .max_value(changes.len()),
        );
        changes.insert(at, Change::Later(Pick(tc.draw(gs::integers()))));
    }
}

pub(super) fn draw(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    let at = tc.draw(
        gs::integers::<usize>()
            .min_value(proof::after_blocks(changes))
            .max_value(changes.len()),
    );
    changes.insert(at, Change::Tie(Tie(Pick(tc.draw(gs::integers())))));
}

impl History {
    pub(super) async fn later(&mut self, mut pick: Pick, totals: &mut Totals) {
        let i = pick.next(self.peers.len());
        let p = &self.peers[i];
        let able = ROOMS.into_iter().filter(|r| p.model.writes(*r, p.seed));
        let Some(r) = pick.of(&able.collect::<Vec<_>>()) else {
            return;
        };
        let event = self.next_event();
        let sent = self.send(i, r, Some(event), Ask::Later(pick), totals).await;
        assert!(sent.is_some());
    }

    pub(super) async fn tie(
        &mut self,
        Tie(mut pick): Tie,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        let up = self.connected.is_some();
        if !up {
            self.connect().await;
        }
        self.drain(first).await;
        // Mostly the two devices of one person. Only they share its settings,
        // and can change the posts of each other.
        let mut pair = match pick.next(4) {
            _ if self.peers.len() == 2 => [0, 1],
            0 => [0, 1],
            1 => [1, 2],
            _ => [0, 2],
        };
        // A change need not beat the one of another person. Only with the same
        // clock do both get the same stamp in every case.
        pair.sort_by_key(|&i| std::cmp::Reverse(self.peers[i].now));
        let now = self.peers[pair[0]].now;
        self.peers[pair[1]].set_clock(now);
        let room = pick.next(SHARED.len());
        let mut items = Vec::new();
        for (home, rooms) in [(false, &SHARED[..]), (true, &[Personal])] {
            let both = |r: &Room| {
                let writes = |i: usize| {
                    let p = &self.peers[i];
                    pair.iter().all(|&j| p.model.writes(*r, self.peers[j].seed))
                };
                pair.into_iter().all(writes)
            };
            let able: Vec<_> = rooms.iter().copied().filter(both).collect();
            if able.is_empty() {
                continue;
            }
            let r = able[room % able.len()];
            for label in self.features.common(pair.map(|i| &self.peers[i]), home) {
                let [i, other] = pair;
                let q = &self.peers[other];
                let version = features::Version::of(q);
                let ask = Ask::Shared(label, (id(q.seed), q.now), &version);
                let event = self.next_event();
                let (_, written, _) = self.send(i, r, Some(event), ask, totals).await.unwrap();
                items.push((r, written.fact.item.unwrap()));
            }
        }
        self.drain(first).await;
        self.disconnect(t).await;
        for (r, item) in items {
            let peers = pair.map(|i| &self.peers[i]);
            let (rooms, event) = (SHARED.map(Room::a), self.next_event());
            let stamp = self.features.tie(peers, &rooms, &item, event, pick);
            let mut stamps = Vec::new();
            for i in pair {
                let ask = Ask::Change(&item, stamp);
                let event = self.next_event();
                let (_, written, _) = self.send(i, r, Some(event), ask, totals).await.unwrap();
                stamps.push(written.stamp);
            }
            assert_eq!(stamps[0], stamps[1], "{item:?} on {pair:?}");
        }
        if up {
            self.connect().await;
        }
    }
}
