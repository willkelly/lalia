//! Exercise the Dart editor's examples against real Automerge replicas.
#![cfg(feature = "chat")]

use lalia_core::document::{Document, Splice};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Vectors {
    about: String,
    diff: Vec<Diff>,
    rebase: Vec<Rebase>,
}

#[derive(Deserialize, Serialize)]
struct Diff {
    from: String,
    to: String,
    splice: Splice,
}

#[derive(Deserialize, Serialize)]
struct Rebase {
    text: String,
    mine: Splice,
    over: Vec<Splice>,
    first: bool,
    splices: Vec<Splice>,
    result: String,
}

fn vectors() -> Vectors {
    let raw: serde_json::Value =
        serde_json::from_str(include_str!("../../../doc/vectors/notes.json")).unwrap();
    let vectors = serde_json::from_value(raw.clone()).unwrap();
    // No ignored fields even in nested splices, without tightening the
    // wire decoder for future clients.
    assert_eq!(serde_json::to_value(&vectors).unwrap(), raw);
    vectors
}

fn patched(text: &str, edits: &[Splice]) -> String {
    let mut units: Vec<_> = text.encode_utf16().collect();
    for s in edits {
        assert!(String::from_utf16(&units[..s.at]).is_ok());
        assert!(String::from_utf16(&units[s.at + s.delete..]).is_ok());
        units.splice(s.at..s.at + s.delete, s.insert.encode_utf16());
        assert!(String::from_utf16(&units).is_ok());
    }
    String::from_utf16(&units).unwrap()
}

#[test]
fn editor_and_core_patches_produce_the_same_text() {
    for Diff { from, to, splice } in vectors().diff {
        assert_eq!(patched(&from, &[splice]), to);
        let mut doc = Document::default();
        doc.edit("a", 0, &from).unwrap();
        let base = doc.revision();
        doc.edit("a", base, &to).unwrap();
        assert_eq!(doc.text(), to);
        assert_eq!(patched(&from, &doc.splices_since(base).unwrap()), to);
        assert_eq!(doc.revision(), base + u64::from(from != to));
    }
}

#[test]
fn concurrent_splices_agree_with_the_editor_in_both_delivery_orders() {
    let cases = vectors().rebase;
    for (i, case) in cases.iter().enumerate() {
        let mut left = Document::default();
        left.edit("seed", 0, &case.text).unwrap();
        let mut right = left.clone();
        let base = left.revision();
        // Choose ordinary actors that exercise each tie order in the examples.
        // This is not a protocol rule for ordering arbitrary stale drafts.
        let (mine, other) = if case.first { ("b", "a") } else { ("a", "b") };
        let s = &case.mine;
        let local = left.splice(mine, s.at, s.delete, &s.insert).unwrap();
        for s in &case.over {
            if let Some(edit) = right.splice(other, s.at, s.delete, &s.insert).unwrap() {
                left.apply(other, edit).unwrap();
            }
        }
        let before = right.text().to_owned();
        assert_eq!(patched(&before, &case.splices), case.result, "rebase[{i}]");
        let revision = right.revision();
        // An edit made against old text gets a separate Automerge branch
        // even if the same author also made the intervening changes.
        let draft = patched(&case.text, std::slice::from_ref(&case.mine));
        for author in [mine, other] {
            let mut stale = right.clone();
            stale.edit(author, base, &draft).unwrap();
            assert!(
                cases.iter().any(|v| v.text == case.text
                    && v.mine == case.mine
                    && v.over == case.over
                    && v.result == stale.text()),
                "rebase[{i}], stale draft by {author}: {:?}",
                stale.text()
            );
        }
        if let Some(edit) = local {
            right.apply(mine, edit).unwrap();
        }
        assert_eq!(left.text(), right.text(), "rebase[{i}]");
        assert_eq!(
            patched(&before, &right.splices_since(revision).unwrap()),
            right.text(),
            "rebase[{i}]"
        );
        assert_eq!(right.text(), case.result, "rebase[{i}]");
    }
}

#[test]
fn a_draft_from_before_interleaved_edits_preserves_all_three_authors() {
    let mut doc = Document::default();
    doc.edit("a", 0, "one 😀 two\r\n").unwrap();
    let base = doc.revision();
    for (actor, text) in [
        ("b", "one 😀 two!\r\n"),
        ("c", "# one 😀 two!\r\n"),
        ("a", "# one 😀 two!\r\nthree"),
    ] {
        doc.edit(actor, doc.revision(), text).unwrap();
    }
    let mut replica = doc.clone();
    let edit = doc.edit("a", base, "one 👩‍💻 two\r\n").unwrap().unwrap();
    replica.apply("a", edit).unwrap();
    assert_eq!(doc.text(), "# one 👩‍💻 two!\r\nthree");
    assert_eq!(replica.text(), doc.text());
    assert_eq!(
        patched("one 😀 two\r\n", &doc.splices_since(base).unwrap()),
        doc.text()
    );
}

#[test]
fn concurrent_insertions_keep_every_author_even_when_two_look_identical() {
    let mut base = Document::default();
    base.edit("seed", 0, "😀😀\r\n").unwrap();
    let edits = [("a", "e\u{301}"), ("b", "👩‍💻"), ("c", "e\u{301}")].map(|(actor, text)| {
        let edit = base.clone().splice(actor, 2, 0, text).unwrap().unwrap();
        (actor, edit)
    });
    let mut forward = base.clone();
    let mut reverse = base;
    for (actor, edit) in edits.clone() {
        forward.apply(actor, edit).unwrap();
    }
    for (actor, edit) in edits.into_iter().rev() {
        reverse.apply(actor, edit).unwrap();
    }
    assert_eq!(forward.text(), reverse.text());
    assert!(matches!(
        forward.text(),
        "😀e\u{301}e\u{301}👩‍💻😀\r\n" | "😀e\u{301}👩‍💻e\u{301}😀\r\n" | "😀👩‍💻e\u{301}e\u{301}😀\r\n"
    ));
}
