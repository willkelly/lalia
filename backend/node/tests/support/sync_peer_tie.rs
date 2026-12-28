//! Two devices change the same item of every writable feature while apart.
//! Neither has seen the other's change, so both get the same stamp.
use super::*;
use features::Pick;

#[derive(Clone, Copy, Debug)]
pub(super) struct Tie(Pick);

/// Mix entries of a later version and explicit activations among other writes.
pub(super) fn draw_later(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    for draw in [Change::Later, Change::Click] {
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(7)) {
            let at = tc.draw(
                gs::integers::<usize>()
                    .min_value(proof::after_blocks(changes))
                    .max_value(changes.len()),
            );
            changes.insert(at, draw(Pick(tc.draw(gs::integers()))));
        }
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
    pub(super) async fn later(&mut self, mut pick: Pick, totals: &mut Seen) {
        let i = pick.next(self.peers.len());
        first::target(i, format_args!("later version"));
        let p = &self.peers[i];
        let able = ROOMS.into_iter().filter(|r| p.model.writes(*r, p.seed));
        let Some(r) = pick.of(&able.collect::<Vec<_>>()) else {
            return;
        };
        // Only the settings of the first person reach another device, and few of
        // these steps write there. So such a step writes each of the three kinds.
        let picks = if r == Personal {
            let mut kinds = vec![Pick(0), Pick(1), Pick(2)];
            kinds.rotate_left(pick.next(3));
            kinds
        } else {
            vec![pick]
        };
        for pick in picks {
            // Without a poll in the chat the first one asks it.
            loop {
                let event = self.next_event();
                let ask = Ask::Later(pick, None);
                let (_, written, _) = self.send(i, r, Some(event), ask, totals).await.unwrap();
                // Otherwise the half known text stays.
                let mut more = Pick(pick.0.rotate_right(16));
                if written.command == features::HALF_EDIT && more.next(2) == 0 {
                    let target = written.fact.item.as_ref().unwrap();
                    let target = features::personal::message(&target.2).unwrap();
                    self.replace_half(i, r, pick, target, totals).await;
                }
                if written.command != "post" {
                    break;
                }
            }
        }
        // Keep all the later writer draws above. A child can come from
        // another person even before their device receives the root.
        if r != Personal && pick.next(4) == 0 {
            let author = profile::fixture_author(id(self.peers[i].seed));
            let mut writer = i;
            if pick.next(2) == 0
                && let Some(j) = self.peers.iter().position(|p| {
                    p.model.writes(r, p.seed) && profile::fixture_author(id(p.seed)) != author
                })
            {
                writer = j;
            }
            // Each payload already has its time when the command clamps
            // the import. Keep the tie within both writers' clocks.
            let now = self.peers[i].now.min(self.peers[writer].now);
            let mut op = features::AppWrite {
                root: None,
                target: None,
                stamp: features::app_stamp(now),
                size: 16,
                shape: features::Shape::Plain,
            };
            op.root = Some(self.send_app(i, r, op, totals).await);
            op.shape = features::Shape::Ignorable;
            self.send_app(writer, r, op, totals).await;
        }
    }

    /// The later version puts a known text over the half known one, and then the
    /// same person edits here, which is allowed again. By itself this seldom
    /// comes about.
    async fn replace_half(
        &mut self,
        i: usize,
        r: Room,
        pick: Pick,
        target: MessageRef,
        totals: &mut Seen,
    ) {
        let now = self.peers[i].now;
        self.peers[i].set_clock(now.saturating_add(1));
        let event = self.next_event();
        let ask = Ask::Later(pick, Some(target));
        let _ = self.send(i, r, Some(event), ask, totals).await.unwrap();
        let event = self.next_event();
        let id = (r.a(), self.peers[i].message(event));
        let edit = features::edit(id, target, "mine".into(), 0);
        // It is refused if the message is deleted or not here.
        let ask = Ask::Again(&edit, false);
        let _ = self.send(i, r, Some(event), ask, totals).await;
    }

    pub(super) async fn tie(
        &mut self,
        Tie(mut pick): Tie,
        first: usize,
        t: &mut Trace,
        totals: &mut Seen,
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
        let one_person = pair.contains(&0) && pair.contains(&2) && !self.bridge;
        let mut poll = None;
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
            first::note(format_args!("tie peers {pair:?} room {r:?} now {now}"));
            for label in self.features.common(pair.map(|i| &self.peers[i]), home) {
                let [i, other] = pair;
                let q = &self.peers[other];
                let ask = Ask::Shared(label, (id(q.seed), q.now));
                let event = self.next_event();
                let (_, written, _) = self.send(i, r, Some(event), ask, totals).await.unwrap();
                items.push((r, written.fact.item.unwrap()));
            }
            if one_person && !home {
                let event = self.next_event();
                let ask = features::poll((r.a(), self.peers[pair[0]].message(event)));
                let ask = Ask::Again(&ask, false);
                let sent = self.send(pair[0], r, Some(event), ask, totals).await;
                poll = Some((r, sent.unwrap().1.fact.id.1));
            }
        }
        self.drain(first).await;
        self.disconnect(t).await;
        for (r, item) in items {
            let peers = pair.map(|i| &self.peers[i]);
            let (rooms, event) = (SHARED.map(Room::a), self.next_event());
            let (stamp, choices) = self.features.tie(peers, &rooms, &item, event, pick);
            let mut stamps = Vec::new();
            for (n, i) in pair.into_iter().enumerate() {
                let ask = Ask::Change(&item, stamp, choices.map(|p| p[n]));
                let event = self.next_event();
                let (_, written, _) = self.send(i, r, Some(event), ask, totals).await.unwrap();
                stamps.push(written.stamp);
            }
            assert_eq!(stamps[0], stamps[1], "{item:?} on {pair:?}");
        }
        // Who asked closes the poll on their other device. This seldom comes
        // about by itself.
        if let Some((r, target)) = poll {
            let event = self.next_event();
            let close = (r.a(), self.peers[pair[1]].message(event));
            let close = features::close(close, target);
            let ask = Ask::Again(&close, false);
            let sent = self.send(pair[1], r, Some(event), ask, totals).await;
            sent.expect("the poll is here and is the person's own");
        }
        if up {
            self.connect().await;
        }
    }
}
