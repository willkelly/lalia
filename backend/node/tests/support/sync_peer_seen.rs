//! One table of what the histories have really done. A draw that had no
//! effect counts for nothing.
use std::cell::RefCell;
use std::collections::BTreeMap;

// What one place counts and another compares. A wrong name would go unseen.
pub const POSTS: &str = "posts";
pub const WALK: &str = "walk";
pub const PUSH: &str = "push";
pub const RELAYED: &str = "relayed";
pub const LEARNED: &str = "learned";
pub const LEARNED_RELAYS: &str = "learned relays";
pub const CONFIRMATIONS: &str = "confirmations";
pub const CONFIRMED_LATER: &str = "sibling confirmed after it joined";
/// Whether it was confirmed when it joined, or only after that.
pub const OLD_KEYS: [&str; 2] = [
    "sibling read under a later key from before it joined",
    "sibling confirmed after it joined read under a later key from before",
];
pub const ROTATIONS: &str = "rotations";
/// A wrap came in between a record and the first look at it.
pub const KEY_TAKEN_AFTER: &str = "sending key given up right after a record under it";
pub const WRITER_LOSSES: &str = "writer losses";
pub const WRITER_REGAINS: &str = "writer regains";
pub const DAMAGED_WRAPS: &str = "damaged wraps";
pub const REPAIRED_WRAPS: &str = "repaired wraps";

/// How often each thing happened, by a name in plain words.
#[derive(Clone, Debug, Default)]
pub struct Seen(RefCell<BTreeMap<String, usize>>);

impl Seen {
    pub fn count(&self, cell: impl Into<String>) {
        self.many(cell, 1);
    }
    pub fn many(&self, cell: impl Into<String>, n: usize) {
        *self.0.borrow_mut().entry(cell.into()).or_default() += n;
    }
    pub fn of(&self, cell: &str) -> usize {
        self.0.borrow().get(cell).copied().unwrap_or(0)
    }
    pub fn add(&self, other: &Self) {
        self.add_of(other, "");
    }
    /// Only the things whose names end like this. One place alone must make
    /// all names with this end.
    pub fn add_of(&self, other: &Self, end: &str) {
        let other = other.0.borrow();
        for (cell, n) in other.iter().filter(|(cell, _)| cell.ends_with(end)) {
            self.many(cell, *n);
        }
    }
    pub fn missing(&self, mut required: Vec<String>) -> Vec<String> {
        required.retain(|cell| self.of(cell) == 0);
        required
    }
    pub fn print(&self) {
        for (cell, n) in self.0.borrow().iter() {
            eprintln!("peer-seen {n} {cell}");
        }
    }
    pub fn check(&self, required: Vec<String>) {
        let missing = self.missing(required);
        assert!(missing.is_empty(), "never happened: {missing:?}");
    }
}
