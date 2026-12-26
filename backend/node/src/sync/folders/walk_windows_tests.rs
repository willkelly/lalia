//! What only Windows has: the mark of hidden files, and folders that lead to
//! another place without being symlinks.
#![cfg(windows)]
use std::fs::{self, File, FileTimes};
use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
use std::path::Path;
use std::process::Command;

use super::{LeftOut, NoWalk, Original, Place, located, open_local, root, walk, walk_entering};
use crate::own_folder::{MARK, mark};

fn cmd(args: &[&str], path: &[&Path]) {
    let done = Command::new("cmd").arg("/c").args(args).args(path).output();
    let done = done.unwrap();
    assert!(done.status.success(), "{args:?} {path:?}: {done:?}");
}

#[test]
fn a_folder_replaced_with_the_same_creation_time_is_unread() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().canonicalize().unwrap().join("top");
    let child = top.join("child");
    fs::create_dir_all(&child).unwrap();
    let (before, held, _) = located(&child).unwrap();
    assert_ne!(held.id.disk, 0);
    assert_eq!(held.id.disk, located(&top).unwrap().1.id.disk);
    drop(held);
    let replace = |path: &Path| {
        if path == child {
            fs::rename(path, dir.path().join("old")).unwrap();
            fs::create_dir(path).unwrap();
            fs::write(path.join("other"), "private").unwrap();
            const WRITE_ATTRIBUTES: u32 = 0x100;
            const BACKUP_SEMANTICS: u32 = 0x0200_0000;
            let folder = File::options()
                .access_mode(WRITE_ATTRIBUTES)
                .custom_flags(BACKUP_SEMANTICS)
                .open(path)
                .unwrap();
            let created = before.created().unwrap();
            let times = FileTimes::new().set_created(created);
            folder.set_times(times).unwrap();
            drop(folder);
            assert_eq!(fs::metadata(path).unwrap().created().unwrap(), created);
        }
    };
    let walked = walk_entering(&top, &[], None, replace, |_| true).unwrap();
    assert!(walked.files.is_empty(), "{walked:?}");
    assert_eq!(walked.unread, ["child"]);
}

#[test]
fn a_folder_exchanged_for_a_junction_gives_nothing_away() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("shared");
    let chosen = shared.join("inside");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&chosen).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(chosen.join("one"), "ours").unwrap();
    fs::write(outside.join("two"), "private").unwrap();
    let at = shared.canonicalize().unwrap();
    let before = walk(&at, &[], |_| true).unwrap();
    assert_eq!(before.files.len(), 1);
    assert_eq!(before.files[0].path, "inside/one");
    let during = walk_entering(
        &at,
        &[],
        None,
        |folder| {
            if folder == at.join("inside") {
                fs::rename(&chosen, dir.path().join("moved")).unwrap();
                cmd(&["mklink", "/J"], &[&chosen, &outside]);
            }
        },
        |_| true,
    )
    .unwrap();
    assert!(during.files.is_empty(), "{during:?}");
    assert_eq!(during.unread, ["inside"]);
    let after = walk(&at, &[], |_| true).unwrap();
    assert!(after.files.is_empty(), "{after:?}");
    assert_eq!(after.left_out.links, 1);
}

#[test]
fn restoring_the_folder_cannot_disguise_an_outside_handle_even_with_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("shared");
    let inside = shared.join("inside");
    let moved = dir.path().join("moved");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&inside).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(inside.join("film"), "ours").unwrap();
    fs::hard_link(inside.join("film"), outside.join("film")).unwrap();
    let root = shared.canonicalize().unwrap();
    let path = root.join("inside").join("film");
    fs::rename(&inside, &moved).unwrap();
    cmd(&["mklink", "/J"], &[&inside, &outside]);
    let wrong = File::open(&path).unwrap();
    assert!(open_local(&path).is_err());
    fs::remove_dir(&inside).unwrap();
    fs::rename(&moved, &inside).unwrap();

    let right = open_local(&path).unwrap();
    assert_eq!(
        Place::opened(&wrong).unwrap(),
        Place::opened(&right).unwrap()
    );
    assert!(Original::check(&root, &path, &wrong, None).is_err());
    let from_outside = Original {
        id: Place::opened(&wrong).unwrap(),
        file: wrong.into(),
    };
    assert!(from_outside.check_name(&path).is_err());
    assert!(Original::check(&root, &path, &right, None).is_ok());
}

#[test]
fn an_offline_file_is_counted_once_and_not_opened_for_data() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("shared").join("inside");
    fs::create_dir_all(&plain).unwrap();
    let offline = plain.join("offline");
    fs::write(&offline, "away").unwrap();
    fs::write(plain.join("local"), "here").unwrap();
    let root = dir.path().join("shared").canonicalize().unwrap();
    let path = offline.canonicalize().unwrap();
    cmd(&["attrib", "+o"], &[&offline]);
    let walked = walk(&root, &[], |_| true).unwrap();
    let warning = walked.cloud_warning().unwrap();
    assert_eq!(warning, "1 file is only in the cloud.");
    assert_eq!(walked.files.len(), 1);
    assert_eq!(walked.files[0].path, "inside/local");
    assert_eq!(walked.left_out, LeftOut::default());
    assert!(walked.unread.is_empty());
    assert!(super::mark(&path).unwrap().is_none());
    assert!(open_local(&path).is_err());
    cmd(&["attrib", "-o"], &[&offline]);
    assert!(open_local(&path).is_ok());
    let walked = walk(&root, &[], |_| true).unwrap();
    assert_eq!((walked.cloud_warning(), walked.files.len()), (None, 2));
}

#[test]
fn extended_paths_survive_and_unpaired_surrogates_are_never_replaced() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().canonicalize().unwrap().join("shared");
    let part = "a".repeat(140);
    let long = shared.join(&part).join(&part);
    fs::create_dir_all(&long).unwrap();
    fs::write(long.join("film"), "ours").unwrap();
    let bad = shared.join(OsString::from_wide(&[0xd800]));
    fs::create_dir(&bad).unwrap();
    assert!(root(&bad, &[]).is_err());
    let walked = walk(&shared, &[], |_| true).unwrap();
    assert_eq!(walked.left_out.names, 1);
    assert_eq!(walked.files.len(), 1);
    assert_eq!(walked.files[0].path, format!("{part}/{part}/film"));
    assert!(open_local(&long.join("film")).is_ok());
}

#[test]
fn hidden_files_and_junctions_stay_private() {
    let dir = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(dir.path()).unwrap();
    // `attrib` and `mklink` do not take the long form of a path.
    let plain = dir.path();
    for folder in ["films/a", "films/secret", "films/Lalia", "outside"] {
        fs::create_dir_all(plain.join(folder)).unwrap();
    }
    let files = [
        "films/a/one.txt",
        "films/two.txt",
        "films/marked.txt",
        "films/system.txt",
        "films/secret/three.txt",
        "films/Lalia/private.txt",
        "outside/private.txt",
    ];
    for file in files {
        fs::write(plain.join(file), file).unwrap();
    }
    cmd(
        &["attrib", "+h"],
        &[&plain.join("films").join("marked.txt")],
    );
    cmd(
        &["attrib", "+s"],
        &[&plain.join("films").join("system.txt")],
    );
    cmd(&["attrib", "+h"], &[&plain.join("films").join("secret")]);
    let ways = [&*plain.join("films").join("way"), &*plain.join("outside")];
    cmd(&["mklink", "/J"], &ways);

    let films = base.join("films");
    // The same folder, spelled otherwise.
    let own = mark(&plain.join("FILMS").join("lalia")).unwrap();
    assert_eq!(own, films.join("Lalia"), "its real path");
    let walked = walk(&films, &[], |_| true).unwrap();
    let paths: Vec<_> = walked.files.iter().map(|file| &*file.path).collect();
    assert_eq!(paths, ["a/one.txt", "two.txt"]);
    let left_out = LeftOut {
        own: 1,
        hidden: 3,
        links: 1,
        ..LeftOut::default()
    };
    assert_eq!((walked.left_out, &*walked.unread), (left_out, &[][..]));
    let own_one = root(&plain.join("films").join("LALIA"), &[]);
    assert!(matches!(own_one, Err(NoWalk::Own)), "{own_one:?}");

    // Somebody deletes the mark, and the noted path is enough.
    fs::remove_file(own.join(MARK)).unwrap();
    assert_eq!(walk(&films, &[own.clone()], |_| true).unwrap(), walked);
    let own_one = root(&plain.join("films").join("LALIA"), &[own]);
    assert!(matches!(own_one, Err(NoWalk::Own)), "{own_one:?}");
    // The download folder can be behind a junction.
    let behind = mark(&plain.join("films").join("way")).unwrap();
    assert_eq!(behind, base.join("outside"));
    let own_one = root(&plain.join("outside"), &[]);
    assert!(matches!(own_one, Err(NoWalk::Own)), "{own_one:?}");

    let secret = root(&films.join("secret"), &[]);
    assert!(matches!(secret, Err(NoWalk::Hidden)), "{secret:?}");
}
