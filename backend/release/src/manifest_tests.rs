use crate::manifest::{File, MAX_LEN, Manifest, Unreadable};
use hegel::TestCase;
use hegel::generators as gs;

/// One letter more than a name may have.
const LONG: &str = "0123456789012345678901234567890123456789012345678901234567890123x";
const TEXT: &str = include_str!("../vectors/release.txt");

#[hegel::composite]
pub(crate) fn manifests(tc: &TestCase) -> Manifest {
    let count = || gs::integers::<u64>().min_value(1);
    let systems = ["linux-x64", "macos", "windows-x64"];
    Manifest {
        keys: tc.draw(count()),
        list: [tc.draw(gs::integers::<u8>()); 32],
        number: tc.draw(count()),
        version: format!("0.{}.0", tc.draw(gs::integers::<u8>())),
        commit: [tc.draw(gs::integers::<u8>()); 20],
        files: systems
            .into_iter()
            .filter(|_| tc.draw(gs::booleans()))
            .map(|system| {
                let file = File {
                    size: tc.draw(count()),
                    sha256: [tc.draw(gs::integers::<u8>()); 32],
                };
                (system.to_owned(), file)
            })
            .collect(),
    }
}

#[test]
fn the_example_reads() {
    let release = Manifest::read(TEXT.as_bytes()).unwrap();
    assert_eq!((release.keys, release.number), (1, 7));
    assert_eq!(release.version, "0.3.0");
    assert_eq!(release.files["linux-x64"].size, 40_974_657);
    assert_eq!(release.write().unwrap(), TEXT);
}

#[hegel::test]
fn what_is_written_reads_back_also_with_lines_of_later_versions(tc: TestCase) {
    let release = tc.draw(manifests());
    let mut text = release.write().unwrap();
    assert_eq!(Manifest::read(text.as_bytes()), Ok(release.clone()));

    let ends: Vec<usize> = text.match_indices('\n').map(|(i, _)| i + 1).collect();
    let at = ends[tc.draw(gs::integers::<usize>().max_value(ends.len() - 1))];
    text.insert_str(at, "later something new\n");
    assert_eq!(Manifest::read(text.as_bytes()), Ok(release));
}

#[hegel::test]
fn a_known_line_twice_or_missing_is_refused(tc: TestCase) {
    let text = tc.draw(manifests()).write().unwrap();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let i = tc.draw(gs::integers::<usize>().max_value(lines.len() - 1));

    if i > 0 {
        let twice = format!("{text}{}", lines[i]);
        assert_eq!(Manifest::read(twice.as_bytes()), Err(Unreadable));
    }
    // A missing `file` line is a release without that system.
    if !lines[i].starts_with("file ") {
        let missing = [&lines[..i], &lines[i + 1..]].concat().concat();
        assert_eq!(Manifest::read(missing.as_bytes()), Err(Unreadable));
    }
}

/// Damage may give another release, but then its text says exactly that one.
#[hegel::test]
fn damaged_text_never_reads_as_something_it_does_not_say(tc: TestCase) {
    let release = tc.draw(manifests());
    let mut text = release.write().unwrap().into_bytes();
    let at = tc.draw(gs::integers::<usize>().max_value(text.len() - 1));
    let byte = tc.draw(gs::integers::<u8>());
    tc.assume(text[at] != byte);
    text[at] = byte;
    if let Ok(read) = Manifest::read(&text) {
        let known = |line: &&str| {
            ["lalia", "keys", "number", "version", "commit", "file"]
                .contains(&line.split(' ').next().unwrap())
        };
        let text = String::from_utf8(text).unwrap();
        let mut said: Vec<&str> = text.lines().filter(known).collect();
        let written = read.write().unwrap();
        let mut wrote: Vec<&str> = written.lines().collect();
        said.sort_unstable();
        wrote.sort_unstable();
        assert_eq!(said, wrote);
    }
}

#[test]
fn other_spellings_are_refused() {
    let changes = [
        ("keys 1", "keys 01"),
        ("keys 1", "keys +1"),
        ("keys 1", "keys 0"),
        ("keys 1", "keys  1"),
        ("number 7", "number 18446744073709551616"),
        ("0.3.0", ""),
        ("0.3.0", "0.3.0 beta"),
        ("0.3.0", LONG),
        ("0.3.0", "0.3.0\nlater \t"),
        ("0.3.0", "0.3.0\nlater ö"),
        ("commit 0123456789abcdef", "commit 0123456789ABCDEF"),
        ("commit 01", "commit "),
        ("linux-x64 ", "linux/x64 "),
        ("sha256:", "sha512:"),
        ("lalia release", "lalia release 2"),
        (" sha256:", " "),
        ("\n", "\r\n"),
        ("0.3.0", "0.3.ö"),
    ];
    for (from, to) in changes {
        let text = TEXT.replacen(from, to, 1);
        assert_ne!(text, TEXT);
        assert_eq!(Manifest::read(text.as_bytes()), Err(Unreadable), "{to}");
    }
    let cut = TEXT.trim_end();
    assert_eq!(Manifest::read(cut.as_bytes()), Err(Unreadable));
    assert_eq!(Manifest::read(b""), Err(Unreadable));
}

#[test]
fn the_length_has_a_limit() {
    let fill = MAX_LEN - TEXT.len() - "later \n".len();
    let text = |n| format!("{TEXT}later {}\n", "x".repeat(n));
    assert!(Manifest::read(text(fill).as_bytes()).is_ok());
    assert_eq!(Manifest::read(text(fill + 1).as_bytes()), Err(Unreadable));
}

#[test]
fn nothing_is_written_that_no_app_can_read() {
    let mut release = Manifest::read(TEXT.as_bytes()).unwrap();
    release.version = "0.3.0\nnumber 9".to_owned();
    assert_eq!(release.write(), Err(Unreadable));
}
