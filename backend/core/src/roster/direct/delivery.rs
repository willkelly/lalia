//! Direct delivery is indexed by local append position. Positions never go
//! on the wire and advance independently of durable per-device acceptance.

#[derive(Default)]
pub struct Scan {
    epoch: u64,
    cursor: usize,
    interrupted: Option<usize>,
    recovery_spent: bool,
}

impl Scan {
    /// A new grant, explicit retry or peer readiness renews all offers.
    /// Even an ordinary append can rescue a lost reply on a live link.
    pub fn wake(&mut self, epoch: u64, ready: bool, independent: bool) {
        if independent || epoch != self.epoch {
            self.recovery_spent = false;
        }
        let interrupted = self.interrupted.take();
        if ready || epoch != self.epoch {
            self.cursor = 0;
        } else if let Some(position) = interrupted {
            self.cursor = position;
        }
        self.epoch = epoch;
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// A refusal is a reply, not an interruption. It waits for an explicit
    /// rescan rather than reoffering refused text on every append.
    pub fn finish(&mut self, next: usize, interrupted: bool) {
        debug_assert!(next > self.cursor);
        if interrupted {
            self.interrupted.get_or_insert(next - 1);
        }
        self.cursor = next;
    }

    /// Request at most one fresh negotiation, even if both ends see
    /// repeated resets and each probe wakes the opposite direction.
    pub fn recover(&mut self, accepted: bool) -> bool {
        if self.interrupted.is_some() {
            return !std::mem::replace(&mut self.recovery_spent, true);
        }
        if accepted {
            self.recovery_spent = false;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use std::collections::BTreeSet;

    #[hegel::test(test_cases = 1_000)]
    fn interrupted_rows_survive_ordinary_publishes(tc: TestCase) {
        let mut scan = Scan::default();
        let mut epoch = 0;
        let mut pending = BTreeSet::new();
        let mut interrupted = BTreeSet::new();
        for position in 0..tc.draw(gs::integers::<usize>().min_value(8).max_value(64)) {
            let wake = tc.draw(gs::integers::<u8>().max_value(5));
            if wake == 1 {
                epoch += 1;
            }
            scan.wake(epoch, wake == 2, true);
            pending.insert(position);
            let first = if matches!(wake, 1 | 2) {
                0
            } else {
                interrupted.first().copied().unwrap_or(position)
            };
            let expected: BTreeSet<_> = pending.range(first..).copied().collect();
            interrupted.clear();
            let mut offered = BTreeSet::new();
            while let Some(&row) = pending.range(scan.cursor()..).next() {
                assert!(offered.insert(row));
                let outcome = tc.draw(gs::integers::<u8>().max_value(4));
                scan.finish(row + 1, outcome == 0);
                match outcome {
                    0 => {
                        interrupted.insert(row);
                    }
                    1 => {}
                    _ => {
                        pending.remove(&row);
                    }
                }
            }
            assert_eq!(expected, offered);
            assert_eq!(scan.recover(false), !interrupted.is_empty());
            if !interrupted.is_empty() && tc.draw(gs::booleans()) {
                // Neither our own fresh negotiation nor a peer probe
                // permits endless recovery when post streams keep failing.
                for _ in 0..2 {
                    scan.wake(epoch, true, false);
                    assert_eq!(scan.cursor(), 0);
                    for &row in &pending {
                        scan.finish(row + 1, true);
                    }
                    assert!(!scan.recover(false));
                }
                interrupted.clone_from(&pending);
            }
        }
        scan.wake(epoch, true, false);
        assert_eq!(pending.range(scan.cursor()..).count(), pending.len());
    }
}
