//! When a text has the words of a question, and where they stand in it.
//! Upper and lower case are the same, and so are the two forms in which an
//! accented letter can be saved. A letter with an accent is another letter.
use std::iter::once;
use std::ops::Range;

use unicode_normalization::char::{canonical_combining_class, is_combining_mark};
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words(Vec<String>);

impl Words {
    pub fn new(question: &str) -> Self {
        let mut words: Vec<_> = question.split_whitespace().map(fold).collect();
        words.sort_unstable();
        words.dedup();
        Self(words)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the text has every word.
    pub fn are_in(&self, text: &str) -> bool {
        let text = fold(text);
        self.0.iter().all(|word| next(&text, word, 0).is_some())
    }

    /// Where the words stand in the text, from left to right, never
    /// overlapping. Counted in UTF-16 units.
    pub fn marks(&self, text: &str) -> Vec<Range<u32>> {
        let mut folded = String::new();
        // Where each letter begins, folded and in the text.
        let mut letters = Vec::new();
        let mut units = 0;
        for letter in letters_of(text) {
            letters.push((folded.len(), units));
            fold_letter(letter, &mut folded);
            units += letter.chars().map(|c| c.len_utf16() as u32).sum::<u32>();
        }
        letters.push((folded.len(), units));
        let mut found = Vec::new();
        for word in &self.0 {
            let mut from = 0;
            while let Some(at) = next(&folded, word, from) {
                from = at.end;
                // One letter can become two: then the whole letter is marked.
                let first = letters.partition_point(|l| l.0 <= at.start) - 1;
                let end = letters.partition_point(|l| l.0 < at.end);
                found.push(letters[first].1..letters[end].1);
            }
        }
        found.sort_unstable_by_key(|r| (r.start, r.end));
        let mut marks: Vec<Range<u32>> = Vec::new();
        for next in found {
            match marks.last_mut() {
                Some(last) if next.start < last.end => last.end = last.end.max(next.end),
                Some(_) | None => marks.push(next),
            }
        }
        marks
    }
}

/// The word at `from` or later. An accent behind it belongs to its last letter,
/// which is then another one.
fn next(text: &str, word: &str, mut from: usize) -> Option<Range<usize>> {
    loop {
        let start = from + text.get(from..)?.find(word)?;
        let end = start + word.len();
        match text[end..].chars().next() {
            Some(c) if canonical_combining_class(c) != 0 => {
                from = start + text[start..].chars().next()?.len_utf8();
            }
            Some(_) | None => return Some(start..end),
        }
    }
}

fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let mut folded = String::with_capacity(text.len());
    letters_of(text).for_each(|letter| fold_letter(letter, &mut folded));
    folded
}

/// The text in pieces that do not change each other's form: a letter with all
/// that can join it.
fn letters_of(mut text: &str) -> impl Iterator<Item = &str> {
    let begins = |c: char| {
        c.is_ascii() || !is_combining_mark(c) && is_nfc_quick(once(c)) != IsNormalized::Maybe
    };
    std::iter::from_fn(move || {
        let end = (text.char_indices().skip(1))
            .find(|&(_, c)| begins(c))
            .map_or(text.len(), |(at, _)| at);
        let (letter, rest) = text.split_at(end);
        text = rest;
        (!letter.is_empty()).then_some(letter)
    })
}

/// Down, up and down again: some small letters have the same capital, and some
/// capitals are two letters.
fn fold_letter(letter: &str, to: &mut String) {
    if let [byte] = letter.as_bytes() {
        to.push(char::from(byte.to_ascii_lowercase()));
        return;
    }
    to.extend(
        letter
            .nfc()
            .flat_map(char::to_lowercase)
            .flat_map(char::to_uppercase)
            .flat_map(char::to_lowercase)
            .nfc(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stretches of the text that are marked.
    fn marked(question: &str, text: &str) -> Vec<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let marks = Words::new(question).marks(text);
        let texts = marks
            .iter()
            .map(|m| String::from_utf16(&units[m.start as usize..m.end as usize]).unwrap());
        texts.collect()
    }

    #[test]
    fn letters_and_words() {
        const JOINED: &str = "Caf\u{e9}";
        const APART: &str = "Cafe\u{301}";
        for (question, text, wanted) in [
            ("hello", "Say HELLO, hello", &["HELLO", "hello"][..]),
            ("ell", "Hello", &["ell"]),
            ("b a", "a b", &["a", "b"]),
            ("abc bcd", "xabcdx", &["abcd"]),
            ("a a", "banana", &["a", "a", "a"]),
            ("CAF\u{c9}", JOINED, &[JOINED]),
            ("CAF\u{c9}", APART, &[APART]),
            ("cafe\u{301}", JOINED, &[JOINED]),
            ("e", "x\u{e9} e\u{301} e", &["e"]),
            ("x", "x\u{302} x", &["x"]),
            ("STRASSE", "Die Stra\u{df}e", &["Stra\u{df}e"]),
            (
                "\u{3c3}\u{3bf}\u{3c3}",
                "\u{3a3}\u{39f}\u{3a3}",
                &["\u{3a3}\u{39f}\u{3a3}"],
            ),
            ("本語", "日本語です", &["本語"]),
            ("\u{1112}\u{1161}\u{11ab}", "한국", &["한"]),
            ("x", "\u{1f600}\u{1f600}x", &["x"]),
            ("\u{2764}", "a \u{2764}\u{fe0f}", &["\u{2764}\u{fe0f}"]),
        ] {
            assert_eq!(marked(question, text), wanted, "{question} in {text}");
            assert!(Words::new(question).are_in(text), "{question} in {text}");
        }
        for (question, text) in [
            ("a b", "only a"),
            ("e", "\u{e9}"),
            ("e", "e\u{301}"),
            ("\u{e9}", "e"),
            ("ab", "a b"),
        ] {
            assert!(!Words::new(question).are_in(text), "{question} in {text}");
        }
        assert!(Words::new(" \n").is_empty());
    }
}
