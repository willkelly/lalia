//! What only Windows has: the mark of hidden files, and folders that lead to
//! another place without being symlinks.
#![cfg(windows)]
use std::fs::{self, File, FileTimes};
use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
use std::path::Path;
use std::process::Command;

use super::{LeftOut, NoWalk, located, root, walk, walk_entering};
use crate::own_folder::{MARK, mark};

fn cmd(args: &[&str], path: &[&Path]) {
    let done = Command::new("cmd").arg("/c").args(args).args(path).output();
    let done = done.unwrap();
    assert!(done.status.success(), "{args:?} {path:?}: {done:?}");
}

#[test]
fn a_folder_replaced_with_the_same_creation_time_is_unread() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("top");
    let child = top.join("child");
    fs::create_dir_all(&child).unwrap();
    let (before, place) = located(&child).unwrap();
    assert_ne!(place.disk, 0);
    assert_eq!(place.disk, located(&top).unwrap().1.disk);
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
