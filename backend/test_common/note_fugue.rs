//! Fugue from the paper (Weidner and Kleppmann): a tree with one node for
//! each character. It shares neither code nor idea of a run with the tree
//! under test. It knows only entries that honest devices write, each once.
use lalia_proto::chat::MessageRef;
use lalia_proto::notes::{Change, Place};
use std::collections::{BTreeMap, BTreeSet};

pub type Node = (MessageRef, u32);

/// Where a text hangs, and whether on the left side. Then what is taken out.
pub type Operation = (Option<(Option<Node>, bool)>, BTreeSet<Node>);

pub struct Fugue {
    /// Each character in its order, and whether it is taken out.
    order: Vec<(Node, char, bool)>,
    parent: BTreeMap<Node, Option<Node>>,
}

pub fn operation(change: &Change) -> Operation {
    let hangs = change.put.as_ref().map(|put| match put.place {
        Place::Start => (None, false),
        Place::Before(c) => (Some((c.entry, c.number)), true),
        Place::After(c) => (Some((c.entry, c.number)), false),
    });
    let mut gone = BTreeSet::new();
    for out in change.out.iter().flatten() {
        for &(from, count) in &out.ranges {
            gone.extend((from..from + count).map(|number| (out.entry, number)));
        }
    }
    (hangs, gone)
}

impl Fugue {
    pub fn new<'a>(entries: impl IntoIterator<Item = (MessageRef, &'a Change)>) -> Self {
        let mut parent = BTreeMap::new();
        let mut children = BTreeMap::<(Option<Node>, bool), BTreeSet<Node>>::new();
        let mut letters = BTreeMap::new();
        let mut gone = BTreeSet::new();
        for (key, change) in entries {
            let (hangs, out) = operation(change);
            gone.extend(out);
            let (Some(mut hangs), Some(put)) = (hangs, &change.put) else {
                continue;
            };
            for (number, letter) in (0..).zip(put.text.chars()) {
                let node = (key, number);
                parent.insert(node, hangs.0);
                children.entry(hangs).or_default().insert(node);
                letters.insert(node, letter);
                hangs = (Some(node), false);
            }
        }
        // What stands on the left of a node, the node, what is on its right.
        fn walk(
            at: Option<Node>,
            children: &BTreeMap<(Option<Node>, bool), BTreeSet<Node>>,
            order: &mut Vec<Node>,
        ) {
            for left in [true, false] {
                for &child in children.get(&(at, left)).into_iter().flatten() {
                    walk(Some(child), children, order);
                }
                order.extend(at.filter(|_| left));
            }
        }
        let mut order = Vec::new();
        walk(None, &children, &mut order);
        let order = order.into_iter();
        Self {
            order: order.map(|n| (n, letters[&n], gone.contains(&n))).collect(),
            parent,
        }
    }

    /// Who each character of the text is, by its name.
    pub fn origins(&self) -> Vec<Node> {
        let there = self.order.iter().filter(|(.., gone)| !gone);
        there.map(|&(node, ..)| node).collect()
    }

    pub fn text(&self) -> String {
        let there = self.order.iter().filter(|(.., gone)| !gone);
        there.map(|(_, letter, _)| letter).collect()
    }

    fn descends(&self, mut node: Node, from: Option<Node>) -> bool {
        while let Some(parent) = self.parent[&node] {
            if from == Some(parent) {
                return true;
            }
            node = parent;
        }
        from.is_none()
    }

    /// A new text hangs on the right of the character before it. If the next
    /// one, seen or not, descends from that, it hangs on the left of this.
    pub fn splice(&self, at: usize, count: usize, text: &str) -> Operation {
        let there = |&i: &usize| !self.order[i].2;
        let seen: Vec<_> = (0..self.order.len()).filter(there).collect();
        let node = |i: usize| self.order[i].0;
        let left = at.checked_sub(1).map(|i| seen[i]);
        let next = left.map_or(0, |i| i + 1);
        let origin = left.map(node);
        let hangs = match self.order.get(next) {
            Some(&(next, ..)) if self.descends(next, origin) => (Some(next), true),
            _ => (origin, false),
        };
        let gone = seen[at..at + count].iter().map(|&i| node(i)).collect();
        ((!text.is_empty()).then_some(hangs), gone)
    }
}
