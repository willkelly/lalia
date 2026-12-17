//! Admission credit belongs to a sender account, not a link or device.
//! Times are monotonic milliseconds since this local session began.
use super::Id;
use std::collections::BTreeMap;

pub const MAX_UNREAD: usize = 128;
pub const MAX_UNREAD_BYTES: usize = 512 * 1024;
pub const BATCH: u64 = 30_000;
const INTERVAL: u64 = 100;
const BURST: u64 = 16;

pub fn boundary(now: u64, phase: u64) -> u64 {
    now.saturating_add(BATCH - (now % BATCH + BATCH - phase % BATCH) % BATCH)
}

pub enum Incoming {
    Duplicate,
    Mirror,
    Remote(usize),
}

type Position = (i64, Id);

// Custody consumes ordinary admission credit but is never a chat row.
// Keep it above the entire range of display positions.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Text(Position),
    Custody(Id),
}

struct Charge {
    bytes: usize,
    release: Option<u64>,
}

#[derive(Default)]
pub struct Inbox {
    charges: BTreeMap<Item, Charge>,
    next: u64,
    paced: Option<u64>,
    refund: Option<u64>,
}

impl Inbox {
    /// Called only after checking current authority, including on replays.
    /// No reservation: the caller serializes the append and commit.
    pub fn admit(&mut self, incoming: Incoming, blocked: bool, now: u64) -> bool {
        let Incoming::Remote(bytes) = incoming else {
            return true;
        };
        if blocked
            || self.charges.len() >= MAX_UNREAD
            || self
                .charges
                .values()
                .map(|charge| charge.bytes)
                .sum::<usize>()
                .saturating_add(bytes)
                > MAX_UNREAD_BYTES
        {
            return false;
        }
        let due = self.next.saturating_sub((BURST - 1) * INTERVAL);
        if now < due {
            self.paced = Some(due);
            return false;
        }
        true
    }

    /// Only for committed remote text. Replay reconstructs unread charges
    /// but never reconstructs a previous session's pacing clock.
    pub fn record(&mut self, position: Position, bytes: usize, live: Option<u64>) {
        self.charge(Item::Text(position), bytes, live);
    }

    pub fn hold(&mut self, event: Id, bytes: usize, live: Option<u64>) {
        // A rapid unblock/reblock may re-admit an event while its old
        // charge is still scheduled for release. Never inherit that timer.
        self.charges.remove(&Item::Custody(event));
        self.charge(Item::Custody(event), bytes, live);
    }

    fn charge(&mut self, item: Item, bytes: usize, live: Option<u64>) {
        if let std::collections::btree_map::Entry::Vacant(slot) = self.charges.entry(item) {
            slot.insert(Charge {
                bytes,
                release: None,
            });
            if let Some(now) = live {
                self.next = self.next.max(now).saturating_add(INTERVAL);
            }
        }
    }

    /// Outstanding credit, excluding releases delayed only for pacing.
    pub fn custody(&self, event: Id) -> Option<usize> {
        self.charges
            .get(&Item::Custody(event))
            .filter(|charge| charge.release.is_none())
            .map(|charge| charge.bytes)
    }

    pub fn unread(&self, position: Position) -> bool {
        self.charges
            .get(&Item::Text(position))
            .is_some_and(|charge| charge.release.is_none())
    }

    pub fn unread_through(&self, position: Position) -> bool {
        self.charges
            .range(..=Item::Text(position))
            .any(|(_, charge)| charge.release.is_none())
    }

    /// Local display changes the snapshot immediately. Never postpone the
    /// return of existing credit on repeated or overlapping display events.
    pub fn display(&mut self, position: Position, live: Option<(u64, u64)>) {
        self.refund(Item::Text((i64::MIN, [0; 32])), Item::Text(position), live);
    }

    pub fn discard(&mut self, event: Id, now: u64, phase: u64) {
        let item = Item::Custody(event);
        self.refund(item, item, Some((now, phase)));
    }

    pub fn forget(&mut self, event: Id) {
        self.charges.remove(&Item::Custody(event));
    }

    fn refund(&mut self, first: Item, last: Item, live: Option<(u64, u64)>) {
        if let Some((now, phase)) = live {
            let due = boundary(now, phase);
            for (_, charge) in self.charges.range_mut(first..=last) {
                let release = *charge.release.get_or_insert(due);
                self.refund = Some(self.refund.unwrap_or(release).min(release));
            }
        } else {
            self.charges.retain(|p, _| !(first..=last).contains(p));
        }
    }

    pub fn deadline(&self) -> Option<u64> {
        self.refund.into_iter().chain(self.paced).min()
    }

    pub fn release(&mut self, now: u64) -> bool {
        let refund = self.refund.is_some_and(|due| due <= now);
        let mut displayed = false;
        if refund {
            self.charges.retain(|item, charge| {
                let due = charge.release.is_some_and(|due| due <= now);
                displayed |= due && matches!(item, Item::Text(_));
                !due
            });
            self.refund = self
                .charges
                .values()
                .filter_map(|charge| charge.release)
                .min();
        }
        let paced = self.paced.take_if(|due| *due <= now);
        // The caller schedules an account-free wake on unblock.
        displayed || paced.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    #[test]
    fn custody_is_not_displayed_or_refunded_by_reading_chat() {
        let mut inbox = Inbox::default();
        let end = (i64::MAX, [255; 32]);
        inbox.hold([1; 32], MAX_UNREAD_BYTES - 1, Some(1));
        inbox.record(end, 1, Some(1));
        inbox.display(end, Some((1, 5)));
        assert!(inbox.release(5));
        assert!(!inbox.unread_through(end));
        assert!(inbox.admit(Incoming::Remote(1), false, 5));
        assert!(!inbox.admit(Incoming::Remote(2), false, 5));
        inbox.discard([1; 32], 5, 5);
        assert!(!inbox.release(30_004));
        assert!(!inbox.release(30_005));
        assert!(inbox.admit(Incoming::Remote(2), false, 30_005));
    }

    #[test]
    fn only_a_boundary_returns_credit_even_to_other_devices() {
        let mut inbox = Inbox::default();
        for n in 0..128 {
            inbox.record((n, [0; 32]), 4096, None);
        }
        let display = (20, [0; 32]);
        inbox.display(display, Some((234, 235)));
        assert!(!inbox.unread(display));
        assert!(inbox.unread((21, [0; 32])));
        assert!(!inbox.admit(Incoming::Remote(1), false, 234));
        assert!(inbox.admit(Incoming::Duplicate, true, 234));
        assert!(inbox.admit(Incoming::Mirror, true, 234));
        assert!(!inbox.release(234));
        // The first boundary is due when a second display arrives. The
        // second batch must neither erase the first nor piggyback on it.
        inbox.display((21, [0; 32]), Some((235, 235)));
        assert_eq!(inbox.deadline(), Some(235));
        assert!(inbox.release(235));
        assert!(inbox.admit(Incoming::Remote(4096), false, 235));
        assert_eq!(inbox.deadline(), Some(30_235));
        assert!(!inbox.release(30_234));
        assert!(inbox.release(30_235));
        assert_eq!(inbox.deadline(), None);
    }

    #[test]
    fn repeated_display_never_bypasses_pacing() {
        let mut inbox = Inbox::default();
        for n in 0..16 {
            let p = (n, [0; 32]);
            assert!(inbox.admit(Incoming::Remote(1), false, 42));
            inbox.record(p, 1, Some(42));
            inbox.display(p, Some((42, 43)));
        }
        assert!(inbox.release(43));
        assert!(!inbox.admit(Incoming::Remote(1), false, 43));
        assert_eq!(inbox.deadline(), Some(142));
        assert!(!inbox.release(141));
        assert!(inbox.release(142));
        assert!(inbox.admit(Incoming::Remote(1), false, 142));
        inbox.record((16, [0; 32]), 1, Some(142));
        assert!(!inbox.admit(Incoming::Remote(1), false, 142));
    }

    #[hegel::test(test_cases = 1_000)]
    fn admission_matches_a_bucket_and_individual_display_times(tc: TestCase) {
        let mut inbox = Inbox::default();
        let phase = tc.draw(gs::integers::<u64>().max_value(29_999));
        let mut now = 0;
        // One millisecond earns one hundredth of a message.
        let mut credit = 1600u64;
        let mut waiting_for_credit = false;
        let mut blocked = false;
        let mut rows: Vec<(Position, usize, Option<u64>)> = Vec::new();
        let mut opaque: Vec<(Id, usize, Option<u64>)> = Vec::new();
        let mut boundary = if phase == 0 { 30_000 } else { phase };
        for n in 0..tc.draw(gs::integers::<u8>().min_value(24).max_value(100)) {
            let op = tc.draw(gs::integers::<u8>().max_value(23));
            let position = (
                tc.draw(gs::integers::<i64>().min_value(1).max_value(10)),
                [n; 32],
            );
            match op {
                0 => blocked ^= true,
                1 => {
                    credit = 1600;
                    waiting_for_credit = false;
                    inbox = Inbox::default();
                    rows.retain(|(_, _, read)| read.is_none());
                    for &(p, bytes, _) in &rows {
                        inbox.record(p, bytes, None);
                    }
                    opaque.retain(|(_, _, expired)| expired.is_none());
                    for &(event, bytes, _) in &opaque {
                        inbox.hold(event, bytes, None);
                    }
                }
                2..=4 => {
                    let step = tc.draw(gs::integers::<u64>().max_value(if op == 2 {
                        60_000
                    } else {
                        200
                    }));
                    now += step;
                    credit = (credit + step).min(1600);
                    while boundary <= now {
                        boundary += 30_000;
                    }
                    let previous = rows.len();
                    rows.retain(|(_, _, read)| read.is_none_or(|at| at + 30_000 >= boundary));
                    let paced = waiting_for_credit && credit >= 100;
                    assert_eq!(inbox.release(now), previous != rows.len() || paced);
                    waiting_for_credit &= !paced;
                    opaque
                        .retain(|(_, _, expired)| expired.is_none_or(|at| at + 30_000 >= boundary));
                }
                5..=7 => {
                    inbox.display(position, Some((now, phase)));
                    for (p, _, read) in &mut rows {
                        if *p <= position {
                            read.get_or_insert(now);
                        }
                    }
                }
                8 => assert!(inbox.admit(Incoming::Duplicate, blocked, now)),
                9 => assert!(inbox.admit(Incoming::Mirror, blocked, now)),
                11 | 12 => {
                    for (event, _, expired) in &mut opaque {
                        if op == 11 || tc.draw(gs::booleans()) {
                            inbox.discard(*event, now, phase);
                            expired.get_or_insert(now);
                        }
                    }
                }
                _ => {
                    let bytes = tc.draw(gs::integers::<usize>().min_value(1).max_value(16_384));
                    let used = rows.iter().map(|(_, bytes, _)| *bytes).sum::<usize>()
                        + opaque.iter().map(|(_, bytes, _)| *bytes).sum::<usize>();
                    let custody = op >= 20;
                    let eligible = (custody || !blocked)
                        && rows.len() + opaque.len() < 128
                        && used + bytes <= 524_288;
                    waiting_for_credit |= eligible && credit < 100;
                    let admit = eligible && credit >= 100;
                    assert_eq!(
                        inbox.admit(Incoming::Remote(bytes), blocked && !custody, now),
                        admit
                    );
                    if admit && op != 10 {
                        if custody {
                            inbox.hold(position.1, bytes, Some(now));
                            opaque.push((position.1, bytes, None));
                        } else {
                            inbox.record(position, bytes, Some(now));
                            rows.push((position, bytes, None));
                        }
                        credit -= 100;
                    }
                }
            }
            assert_eq!(
                inbox.unread_through(position),
                rows.iter()
                    .any(|(p, _, read)| *p <= position && read.is_none())
            );
            assert_eq!(inbox.charges.len(), rows.len() + opaque.len());
        }
    }
}
