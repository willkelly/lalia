//! The list of a shared folder (`doc/design/folders.md` 2.3 and 3).
use std::collections::BTreeMap;

use hegel::TestCase;
use hegel::generators as gs;
use lalia_proto::files::{
    FolderFile, ListedFile, MAX_FOLDER_FILES, MAX_LIST_BYTES, TooMuch, is_shareable_path,
    read_list, write_list,
};
use lalia_proto::ids::BlobHash;
use lalia_proto::wire::encode;

fn below(tc: &TestCase, n: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(n - 1))
}

const PIECES: [&str; 14] = [
    "a", "B", "é", "字", " ", "/", "/", ".", "..", "\\", "\u{202e}", "\n", ".git", "x.txt",
];

fn path(tc: &TestCase) -> String {
    let long = below(tc, 10) == 0;
    let mut path: String = (0..below(tc, 6))
        .map(|_| PIECES[below(tc, PIECES.len())])
        .collect();
    if long {
        let n = [254, 255, 256, 999, 1_000, 1_001][below(tc, 6)];
        while path.len() < n {
            path.push(if path.len() % 200 == 199 { '/' } else { 'l' });
        }
    }
    path
}

fn file(tc: &TestCase) -> FolderFile {
    let ready = tc.draw(gs::booleans());
    FolderFile {
        path: path(tc),
        size: tc.draw(gs::integers::<u64>()),
        hash: ready.then(|| BlobHash::from_bytes([1; 32])),
        date_ms: tc.draw(gs::booleans()).then_some(5),
    }
}

/// Written out a second time, piece by piece.
fn may_be_shared(path: &str) -> bool {
    let hidden = |c: char| c.is_control() || c == '\u{202e}';
    let mut good = !path.is_empty() && path.len() <= 1_000;
    for piece in path.split('/') {
        good &= (1..=255).contains(&piece.len());
        good &= !piece.starts_with('.');
        good &= !piece.chars().any(|c| hidden(c) || c == '\\');
    }
    good
}

#[test]
fn a_list_reads_back_and_drops_only_bad_paths() {
    hegel::Hegel::new(|tc: TestCase| {
        let files: Vec<_> = (0..below(&tc, 8)).map(|_| file(&tc)).collect();
        tc.note(&format!("{files:?}"));
        let bytes = write_list(&files).unwrap();
        let mut good = BTreeMap::new();
        for file in &files {
            assert_eq!(is_shareable_path(&file.path), may_be_shared(&file.path));
            if may_be_shared(&file.path) {
                good.entry(file.path.clone()).or_insert(file.clone());
            }
        }
        let read = read_list(&bytes).unwrap();
        assert!(read.iter().all(|f| !f.newer));
        let read: Vec<_> = read.into_iter().map(|f| f.file).collect();
        assert_eq!(read, good.values().cloned().collect::<Vec<_>>());

        // The order in which a disk names them does not show.
        let mut turned: Vec<_> = good.into_values().collect();
        let sorted = write_list(&turned).unwrap();
        turned.reverse();
        assert_eq!(write_list(&turned).unwrap(), sorted);
    })
    .run();
}

#[test]
fn any_bytes_are_a_list_within_the_limits_or_none() {
    hegel::Hegel::new(|tc: TestCase| {
        let files: Vec<_> = (0..below(&tc, 4)).map(|_| file(&tc)).collect();
        let mut bytes = write_list(&files).unwrap();
        for _ in 0..below(&tc, 4) {
            let at = below(&tc, bytes.len());
            match below(&tc, 3) {
                0 => bytes[at] = tc.draw(gs::integers::<u8>()),
                1 => bytes.truncate(at.max(1)),
                _ => bytes.insert(at, tc.draw(gs::integers::<u8>())),
            }
        }
        for ListedFile { file, .. } in read_list(&bytes).unwrap_or_default() {
            assert!(may_be_shared(&file.path));
        }
    })
    .run();
}

#[test]
fn a_later_part_of_one_file_does_not_touch_the_others() {
    let plain = |path: &str| FolderFile {
        path: path.into(),
        size: 1,
        hash: None,
        date_ms: None,
    };
    for (key, newer) in [(3_u8, true), (31, true), (32 + 1, false)] {
        let mut later = encode(&plain("b")).unwrap();
        later[0] += 1;
        later.extend(encode(&key).unwrap());
        later.push(0xf5);
        let mut bytes = vec![0xa1, 0x00, 0x82];
        bytes.extend(encode(&plain("a")).unwrap());
        bytes.extend(later);
        let read = read_list(&bytes).unwrap();
        let read: Vec<_> = read.iter().map(|f| (&*f.file.path, f.newer)).collect();
        assert_eq!(read, [("a", false), ("b", newer)]);
    }
}

#[test]
fn both_limits_hold_on_both_sides() {
    let many = |n: usize, name: usize| -> Vec<_> {
        (0..n)
            .map(|i| FolderFile {
                path: format!("{i:05}{}", "/abc".repeat(name)),
                size: 1,
                hash: None,
                date_ms: None,
            })
            .collect()
    };
    let most = write_list(&many(MAX_FOLDER_FILES, 1)).unwrap();
    assert_eq!(read_list(&most).unwrap().len(), MAX_FOLDER_FILES);
    let over = many(MAX_FOLDER_FILES + 1, 1);
    assert_eq!(write_list(&over), Err(TooMuch::Files));
    assert_eq!(
        write_list(&many(MAX_FOLDER_FILES, 120)),
        Err(TooMuch::Names)
    );

    // What a faulty device sends.
    let mut bytes = vec![0xa1, 0x00, 0x99, 0x27, 0x11];
    for file in &over {
        bytes.extend(encode(file).unwrap());
    }
    assert_eq!(read_list(&bytes), None);
    let mut long = write_list(&[]).unwrap();
    long[0] += 1;
    long.extend([0x18, 0x40, 0x5a]);
    long.extend(u32::try_from(MAX_LIST_BYTES).unwrap().to_be_bytes());
    long.resize(long.len() + MAX_LIST_BYTES, 0);
    assert_eq!(read_list(&long), None);
}
