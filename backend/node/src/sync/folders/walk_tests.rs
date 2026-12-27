//! The walk against trees that are drawn, with a model that knows only how
//! each tree was made. Inside the crate, because nothing outside needs it.
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use hegel::{Hegel, TestCase, generators as gs};

use super::{LeftOut, NoWalk, Walked, Wide, root, walk, wide};
use crate::own_folder::mark;

const NAMES: [&str; 6] = ["a", "B", "ä b.txt", "c.parts", "-", "x.y.z"];
const UNFINISHED: [&str; 5] = [
    "a.part",
    "b.PARTIAL",
    "c.x.crdownload",
    "d.download",
    "é.!qB",
];
const HIDDEN: [&str; 4] = [".ssh", ".lalia-00.part", ".env", "..."];

#[test]
fn only_cloud_files_explain_why_a_folder_cannot_be_shared() {
    use crate::sync::folders::{EMPTY, review_warnings};

    let mut walked = Walked::default();
    assert_eq!(review_warnings(&walked).unwrap_err().to_string(), EMPTY);
    walked.cloud_files = 2;
    assert_eq!(
        review_warnings(&walked).unwrap_err().to_string(),
        "2 files are only in the cloud. Nothing in this folder can be shared."
    );
    walked.files.push(super::Found {
        path: "local".into(),
        size: 1,
        time: 0,
    });
    let warnings = review_warnings(&walked).unwrap();
    assert_eq!(warnings, ["2 files are only in the cloud."]);
    walked.cloud_files = 0;
    assert!(review_warnings(&walked).unwrap().is_empty());
}

#[test]
fn a_cloud_folder_does_not_count_as_one_file() {
    assert_eq!(Walked::default().cloud_warning(), None);
    for (cloud_files, cloud_folders, expected) in [
        (1, 0, "1 file is only in the cloud."),
        (2, 0, "2 files are only in the cloud."),
        (0, 1, "1 folder is only in the cloud."),
        (0, 2, "2 folders are only in the cloud."),
        (2, 1, "2 files and 1 folder are only in the cloud."),
        (1, 3, "1 file and 3 folders are only in the cloud."),
    ] {
        let walked = Walked {
            cloud_files,
            cloud_folders,
            ..Walked::default()
        };
        assert_eq!(walked.cloud_warning().as_deref(), Some(expected));
    }
}

#[test]
fn only_known_cloud_tags_and_local_content_are_eligible() {
    use super::{known_cloud_tag, needs_recall};

    for variant in 0..16 {
        assert!(known_cloud_tag(0x9000_001a | variant << 12));
    }
    assert!(known_cloud_tag(0x8000_0021));
    for tag in [0, 0xa000_0003, 0xa000_000c, 0xb000_001a, 0x9001_001a] {
        assert!(!known_cloud_tag(tag));
    }
    for recall in [0x1000, 0x40000, 0x400000] {
        assert!(needs_recall(recall));
        assert!(needs_recall(0x400 | recall));
    }
    assert!(!needs_recall(0x400));
    assert!(!needs_recall(0x80000 | 0x400), "pinned and local");
}

#[cfg(unix)]
fn bad_name(which: u8) -> OsString {
    match which {
        0 => "line\nbreak".into(),
        1 => "exe\u{202e}gpj".into(),
        2 => "back\\slash".into(),
        // A Mac does not take a name that is not text.
        _ if cfg!(target_os = "macos") => "line\rbreak".into(),
        _ => OsString::from_vec(vec![b'x', 0xff]),
    }
}

#[cfg(windows)]
fn bad_name(which: u8) -> OsString {
    let mark = ['\u{200b}', '\u{202e}', '\u{2066}', '\u{00ad}'][usize::from(which)];
    format!("exe{mark}gpj").into()
}

struct Made<'a> {
    tc: &'a TestCase,
    #[cfg(unix)]
    outside: PathBuf,
    own: Vec<PathBuf>,
    /// Closed ones must be opened again, or the tree cannot be removed.
    #[cfg(unix)]
    closed: Vec<PathBuf>,
    wanted: Walked,
    left: usize,
}

impl Made<'_> {
    fn below(&self, n: u8) -> u8 {
        self.tc.draw(gs::integers::<u8>().max_value(n - 1))
    }

    fn file(&mut self, at: &Path, path: Option<String>) {
        let size = u64::from(self.below(4));
        fs::write(at, vec![1; size as usize]).unwrap();
        if let Some(path) = path {
            let time = super::nanos(fs::metadata(at).unwrap().modified().unwrap());
            self.wanted.files.push(super::Found { path, size, time });
        }
    }

    /// A folder with a few things in it. `path` is None if nobody may hear
    /// of it.
    fn folder(&mut self, at: &Path, path: Option<&str>, depth: u8) {
        fs::create_dir_all(at).unwrap();
        for n in 0..self.below(6) {
            if self.left == 0 {
                return;
            }
            self.left -= 1;
            let what = self.below(12);
            let plain = format!("{n}{}", NAMES[self.below(6) as usize]);
            let (name, shown): (OsString, _) = match self.below(9) {
                2 => {
                    let loading = format!("{n}{}", UNFINISHED[self.below(5) as usize]);
                    (loading.into(), Err(2))
                }
                0 => {
                    let hidden = format!("{}{n}", HIDDEN[self.below(4) as usize]);
                    (hidden.into(), Err(0))
                }
                1 => {
                    let mut name = OsString::from(format!("{n}"));
                    name.push(bad_name(self.below(4)));
                    (name, Err(1))
                }
                _ => (plain.clone().into(), Ok(())),
            };
            let full = at.join(&name);
            let inside = match path {
                Some("") => Some(plain),
                Some(path) => Some(format!("{path}/{plain}")),
                None => None,
            };
            // Each thing counts once, by the first reason that holds.
            let mut left = path.map(|_| LeftOut::default());
            let mut count = |which: fn(&mut LeftOut) -> &mut u32| {
                if let Some(left) = &mut left {
                    *match shown {
                        Err(0) => &mut left.hidden,
                        Err(2) => &mut left.unfinished,
                        Ok(()) | Err(_) => which(left),
                    } += 1;
                }
            };
            let open = shown.is_ok() && path.is_some();
            match what {
                #[cfg(unix)]
                0 => {
                    let to = [".", "..", "gone", "file", "secret"][self.below(5) as usize];
                    symlink(self.outside.join(to), &full).unwrap();
                    count(|l| &mut l.links);
                }
                #[cfg(unix)]
                1 => {
                    // The path of a socket has to be short when it is made.
                    let short = self.outside.with_file_name("s");
                    drop(UnixListener::bind(&short).unwrap());
                    fs::rename(short, &full).unwrap();
                    count(|l| &mut l.special);
                }
                #[cfg(windows)]
                0 | 1 if open => {
                    use std::os::windows::fs::OpenOptionsExt;
                    // FILE_ATTRIBUTE_HIDDEN or FILE_ATTRIBUTE_SYSTEM.
                    fs::File::options()
                        .write(true)
                        .create_new(true)
                        .attributes(if what == 0 { 2 } else { 4 })
                        .open(&full)
                        .unwrap();
                    count(|l| &mut l.hidden);
                }
                2 => {
                    // Known by its mark, or by its path if that is lost.
                    if self.below(3) > 0 {
                        count(if shown.is_ok() {
                            |l| &mut l.own
                        } else {
                            |l| &mut l.names
                        });
                        self.folder(&full, None, depth.max(1) - 1);
                        mark(&full).unwrap();
                    } else {
                        if let Some(left) = &mut left {
                            left.own += 1;
                        }
                        self.folder(&full, None, depth.max(1) - 1);
                        self.own.push(full);
                    }
                }
                #[cfg(unix)]
                3 if open => {
                    fs::create_dir(&full).unwrap();
                    fs::write(full.join("unseen"), "").unwrap();
                    fs::set_permissions(&full, fs::Permissions::from_mode(0o0)).unwrap();
                    self.closed.push(full);
                    self.wanted.unread.extend(inside);
                }
                3..=6 if depth > 0 => {
                    if !open {
                        count(|l| &mut l.names);
                    }
                    let inside = inside.filter(|_| open);
                    self.folder(&full, inside.as_deref(), depth - 1);
                }
                _ => {
                    if !open {
                        count(|l| &mut l.names);
                    }
                    self.file(&full, inside.filter(|_| open));
                }
            }
            if let Some(left) = left {
                self.wanted.left_out.add(left);
            }
        }
    }
}

/// Its name must not begin with a dot, or the folder counts as hidden. On a
/// Mac the usual place for such folders is hidden: set `TMPDIR` to another.
/// On Windows, TEMP can be below hidden AppData. Use the build directory.
fn place() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("walk");
    #[cfg(windows)]
    let dir = builder.tempdir_in(std::env::current_exe().unwrap().parent().unwrap());
    #[cfg(not(windows))]
    let dir = builder.tempdir();
    dir.unwrap()
}

#[test]
fn a_walk_finds_what_was_put_there_and_nothing_private() {
    Hegel::new(|tc: TestCase| {
        let dir = place();
        let base = fs::canonicalize(dir.path()).unwrap();
        let outside = base.join("outside");
        fs::create_dir_all(outside.join("secret")).unwrap();
        fs::write(outside.join("file"), "private").unwrap();
        fs::write(outside.join("secret/key"), "private").unwrap();
        let at = base.join("shared");
        let mut made = Made {
            tc: &tc,
            #[cfg(unix)]
            outside: outside.clone(),
            own: vec![base.join("not/there")],
            #[cfg(unix)]
            closed: Vec::new(),
            wanted: Walked::default(),
            left: 40,
        };
        made.folder(&at, Some(""), 4);
        made.wanted.files.sort();
        made.wanted.unread.sort();
        // Another way to the same folder is no way around.
        let own = made.own.clone();
        #[cfg(unix)]
        let chosen = {
            let link = base.join("link");
            symlink(&base, &link).unwrap();
            root(&link.join("shared"), &own).unwrap()
        };
        #[cfg(windows)]
        let chosen = root(&dir.path().join("SHARED"), &own).unwrap();
        assert_eq!(chosen, at);
        let walked = walk(&chosen, &own, |_| true);
        let again = walk(&chosen, &own, |_| true);

        // Then somebody puts a link in the place of a folder in the middle, or
        // Lalia begins to save files there.
        // The Windows junction test exchanges the folder before reading it.
        let saves = cfg!(windows) || tc.draw(gs::booleans());
        let folders = made.wanted.files.iter();
        let folders: BTreeSet<_> = folders
            .filter_map(|f| f.path.rsplit_once('/').map(|(folder, _)| folder.to_owned()))
            .collect();
        let folders: Vec<_> = folders.into_iter().collect();
        let swapped = (!folders.is_empty()).then(|| {
            let last = folders.len() - 1;
            let folder = &folders[tc.draw(gs::integers::<usize>().max_value(last))];
            let mut wait = made.below(60);
            let mut done = false;
            let walked = walk(&chosen, &own, |_| {
                if !done && wait == 0 {
                    done = true;
                    if saves {
                        mark(&at.join(folder)).unwrap();
                        for n in 0..30 {
                            fs::write(at.join(folder).join(format!("saved {n}")), "").unwrap();
                        }
                        return true;
                    }
                    #[cfg(unix)]
                    {
                        fs::rename(at.join(folder), base.join("moved")).unwrap();
                        symlink(&outside, at.join(folder)).unwrap();
                    }
                }
                wait = wait.saturating_sub(1);
                true
            });
            if done && !saves {
                fs::remove_file(at.join(folder)).unwrap();
                fs::rename(base.join("moved"), at.join(folder)).unwrap();
            }
            walked
        });
        #[cfg(unix)]
        for closed in &made.closed {
            fs::set_permissions(closed, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert_eq!(walked.unwrap(), made.wanted);
        assert_eq!(
            again.unwrap(),
            made.wanted,
            "the same folder, the same answer"
        );
        if let Some(walked) = swapped {
            for file in walked.unwrap().files {
                assert!(
                    made.wanted.files.contains(&file),
                    "{file:?} is from outside"
                );
            }
        }
    })
    .run();
}

#[test]
fn some_folders_are_refused_or_asked_about() {
    let dir = place();
    let base = fs::canonicalize(dir.path()).unwrap();
    for folder in ["home/films", "home/.ssh/keys", "home/Downloads/Lalia/a"] {
        fs::create_dir_all(base.join(folder)).unwrap();
    }
    fs::write(base.join("home/file"), "").unwrap();
    let own = [base.join("home/Downloads/Lalia")];
    // Moved by the person, from a place that nobody remembers.
    fs::create_dir_all(base.join("home/moved/a")).unwrap();
    mark(&base.join("home/moved")).unwrap();
    mark(&base.join("home/moved")).unwrap();
    let root = |path: &str| root(&base.join(path), &own);
    assert!(matches!(root("home/Downloads/Lalia"), Err(NoWalk::Own)));
    assert!(matches!(root("home/Downloads/Lalia/a"), Err(NoWalk::Own)));
    assert!(matches!(root("home/moved/a"), Err(NoWalk::Own)));
    assert!(matches!(
        walk(&base.join("home/moved"), &[], |_| true),
        Err(NoWalk::Own)
    ));
    assert!(matches!(root("home/.ssh/keys"), Err(NoWalk::Hidden)));
    assert!(matches!(root("home/file"), Err(NoWalk::NoFolder)));
    assert!(matches!(root("home/none"), Err(NoWalk::Unreadable(_))));

    let home = base.join("home");
    let wide = |path: &Path| wide(path, Some(&home)).unwrap();
    assert_eq!(wide(&root("home/films").unwrap()), None);
    assert_eq!(wide(&root("home").unwrap()), Some(Wide::Home));
    assert_eq!(wide(&base), Some(Wide::Home));
    assert_eq!(wide(base.ancestors().last().unwrap()), Some(Wide::Disk));
}

/// Lalia marks its folder and saves the first file while a look reads it.
#[test]
fn a_file_saved_during_a_look_stays_private() {
    let dir = place();
    let at = fs::canonicalize(dir.path()).unwrap();
    let mut saved = false;
    let walked = walk(&at, &[], |_| {
        if !saved {
            mark(&at).unwrap();
            fs::write(at.join("saved"), "").unwrap();
            saved = true;
        }
        true
    });
    assert!(saved);
    assert!(matches!(walked, Err(NoWalk::Own)), "{walked:?}");
}

#[test]
fn a_look_ends_at_a_limit_or_a_click() {
    let dir = place();
    let at = fs::canonicalize(dir.path()).unwrap();
    for n in 0..200 {
        fs::create_dir(at.join(format!("{n}"))).unwrap();
        for file in 0..100 {
            fs::write(at.join(format!("{n}/{file}")), "").unwrap();
        }
    }
    let mut heard = 0;
    let all = walk(&at, &[], |files| {
        heard = files;
        true
    });
    assert_eq!(all.unwrap().files.len(), 20_000);
    assert!(heard > 19_900, "{heard}");
    fs::write(at.join("more"), "").unwrap();
    assert!(matches!(walk(&at, &[], |_| true), Err(NoWalk::TooMany)));
    let click = walk(&at, &[], |files| files < 500);
    assert!(matches!(click, Err(NoWalk::Cancelled)));
}

/// `/dev` has other disks in it on every Linux, for example `/dev/shm`.
#[cfg(target_os = "linux")]
#[test]
fn other_disks_are_left_out() {
    let walked = walk(Path::new("/dev"), &[], |_| true).unwrap();
    assert!(walked.left_out.disks > 0);
    assert!(walked.files.iter().all(|f| !f.path.starts_with("shm/")));
    assert_eq!(wide(Path::new("/dev"), None).unwrap(), Some(Wide::Disk));
}

/// The Finder hides what has this mark, whatever its name.
#[cfg(target_os = "macos")]
#[test]
fn what_the_finder_hides_stays_private() {
    let dir = place();
    let base = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(base.join("films/secret")).unwrap();
    for file in [
        "films/two.txt",
        "films/marked.txt",
        "films/secret/three.txt",
    ] {
        fs::write(base.join(file), file).unwrap();
    }
    for hidden in ["films/marked.txt", "films/secret"] {
        let mut chflags = std::process::Command::new("chflags");
        let done = chflags.arg("hidden").arg(base.join(hidden)).status();
        assert!(done.unwrap().success());
    }
    let films = root(&base.join("films"), &[]).unwrap();
    let walked = walk(&films, &[], |_| true).unwrap();
    let paths: Vec<_> = walked.files.iter().map(|file| &*file.path).collect();
    assert_eq!(paths, ["two.txt"]);
    let left_out = LeftOut {
        hidden: 2,
        ..LeftOut::default()
    };
    assert_eq!((walked.left_out, &*walked.unread), (left_out, &[][..]));
    let secret = root(&films.join("secret"), &[]);
    assert!(matches!(secret, Err(NoWalk::Hidden)), "{secret:?}");
}

#[cfg(target_os = "macos")]
mod macos {
    use std::fs::{self, File};
    use std::io::ErrorKind;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use super::super::{LeftOut, NoWalk, Original, Place, Walked, walk, walk_entering};
    use super::place;
    use crate::own_folder::{MARK, mark};

    fn paths(walked: &Walked) -> Vec<&str> {
        walked.files.iter().map(|file| file.path.as_str()).collect()
    }

    #[test]
    fn an_open_file_follows_a_rename_but_not_a_replacement() {
        let dir = place();
        let at = fs::canonicalize(dir.path()).unwrap();
        let first = at.join("first");
        let next = at.join("next");
        fs::write(&first, "old").unwrap();
        let held = File::open(&first).unwrap();
        let opened = Place::opened(&held).unwrap();
        assert_eq!(Original::check(&at, &first, &held, None).unwrap(), opened);
        fs::rename(&first, &next).unwrap();
        assert_eq!(
            Original::check(&at, &first, &held, Some(opened))
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            Original::check(&at, &next, &held, Some(opened)).unwrap(),
            opened
        );

        // Even size and modification time agree after saving over the file.
        let time = held.metadata().unwrap().modified().unwrap();
        fs::write(&first, "new").unwrap();
        let new = File::options().write(true).open(&first).unwrap();
        new.set_modified(time).unwrap();
        fs::rename(&first, &next).unwrap();
        assert_eq!(new.metadata().unwrap().modified().unwrap(), time);
        assert_eq!(Place::opened(&held).unwrap(), opened);
        for file in [&held, &new] {
            assert_eq!(
                Original::check(&at, &next, file, Some(opened))
                    .unwrap_err()
                    .kind(),
                ErrorKind::Other
            );
        }
        assert_eq!(
            Original::check(&at, &next, &new, None).unwrap(),
            Place::opened(&new).unwrap()
        );
    }

    #[test]
    fn links_are_left_out_even_when_they_lead_back_inside() {
        let dir = place();
        let base = fs::canonicalize(dir.path()).unwrap();
        let at = base.join("shared");
        fs::create_dir_all(at.join("real")).unwrap();
        fs::write(at.join("real/file"), "visible").unwrap();
        fs::write(base.join("private"), "outside").unwrap();
        symlink("../private", at.join("outside")).unwrap();
        symlink("missing", at.join("broken")).unwrap();
        symlink("real/file", at.join("file")).unwrap();
        symlink("real", at.join("folder")).unwrap();
        let walked = walk(&at, &[], |_| true).unwrap();
        assert_eq!(paths(&walked), ["real/file"]);
        assert_eq!(walked.left_out.links, 4);
        assert!(walked.unread.is_empty());

        let held = File::open(at.join("real/file")).unwrap();
        let opened = Place::opened(&held).unwrap();
        assert_eq!(
            Original::check(&at, &at.join("real/file"), &held, None).unwrap(),
            opened
        );
        for link in ["file", "folder/file"] {
            assert_eq!(
                Original::check(&at, &at.join(link), &held, Some(opened))
                    .unwrap_err()
                    .kind(),
                ErrorKind::Other
            );
        }
        // The hard link has the same Place. Its path is outside the root.
        let outside = base.join("shared-copy");
        fs::hard_link(at.join("real/file"), &outside).unwrap();
        assert_eq!(Original::named(&outside, &held).unwrap(), opened);
        assert!(!outside.starts_with(&at));
        assert_eq!(
            Original::check(&at, &outside, &held, Some(opened))
                .unwrap_err()
                .kind(),
            ErrorKind::Other
        );
    }

    // The only two files are in the folder being read. Change it after one
    // result is pending, whichever entry the disk returned first.
    fn during_read(at: &Path, change: impl FnOnce()) -> Result<Walked, NoWalk> {
        let mut change = Some(change);
        let result = walk(at, &[], |files| {
            if files == 1
                && let Some(change) = change.take()
            {
                change();
            }
            true
        });
        assert!(change.is_none(), "the change never happened");
        result
    }

    #[test]
    fn a_replaced_folder_is_unread_until_the_next_look() {
        let dir = place();
        let base = fs::canonicalize(dir.path()).unwrap();
        let at = base.join("shared");
        let child = at.join("child");
        let new = base.join("new");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir(&new).unwrap();
        for name in ["a", "b"] {
            fs::write(child.join(name), "old").unwrap();
            fs::write(new.join(name), "new copy").unwrap();
        }
        let walked = during_read(&at, || {
            fs::rename(&child, base.join("old")).unwrap();
            fs::rename(&new, &child).unwrap();
        })
        .unwrap();
        assert_eq!(
            walked,
            Walked {
                unread: vec!["child".into()],
                ..Walked::default()
            }
        );
        let again = walk(&at, &[], |_| true).unwrap();
        assert_eq!(paths(&again), ["child/a", "child/b"]);
        assert!(again.files.iter().all(|file| file.size == 8));
        assert!(again.unread.is_empty());
    }

    #[test]
    fn a_link_in_place_of_an_ancestor_discards_the_read() {
        let dir = place();
        let base = fs::canonicalize(dir.path()).unwrap();
        let at = base.join("shared");
        let above = at.join("above");
        fs::create_dir_all(above.join("child")).unwrap();
        for name in ["child/a", "child/b"] {
            fs::write(above.join(name), "old").unwrap();
        }
        // The child itself and both files keep their identities.
        let walked = during_read(&at, || {
            let moved = base.join("moved");
            fs::rename(&above, &moved).unwrap();
            symlink(&moved, &above).unwrap();
        })
        .unwrap();
        assert_eq!(walked.unread, ["above/child"]);
        assert!(walked.files.is_empty());
        let again = walk(&at, &[], |_| true).unwrap();
        assert_eq!(again.left_out.links, 1);
        assert!(again.files.is_empty() && again.unread.is_empty());
    }

    #[test]
    fn replacing_the_root_between_looks_is_allowed_but_during_one_fails() {
        let dir = place();
        let at = dir.path().join("shared");
        fs::create_dir(&at).unwrap();
        fs::write(at.join("before"), "first").unwrap();
        assert_eq!(paths(&walk(&at, &[], |_| true).unwrap()), ["before"]);
        fs::rename(&at, dir.path().join("first")).unwrap();
        fs::create_dir(&at).unwrap();
        for name in ["a", "b"] {
            fs::write(at.join(name), "second").unwrap();
        }
        assert_eq!(paths(&walk(&at, &[], |_| true).unwrap()), ["a", "b"]);
        let result = during_read(&at, || {
            fs::rename(&at, dir.path().join("second")).unwrap();
            fs::create_dir(&at).unwrap();
            fs::write(at.join("after"), "third").unwrap();
        });
        assert!(matches!(result, Err(NoWalk::Unreadable(_))), "{result:?}");
    }

    #[test]
    fn a_different_case_cannot_expose_a_private_folder() {
        let dir = place();
        let at = fs::canonicalize(dir.path()).unwrap();
        let own = at.join("Lalia");
        let alias = at.join("lALIA");
        fs::create_dir(&own).unwrap();
        fs::write(own.join("private"), "chat").unwrap();
        fs::write(at.join("Lalia.txt"), "visible").unwrap();
        let known = mark(&alias).expect("use a case-insensitive APFS temporary directory");
        assert_eq!(known, own);
        let walked = walk(&at, &[], |_| true).unwrap();
        assert_eq!(paths(&walked), ["Lalia.txt"]);
        assert_eq!(walked.left_out.own, 1);
        assert!(walked.unread.is_empty());
        fs::remove_file(alias.join(MARK)).unwrap();
        assert_eq!(walk(&at, &[known], |_| true).unwrap(), walked);
    }

    #[test]
    fn apfs_keeps_the_spelling_of_both_composed_and_decomposed_names() {
        let dir = place();
        let at = fs::canonicalize(dir.path()).unwrap();
        let nfc = "Caf\u{e9}.txt";
        let nfd = "Cafe\u{301}.txt";
        for (name, alias) in [(nfc, nfd), (nfd, nfc)] {
            let file = at.join(name);
            fs::write(&file, "one").unwrap();
            let held = File::open(at.join(alias)).unwrap();
            let walked = walk(&at, &[], |_| true).unwrap();
            assert_eq!(paths(&walked), [name]);
            assert!(walked.unread.is_empty());
            assert_eq!(
                Original::check(&at, &file, &held, None).unwrap(),
                Place::opened(&held).unwrap()
            );
            fs::remove_file(&file).unwrap();
        }
    }

    fn bundle_stays_private(bundle: &str, inside: &str) {
        let dir = place();
        let at = dir.path();
        let contents = at.join(bundle).join(inside);
        fs::create_dir_all(&contents).unwrap();
        fs::write(contents.join("private"), "private").unwrap();
        fs::write(at.join("visible"), "shared").unwrap();
        let mut entered = Vec::new();
        let enter = |path: &Path| entered.push(path.to_owned());
        let walked = walk_entering(at, &[], None, enter, |_| true).unwrap();
        assert_eq!(paths(&walked), ["visible"], "{bundle}");
        assert!(walked.unread.is_empty());
        assert_eq!(entered, [at.to_owned()], "{bundle} must not be entered");
    }

    #[test]
    fn application_bundles_stay_private() {
        bundle_stays_private("Example.app", "Contents/Resources");
        bundle_stays_private("Example.APP", "Contents/Resources");
    }

    #[test]
    fn photo_libraries_stay_private() {
        bundle_stays_private("Example.photoslibrary", "originals");
        bundle_stays_private("Example.PhotosLibrary", "originals");
    }

    #[test]
    fn an_unreadable_folder_is_reported_and_recovers() {
        struct Closed(PathBuf, fs::Permissions);
        impl Drop for Closed {
            fn drop(&mut self) {
                fs::set_permissions(&self.0, self.1.clone()).unwrap();
            }
        }

        let dir = place();
        let at = dir.path();
        let child = at.join("closed");
        fs::create_dir(&child).unwrap();
        fs::write(child.join("file"), "inside").unwrap();
        fs::write(at.join("visible"), "outside").unwrap();
        let restore = Closed(child.clone(), fs::metadata(&child).unwrap().permissions());
        fs::set_permissions(&child, fs::Permissions::from_mode(0o000)).unwrap();
        let walked = walk(at, &[], |_| true).unwrap();
        assert_eq!(paths(&walked), ["visible"]);
        assert_eq!(walked.unread, ["closed"]);
        assert_eq!(walked.left_out, LeftOut::default());
        let result = walk(&child, &[], |_| true);
        assert!(
            matches!(result, Err(NoWalk::Unreadable(e)) if e.kind() == ErrorKind::PermissionDenied)
        );
        drop(restore);
        let again = walk(at, &[], |_| true).unwrap();
        assert_eq!(paths(&again), ["closed/file", "visible"]);
        assert!(again.unread.is_empty());
    }
}
