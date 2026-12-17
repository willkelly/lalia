use super::*;
use hegel::{TestCase, generators as gs};

const OWNER: Id = [1; 32];
const GENESIS: Id = [2; 32];
const TARGET: Id = [3; 32];

fn node(n: u16, blocked: bool, parents: Vec<Id>) -> Statement {
    let mut id = [0; 32];
    id[..2].copy_from_slice(&n.to_be_bytes());
    Statement {
        scope: Scope {
            genesis: GENESIS,
            owner: OWNER,
        },
        revision: [4; 32],
        membership: [5; 32],
        device: [u8::try_from(n % 3).unwrap(); 32],
        target: TARGET,
        blocked,
        parents,
        id,
        wire: vec![].into(),
    }
}

#[test]
fn staged_frontiers_are_order_independent_and_do_not_publish_on_failure() {
    let mut graph = Blocks::new(GENESIS, OWNER);
    let initial = graph.root();
    let first = node(1, true, vec![]);
    let second = node(2, false, vec![]);
    let mut other = node(3, true, vec![]);
    other.target[31] ^= 1;
    let (old, candidate) = graph.prepare(first.clone()).unwrap().unwrap().roots();
    assert_eq!(old, initial);
    assert_ne!(old, candidate);
    assert_eq!(graph.root(), initial);
    assert!(!graph.blocked(&TARGET));
    graph.record(first.clone()).unwrap();
    assert_eq!(graph.root(), candidate);
    graph.record(other.clone()).unwrap();
    graph.record(second.clone()).unwrap();
    let mut reordered = Blocks::new(GENESIS, OWNER);
    for statement in [second.clone(), first.clone(), other.clone()] {
        reordered.record(statement).unwrap();
    }
    assert_eq!(graph.root(), reordered.root());
    let clear = node(4, false, vec![first.id, second.id]);
    let (before, after) = graph.prepare(clear.clone()).unwrap().unwrap().roots();
    assert_eq!(graph.root(), before);
    assert!(graph.blocked(&TARGET));
    graph.record(clear.clone()).unwrap();
    assert_eq!(graph.root(), after);
    assert!(!graph.blocked(&TARGET));
    assert!(graph.blocked(&other.target));
    assert_ne!(after, before);
    assert!(!graph.record(clear).unwrap());
    assert_eq!(graph.root(), after);
}

#[test]
fn missing_or_unrelated_ancestry_cannot_clear_a_block() {
    let mut graph = Blocks::new(GENESIS, OWNER);
    let first = node(1, true, vec![]);
    let unblock = node(2, false, vec![first.id]);
    assert_eq!(graph.record(unblock.clone()), Err(Error::MissingParent));
    assert!(!graph.covers(&TARGET, &[first.id]));
    graph.record(first.clone()).unwrap();
    let mut cross = unblock.clone();
    cross.target = [8; 32];
    assert_eq!(graph.record(cross), Err(Error::InvalidProof));
    let mut foreign = unblock.clone();
    foreign.scope.owner = [8; 32];
    assert_eq!(graph.record(foreign), Err(Error::WrongPin));
    assert!(graph.blocked(&TARGET));
    assert!(!graph.covers(&[8; 32], &[first.id]));
    graph.record(unblock).unwrap();
    assert!(graph.covers(&TARGET, &[first.id]));
    assert!(!graph.blocked(&TARGET));
}

#[test]
fn large_frontiers_shrink_without_weakening_a_block() {
    for block in [0, 255, 299] {
        let mut graph = Blocks::new(GENESIS, OWNER);
        for n in 0..300 {
            graph.record(node(n, n == block, vec![])).unwrap();
        }
        let mut next = 300;
        loop {
            let (parents, join) = graph.parents(&TARGET);
            assert!(parents.len() <= MAX_PARENTS);
            assert!(graph.blocked(&TARGET));
            let Some(blocked) = join else {
                graph.record(node(next, false, parents)).unwrap();
                break;
            };
            graph.record(node(next, blocked, parents)).unwrap();
            next += 1;
        }
        assert!(!graph.blocked(&TARGET));
        assert_eq!(graph.heads(&TARGET).count(), 1);
    }
}

#[hegel::test(test_cases = 1_000)]
fn reordered_partial_graphs_match_transitive_reachability(tc: TestCase) {
    // Generate a DAG independently of the reducer. Each bit names an
    // earlier event visible to the writer. Keep the full transitive closure.
    let mut nodes: Vec<Statement> = vec![];
    let mut ancestry = vec![];
    let mut graph = Blocks::new(GENESIS, OWNER);
    let mut admitted = 0u32;
    for n in 0..tc.draw(gs::integers::<usize>().min_value(3).max_value(24)) {
        let parents = tc.draw(gs::integers::<u32>()) & ((1 << n) - 1);
        let mut closure = parents;
        let mut ids = vec![];
        for i in 0..n {
            if parents & (1 << i) != 0 {
                closure |= ancestry[i];
                ids.push(nodes[i].id);
            }
        }
        nodes.push(node(n.try_into().unwrap(), tc.draw(gs::booleans()), ids));
        ancestry.push(closure);
    }
    let deliveries =
        tc.draw(gs::vecs(gs::integers::<usize>().max_value(nodes.len() - 1)).max_size(32));
    for i in deliveries
        .into_iter()
        .chain((0..nodes.len()).rev())
        .chain(0..nodes.len())
    {
        let result = graph.record(nodes[i].clone());
        if ancestry[i] & !admitted != 0 {
            assert_eq!(result, Err(Error::MissingParent));
        } else {
            assert_eq!(result, Ok(admitted & (1 << i) == 0));
            admitted |= 1 << i;
        }
        let mut maxima = admitted;
        for (j, ancestors) in ancestry.iter().enumerate() {
            if admitted & (1 << j) != 0 {
                maxima &= !ancestors;
            }
        }
        let expected: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter_map(|(j, statement)| (maxima & (1 << j) != 0).then_some(statement))
            .collect();
        assert_eq!(graph.blocked(&TARGET), expected.iter().any(|s| s.blocked));
        assert!(graph.heads(&TARGET).eq(expected.iter().map(|s| &s.id)));
    }
}
