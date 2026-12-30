//! One owner per data-folder writer. The package change lock spans the
//! unlocked installation check and publication. Ordinary workers never
//! take it, including during cancellation, exit and join.
use super::super::Library;
use super::FILE;
#[cfg(windows)]
use super::{Folder, Record};
#[cfg(windows)]
use lalia_highlight_desktop::{Problem, Space, Store};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
#[cfg(not(windows))]
use tests::{Problem, Space};

struct Directory(PathBuf);

#[cfg(windows)]
impl Store for Directory {
    fn directory(&self) -> &Path {
        &self.0
    }

    fn read(&self, folder: Folder) -> io::Result<Option<Record>> {
        super::read(&self.0, folder)
    }

    fn save(&self, folder: Folder, record: &Record) -> io::Result<()> {
        super::save(&self.0, folder, record)
    }
}

#[derive(Default)]
struct State {
    space: Option<Space>,
    problem: Option<Problem>,
    pending: bool,
    closed: bool,
}

pub(crate) struct Home {
    dir: PathBuf,
    changing: Mutex<()>,
    state: Mutex<State>,
}

impl Home {
    pub(crate) fn new(extensions: &Path) -> Self {
        let dir = extensions.parent().expect("profile directory").to_owned();
        let home = Self {
            dir,
            changing: Mutex::new(()),
            state: Mutex::default(),
        };
        // Never create a library or a registration just to open a fresh
        // profile. A missing library beside a record needs reconciliation.
        if !matches!(home.dir.join(FILE).symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
            && let Ok(space) = home.space()
        {
            let library = Library::open(extensions);
            let empty = library.as_ref().is_ok_and(Library::confirmed_empty);
            let result = space.recover(empty);
            let pending = space.pending();
            home.state.lock().unwrap().pending =
                empty && (result.is_err() || pending.unwrap_or(true));
        }
        home
    }

    pub(crate) fn space(&self) -> io::Result<Space> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if let Some(space) = &state.space {
            return Ok(space.clone());
        }
        let space = open(Directory(self.dir.clone())).inspect_err(|error| {
            state.problem = Some(Problem {
                step: "Open protected space",
                code: error.raw_os_error(),
                record: false,
            });
        })?;
        state.problem = None;
        state.space = Some(space.clone());
        Ok(space)
    }

    pub(crate) fn change(&self) -> io::Result<Change<'_>> {
        let guard = self
            .changing
            .try_lock()
            .map_err(|_| io::ErrorKind::WouldBlock)?;
        if self.state.lock().unwrap().closed {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(Change {
            home: self,
            _guard: guard,
        })
    }

    pub(crate) fn close(&self) {
        let _guard = self.changing.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        if let Some(space) = state.space.take() {
            space.close();
        }
    }

    pub(crate) fn notice(&self) -> (Option<Problem>, bool) {
        let state = self.state.lock().unwrap();
        let Some(space) = &state.space else {
            return (state.problem, state.pending);
        };
        // A stopping worker can finish the saved removal between unlink
        // and this query. Checking must not repeat a cleanup attempt.
        let pending = state.pending && space.pending().unwrap_or(true);
        (space.problem(), pending)
    }
}

pub(crate) struct Change<'a> {
    home: &'a Home,
    _guard: MutexGuard<'a, ()>,
}

impl Change<'_> {
    pub(crate) fn install(&self) -> io::Result<Space> {
        let space = self.home.space()?;
        space.admit();
        self.home.state.lock().unwrap().pending = false;
        Ok(space)
    }

    pub(crate) fn removed(&self, library: &Library) {
        if !library.confirmed_empty() {
            return;
        }
        // A failed cleanup never changes the outcome of a successful
        // unlink and flush. Recovery will inspect the inventory again.
        let complete = self.home.space().is_ok_and(|space| {
            let result = space.remove_last();
            let pending = space.pending();
            result.is_ok() && matches!(pending, Ok(false))
        });
        self.home.state.lock().unwrap().pending = !complete;
    }
}

#[cfg(windows)]
fn open(directory: Directory) -> io::Result<Space> {
    Space::open(Box::new(directory))
}

#[cfg(not(windows))]
use tests::open;

#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;

    // The portable API tests run on Linux. Exercise the package transaction
    // and writer lifetime here; the desktop owner tests cover registrations.
    #[derive(Clone, Copy)]
    pub(crate) struct Problem {
        pub step: &'static str,
        pub code: Option<i32>,
        pub record: bool,
    }

    #[derive(Clone, Default)]
    pub(crate) struct Space(Arc<Mutex<Calls>>);

    #[derive(Default)]
    struct Calls {
        recovered: Vec<bool>,
        admitted: usize,
        removed: usize,
        closed: bool,
        pending: bool,
    }

    pub(super) fn open(dir: Directory) -> io::Result<Space> {
        dir.0.metadata()?;
        Ok(Space::default())
    }

    impl Space {
        pub(super) fn recover(&self, empty: bool) -> io::Result<()> {
            self.0.lock().unwrap().recovered.push(empty);
            Ok(())
        }
        pub(super) fn pending(&self) -> io::Result<bool> {
            Ok(self.0.lock().unwrap().pending)
        }
        pub(super) fn problem(&self) -> Option<Problem> {
            None
        }
        pub(super) fn admit(&self) {
            self.0.lock().unwrap().admitted += 1;
        }
        pub(super) fn remove_last(&self) -> io::Result<()> {
            let mut calls = self.0.lock().unwrap();
            calls.removed += 1;
            calls.pending = true;
            Err(io::ErrorKind::WouldBlock.into())
        }
        pub(super) fn close(&self) {
            self.0.lock().unwrap().closed = true;
        }
    }

    #[test]
    fn one_space_through_install_removal_and_close() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("extensions");
        let home = Home::new(&dir);
        assert!(!dir.exists());
        let library = Library::open(&dir).unwrap();
        let check = home.change().unwrap();
        let space = check.install().unwrap();
        assert!(home.change().is_err());
        assert_eq!(home.space().unwrap().0.lock().unwrap().admitted, 1);
        assert!(space.0.lock().unwrap().recovered.is_empty());
        drop(check);
        let removal = home.change().unwrap();
        let slot = dir.join("filter-friends.lalia");
        fs::write(&slot, b"damaged").unwrap();
        removal.removed(&library);
        assert_eq!(space.0.lock().unwrap().removed, 0);
        fs::remove_file(slot).unwrap();
        removal.removed(&library);
        assert!(home.notice().1);
        space.0.lock().unwrap().pending = false;
        assert!(!home.notice().1);
        assert_eq!(space.0.lock().unwrap().removed, 1);
        drop(removal);
        home.close();
        assert!(home.change().is_err() && home.space().is_err());
        assert!(space.0.lock().unwrap().closed);
    }

    #[test]
    fn recovery_needs_the_library_lock_and_an_empty_inventory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("extensions");
        fs::write(tmp.path().join(FILE), b"record").unwrap();
        let check = |empty| {
            let home = Home::new(&dir);
            let space = home.space().unwrap();
            assert_eq!(space.0.lock().unwrap().recovered, [empty]);
            assert_eq!(space.0.lock().unwrap().admitted, 0);
            home.close();
        };
        check(true);
        let lock = Library::open(&dir).unwrap();
        check(false);
        drop(lock);
        fs::write(dir.join("unknown"), b"").unwrap();
        check(false);
        let home = Home::new(&dir.join("missing/extensions"));
        assert!(home.space().is_err());
        let problem = home.notice().0.unwrap();
        assert_eq!(problem.step, "Open protected space");
        assert!(problem.code.is_some());
        assert!(!problem.record);
    }
}
