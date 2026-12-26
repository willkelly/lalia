//! A slow model of a note: a plain list of single characters. It shares no
//! code with the tree.
use lalia_proto::chat::MessageRef;
use lalia_proto::notes::{Change, Character, Out, Place, Put, RunCheck, run_check};
use std::collections::{BTreeMap, BTreeSet};

/// An entry that puts a text at a place and takes ranges out.
#[derive(Clone, Debug)]
pub struct Fact {
    pub key: MessageRef,
    pub change: Change,
}

impl Fact {
    pub fn new(key: MessageRef, put: Option<Put>, out: Vec<Out>) -> Self {
        let change = Change {
            stamp_ms: 0,
            note: key,
            sent_ms: 0,
            put,
            out: Some(out),
        };
        Self { key, change }
    }
    pub fn text(&self) -> &str {
        self.change.put.as_ref().map_or("", |put| &put.text)
    }
    fn takes(&self, run: MessageRef, check: RunCheck, number: u32) -> bool {
        let here = |&(from, count): &(u32, u32)| {
            (u64::from(from)..u64::from(from) + u64::from(count)).contains(&number.into())
        };
        let out = self.change.out.iter().flatten();
        out.filter(|out| (out.entry, out.check) == (run, check))
            .any(|out| out.ranges.iter().any(here))
    }
}

/// What a person sees: the note, and the pieces by the entry they begin with.
pub type Shown = (String, BTreeMap<MessageRef, String>);

struct Letter {
    at: Character,
    letter: char,
    gone: bool,
}

pub struct Model<'a>(BTreeMap<MessageRef, &'a Fact>);

impl<'a> Model<'a> {
    pub fn new(facts: impl IntoIterator<Item = &'a Fact>) -> Self {
        Self(facts.into_iter().map(|f| (f.key, f)).collect())
    }
    fn is_here(&self, c: Character) -> bool {
        self.0.get(&c.entry).is_some_and(|run| {
            run_check(run.text()) == c.check && (c.number as usize) < run.text().chars().count()
        })
    }
    // The character that a run hangs at, and whether after it.
    fn parent(&self, run: MessageRef) -> Option<(Character, bool)> {
        let (c, after) = match self.0[&run].change.put.as_ref()?.place {
            Place::Start => return None,
            Place::Before(c) => (c, false),
            Place::After(c) => (c, true),
        };
        self.is_here(c).then_some((c, after))
    }
    // A run that hangs on itself, and has the smallest key of all in between.
    fn opens_ring(&self, run: MessageRef) -> bool {
        let mut ring = BTreeSet::new();
        let mut at = run;
        for _ in 0..self.0.len() {
            let Some((above, _)) = self.parent(at) else {
                return false;
            };
            at = above.entry;
            ring.insert(at);
            if at == run {
                return ring.first() == Some(&run);
            }
        }
        false
    }
    fn beside(&self, c: Character, after: bool) -> Vec<MessageRef> {
        let here = |run: &MessageRef| self.parent(*run) == Some((c, after));
        let runs = self.0.keys().copied();
        runs.filter(|run| here(run) && !self.opens_ring(*run))
            .collect()
    }
    // One character, with all that hangs at it.
    fn walk(&self, run: MessageRef, number: u32, list: &mut Vec<Letter>) {
        let text = self.0[&run].text();
        let Some(letter) = text.chars().nth(number as usize) else {
            return;
        };
        let at = Character {
            entry: run,
            check: run_check(text),
            number,
        };
        for other in self.beside(at, false) {
            self.walk(other, 0, list);
        }
        let gone = self.0.values().any(|f| f.takes(run, at.check, number));
        list.push(Letter { at, letter, gone });
        self.walk(run, number + 1, list);
        for other in self.beside(at, true) {
            self.walk(other, 0, list);
        }
    }
    fn note(&self) -> Vec<Letter> {
        let mut list = Vec::new();
        for (&run, fact) in &self.0 {
            if (fact.change.put.as_ref()).is_some_and(|put| put.place == Place::Start) {
                self.walk(run, 0, &mut list);
            }
        }
        list
    }
    pub fn shown(&self) -> Shown {
        let text = |list: Vec<Letter>| -> String {
            let there = list.into_iter().filter(|l| !l.gone);
            there.map(|l| l.letter).collect()
        };
        let mut pieces = BTreeMap::new();
        for (&run, fact) in &self.0 {
            let start = (fact.change.put.as_ref()).is_none_or(|put| put.place == Place::Start);
            if !start && (self.parent(run).is_none() || self.opens_ring(run)) {
                let mut list = Vec::new();
                self.walk(run, 0, &mut list);
                pieces.insert(run, text(list));
            }
        }
        pieces.retain(|_, text| !text.is_empty());
        (text(self.note()), pieces)
    }

    /// The entry and the number of each character that a person sees.
    pub fn origins(&self) -> Vec<(MessageRef, u32)> {
        let there = self.note().into_iter().filter(|l| !l.gone);
        there.map(|l| (l.at.entry, l.at.number)).collect()
    }

    /// The entry of a person who saw this note. Their text stands right after
    /// the last character that they left before it. If something is there
    /// already, it stands before that.
    pub fn splice(&self, at: usize, count: usize, text: &str) -> (Option<Put>, Vec<Out>) {
        let list = self.note();
        let seen: Vec<_> = (0..list.len()).filter(|&i| !list[i].gone).collect();
        let left = at.checked_sub(1).map(|i| seen[i]);
        let next = list.get(left.map_or(0, |i| i + 1)).map(|l| l.at);
        let place = match (left.map(|i| list[i].at), next) {
            (None, None) => Place::Start,
            (None, Some(next)) => Place::Before(next),
            (Some(left), next) => {
                let own = Character {
                    number: left.number + 1,
                    ..left
                };
                let free = !self.is_here(own) && self.beside(left, true).is_empty();
                match next {
                    Some(next) if !free => Place::Before(next),
                    _ => Place::After(left),
                }
            }
        };
        let mut out = BTreeMap::<_, BTreeSet<_>>::new();
        for &i in &seen[at..at + count] {
            let c = list[i].at;
            let numbers = out.entry((c.entry, c.check)).or_default();
            numbers.insert(c.number);
        }
        let ranges = |numbers: BTreeSet<u32>| {
            let firsts = numbers
                .iter()
                .filter(|n| !numbers.contains(&n.wrapping_sub(1)));
            let len = |from: u32| (from..).take_while(|n| numbers.contains(n)).count();
            firsts
                .map(|&n| (n, u32::try_from(len(n)).unwrap()))
                .collect()
        };
        let out = out.into_iter().map(|((entry, check), numbers)| Out {
            entry,
            check,
            ranges: ranges(numbers),
        });
        let put = (!text.is_empty()).then(|| Put {
            place,
            text: text.to_owned(),
        });
        (put, out.collect())
    }
}
