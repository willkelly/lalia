//! The walk against trees that are drawn, with a model that knows only how
//! each tree was made. Inside the crate, because nothing outside needs it.
#![cfg(unix)]
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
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

struct Made<'a> {
    tc: &'a TestCase,
    outside: PathBuf,
    own: Vec<PathBuf>,
    /// Closed ones must be opened again, or the tree cannot be removed.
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
                0 => {
                    let to = [".", "..", "gone", "file", "secret"][self.below(5) as usize];
                    symlink(self.outside.join(to), &full).unwrap();
                    count(|l| &mut l.links);
                }
                1 => {
                    // The path of a socket has to be short when it is made.
                    let short = self.outside.with_file_name("s");
                    drop(UnixListener::bind(&short).unwrap());
                    fs::rename(short, &full).unwrap();
                    count(|l| &mut l.special);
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
fn place() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("walk").tempdir().unwrap()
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
            outside: outside.clone(),
            own: vec![base.join("not/there")],
            closed: Vec::new(),
            wanted: Walked::default(),
            left: 40,
        };
        made.folder(&at, Some(""), 4);
        made.wanted.files.sort();
        made.wanted.unread.sort();
        // Another way to the same folder is no way around.
        let link = base.join("link");
        symlink(&base, &link).unwrap();
        let own = made.own.clone();
        let chosen = root(&link.join("shared"), &own).unwrap();
        assert_eq!(chosen, at);
        let walked = walk(&chosen, &own, |_| true);
        let again = walk(&chosen, &own, |_| true);

        // Then somebody puts a link in the place of a folder in the middle, or
        // Lalia begins to save files there.
        let saves = tc.draw(gs::booleans());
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
                    fs::rename(at.join(folder), base.join("moved")).unwrap();
                    symlink(&outside, at.join(folder)).unwrap();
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
    assert_eq!(wide(Path::new("/")), Some(Wide::Disk));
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
    for n in 0..100 {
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
    assert_eq!(all.unwrap().files.len(), 10_000);
    assert!(heard > 9_900, "{heard}");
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
