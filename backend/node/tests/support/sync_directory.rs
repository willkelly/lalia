//! One comparison set at each commit. Between full independent folds, check
//! the exact single-id delta, including all untouched boundaries and lanes.
use super::*;
use lalia_core::sync::Chunk;
use lalia_proto::sync::{Key, Range};

fn chunk(lower: Key, ranks: &[Rank]) -> Chunk {
    Chunk {
        lower,
        count: u64::try_from(ranks.len()).unwrap(),
        state: order::lanes(ranks),
    }
}

impl DirectoryHistory {
    pub(super) fn contains(&self, i: usize) -> bool {
        let key = order::key(self.posts[i].rank);
        let upper = self.posts.get(i + 1).map(|p| order::key(p.rank));
        let range = Range::new(Set::Entries, Some(key), upper).unwrap();
        let db = self.store.sync().unwrap();
        let (keys, work) =
            order::measured(&self.store, || db.keys(self.chat, range, None, 2).unwrap());
        assert_eq!(work.rows, u64::try_from(keys.len()).unwrap());
        assert!(keys.iter().all(|&(k, _)| k == key) && keys.len() < 2);
        !keys.is_empty()
    }

    pub(super) fn transition(&mut self, before: &[Chunk], after: &[Chunk], i: usize) {
        let rank = self.posts[i].rank;
        let inserted = self.contains(i);
        assert_eq!(inserted, self.included[i].is_some());
        let mut expected = before.to_vec();
        if before.is_empty() {
            assert!(inserted);
            expected.push(chunk(Set::Entries.minimum(), &[rank]));
        } else {
            let pos = before.partition_point(|r| r.lower <= order::key(rank)) - 1;
            let row = &mut expected[pos];
            row.count = if inserted {
                row.count + 1
            } else {
                row.count - 1
            };
            let contribution = order::lanes(&[rank]);
            assert_eq!(row.state.len(), contribution.len());
            for (lane, term) in row
                .state
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(contribution.as_chunks::<2>().0)
            {
                let old = u16::from_le_bytes(*lane);
                let term = u16::from_le_bytes(*term);
                *lane = if inserted {
                    old.wrapping_add(term)
                } else {
                    old.wrapping_sub(term)
                }
                .to_le_bytes();
            }
            if row.count == 0 && before.len() == 1 {
                expected.clear();
            } else if row.count > 2000 || (row.count < 500 && before.len() > 1) {
                // Reconstruct the entire affected interval from the original
                // signed inputs. Prefer the right sibling even in the middle.
                let left = if inserted {
                    pos
                } else {
                    pos.min(before.len() - 2)
                };
                let end = left + if inserted { 1 } else { 2 };
                let lo = before[left].lower;
                let ranks: Vec<_> = self
                    .live()
                    .into_iter()
                    .filter(|&r| {
                        order::key(r) >= lo
                            && before.get(end).is_none_or(|c| order::key(r) < c.lower)
                    })
                    .collect();
                assert_eq!(
                    u64::try_from(ranks.len()).unwrap(),
                    expected[left..end].iter().map(|r| r.count).sum::<u64>()
                );
                assert!(ranks.len() <= 2499);
                let replacement = if ranks.len() <= 2000 {
                    vec![chunk(lo, &ranks)]
                } else {
                    let (a, b) = ranks.split_at(ranks.len() / 2);
                    vec![chunk(lo, a), chunk(order::key(b[0]), b)]
                };
                drop(expected.splice(left..end, replacement));
            }
        }
        assert_eq!(after, expected, "changed rank {i}");
        let event = match (before.len(), after.len()) {
            (0, 1) => "insert",
            (1, 0) => "removeLast",
            (1, 1) if inserted => "insertBelowSplit",
            (1, 1) => "removeNonlast",
            (n, m) if m > n => "split",
            (2, 1) => "mergeFinalTwo",
            (n, m) if !inserted => {
                let pos = before.partition_point(|r| r.lower <= order::key(rank)) - 1;
                match (before[pos].count, pos + 1 < n, m < n) {
                    (501, _, false) => "removeTo500",
                    (500, true, true) => "mergeRightKeepMany",
                    (500, false, true) => "mergeLeftKeepMany",
                    (500, true, false) => "redistributeRight",
                    (500, false, false) => "redistributeLeft",
                    _ => return,
                }
            }
            _ => return,
        };
        self.trace.observed(
            "S",
            "directory",
            order::state(before),
            event,
            order::state(after),
        );
    }

    pub(super) fn rollback(&mut self, i: usize) {
        let before = order::directory(&self.store, self.chat, Set::Entries);
        let post = &self.posts[i];
        let read = |store: &CoreStore| {
            let db = store.sync().unwrap();
            let row = db.record(self.chat, post.id()).unwrap();
            (
                row.as_ref().and_then(|r| r.sequence),
                row.map(|r| (r.damage, r.received_ms, r.raw)),
                db.high_water(self.chat).unwrap(),
            )
        };
        let (saved, _) = order::measured(&self.store, || read(&self.store));
        assert_eq!(saved.0, self.included[i]);
        let plan = if saved.0.is_some() {
            post.damage()
        } else {
            post.receive(false)
        };
        self.store.set_fault(StoreFault::FailNextCommit(
            "directory split rollback".into(),
        ));
        self.store.start_live_measurement().unwrap();
        let failure = self.store.commit_tx_plan(&plan).unwrap_err();
        self.writes
            .record(self.store.finish_live_measurement().unwrap());
        self.shares.check(&self.store);
        assert!(
            failure.to_string().contains("directory split rollback"),
            "{failure:?}"
        );
        assert_eq!(order::measured(&self.store, || read(&self.store)).0, saved);
        let after = order::directory(&self.store, self.chat, Set::Entries);
        assert_eq!(after, before);
        if before.len() > 1 {
            self.trace.observed(
                "S",
                "directory",
                order::state(&before),
                "rollback",
                order::state(&after),
            );
        }
    }

    pub(super) fn exact_thresholds(&mut self) {
        // Fill the last sole chunk at the left, then split in the middle.
        self.change(0..251, true);
        self.check(&[2000], &[]);
        self.rollback(2000);
        self.check(&[2000], &[]);
        self.change(2000..2001, true);
        self.check(&[1000, 1001], &[1499]);
        // With a right neighbour of 1501 the removal merges. One extra
        // neighbour key forces a median split of the same 499-key prefix.
        self.change(2001..2501, true);
        self.change(0..251, false);
        self.change(750..999, false);
        self.check(&[500, 1501], &[1499]);
        self.change(999..1000, false);
        self.check(&[2000], &[]);
        self.change(0..1, true);
        self.check(&[1000, 1001], &[1999]);
        self.change(3000..3501, true);
        self.change(1000..1500, false);
        self.check(&[500, 1502], &[1999]);
        self.change(1500..1501, false);
        self.check(&[1000, 1001], &[2500]);
        // Repeat both totals with only a left neighbour available.
        self.change(999..1501, true);
        self.change(2500..3001, false);
        self.check(&[1502, 500], &[2500]);
        self.change(3001..3002, false);
        self.check(&[1000, 1001], &[1998]);
        self.change(1..502, true);
        self.change(1998..2499, false);
        self.check(&[1501, 500], &[1998]);
        self.change(2499..2500, false);
        self.check(&[2000], &[]);

        // Grow the two outside chunks all the way to 2K. Exclude only
        // the first and last keys, with one entire directory row inside.
        self.change(0..502, false);
        self.change(999..1000, false);
        self.change(1998..3002, true);
        self.change(3501..5000, true);
        self.change(0..1000, true);
        self.check(&[2000, 1000, 2000], &[2000, 3000]);
        self.range(1, 4999);
    }
}
