//! Path-copy commitments for sealed block effects. A candidate shares
//! untouched branches with the last committed map until publication.
use super::{Id, signed};
use signed::Value::{Array, Bytes, Null, Unsigned};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(super) enum Domain {
    Targets,
    Heads,
}

impl Domain {
    fn digest(self, value: signed::Value) -> Id {
        let tag = match self {
            Self::Targets => "directBlockTargets",
            Self::Heads => "directBlockHeads",
        };
        // Null (empty), a pair (leaf), or a triple (branch); all fields
        // are fixed digests or one bit index, never attacker-sized input.
        signed::hash(tag, &value).expect("fixed-size block commitment")
    }
}

#[derive(Clone, Default)]
pub(super) struct Tree(Option<Arc<Node>>);

struct Node {
    first: Id,
    digest: Id,
    fork: Option<(usize, [Arc<Node>; 2])>,
}

fn side(key: &Id, bit: usize) -> usize {
    usize::from(key[bit / 8] & (0x80 >> (bit % 8)) != 0)
}

fn common(a: &Id, b: &Id) -> usize {
    for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
        if x != y {
            return i * 8 + usize::try_from((x ^ y).leading_zeros()).unwrap();
        }
    }
    256
}

impl Tree {
    pub(super) fn digest(&self, domain: Domain) -> Id {
        self.0
            .as_ref()
            .map_or_else(|| domain.digest(Null), |node| node.digest)
    }

    pub(super) fn set(&self, domain: Domain, key: Id, value: Option<Id>) -> Self {
        // Descend only through shared prefix bits. There are at most
        // 256 distinct fork positions, even for deliberately chosen keys.
        let mut path = vec![];
        let mut cursor = self.0.as_ref();
        while let Some(node) = cursor
            && let Some((bit, children)) = &node.fork
            && common(&node.first, &key) >= *bit
        {
            let next = side(&key, *bit);
            path.push((*bit, &children[1 - next]));
            cursor = Some(&children[next]);
        }

        let mut replacement = value.map(|value| {
            Arc::new(Node {
                first: key,
                digest: domain.digest(Array(vec![Bytes(key.to_vec()), Bytes(value.to_vec())])),
                fork: None,
            })
        });
        if let Some(other) = cursor
            && other.first != key
        {
            if replacement.is_none() {
                return self.clone();
            }
            path.push((common(&other.first, &key), other));
        }
        for (bit, sibling) in path.into_iter().rev() {
            let Some(child) = replacement else {
                // Removing a leaf also removes its now-unary parent.
                replacement = Some(sibling.clone());
                continue;
            };
            let children = if side(&key, bit) == 0 {
                [child, sibling.clone()]
            } else {
                [sibling.clone(), child]
            };
            let digest = domain.digest(Array(vec![
                Unsigned(bit.try_into().unwrap()),
                Bytes(children[0].digest.to_vec()),
                Bytes(children[1].digest.to_vec()),
            ]));
            replacement = Some(Arc::new(Node {
                first: children[0].first,
                digest,
                fork: Some((bit, children)),
            }));
        }
        Self(replacement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};
    use std::collections::BTreeMap;

    // Independent reconstruction by recursively partitioning the sorted
    // map at the first non-uniform bit. No persisted shape or path edits.
    fn rebuild(entries: &[(Id, Id)]) -> Id {
        let value = match entries {
            [] => Null,
            [(key, value)] => Array(vec![Bytes(key.to_vec()), Bytes(value.to_vec())]),
            _ => {
                let first = entries[0].0;
                let last = entries.last().unwrap().0;
                let bit = (0usize..256)
                    .find(|&i| {
                        let mask = 128 >> (i % 8);
                        (first[i / 8] ^ last[i / 8]) & mask != 0
                    })
                    .unwrap();
                let mid =
                    entries.partition_point(|(key, _)| key[bit / 8] & (128 >> (bit % 8)) == 0);
                Array(vec![
                    Unsigned(bit.try_into().unwrap()),
                    Bytes(rebuild(&entries[..mid]).to_vec()),
                    Bytes(rebuild(&entries[mid..]).to_vec()),
                ])
            }
        };
        signed::hash("directBlockTargets", &value).unwrap()
    }

    #[hegel::test(test_cases = 256)]
    fn edits_match_rebuilding_sorted_leaves(tc: TestCase) {
        let mut tree = Tree::default();
        let mut map = BTreeMap::new();
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(5).max_value(32)) {
            let mut key = [0; 32];
            let n = tc.draw(gs::integers::<u8>().max_value(15));
            key[usize::from(n % 4) * 10] = n;
            key[31] = n;
            let value = tc.draw(gs::integers::<u8>());
            let update = tc.draw(gs::booleans()).then_some([value; 32]);
            let old = tree.digest(Domain::Targets);
            let next = tree.set(Domain::Targets, key, update);
            assert_eq!(tree.digest(Domain::Targets), old);
            tree = next;
            if let Some(value) = update {
                map.insert(key, value);
            } else {
                map.remove(&key);
            }
            let entries = map.iter().map(|(&k, &v)| (k, v)).collect::<Vec<_>>();
            assert_eq!(tree.digest(Domain::Targets), rebuild(&entries));
        }
    }

    #[test]
    fn all_256_fork_positions_can_share_one_path() {
        let mut tree = Tree::default();
        let mut entries = vec![];
        for i in 0..256 {
            let mut key = [0; 32];
            key[i / 8] = 128 >> (i % 8);
            entries.push(key);
            tree = tree.set(Domain::Heads, key, Some(key));
        }
        let old = tree.digest(Domain::Heads);
        let full = tree.set(Domain::Heads, [0; 32], Some([0; 32]));
        assert_ne!(full.digest(Domain::Heads), old);
        assert_eq!(
            full.set(Domain::Heads, [0; 32], None).digest(Domain::Heads),
            old
        );
        for key in entries {
            tree = tree.set(Domain::Heads, key, None);
        }
        assert!(tree.0.is_none());
    }
}
