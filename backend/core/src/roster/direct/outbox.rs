//! Reconstruct from committed local text and receipt records in journal
//! order. Never materialize the product of all messages and all devices.
use super::Id;
use std::collections::BTreeMap;

/// Disjoint, non-adjacent half-open intervals of acknowledged positions.
#[derive(Default, PartialEq, Eq)]
struct Accepted(BTreeMap<usize, usize>);

impl Accepted {
    fn skip(&self, position: usize) -> usize {
        self.0
            .range(..=position)
            .next_back()
            .map_or(position, |(_, &end)| position.max(end))
    }

    fn insert(&mut self, position: usize) {
        let mut start = position;
        if let Some((&left, &end)) = self.0.range(..=position).next_back() {
            if end > position {
                return;
            }
            if end == position {
                start = left;
            }
        }
        // Positions are indices of existing Vec elements.
        let next = position + 1;
        let end = self.0.remove(&next).unwrap_or(next);
        self.0.insert(start, end);
    }
}

#[derive(Default, PartialEq, Eq)]
struct Log {
    events: Vec<Id>,
    accepted: BTreeMap<Id, Accepted>,
}

#[derive(PartialEq, Eq)]
struct Positions {
    account: Id,
    thread: usize,
    mirror: usize,
    sent: bool,
}

impl Log {
    fn append(&mut self, event: Id) -> usize {
        let position = self.events.len();
        self.events.push(event);
        position
    }
}

/// Only locally authored statements have positions. A recipient receipt
/// settles the UI row but never removes work for another device.
#[derive(Default, PartialEq, Eq)]
pub struct Outbox {
    rows: BTreeMap<Id, Positions>,
    threads: BTreeMap<Id, Log>,
    mirrors: Log,
}

#[derive(Clone, Copy)]
pub enum Destination {
    Recipient(Id),
    Mirror,
}

impl Outbox {
    pub fn append(&mut self, event: Id, account: Id) {
        self.rows.entry(event).or_insert_with(|| Positions {
            account,
            thread: self.threads.entry(account).or_default().append(event),
            mirror: self.mirrors.append(event),
            sent: false,
        });
    }

    pub fn last(&self, account: &Id) -> Option<&Id> {
        self.threads.get(account)?.events.last()
    }

    pub fn sent(&self, event: &Id) -> bool {
        self.rows.get(event).is_some_and(|row| row.sent)
    }

    pub fn next(
        &self,
        destination: Destination,
        endpoint: &Id,
        mut cursor: usize,
        mut eligible: impl FnMut(&Id) -> bool,
    ) -> Option<(usize, Id)> {
        let log = match destination {
            Destination::Recipient(account) => self.threads.get(&account)?,
            Destination::Mirror => &self.mirrors,
        };
        let accepted = log.accepted.get(endpoint);
        loop {
            if let Some(ranges) = accepted {
                cursor = ranges.skip(cursor);
            }
            let event = log.events.get(cursor)?;
            cursor += 1;
            if eligible(event) {
                return Some((cursor, *event));
            }
        }
    }

    pub fn needs_receipt(&self, event: &Id, endpoint: &Id, destination: Destination) -> bool {
        let Some(row) = self.rows.get(event) else {
            return false;
        };
        let (log, position) = match destination {
            Destination::Recipient(account) if row.account == account => {
                (&self.threads[&account], row.thread)
            }
            Destination::Recipient(_) => return false,
            Destination::Mirror => (&self.mirrors, row.mirror),
        };
        log.accepted
            .get(endpoint)
            .is_none_or(|ranges| ranges.skip(position) == position)
    }

    /// Replay the recorded role, never infer it from today's roster.
    /// Return whether this is the first recipient acceptance.
    pub fn committed(&mut self, event: &Id, endpoint: Id, recipient: bool) -> Option<bool> {
        let row = self.rows.get_mut(event)?;
        let (log, position) = if recipient {
            (self.threads.get_mut(&row.account)?, row.thread)
        } else {
            (&mut self.mirrors, row.mirror)
        };
        log.accepted.entry(endpoint).or_default().insert(position);
        let first = recipient && !row.sent;
        row.sent |= recipient;
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roster::direct::delivery::Scan;
    use hegel::{TestCase, generators as gs};
    use std::collections::BTreeSet;

    // Two devices on one recipient account, a different recipient, and a
    // mirror. The oracle records individual receipts, never positions.
    const ACCOUNTS: [Option<u8>; 4] = [Some(0), Some(0), Some(1), None];

    #[derive(Default)]
    struct Ledger {
        rows: Vec<(Id, u8)>,
        receipts: BTreeSet<(Id, usize)>,
        blocked: [bool; 2],
        inactive: [bool; 4],
    }

    impl Ledger {
        fn pending(&self, device: usize) -> Vec<Id> {
            self.rows
                .iter()
                .filter_map(|&(id, account)| {
                    (!self.inactive[device]
                        && !self.blocked[usize::from(account)]
                        && ACCOUNTS[device].is_none_or(|peer| peer == account)
                        && !self.receipts.contains(&(id, device)))
                    .then_some(id)
                })
                .collect()
        }

        fn restore(&self) -> Outbox {
            let mut outbox = Outbox::default();
            for &(id, account) in &self.rows {
                outbox.append(id, [account; 32]);
            }
            for &(id, device) in &self.receipts {
                outbox
                    .committed(&id, endpoint(device), ACCOUNTS[device].is_some())
                    .unwrap();
            }
            outbox
        }
    }

    fn endpoint(device: usize) -> Id {
        [u8::try_from(device).unwrap() + 10; 32]
    }

    fn destination(device: usize) -> Destination {
        match ACCOUNTS[device] {
            Some(peer) => Destination::Recipient([peer; 32]),
            None => Destination::Mirror,
        }
    }

    #[hegel::test(test_cases = 1_000)]
    fn each_device_drains_only_its_eligible_backlog(tc: TestCase) {
        let mut ledger = Ledger::default();
        let mut outbox = Outbox::default();
        let mut scans: [Scan; 4] = Default::default();
        let mut delayed = [None; 4];
        let mut epoch = 0;
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(16).max_value(80)) {
            let device = tc.draw(gs::integers::<usize>().max_value(3));
            let account = tc.draw(gs::integers::<u8>().max_value(1));
            let action = tc.draw(gs::integers::<u8>().max_value(13));
            let scan = &mut scans[device];
            let mut ack = None;
            match action {
                0..=3 => {
                    let id = [u8::try_from(ledger.rows.len()).unwrap(); 32];
                    ledger.rows.push((id, account));
                    outbox.append(id, [account; 32]);
                }
                4 => {
                    ledger.blocked[usize::from(account)] ^= true;
                    epoch += 1;
                }
                5 => {
                    ledger.inactive[device] ^= true;
                    delayed[device] = None;
                    *scan = Scan::default();
                }
                6 => {
                    outbox = ledger.restore();
                    scans = Default::default();
                    delayed.fill(None);
                }
                7 => ack = delayed[device].take(),
                _ => {
                    scan.wake(epoch, action == 8, false);
                    if let Some((next, id)) = outbox.next(
                        destination(device),
                        &endpoint(device),
                        scan.cursor(),
                        |id| {
                            let peer = ledger.rows[usize::from(id[0])].1;
                            !ledger.blocked[usize::from(peer)] && !ledger.inactive[device]
                        },
                    ) {
                        assert!(ledger.pending(device).contains(&id));
                        scan.finish(next, action == 9);
                        match action {
                            9 | 10 => {} // interrupted or explicitly deferred
                            11 => delayed[device] = Some(id),
                            _ => ack = Some(id),
                        }
                    }
                }
            }
            if let Some(id) = ack {
                let endpoint = endpoint(device);
                let recipient = ACCOUNTS[device].is_some();
                let first = recipient && !(0..3).any(|d| ledger.receipts.contains(&(id, d)));
                assert_eq!(
                    outbox.needs_receipt(&id, &endpoint, destination(device)),
                    ledger.receipts.insert((id, device))
                );
                assert_eq!(outbox.committed(&id, endpoint, recipient), Some(first));
                assert!(!outbox.needs_receipt(&id, &endpoint, destination(device)));
            }
        }
        for &(id, _) in &ledger.rows {
            assert_eq!(
                outbox.sent(&id),
                (0..3).any(|d| ledger.receipts.contains(&(id, d)))
            );
        }
        // Settle all links. Each device must receive the entire remaining
        // backlog in order, once, even after a crossing or lost reply.
        ledger.blocked.fill(false);
        ledger.inactive.fill(false);
        for (device, scan) in scans.iter_mut().enumerate() {
            let endpoint = endpoint(device);
            scan.wake(epoch, true, false);
            for expected in ledger.pending(device) {
                let (next, id) = outbox
                    .next(destination(device), &endpoint, scan.cursor(), |_| true)
                    .unwrap();
                assert_eq!(id, expected);
                scan.finish(next, false);
                outbox
                    .committed(&id, endpoint, ACCOUNTS[device].is_some())
                    .unwrap();
            }
            assert!(
                outbox
                    .next(destination(device), &endpoint, 0, |_| panic!(
                        "rechecked accepted row"
                    ))
                    .is_none()
            );
        }
    }

    #[test]
    fn late_receipt_closes_a_hole_between_long_accepted_runs() {
        let mut outbox = Outbox::default();
        let account = [3; 32];
        let peer = Destination::Recipient(account);
        let device = [4; 32];
        let id = |n: u32| {
            let mut event = [0; 32];
            event[..4].copy_from_slice(&n.to_be_bytes());
            event
        };
        for n in 0..4096 {
            outbox.append(id(n), account);
            if n != 100 {
                assert_eq!(outbox.committed(&id(n), device, true), Some(true));
            }
        }
        assert_eq!(
            outbox.next(peer, &device, 0, |_| true),
            Some((101, id(100)))
        );
        assert!(outbox.next(peer, &device, 101, |_| true).is_none());
        outbox.committed(&id(100), device, true).unwrap();
        assert_eq!(outbox.threads[&account].accepted[&device].skip(0), 4096);
    }
}
