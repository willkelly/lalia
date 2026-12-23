//! Independent §11 calculations shared by the two signed history fixtures.
use lalia_core::sync::Need;
use lalia_proto::ids::DeviceId;
use lalia_proto::trust::Readers;
use std::collections::{BTreeMap, BTreeSet};

// Intersect every closed superset of the roots. Bit sets keep even the
// eighteen-reader chain exhaustive. Visit each optional submask through zero.
pub fn least(
    readers: BTreeSet<u8>,
    roots: BTreeSet<u8>,
    implications: &[(u8, u8)],
    writes: bool,
    id: impl Fn(u8) -> DeviceId,
) -> Readers {
    let mask = |set: &BTreeSet<u8>| set.iter().fold(0u32, |bits, &d| bits | (1 << d));
    let required = mask(&roots);
    let mut least = mask(&readers);
    let free = least & !required;
    let mut optional = free;
    loop {
        let subset = required | optional;
        if implications
            .iter()
            .all(|&(e, d)| subset & (1 << e) == 0 || subset & (1 << d) != 0)
        {
            least &= subset;
        }
        if optional == 0 {
            break;
        }
        optional = (optional - 1) & free;
    }
    let mut answer = Readers::default();
    for d in readers {
        if least & (1 << d) != 0 {
            answer.eligible.insert(id(d));
        } else if writes {
            answer.waiting.insert(id(d));
        }
    }
    answer
}

// The fixtures use different key material and reader labels. Compare the
// full product by actual ids, retaining the inputs for signing the answer.
pub fn owed<K: Copy>(
    writes: bool,
    eligible: impl IntoIterator<Item = u8>,
    installed: impl Iterator<Item = K> + Clone,
    listed: impl Fn(K) -> bool,
    role: impl Fn(K, u8) -> bool,
    need: impl Fn(K, u8) -> Need,
    effective: impl Iterator<Item = Need>,
) -> BTreeMap<Need, (u8, K)> {
    let mut result = BTreeMap::new();
    if writes {
        let covered: BTreeSet<_> = effective.collect();
        for d in eligible {
            for k in installed.clone() {
                if listed(k) && role(k, d) && !covered.contains(&need(k, d)) {
                    result.insert(need(k, d), (d, k));
                }
            }
        }
    }
    result
}
