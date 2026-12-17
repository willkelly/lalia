//! Symmetric member links derived solely from the signed active roster.
//! Private contacts never shift another device's position in either ring.
use super::Id;
use lalia::network_routes::MAX_LINKS;
use std::collections::{BTreeMap, BTreeSet};

const ACCOUNTS_EACH_WAY: usize = 3;
const DEVICES_EACH_WAY: usize = 2;
const EXTRA: usize = (2 * ACCOUNTS_EACH_WAY + 1) * 2 * DEVICES_EACH_WAY;
pub(super) const CONTACT_LIMIT: usize = MAX_LINKS - EXTRA;

// Predecessors and successors with wraparound. A small group can overlap.
fn adjacent(keys: &BTreeSet<Id>, center: Id, count: usize) -> BTreeSet<Id> {
    let clockwise = keys.range(center..).chain(keys.range(..center));
    let left = clockwise.clone().rev().filter(|&&id| id != center);
    let right = clockwise.filter(|&&id| id != center);
    left.take(count).chain(right.take(count)).copied().collect()
}

pub(super) fn select(devices: impl Iterator<Item = (Id, Id)>, local: Id) -> BTreeSet<Id> {
    let mut groups = BTreeMap::<Id, BTreeSet<Id>>::new();
    let mut owner = None;
    for (account, endpoint) in devices {
        if endpoint == local {
            owner = Some(account);
        }
        groups.entry(account).or_default().insert(endpoint);
    }
    let Some(owner) = owner else {
        return BTreeSet::new();
    };
    let mut selected = adjacent(&groups[&owner], local, DEVICES_EACH_WAY);
    let accounts = groups.keys().copied().collect();
    for other in adjacent(&accounts, owner, ACCOUNTS_EACH_WAY) {
        // Select representatives of both accounts relative to the opposite
        // account ID. An account with many devices cannot crowd others out.
        if adjacent(&groups[&owner], other, DEVICES_EACH_WAY).contains(&local) {
            selected.extend(adjacent(&groups[&other], owner, DEVICES_EACH_WAY));
        }
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_neighbors_are_mutual_and_one_account_cannot_fill_the_window() {
        let mut devices = BTreeMap::new();
        for i in 1..=30 {
            let count = if i == 5 { 100 } else { 4 };
            for j in 1..=count {
                let mut key = [0; 32];
                key[..2].copy_from_slice(&[j, i]);
                devices.insert(key, [i; 32]);
            }
        }
        let roster = || devices.iter().map(|(&key, &account)| (account, key));
        let links: BTreeMap<_, _> = devices
            .keys()
            .map(|&key| (key, select(roster(), key)))
            .collect();
        for (&device, peers) in &links {
            assert!(!peers.contains(&device));
            assert!(peers.len() <= EXTRA);
            assert!(peers.iter().all(|peer| links[peer].contains(&device)));
            let mut counts = BTreeMap::new();
            for peer in peers {
                *counts.entry(devices[peer]).or_insert(0) += 1;
            }
            assert!(counts.values().all(|&n| n <= 4));
            if devices[&device] != [5; 32] {
                assert_eq!(counts.len(), 7);
            } else {
                assert_eq!(counts[&[5; 32]], 4);
            }
        }
    }
}
