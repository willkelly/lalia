use super::{
    Child, Entry, Error, FileObject, Id, Link, MAX_PAGE, Page, Request, Root, Step, build,
};
use Error::{InvalidListing, Limit};
use data_encoding::HEXLOWER;
use hegel::{TestCase, generators as gs};
use sha2::{Digest, Sha256};
use std::{cell::Cell, collections::BTreeMap};

fn file(name: impl Into<String>, size: u64) -> Child {
    Child::File(Entry {
        path: name.into(),
        digest: [1; 32],
        file: FileObject {
            size,
            ciphertext: [2; 32],
            key: [3; 32],
        },
    })
}

// Independent wire writer. Also lets us authenticate malformed input without
// passing it through any of the writer's validation or accounting.
fn link(data: &[u8], count: u64, files: u64, bytes: u64) -> Link {
    Link {
        hash: Sha256::new()
            .chain_update(b"lalia/folders/page\0")
            .chain_update(data)
            .finalize()
            .into(),
        count,
        files,
        bytes,
        paths: files,
        depth: 0,
    }
}

fn descriptor(data: &mut Vec<u8>, child: Link) {
    data.extend(child.hash);
    for n in [child.count, child.files, child.bytes, child.paths] {
        data.extend(n.to_be_bytes());
    }
    data.push(child.depth);
}

fn leaf(rows: &[Child]) -> Vec<u8> {
    let mut data = vec![0];
    for row in rows {
        data.push(u8::try_from(row.name().len()).unwrap());
        data.extend(row.name().as_bytes());
        match row {
            Child::File(e) => {
                data.push(0);
                data.extend(e.file.size.to_be_bytes());
                data.extend(e.digest);
                data.extend(e.file.ciphertext);
                data.extend(e.file.key);
            }
            Child::Directory(_, child) => {
                data.push(1);
                descriptor(&mut data, *child);
            }
        }
    }
    data
}

fn branch(prefix: &[u8], edges: &[(u8, Link)]) -> Vec<u8> {
    let mut data = vec![1, u8::try_from(prefix.len()).unwrap()];
    data.extend(prefix);
    for &(byte, child) in edges {
        data.push(byte);
        descriptor(&mut data, child);
    }
    data
}

// Batch oracle: the first and last names determine the common prefix of
// the entire range. Compute totals directly from rows, never child pages.
fn reference(rows: &[Child], pages: &mut Vec<(Link, Vec<u8>)>) -> Link {
    let data = if rows.len() <= 128 {
        leaf(rows)
    } else {
        let first = rows[0].name().as_bytes();
        let last = rows.last().unwrap().name().as_bytes();
        let n = first.iter().zip(last).take_while(|(a, b)| a == b).count();
        let edge = |row: &Child| row.name().as_bytes().get(n).copied().unwrap_or(0);
        let edges: Vec<_> = rows
            .chunk_by(|a, b| edge(a) == edge(b))
            .map(|group| (edge(&group[0]), reference(group, pages)))
            .collect();
        branch(&first[..n], &edges)
    };
    let (mut files, mut bytes, mut depth, mut paths) = (0, 0, 0, 0);
    for row in rows {
        match row {
            Child::File(e) => {
                files += 1;
                bytes += e.file.size;
                paths += e.path.len() as u64;
            }
            Child::Directory(_, child) => {
                files += child.files;
                bytes += child.bytes;
                paths += child.paths + child.files * (row.name().len() as u64 + 1);
                depth = depth.max(child.depth + 1);
            }
        }
    }
    let root = Link {
        depth,
        paths,
        ..link(&data, rows.len() as u64, files, bytes)
    };
    pages.push((root, data));
    root
}

type Store = BTreeMap<Id, Vec<u8>>;

fn walk(request: Request, pages: &Store, rows: &[Child]) {
    let link = request.link();
    assert_eq!(link.count, rows.len() as u64);
    match request.verify(&pages[&link.hash]).unwrap().page {
        Page::Leaf(children) => assert_eq!(children, rows),
        Page::Branch(branch) => {
            let mut start = 0;
            for child in branch.children() {
                let end = start + child.link().count as usize;
                let group = &rows[start..end];
                for (i, row) in group.iter().enumerate() {
                    assert_eq!(branch.find(row.name()).as_ref(), Some(&child));
                    let (found, offset) = branch.at((start + i) as u64).unwrap();
                    assert_eq!(found, child);
                    assert_eq!(offset, i as u64);
                }
                walk(child, pages, group);
                start = end;
            }
            assert_eq!(start, rows.len());
            assert_eq!(branch.at(link.count), None);
            assert_eq!(branch.at(u64::MAX), None);
        }
    }
}

fn check(rows: &[Child]) -> (Link, Store) {
    let mut expected = Vec::new();
    let root = reference(rows, &mut expected);
    let mut expected = expected.into_iter();
    let mut pages = Store::new();
    let result = build(rows.iter().cloned().map(Ok), |child, data| {
        let (want, bytes) = expected.next().unwrap();
        assert_eq!(child, want);
        assert_eq!(data, bytes);
        assert!(pages.insert(child.hash, bytes).is_none());
        Ok::<_, Error>(())
    });
    assert_eq!(result, Ok(root));
    assert!(expected.next().is_none());
    walk(root.directory(), &pages, rows);
    (root, pages)
}

fn numbered(prefix: &str, n: u64) -> Vec<Child> {
    (0..n).map(|i| file(format!("{prefix}{i:04}"), i)).collect()
}

#[test]
fn streaming_matches_batch_across_range_boundaries() {
    let (dir, _) = check(&numbered("nested", 133));
    for n in [0, 1, 2, 126, 127, 128, 129, 130, 255, 256, 257, 1290, 4097] {
        for width in [1, 3, 17] {
            let mut rows: Vec<_> = (0..n)
                .map(|i| {
                    let name = format!("写真{:02}-{:05}.png", i % width, (i * 7919) % 10007);
                    if i % 7 == 0 {
                        Child::Directory(name, dir)
                    } else {
                        file(name, i << 32)
                    }
                })
                .collect();
            rows.sort_by(|a, b| a.name().cmp(b.name()));
            check(&rows);
        }
    }
}

#[test]
fn terminal_edges_and_splits_inside_utf8_use_bytes_not_characters() {
    let mut rows = vec![file("a", 0)];
    rows.extend(numbered("aè", 128));
    rows.extend(numbered("aé", 129));
    let (root, pages) = check(&rows);
    let Page::Branch(top) = root.directory().verify(&pages[&root.hash]).unwrap().page else {
        panic!();
    };
    assert_eq!(top.find("a"), top.children().next());
    assert_eq!(top.find(""), None);
    assert_eq!(top.find("b"), None);
    assert_eq!(top.find("az"), None);
    let next = top.find("aé0000").unwrap();
    let Page::Branch(split) = next.verify(&pages[&next.link().hash]).unwrap().page else {
        panic!();
    };
    assert_eq!(split.find("aê"), None);
    assert_eq!(split.find("a"), None);
    assert_ne!(split.find("aè"), split.find("aé"));

    // Longest names and a succession of terminal edges. The last 129
    // names share 252 bytes, not 252 characters.
    let mut deep: Vec<_> = (1..=126).map(|i| file("é".repeat(i), 0)).collect();
    deep.extend((0..129).map(|i| file(format!("{}{i:03}", "é".repeat(126)), i)));
    check(&deep);
}

#[test]
fn splitting_merging_and_renaming_preserve_unaffected_subtrees() {
    let mut rows = numbered("a", 128);
    rows.extend(numbered("z", 128));
    let (before, old) = check(&rows);
    rows.insert(128, file("a0128", 128));
    let (after, new) = check(&rows);
    assert_ne!(before.hash, after.hash);
    let (stable, _) = check(&rows[129..]);
    assert_eq!(
        old.keys()
            .filter(|h| new.contains_key(*h))
            .collect::<Vec<_>>(),
        [&stable.hash]
    );
    let renamed = |name: &str| {
        let (root, pages) = check(&[Child::Directory(name.into(), after)]);
        let Page::Leaf(children) = root.directory().verify(&pages[&root.hash]).unwrap().page else {
            panic!();
        };
        let Child::Directory(_, child) = children[0] else {
            panic!()
        };
        walk(child.directory(), &new, &rows);
        root
    };
    let a = renamed("old");
    let b = renamed("new");
    assert_ne!(a.hash, b.hash);
    assert_eq!(a.count, 1);
    assert_eq!((a.files, a.bytes), (b.files, b.bytes));
    rows.remove(128);
    assert_eq!(check(&rows), (before, old));
}

fn rejected(rows: &[Child], files: u64, bytes: u64, error: Error) {
    let result = build(rows.iter().cloned().map(Ok), |_, _| Ok(()));
    assert_eq!(result, Err(error));
    let data = leaf(rows);
    let request = link(&data, rows.len() as u64, files, bytes).directory();
    assert_eq!(request.verify(&data), Err(error));
}

#[test]
fn names_must_be_safe_unique_sorted_components_even_across_pages() {
    let (dir, _) = check(&[file("ok", 1)]);
    for name in [
        "",
        " ",
        ".",
        "..",
        ".hidden",
        "a/b",
        "a\\b",
        "a:b",
        "a\0b",
        "a\nb",
        "a\u{202e}b",
        "a\u{2066}b",
        "a\u{2028}b",
        "a\u{200b}b",
    ] {
        for row in [file(name, 1), Child::Directory(name.into(), dir)] {
            rejected(&[row], 1, 1, InvalidListing);
        }
    }
    for name in ["a".repeat(256), "é".repeat(128)] {
        let result = build([Ok(file(name, 0))], |_, _| Ok(()));
        assert_eq!(result, Err(InvalidListing));
    }
    for name in ["a", "b"] {
        rejected(
            &[file(name, 1), Child::Directory("a".into(), dir)],
            2,
            2,
            InvalidListing,
        );
    }
    for last in ["a0299", "a0100", "b/b"] {
        let mut rows = numbered("a", 300);
        rows.push(file(last, 0));
        let result = build(rows.into_iter().map(Ok), |_, _| Ok(()));
        assert_eq!(result, Err(InvalidListing));
    }
}

#[test]
fn routes_verify_every_ancestor_and_read_only_the_requested_range() {
    let photos = numbered("照片", 5143);
    let (album, mut pages) = check(&photos);
    let (other, unrelated) = check(&numbered("private", 129));
    let mut rows = numbered("A", 250);
    rows.push(Child::Directory("B".into(), album));
    rows.push(Child::Directory("C".into(), other));
    let (directory, ancestors) = check(&rows);
    pages.extend(ancestors);
    let root = Root {
        name: "Library".into(),
        directory,
        metadata: vec![],
    };
    let resolve = |path: &str, offset, omit| {
        let mut route = root.route(path, offset)?;
        let mut visited = Vec::new();
        loop {
            let hash = route.request().link().hash;
            assert!(!unrelated.contains_key(&hash));
            assert!(!visited.contains(&hash));
            visited.push(hash);
            let bytes = if Some(hash) == omit {
                &unrelated[&other.hash]
            } else {
                &pages[&hash]
            };
            match route.advance(bytes)? {
                Step::Next(next) => route = next,
                Step::Found(row) => return Ok((vec![row], visited)),
                Step::Rows {
                    directory,
                    start,
                    rows,
                } => {
                    assert_eq!(directory, album);
                    let offset = offset.unwrap();
                    assert!((start..start + rows.len() as u64).contains(&offset));
                    assert_eq!(rows, photos[start as usize..][..rows.len()]);
                    return Ok((rows, visited));
                }
                Step::Absent => return Ok((vec![], visited)),
            }
        }
    };
    for i in [0, 1, 99, 100, 128, 900, 1000, 1942, 5142] {
        let (window, hops) = resolve("B", Some(i), None).unwrap();
        let (named, path) = resolve(&format!("B/照片{i:04}"), None, None).unwrap();
        assert_eq!(hops, path);
        assert_eq!(named, [photos[i as usize].clone()]);
        assert!(window.contains(&named[0]));
        for hash in hops {
            assert_eq!(resolve("B", Some(i), Some(hash)), Err(InvalidListing));
        }
    }
    assert!(resolve("B", Some(album.count), None).is_err());
    assert!(resolve("B/照片10000", None, None).unwrap().0.is_empty());
    assert!(resolve("A0000", Some(0), None).unwrap().0.is_empty());
    for invalid in ["", ".", "B/..", "B//x", "B/", "/B", "B/a/b"] {
        assert!(root.route(invalid, None).is_err());
    }
    assert!(root.route("", Some(u64::MAX)).is_err());
}

#[test]
fn depth_counts_directories_not_radix_branches() {
    let (mut child, _) = check(&[file("movie", 7)]);
    for depth in 1..=32 {
        let mut rows = numbered("a", 129);
        rows.push(Child::Directory("z".into(), child));
        (child, _) = check(&rows);
        assert_eq!(child.depth, depth);
    }
    rejected(
        &[Child::Directory("extra".into(), child)],
        child.files,
        child.bytes,
        Limit,
    );
}

#[test]
fn optional_fields_survive_and_unrecognized_requirements_fail_closed() {
    let rows = [file("x", 42)];
    let base = leaf(&rows);
    let extend = |fields: &[u8]| {
        let mut data = vec![0x80];
        data.extend((fields.len() as u16).to_be_bytes());
        data.extend(fields);
        data.extend(&base[1..]);
        data
    };
    let page = [0, 0, 0, 1, 0, 1, 42];
    let row = [0, 1, 0, 1, 0, 1, 43];
    let data = extend(&[page, row].concat());
    let request = link(&data, 1, 1, 42).directory();
    let verified = request.verify(&data).unwrap();
    assert_eq!(verified.page, Page::Leaf(rows.to_vec()));
    assert_eq!(verified.wire(), data);
    assert_eq!(request.verify(&base), Err(InvalidListing));
    for bad in [
        vec![],
        vec![0, 0, 128, 1, 0, 0],
        vec![0, 1, 128, 1, 0, 0],
        vec![0, 2, 0, 1, 0, 0],
        [row, row].concat(),
        [row, page].concat(),
        row[..6].to_vec(),
    ] {
        let data = extend(&bad);
        assert_eq!(
            link(&data, 1, 1, 42).directory().verify(&data),
            Err(InvalidListing)
        );
    }
    let data = extend(&[0; 4097]);
    assert_eq!(link(&data, 1, 1, 42).directory().verify(&data), Err(Limit));
    let mut fields = vec![0, 0, 0, 1, 0x0f, 0xfa];
    fields.resize(4096, 42);
    let data = extend(&fields);
    assert_eq!(
        link(&data, 1, 1, 42)
            .directory()
            .verify(&data)
            .unwrap()
            .wire(),
        data
    );
    let base = branch(
        b"",
        &[(b'a', link(&[], 128, 128, 0)), (b'b', link(&[], 1, 1, 0))],
    );
    for (kind, valid) in [(1, true), (128, false)] {
        let mut data = vec![0x81, 0, 6, 0, 0, kind, 1, 0, 0];
        data.extend(&base[1..]);
        let result = link(&data, 129, 129, 0).directory().verify(&data);
        assert_eq!(result.is_ok(), valid);
    }
}

#[test]
fn only_use_pages_when_the_inline_listing_would_be_too_large() {
    let mut root = Root {
        name: "Long paths".into(),
        metadata: vec![],
        directory: Link {
            paths: 1 << 20,
            depth: 1,
            ..link(&[], 2, 4096, 0)
        },
    };
    assert_eq!(root.revision(), Err(InvalidListing));
    root.directory.paths += 1;
    assert!(root.revision().is_ok());
    root.directory.files += 1;
    root.directory.paths -= 1;
    assert!(root.revision().is_ok());
    root.directory.files = super::MAX_FILES + 1;
    assert_eq!(root.revision(), Err(Limit));
    assert!(matches!(root.route("", Some(0)), Err(Limit)));
}

#[hegel::test(test_cases = 24)]
fn generated_edits_only_replace_the_affected_range(tc: TestCase) {
    let seed = tc.draw(gs::integers::<u64>());
    let count = tc.draw(gs::integers::<usize>().min_value(129).max_value(512));
    let (nested, _) = check(&[file("inside", 1)]);
    let mut rows = vec![file("!", 0)];
    for i in 1..count {
        let bytes = Sha256::digest([seed.to_be_bytes(), (i as u64).to_be_bytes()].concat());
        let mut name = format!(
            "{}{i}",
            ["e\u{301}", "é", "🎬", "a", "写"][bytes[0] as usize % 5]
        );
        let len = usize::from(bytes[1]).max(name.len());
        name.extend(std::iter::repeat_n('x', len - name.len()));
        rows.push(if bytes[2] & 1 == 0 {
            file(name, i as u64)
        } else {
            Child::Directory(name, nested)
        });
    }
    rows.sort_by(|a, b| a.name().cmp(b.name()));
    let (before, old) = check(&rows);
    let i = tc.draw(gs::integers::<usize>().max_value(rows.len() - 1));
    let removed = rows.remove(i);
    let (after, new) = check(&rows);
    assert_ne!(before, after);
    // Insertion can replace only the search path. If a leaf splits,
    // it contains at most 129 rows and at most 128 internal nodes.
    let changed = |a: &Store, b: &Store| a.keys().filter(|k| !b.contains_key(*k)).count();
    assert!(changed(&new, &old) <= removed.name().len() + 1);
    assert!(changed(&old, &new) <= removed.name().len() + 257);
    rows.insert(i, removed);
    assert_eq!(check(&rows), (before, old));
}

#[test]
fn page_file_and_recursive_limits_are_inclusive() {
    let full = numbered(&"x".repeat(251), 128);
    assert_eq!(leaf(&full).len(), super::BASE_PAGE);
    let (root, _) = check(&full);
    assert_eq!(root.directory().verify(&vec![0; MAX_PAGE + 1]), Err(Limit));
    let many = leaf(&numbered("a", 129));
    assert_eq!(
        link(&many, 129, 129, 8256).directory().verify(&many),
        Err(Limit)
    );

    let max = i64::MAX as u64;
    let size = FileObject::MAX_SIZE;
    check(&[file("a", size), file("b", max - size)]);
    rejected(&[file("x", size + 1)], 1, size + 1, Limit);
    rejected(
        &[file("a", size), file("b", max - size + 1)],
        2,
        max + 1,
        Limit,
    );
    let huge = Link {
        depth: 1,
        paths: super::MAX_FILES * 3,
        ..link(&[], 1, super::MAX_FILES, max)
    };
    check(&[Child::Directory("d".into(), huge)]);
    rejected(
        &[Child::Directory("d".into(), huge), file("e", 0)],
        super::MAX_FILES + 1,
        max,
        Limit,
    );
    for (count, files, bytes, error) in [
        (0, 0, 0, InvalidListing),
        (0, 1, 0, InvalidListing),
        (2, 1, 0, InvalidListing),
        (1, max + 1, 0, Limit),
        (1, 1, u64::MAX, Limit),
    ] {
        let child = link(&[], count, files, bytes);
        rejected(&[Child::Directory("a".into(), child)], files, bytes, error);
    }
    let data = branch(b"", &[(b'a', huge), (b'b', link(&[], 128, 128, 0))]);
    assert_eq!(
        link(&data, 129, super::MAX_FILES + 128, max)
            .directory()
            .verify(&data),
        Err(Limit)
    );
}

#[test]
fn corruption_and_inconsistent_descriptors_fail_even_on_cache_hits() {
    let data = leaf(&[file("x", 7)]);
    let good = link(&data, 1, 1, 7);
    for bad in [
        Link { count: 2, ..good },
        Link { files: 2, ..good },
        Link { bytes: 8, ..good },
        Link { depth: 1, ..good },
        Link { paths: 2, ..good },
        Link {
            hash: [0; 32],
            ..good
        },
    ] {
        assert_eq!(bad.directory().verify(&data), Err(InvalidListing));
    }
    for i in 0..data.len() {
        let mut changed = data.clone();
        changed[i] ^= 1;
        assert_eq!(good.directory().verify(&changed), Err(InvalidListing));
    }
    let reject = |raw: &[u8]| {
        assert_eq!(
            link(raw, 1, 1, 7).directory().verify(raw),
            Err(InvalidListing)
        );
    };
    for end in 0..data.len() {
        reject(&data[..end]);
    }
    for (i, value) in [(0, 2), (1, 255), (2, 0xff), (3, 2)] {
        let mut changed = data.clone();
        changed[i] = value;
        reject(&changed);
    }
    let mut trailing = data;
    trailing.push(1);
    reject(&trailing);
}

#[test]
fn authenticated_branches_must_be_canonical() {
    let one = link(&[], 1, 1, 0);
    let many = |n| link(&[], n, n, 0);
    let reject = |prefix: &[u8], edges: &[(u8, Link)]| {
        let data = branch(prefix, edges);
        let n = edges.iter().map(|e| e.1.count).sum();
        assert_eq!(
            link(&data, n, n, 0).directory().verify(&data),
            Err(InvalidListing)
        );
    };
    reject(b"", &[]);
    reject(b"x", &[(b'a', many(129))]);
    reject(b"x", &[(b'a', many(127)), (b'b', one)]);
    reject(b"x", &[(b'a', many(128)), (b'a', one)]);
    reject(b"x", &[(b'b', many(128)), (b'a', one)]);
    reject(b"", &[(0, one), (b'a', many(128))]);
    reject(b"x", &[(0, many(2)), (b'a', many(128))]);
    reject(b"x\0", &[(b'a', many(128)), (b'b', one)]);
    reject(&[b'x'; 255], &[(b'a', many(128)), (b'b', one)]);
    let data = branch(b"x", &[(0, one), (b'a', many(128))]);
    for end in 0..data.len() {
        let raw = &data[..end];
        assert_eq!(
            link(raw, 129, 129, 0).directory().verify(raw),
            Err(InvalidListing)
        );
    }
}

#[test]
fn a_valid_page_at_the_wrong_edge_is_not_a_valid_subtree() {
    let (wrong, pages) = check(&numbered("ab", 129));
    let extra = leaf(&[file("ab", 0)]);
    let extra_link = Link {
        paths: 2,
        ..link(&extra, 1, 1, 0)
    };
    let data = branch(b"a", &[(0, extra_link), (b'c', wrong)]);
    let root = Link {
        paths: wrong.paths + 2,
        ..link(&data, 130, 130, wrong.bytes)
    };
    let Page::Branch(top) = root.directory().verify(&data).unwrap().page else {
        panic!()
    };
    // "ab" starts with "a" but cannot be the terminal child for "a".
    assert_eq!(top.find("a").unwrap().verify(&extra), Err(InvalidListing));
    assert_eq!(
        top.find("ac").unwrap().verify(&pages[&wrong.hash]),
        Err(InvalidListing)
    );
    let data = branch(b"", &[(b'a', extra_link), (b'b', wrong)]);
    let root = Link {
        paths: wrong.paths + 2,
        ..link(&data, 130, 130, wrong.bytes)
    };
    let Page::Branch(top) = root.directory().verify(&data).unwrap().page else {
        panic!()
    };
    assert!(top.find("ab").unwrap().verify(&extra).is_ok());
    let misplaced = leaf(&[file("bad", 0)]);
    let misplaced_link = Link {
        paths: 3,
        ..link(&misplaced, 1, 1, 0)
    };
    let data = branch(b"", &[(b'a', misplaced_link), (b'b', wrong)]);
    let root = Link {
        paths: wrong.paths + 3,
        ..link(&data, 130, 130, wrong.bytes)
    };
    let Page::Branch(top) = root.directory().verify(&data).unwrap().page else {
        panic!()
    };
    assert_eq!(
        top.find("ab").unwrap().verify(&misplaced),
        Err(InvalidListing)
    );

    // A correctly routed page must agree with *all* the authenticated
    // totals, including those of a directory inside a leaf.
    let child = Link {
        paths: wrong.paths + 1,
        ..wrong
    };
    let data = leaf(&[Child::Directory("d".into(), child)]);
    let root = Link {
        depth: 1,
        paths: child.paths + child.files * 2,
        ..link(&data, 1, child.files, child.bytes)
    };
    let Page::Leaf(rows) = root.directory().verify(&data).unwrap().page else {
        panic!()
    };
    let Child::Directory(_, request) = rows[0] else {
        panic!()
    };
    assert_eq!(
        request.directory().verify(&pages[&wrong.hash]),
        Err(InvalidListing)
    );
}

#[test]
fn input_and_storage_failures_do_not_publish_a_root() {
    #[derive(Debug, PartialEq)]
    enum Failure {
        Read,
        Write,
        Listing(Error),
    }
    impl From<Error> for Failure {
        fn from(e: Error) -> Self {
            Self::Listing(e)
        }
    }

    let rows = numbered("a", 300);
    for n in [0, 1, 128, 129, 299, 300] {
        let input = rows[..n]
            .iter()
            .cloned()
            .map(Ok)
            .chain([Err(Failure::Read)]);
        let mut emitted = 0;
        let result = build(input, |_, _| {
            emitted += 1;
            Ok(())
        });
        assert_eq!(result, Err(Failure::Read));
        assert_eq!(emitted > 0, n > 128);
    }
    let mut pages = Vec::new();
    reference(&rows, &mut pages);
    for fail in 0..pages.len() {
        let mut emitted = 0;
        let result = build(rows.iter().cloned().map(Ok), |_, _| {
            emitted += 1;
            if emitted > fail {
                Err(Failure::Write)
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err(Failure::Write));
        assert_eq!(emitted, fail + 1);
    }
}

#[test]
fn large_camera_roll_streams_with_bounded_read_ahead() {
    const N: u64 = 100_000;
    let photo = |i| file(format!("IMG_20261102_{i:06}.jpg"), 3_000_000 + i);
    let read = Cell::new(0);
    let input = (0..N).map(|i| {
        read.set(i + 1);
        Ok::<_, Error>(photo(i))
    });
    let mut written = 0;
    let root = build(input, |link, data| {
        assert!(read.get() <= written + 129);
        if let Page::Leaf(rows) = link.directory().verify(data)?.page {
            for row in rows {
                assert_eq!(row, photo(written));
                written += 1;
            }
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(written, N);
    assert_eq!((root.count, root.files), (N, N));
    assert_eq!(root.bytes, N * 3_000_000 + N * (N - 1) / 2);
    // Python struct.pack / hashlib.sha256, reducing 1,000 leaves of
    // 100 photos ten at a time, bottom up.
    assert_eq!(
        HEXLOWER.encode(&root.hash),
        "1b731cc8afe431c468f8a15a48d0b398e2ff12eef81f1fe3b6cfb6ef311b2c7b"
    );
}
