//! The clocks of the devices disagree, jump and stand still. Every check of
//! the history then compares what each device shows with one model, which
//! knows neither the receiver nor its clock.
use super::*;

const START: i64 = 3_600_000;
const DAY: i64 = 24 * 3_600_000;
const MAX: i64 = lalia_proto::chat::MAX_ORDER_TIMESTAMP_MS;

/// Add clock jumps before writes which the schedule already has.
pub(super) fn draw(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    let time = || {
        let offset = tc.draw(gs::sampled_from(vec![
            0,
            1,
            12,
            1000,
            59 * 60_000,
            DAY - 1,
            DAY,
            DAY + 1,
            365 * DAY,
        ]));
        match tc.draw(gs::integers::<u8>().max_value(15)) {
            // The last one that can be signed, and what a clock can show
            // beyond it.
            0 => tc.draw(gs::sampled_from(vec![MAX, MAX + 1, i64::MAX])),
            1 => MAX - 1,
            2 => 0,
            3..=8 => START - offset,
            _ => START + offset,
        }
    };
    for change in std::mem::take(changes) {
        let (Change::Post(i, _) | Change::Private(i, _)) = change else {
            changes.push(change);
            continue;
        };
        if tc.draw(gs::integers::<u8>().max_value(2)) != 1 {
            changes.push(change);
            continue;
        }
        // Also after a clock stood at the end, the device can write.
        changes.push(Change::Clock(i, time()));
        changes.push(change);
    }
}

impl History {
    /// A rebuild of every chat ends with the same lists.
    pub(super) async fn rebuild(&mut self, first: usize) {
        for p in &self.peers {
            for r in p.rooms() {
                p.node.rebuild(r.a()).await.unwrap();
            }
        }
        self.drain(first).await;
    }
}

impl History {
    /// A device learns the rest of the features while its clock is behind
    /// what waits for them. It can write at once, above what it has read. As
    /// soon as it has read the others, its next item stands above all that are
    /// not a day or more ahead.
    pub(super) async fn learn(
        &mut self,
        i: usize,
        first: usize,
        t: &mut Trace,
        totals: &mut Totals,
    ) {
        let p = &self.peers[i];
        let now = p.now;
        let mut waiting = Vec::new();
        for r in p.rooms() {
            if r == Personal || !p.model.writes(r, p.seed) {
                continue;
            }
            for (label, (places, create)) in self.features.places(p, r.a()) {
                let near = places.into_iter().filter(|&p| p < START + DAY).max();
                if let (Some(top), Some(id)) = (near, create)
                    && p.core.features.iter().all(|f| f.label != label)
                {
                    waiting.push((r, label, top, id));
                }
            }
        }
        self.restart(i, t).await;
        let mut early = Vec::new();
        for &(r, label, top, id) in &waiting {
            self.peers[i].set_clock((top - 1).clamp(0, START));
            let written = self.copy(i, r, id, totals).await;
            if written.early {
                assert!(written.stamp <= top);
                early.push((r, label, id));
            }
        }
        if self.connected.is_none() {
            self.connect().await;
        }
        self.drain(first).await;
        for (r, label, id) in early {
            let (places, _) = &self.features.places(&self.peers[i], r.a())[&label];
            let near = places.iter().filter(|&&p| p < START + DAY);
            let top = *near.max().unwrap();
            self.peers[i].set_clock((top - 1).clamp(0, START));
            let written = self.copy(i, r, id, totals).await;
            assert!(
                !written.early && written.stamp > top,
                "{label:?} in {r:?} on {i}: {} with {top} at {}, {}",
                written.stamp,
                self.peers[i].now,
                written.early
            );
            self.features.seen.above += 1;
        }
        self.peers[i].set_clock(now);
        self.drain(first).await;
    }

    async fn copy(
        &mut self,
        i: usize,
        r: Room,
        of: features::Id,
        totals: &mut Totals,
    ) -> features::Written {
        let event = self.next_event();
        let fact = self
            .features
            .copy(of, (r.a(), self.peers[i].message(event)));
        let sent = self
            .send(
                i,
                r,
                Some(event),
                features::Ask::Again(&fact, false),
                totals,
            )
            .await;
        sent.unwrap().1
    }
}

impl Peer {
    pub(super) fn set_clock(&mut self, now: i64) {
        self.clock.set_ms(now);
        self.now = now;
        self.clocks.insert(now);
    }
}
