use super::*;
use std::{
    cell::Cell,
    ffi::OsStr,
    fs,
    io::Read,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
};

fn folder() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("Books").tempdir().unwrap()
}

#[test]
fn private_review_skips_whole_unsafe_subtrees_and_counts_each_rejection_once() {
    let tmp = folder();
    let root = tmp.path();
    fs::create_dir_all(root.join("books/audio")).unwrap();
    fs::write(root.join("books/audio/📚.m4b"), b"story").unwrap();
    fs::write(root.join("album"), b"").unwrap();
    for name in [".private", "bad:name", "bidi\u{2067}"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("secret"), b"x").unwrap();
    }
    for name in [
        ".key",
        "a\nb",
        "a\\b",
        "\u{202e}txt",
        "x\u{2028}",
        "\u{2029}x",
        " ",
    ] {
        fs::write(root.join(name), b"").unwrap();
    }
    fs::write(root.join(OsStr::from_bytes(b"\xff")), b"").unwrap();
    symlink("books", root.join("alias")).unwrap();
    symlink("album", root.join("books/link")).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, root.join("fifo"), rustix::fs::Mode::RUSR).unwrap();

    let (snapshot, monitor) = scan(root, || false).unwrap();
    assert_eq!(snapshot.name, root.file_name().unwrap().to_str().unwrap());
    assert_eq!(snapshot.skipped, 14);
    let files: Vec<_> = snapshot
        .files()
        .map(|row| {
            let (_, s, f) = row.unwrap();
            (s, f.size())
        })
        .collect();
    assert_eq!(
        files,
        [
            ("album".to_owned(), 0),
            ("books/audio/📚.m4b".to_owned(), 5)
        ]
    );
    for bad in [
        "",
        ".key",
        "alias/audio/📚.m4b",
        "./album",
        "../album",
        "/album",
        "books/link",
    ] {
        assert!(snapshot.open(bad).is_err());
    }
    let path = "books/audio/📚.m4b";
    let mut file = snapshot.open(path).unwrap();
    let mut data = String::new();
    file.read_to_string(&mut data).unwrap();
    assert_eq!(data, "story");
    snapshot.verify(path, &file).unwrap();
    assert!(snapshot.verify("album", &file).is_err());
    fs::write(root.join(".private/secret"), b"y").unwrap();
    let second = scan(root, || false).unwrap().0;
    assert_eq!(snapshot.skipped, second.skipped);
    assert!(
        snapshot
            .entries
            .rows()
            .map(Result::unwrap)
            .eq(second.entries.rows().map(Result::unwrap))
    );
    monitor.recheck(&snapshot, || false, &mut |_| {}).unwrap();
    assert!(!monitor.dirty().unwrap());
}

#[test]
fn only_absolute_visible_roots_with_no_symlink_components_are_accepted() {
    let tmp = folder();
    let base = tmp.path();
    fs::create_dir_all(base.join("parent/books")).unwrap();
    symlink("parent", base.join("alias")).unwrap();
    for name in [".private", "bad:name", "x\u{200f}", "x\u{2028}"] {
        let path = base.join(name);
        fs::create_dir(&path).unwrap();
        assert!(scan(&path, || false).is_err());
    }
    for path in [
        PathBuf::from("/"),
        PathBuf::from("relative"),
        base.join("alias"),
        base.join("alias/books"),
        base.join("parent/../parent"),
    ] {
        assert!(scan(&path, || false).is_err());
    }
}

#[test]
fn unreadable_visible_entries_are_not_counted_as_skip_or_omitted() {
    let tmp = folder();
    let file = tmp.path().join("file");
    fs::write(&file, b"story").unwrap();
    let dir = tmp.path().join("dir");
    fs::create_dir(&dir).unwrap();
    for path in [&file, &dir] {
        let saved = fs::metadata(path).unwrap().permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        // Privileged test runners may retain access despite the mode.
        let readable = File::open(path).is_ok();
        let result = scan(tmp.path(), || false);
        fs::set_permissions(path, saved).unwrap();
        if readable {
            assert_eq!(result.unwrap().0.count, 1);
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
    }
}

#[test]
fn cancellation_or_changes_during_enumeration_never_return_a_partial_review() {
    let tmp = folder();
    let path = tmp.path().join("file");
    fs::write(&path, b"first").unwrap();
    let calls = Cell::new(0);
    let err = scan(tmp.path(), || {
        calls.set(calls.get() + 1);
        calls.get() > 1
    })
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);

    // In-place writes do not alter the directory stamp. Even a write
    // before the file's first stat must invalidate the scan.
    let first = Cell::new(true);
    let result = scan(tmp.path(), || {
        if !first.replace(false) {
            fs::write(&path, b"changed").unwrap();
        }
        false
    });
    assert!(result.is_err());
}

#[test]
fn automatic_recheck_requires_identical_stamps_and_uninterrupted_watches() {
    let tmp = folder();
    let root = tmp.path().join("Root");
    fs::create_dir_all(root.join("nested")).unwrap();
    let path = root.join("nested/file");
    let outside = tmp.path().join("outside");
    fs::write(&path, b"first").unwrap();
    fs::hard_link(&path, &outside).unwrap();
    let (first, monitor) = scan(&root, || false).unwrap();
    monitor.recheck(&first, || false, &mut |_| {}).unwrap();
    let mut wrote = false;
    let result = monitor.recheck(&first, || false, &mut |p| {
        if p == "nested" && !wrote {
            fs::write(&outside, b"other").unwrap();
            wrote = true;
        }
    });
    assert!(wrote && result.is_err());
    assert!(monitor.dirty().unwrap());
    let (second, fresh) = scan(&root, || false).unwrap();
    assert!(fresh.recheck(&first, || false, &mut |_| {}).is_err());
    fresh.recheck(&second, || false, &mut |_| {}).unwrap();
    assert!(monitor.recheck(&second, || false, &mut |_| {}).is_err());
    fs::write(outside, b"third").unwrap();
    assert!(fresh.dirty().unwrap());
}

#[test]
fn a_clean_queue_does_not_excuse_a_different_tree_or_totals() {
    let tmp = folder();
    let root = tmp.path();
    fs::create_dir_all(root.join("nested/empty")).unwrap();
    fs::write(root.join("book"), b"story").unwrap();
    fs::hard_link(root.join("book"), root.join("alias")).unwrap();
    fs::write(root.join(".hidden"), b"").unwrap();
    let (snapshot, monitor) = scan(root, || false).unwrap();
    let check = |expected: &Snapshot| monitor.recheck(expected, || false, &mut |_| {});
    check(&snapshot).unwrap();

    // Model stale bindings (e.g. after a mount) without any inotify event.
    fn rows(snapshot: &mut Snapshot) -> &mut Vec<(String, index::Mark)> {
        let index::Index::Memory(rows) = &mut snapshot.entries else {
            panic!()
        };
        rows
    }
    let mut stale = snapshot.clone();
    let root = stale.entries.find("").unwrap().unwrap().1;
    rows(&mut stale)
        .iter_mut()
        .find(|r| r.0 == "nested")
        .unwrap()
        .1 = root;
    let result = monitor.recheck(&stale, || false, &mut |path| {
        assert_ne!(path, "nested/empty", "descended into a stale directory");
    });
    assert!(result.is_err());

    let reject = |edit: fn(&mut Snapshot)| {
        let mut stale = snapshot.clone();
        edit(&mut stale);
        assert!(check(&stale).is_err());
    };
    reject(|s| {
        let mark = s.entries.find("nested/empty").unwrap().unwrap().1;
        rows(s).insert(3, ("missing".into(), mark));
    });
    reject(|s| {
        let mark = s.entries.find("book").unwrap().unwrap().1;
        rows(s).insert(3, ("missing".into(), mark));
    });
    reject(|s| {
        let (_, mark) = rows(s).remove(1);
        rows(s).insert(2, ("moved".into(), mark));
    });
    reject(|s| s.skipped = 0);
    reject(|s| s.bytes -= 1);
    reject(|s| s.name.push('x'));
    reject(|s| s.root_id = s.root_id.is_none().then_some([0; 32]));
    assert!(!monitor.dirty().unwrap());
    check(&snapshot).unwrap();
}

#[test]
fn recheck_can_be_cancelled_even_at_the_last_directory() {
    let tmp = folder();
    fs::create_dir(tmp.path().join("empty")).unwrap();
    let (snapshot, monitor) = scan(tmp.path(), || false).unwrap();
    let cancelled = Cell::new(false);
    let result = monitor.recheck(&snapshot, || cancelled.get(), &mut |path| {
        if path == "empty" {
            cancelled.set(true);
        }
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    monitor.recheck(&snapshot, || false, &mut |_| {}).unwrap();
}

#[test]
fn substitution_of_a_parent_invalidates_an_unchanged_open_file() {
    let tmp = folder();
    let root = tmp.path();
    let parent = root.join("books");
    fs::create_dir(&parent).unwrap();
    fs::write(parent.join("story"), b"old").unwrap();
    let (snapshot, monitor) = scan(root, || false).unwrap();
    let file = snapshot.open("books/story").unwrap();
    fs::rename(&parent, root.join("original")).unwrap();
    symlink("original", &parent).unwrap();
    assert!(snapshot.open("books/story").is_err());
    assert!(snapshot.verify("books/story", &file).is_err());
    assert!(monitor.dirty().unwrap());
}

#[test]
fn nested_writes_even_through_an_outside_link_invalidate_open_files() {
    let tmp = folder();
    let root = tmp.path().join("books");
    fs::create_dir_all(root.join("audio")).unwrap();
    let link = tmp.path().join("outside");
    fs::write(&link, b"first").unwrap();
    fs::hard_link(&link, root.join("audio/book")).unwrap();
    let (snapshot, monitor) = scan(&root, || false).unwrap();
    let file = snapshot.open("audio/book").unwrap();
    fs::write(&link, b"second").unwrap();
    assert!(monitor.dirty().unwrap());
    assert!(snapshot.verify("audio/book", &file).is_err());
    assert!(snapshot.open("audio/book").is_err());
    let fresh = scan(&root, || false).unwrap().0;
    assert_ne!(
        snapshot.stamp("audio/book").unwrap(),
        fresh.stamp("audio/book").unwrap()
    );
}

#[tokio::test]
async fn watch_empty_subdirectories_and_keep_invalidation_latched_across_waits() {
    let tmp = folder();
    let root = tmp.path().to_owned();
    let nested = root.join("empty");
    fs::create_dir(&nested).unwrap();
    let (_, mut monitor): (Snapshot, Monitor) = std::thread::spawn(move || scan(&root, || false))
        .join()
        .unwrap()
        .unwrap();
    assert!(!monitor.dirty().unwrap());
    let (result, ()) = tokio::join!(biased; monitor.changed(), async {
        fs::write(nested.join("new"), b"").unwrap();
    });
    result.unwrap();
    assert!(monitor.dirty().unwrap());
    monitor.changed().await.unwrap();
    assert!(monitor.dirty().unwrap());
}

#[test]
fn moving_the_selected_root_or_an_ancestor_is_a_change() {
    let tmp = folder();
    let parent = tmp.path().join("parent");
    let root = parent.join("root");
    fs::create_dir_all(&root).unwrap();
    let (_, monitor) = scan(&root, || false).unwrap();
    let moved = parent.join("renamed");
    fs::rename(&root, &moved).unwrap();
    assert!(monitor.dirty().unwrap());
    let (_, monitor) = scan(&moved, || false).unwrap();
    fs::rename(&parent, tmp.path().join("moved")).unwrap();
    assert!(monitor.dirty().unwrap());
}

#[test]
fn sparse_files_above_eight_gib_are_accepted_at_the_depth_limit() {
    let tmp = folder();
    let deepest = tmp.path().join("d/".repeat(32));
    fs::create_dir_all(&deepest).unwrap();
    let large = File::create(deepest.join("large")).unwrap();
    let size = (8 << 30) + 1;
    large.set_len(size).unwrap();
    let snapshot = scan(tmp.path(), || false).unwrap().0;
    assert_eq!(snapshot.files().next().unwrap().unwrap().2.size(), size);
    fs::create_dir(deepest.join("too deep")).unwrap();
    assert_eq!(
        scan(tmp.path(), || false).unwrap_err().kind(),
        io::ErrorKind::FileTooLarge
    );
}

#[test]
fn excessive_file_counts_or_path_bytes_fail_instead_of_truncating() {
    let tmp = folder();
    let root = tmp.path().join("root");
    fs::create_dir(&root).unwrap();
    let source = tmp.path().join("source");
    fs::write(&source, b"initial data").unwrap();
    let name = |i| format!("{i:04}{}", "x".repeat(200));
    for i in 0..4096 {
        fs::hard_link(&source, root.join(name(i))).unwrap();
    }
    let (snapshot, monitor) = scan(&root, || false).unwrap();
    assert_eq!(snapshot.count, 4096);
    assert!(matches!(snapshot.entries, index::Index::Disk(_)));
    monitor.recheck(&snapshot, || false, &mut |_| {}).unwrap();
    let last = snapshot.open(&name(4095)).unwrap();
    snapshot.verify(&name(4095), &last).unwrap();
    fs::write(&source, b"outside edit").unwrap();
    assert!(monitor.dirty().unwrap());
    assert!(snapshot.verify(&name(4095), &last).is_err());
    let (_, fresh) = scan(&root, || false).unwrap();
    assert!(!fresh.dirty().unwrap());
    assert_eq!(
        fresh
            .recheck(&snapshot, || false, &mut |_| {})
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    fs::hard_link(&source, root.join("extra")).unwrap();
    assert_eq!(
        scan(&root, || false).unwrap_err().kind(),
        io::ErrorKind::FileTooLarge
    );

    let long = tmp.path().join("long");
    let deep = long.join(format!("{}/", "a".repeat(255)).repeat(10));
    fs::create_dir_all(&deep).unwrap();
    for i in 0..410 {
        fs::hard_link(&source, deep.join(i.to_string())).unwrap();
    }
    assert_eq!(
        scan(&long, || false).unwrap_err().kind(),
        io::ErrorKind::FileTooLarge
    );
}
