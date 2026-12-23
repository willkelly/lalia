//! Two devices change the same item of every feature while they are apart.
//! Neither has seen the other's change, so both get the same stamp.
use super::*;
use features::Pick;

#[derive(Clone, Copy, Debug)]
pub(super) struct Tie(Pick);

pub(super) fn draw(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    let at = tc.draw(
        gs::integers::<usize>()
            .min_value(proof::after_blocks(changes))
            .max_value(changes.len()),
    );
    changes.insert(at, Change::Tie(Tie(Pick(tc.draw(gs::integers())))));
}

impl History {
    pub(super) async fn tie(
        &mut self,
        Tie(mut pick): Tie,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        let up = self.connected.is_some();
        if !up {
            self.connect(t).await;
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
        // Both must continue from the later of the two clocks.
        pair.sort_by_key(|&i| std::cmp::Reverse(self.peers[i].now));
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
                let ask = Ask::Shared(label, (id(q.seed), q.now));
                let event = self.next_event();
                let (_, written, _) = self.send(i, r, event, ask, totals).await.unwrap();
                items.push((r, written.fact.item.unwrap()));
            }
        }
        self.drain(first).await;
        self.disconnect(t).await;
        for (r, item) in items {
            let mut stamps = Vec::new();
            for i in pair {
                let ask = Ask::Change(&item);
                let event = self.next_event();
                let (_, written, _) = self.send(i, r, event, ask, totals).await.unwrap();
                stamps.push(written.stamp);
            }
            assert_eq!(stamps[0], stamps[1], "{item:?} on {pair:?}");
        }
        if up {
            self.connect(t).await;
        }
    }
}
