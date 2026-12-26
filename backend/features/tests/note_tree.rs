//! The text of a note against a slow model of single characters, which shares
//! no code with the tree.
use std::collections::{BTreeMap, BTreeSet};

use hegel::{TestCase, generators as gs};
use lalia_features::notes::tree::{Entry, Stretch, Tree};
use lalia_proto::chat::MessageRef;
use lalia_proto::ids::{DeviceId, EventId};
use lalia_proto::notes::{Character, Out, Place, Put, run_check};
use note_fugue::{Fugue, operation};
use note_model::{Fact, Model, Shown};

#[path = "../../test_common/note_fugue.rs"]
mod note_fugue;
#[path = "../../test_common/note_model.rs"]
mod note_model;

fn key(device: u8, event: u8) -> MessageRef {
    MessageRef {
        device: DeviceId::from_bytes([device; 32]),
        event_id: EventId::from_bytes([event; 16]),
    }
}

fn tree<'a>(facts: impl IntoIterator<Item = &'a Fact>) -> Tree {
    let entries = facts.into_iter().map(|f| Entry::change(f.key, &f.change));
    Tree::new(&entries.collect::<Vec<_>>())
}

fn shown(tree: &Tree) -> Shown {
    (tree.text(), tree.pieces().collect())
}

/// Who each character of the text is.
fn names(tree: &Tree) -> Vec<(MessageRef, u32)> {
    let each = |s: Stretch| (s.first..s.first + s.len).map(move |n| (s.entry, n));
    tree.origins().into_iter().flat_map(each).collect()
}

/// An entry as its writer meant it. Every typed character is another one, so
/// each can be found again.
struct Written {
    fact: Fact,
    typed: BTreeSet<char>,
    taken: BTreeSet<char>,
    saw: BTreeSet<MessageRef>,
}

/// The number of the entry with the content that wins, if there are two.
type Known = BTreeMap<MessageRef, usize>;

struct Writers {
    written: Vec<Written>,
    characters: u32,
}

impl Writers {
    fn type_text(&mut self, len: usize) -> String {
        let next = |_| {
            self.characters += 1;
            // One, three and four bytes; the last are two in UTF-16.
            let plane = [0x100, 0x4e00, 0x1_f300, 0x2_0000][self.characters as usize % 4];
            char::from_u32(plane + self.characters).unwrap()
        };
        (0..len).map(next).collect()
    }
    fn facts<'a>(&'a self, known: &'a Known) -> impl Iterator<Item = &'a Fact> {
        known.values().map(|&i| &self.written[i].fact)
    }

    /// Everything that this device must show, and nothing else.
    fn check(&self, tc: &TestCase, known: &Known) -> Shown {
        let mut facts: Vec<_> = self.facts(known).collect();
        let found = shown(&tree(facts.iter().copied()));
        let model = Model::new(facts.iter().copied());
        assert_eq!(found, model.shown());
        let here = tree(facts.iter().copied());
        assert_eq!(names(&here), model.origins(), "the names of the characters");
        let origins = here.origins();
        let next = |s: &[Stretch]| s[0].entry == s[1].entry && s[0].first + s[0].len == s[1].first;
        assert!(!origins.windows(2).any(next), "one stretch said as two");
        let turn = tc.draw(gs::integers::<usize>().max_value(facts.len().max(1)));
        let turn = turn.min(facts.len());
        facts.rotate_left(turn);
        facts.reverse();
        assert_eq!(found, shown(&tree(facts)), "another order");

        let written = || known.values().map(|&i| &self.written[i]);
        let taken: BTreeSet<_> = written().flat_map(|w| &w.taken).copied().collect();
        let mut wanted: Vec<_> = written().flat_map(|w| &w.typed).copied().collect();
        wanted.retain(|c| !taken.contains(c));
        let all = std::iter::once(&found.0).chain(found.1.values());
        let mut there: Vec<_> = all.flat_map(|text| text.chars()).collect();
        wanted.sort_unstable();
        there.sort_unstable();
        assert_eq!(there, wanted, "each character once, and only what was left");
        found
    }

    /// A text stays whole unless somebody saw it and wrote inside it.
    fn whole(&self, known: &Known, text: &str) {
        let of: BTreeMap<char, &Written> = known
            .values()
            .map(|&i| &self.written[i])
            .flat_map(|w| w.typed.iter().map(move |&c| (c, w)))
            .collect();
        let text: Vec<_> = text.chars().map(|c| of[&c]).collect();
        for (i, run) in text.iter().enumerate() {
            let key = run.fact.key;
            let Some(last) = text.iter().rposition(|w| w.fact.key == key) else {
                continue;
            };
            for other in &text[i..last.max(i)] {
                assert!(other.fact.key == key || other.saw.contains(&key), "mixed");
            }
        }
    }
}

// The order of the first text, without what the second one lacks.
fn keep(text: &str, other: &str) -> String {
    let there: BTreeSet<_> = other.chars().collect();
    text.chars().filter(|c| there.contains(c)).collect()
}

/// Properties 1 to 4 of the design: people write apart, with gaps in what
/// they have, and meet.
#[hegel::test(test_cases = 400)]
fn everybody_keeps_their_words(tc: TestCase) {
    let small = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
    let mut all = Writers {
        written: Vec::new(),
        characters: 0,
    };
    let mut known = vec![Known::new(); 3];
    for step in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(20)) {
        let me = small(2);
        match small(4) {
            // Some of what another device has arrives.
            0 | 1 => {
                let from = known[small(2)].clone();
                for (key, i) in from {
                    if small(3) > 0 {
                        let mine = known[me].entry(key).or_insert(i);
                        *mine = (*mine).max(i);
                    }
                }
            }
            // A device from a backup signs an entry again with another text.
            2 if !known[me].is_empty() && small(2) == 0 => {
                let i = *known[me].values().nth(small(known[me].len() - 1)).unwrap();
                let len = all.written[i].typed.len();
                let text = all.type_text(len);
                let w = &all.written[i];
                let mut fact = w.fact.clone();
                if let Some(put) = &mut fact.change.put {
                    put.text = text.clone();
                }
                let again = Written {
                    typed: text.chars().collect(),
                    taken: w.taken.clone(),
                    saw: w.saw.clone(),
                    fact,
                };
                known[me].insert(again.fact.key, all.written.len());
                all.written.push(again);
            }
            _ => {
                let before = tree(all.facts(&known[me]));
                let (text, pieces) = shown(&before);
                let text: Vec<_> = text.chars().collect();
                let at = small(text.len());
                let count = small((text.len() - at).min(6));
                let typed = all.type_text(small(5));
                assert!(before.splice(at, text.len() - at + 1, "x").is_none());
                let entry = before.splice(at, count, &typed).unwrap();
                let model = Model::new(all.facts(&known[me]));
                assert_eq!(entry, model.splice(at, count, &typed));
                let (put, out) = entry;
                let i = all.written.len();
                all.written.push(Written {
                    fact: Fact::new(key(me as u8 + 1, step), put, out),
                    typed: typed.chars().collect(),
                    taken: text[at..at + count].iter().copied().collect(),
                    saw: known[me].keys().copied().collect(),
                });
                known[me].insert(all.written[i].fact.key, i);
                let mut wanted = text;
                wanted.splice(at..at + count, typed.chars());
                let after = shown(&tree(all.facts(&known[me])));
                assert_eq!(after.0, wanted.into_iter().collect::<String>());
                assert_eq!(after.1, pieces, "an edit of the note leaves the pieces");
            }
        }
        let (text, _) = all.check(&tc, &known[me]);
        all.whole(&known[me], &text);
    }
    let mut full = Known::new();
    for (i, w) in all.written.iter().enumerate() {
        full.insert(w.fact.key, i);
    }
    let (text, _) = all.check(&tc, &full);
    all.whole(&full, &text);
    // A gap costs only what builds on it. The rest keeps its order.
    let mut part = full.clone();
    part.retain(|_, _| small(4) > 0);
    let (some, _) = all.check(&tc, &part);
    assert_eq!(keep(&some, &text), keep(&text, &some));
}

fn fugue<'a>(facts: impl IntoIterator<Item = &'a Fact>) -> Fugue {
    Fugue::new(facts.into_iter().map(|f| (f.key, &f.change)))
}

/// Keys in no order of writing. Those of one device share their beginning.
fn drawn_key(tc: &TestCase, device: u8, number: usize) -> MessageRef {
    let first = tc.draw(gs::integers::<u8>());
    let mut event = [first; 16];
    event[8..].copy_from_slice(&u64::try_from(number).unwrap().to_be_bytes());
    MessageRef {
        device: DeviceId::from_bytes([device; 32]),
        event_id: EventId::from_bytes(event),
    }
}

/// Write through the tree, and through Fugue. Both must mean the same.
fn write(facts: &mut Vec<Fact>, key: MessageRef, at: usize, count: usize, text: &str) {
    let mut wanted: Vec<_> = tree(&*facts).text().chars().collect();
    let entry = tree(&*facts).splice(at, count, text).unwrap();
    let fact = Fact::new(key, entry.0, entry.1);
    let expected = fugue(&*facts).splice(at, count, text);
    assert_eq!(operation(&fact.change), expected);
    facts.push(fact);
    wanted.splice(at..at + count, text.chars());
    let wanted: String = wanted.into_iter().collect();
    assert_eq!(tree(&*facts).text(), wanted, "not what the person did");
    assert_eq!(fugue(&*facts).text(), wanted);
}

/// The promise of Fugue. Several people type at one place, each of them
/// several entries, before any of these arrive anywhere else. The words of
/// each stand together, whether typed forwards, backwards or anywhere.
#[hegel::test(test_cases = 2000)]
fn words_typed_apart_are_not_mixed(tc: TestCase) {
    let small = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
    let mut all = Writers {
        written: Vec::new(),
        characters: 0,
    };
    let mut before = Vec::new();
    for i in 0..small(4) {
        let len = tree(&before).text().chars().count();
        let at = small(len);
        let count = small(len - at);
        let text = all.type_text(small(3) + 1);
        write(&mut before, drawn_key(&tc, 2, i), at, count, &text);
    }
    let at = small(tree(&before).text().chars().count());
    let mut together = before.clone();
    let mut typed = Vec::new();
    for device in 1..=small(2) as u8 + 2 {
        let mut facts = before.clone();
        let mut mine = Vec::<char>::new();
        let way = small(2);
        for i in 0..small(5) + 1 {
            let from = [mine.len(), 0, small(mine.len())][way];
            let count = small(3) / 3 * small(mine.len() - from);
            let text = all.type_text(small(2) + 1);
            let key = drawn_key(&tc, device, before.len() + i);
            write(&mut facts, key, at + from, count, &text);
            mine.splice(from..from + count, text.chars());
        }
        together.extend(facts.drain(before.len()..));
        typed.push(mine.into_iter().collect::<String>());
    }
    let (text, pieces) = shown(&tree(&together));
    assert!(pieces.is_empty());
    assert_eq!(text, fugue(&together).text());
    assert_eq!(names(&tree(&together)), fugue(&together).origins());
    for mine in typed {
        assert!(text.contains(&mine), "{mine:?} is mixed in {text:?}");
    }
}

/// Any history of people who meet now and then, also with gaps.
#[hegel::test(test_cases = 1000)]
fn the_tree_is_fugue(tc: TestCase) {
    let small = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
    let mut all = Writers {
        written: Vec::new(),
        characters: 0,
    };
    let mut here = vec![Vec::<Fact>::new(); 3];
    let mut full = BTreeMap::new();
    for step in 0..small(30) + 1 {
        let me = small(2);
        if small(2) == 0 {
            let part = small(1) == 0;
            for fact in here[small(2)].clone() {
                let new = here[me].iter().all(|f| f.key != fact.key);
                if new && !(part && small(1) == 0) {
                    here[me].push(fact);
                }
            }
        } else {
            let len = tree(&here[me]).text().chars().count();
            let at = small(len);
            let count = small(2) / 2 * small((len - at).min(8));
            let text = all.type_text(small(4));
            write(
                &mut here[me],
                drawn_key(&tc, me as u8, step),
                at,
                count,
                &text,
            );
            let fact = here[me].last().unwrap();
            full.insert(fact.key, fact.clone());
        }
        let (tree, fugue) = (tree(&here[me]), fugue(&here[me]));
        assert_eq!(tree.text(), fugue.text());
        assert_eq!(names(&tree), fugue.origins());
    }
    let (text, pieces) = shown(&tree(full.values()));
    assert!(pieces.is_empty());
    assert_eq!(text, fugue(full.values()).text());
    assert_eq!(names(&tree(full.values())), fugue(full.values()).origins());
}

/// Property 5: whatever somebody signs has one answer.
#[hegel::test(test_cases = 1000)]
fn any_entries_have_one_text(tc: TestCase) {
    let small = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
    let texts = ["bcde", "a", "", "𝄞é\n"];
    let number = || [0, 1, 2, 3, u32::MAX - 1, u32::MAX][small(5)];
    let count = small(7) + 1;
    let run = |i: usize| (key(1 + i as u8 % 3, i as u8), texts[i % 4]);
    let any = || {
        // Most hang on one run, so that they meet there. The last one is
        // never here.
        let (entry, text) = run(small(2) / 2 * small(count));
        let check = run_check(if small(7) == 0 { "other" } else { text });
        (entry, check)
    };
    let facts: Vec<_> = (0..count)
        .map(|i| {
            let (key, text) = run(i);
            let (entry, check) = any();
            let beside = Character {
                entry,
                check,
                number: number(),
            };
            let place = match small(5) {
                0 => Place::Start,
                1 | 2 => Place::Before(beside),
                _ => Place::After(beside),
            };
            let text = text.to_owned();
            let put = (small(7) > 0).then_some(Put { place, text });
            let out = (0..small(2)).map(|_| {
                let (entry, check) = any();
                let ranges = (0..small(3)).map(|_| (number(), number())).collect();
                Out {
                    entry,
                    check,
                    ranges,
                }
            });
            Fact::new(key, put, out.collect())
        })
        .collect();
    let found = shown(&tree(&facts));
    assert_eq!(found, Model::new(&facts).shown());
    assert_eq!(found, shown(&tree(facts.iter().rev())), "another order");
}

/// A note grows for years, and somebody can sign the worst form of it.
#[test]
fn a_long_chain_a_ring_and_many_ranges_end() {
    const LEN: u32 = 50_000;
    let key = |i: u32| MessageRef {
        device: DeviceId::from_bytes([1; 32]),
        event_id: EventId::from_bytes(u128::from(i).to_be_bytes()),
    };
    let beside = |i| Character {
        entry: key(i),
        check: run_check("ab"),
        number: 1,
    };
    let fact = |i, place| {
        let text = "ab".to_owned();
        Fact::new(key(i), Some(Put { place, text }), vec![])
    };
    for side in [Place::Before, Place::After] {
        let mut chain: Vec<_> = (1..LEN).map(|i| fact(i, side(beside(i - 1)))).collect();
        chain.push(fact(0, Place::Start));
        assert_eq!(tree(&chain).text().len(), 2 * LEN as usize);
        // The first one hangs on the last one: now all are one piece.
        *chain.last_mut().unwrap() = fact(0, side(beside(LEN - 1)));
        let (text, pieces) = shown(&tree(&chain));
        assert_eq!(text, "");
        assert_eq!(pieces.keys().collect::<Vec<_>>(), [&key(0)]);
        assert_eq!(pieces[&key(0)].len(), 2 * LEN as usize);
    }
    let text = "x".repeat(LEN as usize);
    let check = run_check(&text);
    let place = Place::Start;
    let mut facts = vec![Fact::new(key(0), Some(Put { place, text }), vec![])];
    facts.extend((1..50).map(|i| {
        let ranges = (0..10_000).map(|n| (n, u32::MAX - i)).collect();
        let entry = key(0);
        let out = Out {
            entry,
            check,
            ranges,
        };
        Fact::new(key(i), None, vec![out])
    }));
    assert_eq!(tree(&facts).text(), "");
}
