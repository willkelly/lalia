//! The text of a note as a pure function of a set of entries.
//!
//! The runs form a tree: each hangs before or after one character, and runs
//! at one place are sorted by their keys (Fugue, Weidner and Kleppmann). The
//! walk through it is the text. Characters that were taken out keep their
//! place. A run whose character is not here begins a piece of its own.
//!
//! Every set has an answer, whatever its writers have signed. The work grows
//! with the size of the entries, never with a number written in them.
use std::collections::BTreeMap;

use lalia_proto::chat::MessageRef;
use lalia_proto::notes::{Change, Character, Out, Place, Put, RunCheck, run_check};
use minicbor::{Decode, Encode};

struct Run {
    key: MessageRef,
    check: RunCheck,
    text: Vec<char>,
    hidden: Vec<bool>,
}

impl Run {
    fn len(&self) -> u32 {
        // A record holds 256 KiB.
        u32::try_from(self.text.len()).unwrap_or(u32::MAX)
    }
}

/// The characters of one entry that stand together in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Stretch {
    #[n(0)]
    pub entry: MessageRef,
    /// The number of the first one in the text of its entry.
    #[n(1)]
    pub first: u32,
    #[n(2)]
    pub len: u32,
}

/// A child, with the character of its parent that it hangs at.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Hung {
    parent: usize,
    number: u32,
    after: bool,
    child: usize,
}

/// The characters `from..to` of a run.
#[derive(Clone, Copy)]
struct Part {
    run: usize,
    from: u32,
    to: u32,
}

/// One entry, as far as the text depends on it.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    key: MessageRef,
    put: Option<(Place, &'a str)>,
    out: &'a [Out],
}

impl<'a> Entry<'a> {
    pub fn create(key: MessageRef, text: &'a str) -> Self {
        Self {
            key,
            put: Some((Place::Start, text)),
            out: &[],
        }
    }

    pub fn change(key: MessageRef, change: &'a Change) -> Self {
        Self {
            key,
            put: change.put.as_ref().map(|put| (put.place, &*put.text)),
            out: change.out.as_deref().unwrap_or_default(),
        }
    }
}

pub struct Tree {
    /// In the order of their keys, so the order of numbers is that of keys.
    runs: Vec<Run>,
    hung: Vec<Hung>,
    note: Vec<Part>,
    /// The run whose character is not here, and what builds on it.
    pieces: Vec<(usize, Vec<Part>)>,
}

impl Tree {
    /// Each key must be there once, as in the store.
    pub fn new(entries: &[Entry<'_>]) -> Self {
        let mut placed: Vec<_> = entries
            .iter()
            .filter_map(|e| e.put.map(|(place, text)| (e.key, place, text)))
            .filter(|(.., text)| !text.is_empty())
            .collect();
        placed.sort_unstable_by_key(|(key, ..)| *key);
        placed.dedup_by_key(|(key, ..)| *key);
        let runs = placed.iter().map(|(key, _, text)| {
            let chars: Vec<_> = text.chars().collect();
            Run {
                key: *key,
                check: run_check(text),
                hidden: vec![false; chars.len()],
                text: chars,
            }
        });
        let mut tree = Self {
            runs: runs.collect(),
            hung: Vec::new(),
            note: Vec::new(),
            pieces: Vec::new(),
        };
        tree.hide(entries);

        let mut start = Vec::new();
        let mut parents = Vec::with_capacity(placed.len());
        for (child, (_, place, _)) in placed.iter().enumerate() {
            let (at, after) = match place {
                Place::Start => {
                    start.push(child);
                    parents.push(None);
                    continue;
                }
                Place::Before(c) => (c, false),
                Place::After(c) => (c, true),
            };
            parents.push(tree.find(at).map(|parent| Hung {
                parent,
                number: at.number,
                after,
                child,
            }));
        }
        open_rings(&mut parents);
        tree.hung = parents.iter().flatten().copied().collect();
        tree.hung.sort_unstable();
        let alone = (0..placed.len())
            .filter(|&run| parents[run].is_none() && !matches!(placed[run].1, Place::Start));
        tree.pieces = alone.map(|run| (run, tree.walk(&[run]))).collect();
        tree.note = tree.walk(&start);
        tree
    }

    /// Only if the run is the one that the writer saw.
    fn run(&self, key: MessageRef, check: RunCheck) -> Option<usize> {
        let found = self.runs.binary_search_by_key(&key, |run| run.key).ok()?;
        (self.runs[found].check == check).then_some(found)
    }

    fn find(&self, c: &Character) -> Option<usize> {
        self.run(c.entry, c.check)
            .filter(|&run| c.number < self.runs[run].len())
    }

    /// The ranges of a run are joined before they are used, so no character is
    /// taken out twice.
    fn hide(&mut self, entries: &[Entry<'_>]) {
        let mut ranges = Vec::new();
        for out in entries.iter().flat_map(|e| e.out) {
            if let Some(run) = self.run(out.entry, out.check) {
                let len = self.runs[run].len();
                ranges.extend(out.ranges.iter().map(|&(from, count)| Part {
                    run,
                    from: from.min(len),
                    to: from.saturating_add(count).min(len),
                }));
            }
        }
        ranges.sort_unstable_by_key(|r| (r.run, r.from));
        let mut done = (0, 0);
        for Part { run, from, to } in ranges {
            if done.0 != run {
                done = (run, 0);
            }
            let from = from.max(done.1);
            if from < to {
                self.runs[run].hidden[from as usize..to as usize].fill(true);
                done.1 = to;
            }
        }
    }

    fn children(&self, run: usize) -> &[Hung] {
        let from = self.hung.partition_point(|h| h.parent < run);
        let len = self.hung[from..].partition_point(|h| h.parent == run);
        &self.hung[from..from + len]
    }

    /// The characters of these trees in the order of the text. It keeps its
    /// own stack, because a chain can be as long as the note is old.
    fn walk(&self, roots: &[usize]) -> Vec<Part> {
        enum Step {
            Run(usize),
            Part(Part),
        }
        let mut parts = Vec::new();
        let mut stack: Vec<_> = roots.iter().rev().map(|&run| Step::Run(run)).collect();
        while let Some(step) = stack.pop() {
            let run = match step {
                Step::Run(run) => run,
                Step::Part(part) => {
                    parts.push(part);
                    continue;
                }
            };
            let first = stack.len();
            let mut from = 0;
            let mut part = |stack: &mut Vec<_>, to| {
                if from < to {
                    stack.push(Step::Part(Part { run, from, to }));
                    from = to;
                }
            };
            for h in self.children(run).iter().filter(|h| !h.after) {
                part(&mut stack, h.number);
                stack.push(Step::Run(h.child));
            }
            part(&mut stack, self.runs[run].len());
            // The next character of the run is the first child on the right of
            // each one. So what hangs after a later character comes earlier.
            let mut after: Vec<_> = self.children(run).iter().filter(|h| h.after).collect();
            after.sort_unstable_by_key(|h| (std::cmp::Reverse(h.number), h.child));
            stack.extend(after.into_iter().map(|h| Step::Run(h.child)));
            stack[first..].reverse();
        }
        parts
    }

    fn shown(&self, parts: &[Part]) -> String {
        let characters = parts.iter().flat_map(|p| {
            let run = &self.runs[p.run];
            let range = p.from as usize..p.to as usize;
            run.text[range.clone()].iter().zip(&run.hidden[range])
        });
        characters
            .filter(|(_, hidden)| !**hidden)
            .map(|(c, _)| *c)
            .collect()
    }

    pub fn text(&self) -> String {
        self.shown(&self.note)
    }

    /// Where the characters of the text come from, in its order. What goes on
    /// in the same entry is one stretch.
    pub fn origins(&self) -> Vec<Stretch> {
        let mut origins = Vec::<Stretch>::new();
        for p in &self.note {
            let run = &self.runs[p.run];
            for number in (p.from..p.to).filter(|&n| !run.hidden[n as usize]) {
                match origins.last_mut() {
                    Some(s) if s.entry == run.key && s.first + s.len == number => s.len += 1,
                    _ => origins.push(Stretch {
                        entry: run.key,
                        first: number,
                        len: 1,
                    }),
                }
            }
        }
        origins
    }

    /// The texts whose surroundings are not here, with the entry that begins
    /// each of them.
    pub fn pieces(&self) -> impl Iterator<Item = (MessageRef, String)> {
        self.pieces.iter().filter_map(|(run, parts)| {
            let text = self.shown(parts);
            (!text.is_empty()).then(|| (self.runs[*run].key, text))
        })
    }

    /// The entry of a person who saw this text, took out `count` characters at
    /// `at`, and put `text` there. Nothing if there are not so many.
    pub fn splice(&self, at: usize, count: usize, text: &str) -> Option<(Option<Put>, Vec<Out>)> {
        let end = at.checked_add(count)?;
        let (mut seen, mut left) = (0, None);
        let mut out = BTreeMap::<usize, Vec<(u32, u32)>>::new();
        for (part, p) in self.note.iter().enumerate() {
            if seen >= end {
                break;
            }
            for number in p.from..p.to {
                if self.runs[p.run].hidden[number as usize] || seen >= end {
                    continue;
                }
                if seen < at {
                    left = Some((part, number));
                } else {
                    let ranges = out.entry(p.run).or_default();
                    match ranges.last_mut() {
                        Some((from, count)) if *from + *count == number => *count += 1,
                        _ => ranges.push((number, 1)),
                    }
                }
                seen += 1;
            }
        }
        if seen < end {
            return None;
        }
        let out = out.into_iter().map(|(run, ranges)| Out {
            entry: self.runs[run].key,
            check: self.runs[run].check,
            ranges,
        });
        let put = (!text.is_empty()).then(|| Put {
            place: self.place(left),
            text: text.to_owned(),
        });
        Some((put, out.collect()))
    }

    /// The place right after this character, or at the beginning.
    fn place(&self, left: Option<(usize, u32)>) -> Place {
        let name = |run: usize, number| Character {
            entry: self.runs[run].key,
            check: self.runs[run].check,
            number,
        };
        let Some((part, number)) = left else {
            // Also a hidden character is one.
            let first = self.note.first();
            return first.map_or(Place::Start, |p| Place::Before(name(p.run, p.from)));
        };
        let p = self.note[part];
        // Two texts at one place stay apart only if nothing hangs there yet.
        let taken = number + 1 < self.runs[p.run].len()
            || (self.children(p.run).iter()).any(|h| h.after && h.number == number);
        let next = if number + 1 < p.to {
            Some((p.run, number + 1))
        } else {
            self.note.get(part + 1).map(|p| (p.run, p.from))
        };
        match next {
            Some((run, number)) if taken => Place::Before(name(run, number)),
            _ => Place::After(name(p.run, number)),
        }
    }
}

/// Runs that hang on each other in a ring are a piece that begins with the
/// smallest key of the ring.
fn open_rings(parents: &mut [Option<Hung>]) {
    // The walk in which a run was met first.
    let mut met = vec![0; parents.len()];
    for first in 0..parents.len() {
        let mut run = first;
        while met[run] == 0 {
            met[run] = first + 1;
            match parents[run] {
                Some(h) => run = h.parent,
                None => break,
            }
        }
        if met[run] != first + 1 {
            continue;
        }
        let ring = std::iter::successors(parents[run].map(|h| h.parent), |&at| {
            (at != run).then(|| parents[at].map(|h| h.parent)).flatten()
        });
        if let Some(smallest) = ring.min() {
            parents[smallest] = None;
        }
    }
}
