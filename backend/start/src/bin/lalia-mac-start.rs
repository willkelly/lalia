//! Run from a signed bundle. The installed copy always remains usable until
//! another one has opened the profile and finished its first run.
#[cfg(any(target_os = "macos", test))]
mod bundles {
    use lalia_start::{Run, Start, Version, first};
    use std::fs::{self, File};
    use std::io;
    use std::path::{Path, PathBuf};

    pub struct Bundles {
        pub place: PathBuf,
        pub folder: PathBuf,
    }

    fn number(bundle: &Path) -> io::Result<u64> {
        fs::read_to_string(bundle.join("Contents/Resources/lalia-release-number"))?
            .trim()
            .parse()
            .map_err(|_| io::ErrorKind::InvalidData.into())
    }

    impl Bundles {
        fn waiting(&self, n: u64) -> PathBuf {
            self.folder.join(n.to_string()).join("Lalia.app")
        }

        fn mark(&self, n: u64, name: &str) -> PathBuf {
            self.folder.join(format!("{n}.{name}"))
        }

        fn versions(&self, installed: u64) -> io::Result<Vec<Version>> {
            let mut all = vec![Version {
                number: installed,
                opened: true,
                chosen: true,
            }];
            for entry in fs::read_dir(&self.folder)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(n) = name.to_str().and_then(|s| s.parse::<u64>().ok()) else {
                    continue;
                };
                let bundle = self.waiting(n);
                // After an exchange the folder still has its old name.
                if n <= installed
                    || name != n.to_string().as_str()
                    || !entry.file_type()?.is_dir()
                    || !bundle.join("Contents/MacOS/Lalia").is_file()
                    || number(&bundle).ok() != Some(n)
                {
                    continue;
                }
                all.push(Version {
                    number: n,
                    opened: self.mark(n, "opened").is_file(),
                    chosen: self.mark(n, "chosen").is_file(),
                });
            }
            Ok(all)
        }

        pub fn higher(&self) -> io::Result<bool> {
            let installed = number(&self.place)?;
            Ok(first(self.versions(installed)?).is_some_and(|n| n > installed))
        }

        fn exchange(
            &self,
            n: u64,
            swap: impl Fn(&Path, &Path) -> io::Result<()>,
        ) -> io::Result<()> {
            let folder = File::open(&self.folder)?;
            folder.lock()?;
            let waiting = self.waiting(n);
            let a = File::open(&self.place)?;
            let b = File::open(&waiting)?;
            // The runner holds a shared lock from before opening the profile
            // until process exit. A second window postpones the exchange.
            if a.try_lock().is_ok()
                && b.try_lock().is_ok()
                && number(&self.place)? < n
                && number(&waiting)? == n
                && self.mark(n, "opened").is_file()
            {
                swap(&self.place, &waiting)?;
                folder.sync_all()?;
            }
            Ok(())
        }

        pub fn start(
            &self,
            open: impl Fn(&Path, bool, Option<&str>) -> io::Result<()>,
            swap: impl Fn(&Path, &Path) -> io::Result<()>,
        ) -> io::Result<()> {
            let mut state = Start::default();
            let installed = number(&self.place)?;
            let all = self.versions(installed)?;
            let mut n = first(all.iter().copied()).ok_or(io::ErrorKind::NotFound)?;
            while n > installed {
                let run = Run::new(n, all.iter().copied());
                let waiting = self.waiting(n);
                // One watcher per bundle, so its exit code belongs to this run.
                let watching = File::open(waiting.parent().ok_or(io::ErrorKind::NotFound)?)?;
                if watching.try_lock().is_err() {
                    return Ok(());
                }
                if number(&waiting)? != n {
                    break;
                }
                let ended = self.mark(n, "ended");
                if ended.try_exists()? {
                    fs::remove_file(&ended)?;
                }
                let launched = open(&waiting, run.has_older(), state.failed());
                if self.mark(n, "opened").is_file() {
                    launched?;
                    // Failure leaves a proven, marked copy, reached on every
                    // subsequent launch from the installed bundle.
                    return self.exchange(n, swap);
                }
                let code = fs::read_to_string(ended)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(1);
                let Some(older) = state.ended(run, code, false, false) else {
                    return Ok(());
                };
                n = older;
            }
            open(&self.place, false, state.failed())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::RefCell;

        #[test]
        fn only_a_proven_idle_bundle_can_replace_the_installed_one() {
            let root = std::env::temp_dir().join(format!("lalia-mac-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let b = Bundles {
                place: root.join("Lalia.app"),
                folder: root.join("lalia-versions"),
            };
            let version = |path: &Path, n: &str| {
                fs::create_dir_all(path.join("Contents/Resources")).unwrap();
                fs::create_dir_all(path.join("Contents/MacOS")).unwrap();
                fs::write(path.join("Contents/Resources/lalia-release-number"), n).unwrap();
                fs::write(path.join("Contents/MacOS/Lalia"), "app").unwrap();
            };
            version(&b.place, "4");
            version(&b.waiting(5), "5");
            assert!(!b.higher().unwrap());
            fs::write(b.mark(5, "chosen"), "").unwrap();
            assert!(b.higher().unwrap());
            let never = |_: &Path, _: &Path| -> io::Result<()> { panic!("unexpected exchange") };
            for (end, back) in [
                (Some("0"), None),
                (None, Some("5:1")),
                (Some("75"), Some("5:75")),
            ] {
                fs::write(b.mark(5, "ended"), "0").unwrap();
                let seen = RefCell::new(Vec::new());
                b.start(
                    |path, older, failed| {
                        seen.borrow_mut().push(number(path)?);
                        if older {
                            assert!(!b.mark(5, "ended").exists());
                            if let Some(code) = end {
                                fs::write(b.mark(5, "ended"), code)?;
                            }
                        } else {
                            assert_eq!(failed, back);
                        }
                        Ok(())
                    },
                    never,
                )
                .unwrap();
                assert_eq!(
                    *seen.borrow(),
                    if back.is_some() { vec![5, 4] } else { vec![5] }
                );
            }
            let open = |path: &Path, _: bool, _: Option<&str>| {
                assert_eq!(number(path)?, 5);
                fs::write(b.mark(5, "opened"), "")
            };
            let held = File::open(&b.place).unwrap();
            held.lock_shared().unwrap();
            b.start(open, never).unwrap();
            drop(held);
            assert!(
                b.start(open, |_, _| Err(io::ErrorKind::PermissionDenied.into()))
                    .is_err()
            );
            assert!(b.higher().unwrap());
            b.start(open, |place, waiting| {
                version(place, "5");
                version(waiting, "4");
                Ok(())
            })
            .unwrap();
            assert!(!b.higher().unwrap());
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[cfg(target_os = "macos")]
mod darwin {
    use super::bundles::Bundles;
    use std::ffi::{CString, c_int, c_void};
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::{env, io, ptr};

    // Darwin's fixed-width kevent64_s, identical on Intel and Apple Silicon.
    #[repr(C)]
    #[derive(Default)]
    struct Event {
        ident: u64,
        filter: i16,
        flags: u16,
        fflags: u32,
        data: i64,
        udata: u64,
        ext: [u64; 2],
    }
    unsafe extern "C" {
        fn kqueue() -> c_int;
        fn kevent64(
            fd: c_int,
            changes: *const Event,
            count: c_int,
            events: *mut Event,
            max: c_int,
            flags: u32,
            timeout: *const c_void,
        ) -> c_int;
        fn renamex_np(a: *const std::ffi::c_char, b: *const std::ffi::c_char, flags: u32) -> c_int;
    }

    fn wait(pid: u32) -> io::Result<()> {
        // SAFETY: kqueue has no arguments and gives us one new descriptor.
        let fd = unsafe { kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this is the only owner; it closes on every return.
        let _owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let event = Event {
            ident: pid.into(),
            filter: -5,
            flags: 0x11,
            fflags: 0x8000_0000,
            ..Event::default()
        };
        let mut got = Event::default();
        // SAFETY: one initialized change and space for one result live until
        // NOTE_EXIT. EVFILT_PROC, EV_ADD | EV_ONESHOT, no timeout.
        let count = unsafe { kevent64(fd, &event, 1, &mut got, 1, 0, ptr::null()) };
        let error = if count < 0 {
            io::Error::last_os_error()
        } else if got.flags & 0x4000 != 0 {
            io::Error::from_raw_os_error(i32::try_from(got.data).unwrap_or(1))
        } else {
            return Ok(());
        };
        // ESRCH: the process exited before the change reached the kernel.
        if error.raw_os_error() == Some(3) {
            Ok(())
        } else {
            Err(error)
        }
    }

    fn swap(a: &Path, b: &Path) -> io::Result<()> {
        let a = CString::new(a.as_os_str().as_bytes())?;
        let b = CString::new(b.as_os_str().as_bytes())?;
        // SAFETY: the paths are terminated and live through RENAME_SWAP.
        if unsafe { renamex_np(a.as_ptr(), b.as_ptr(), 2) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub fn run() -> io::Result<()> {
        let mut args = env::args_os().skip(1);
        let mode = args.next().ok_or(io::ErrorKind::InvalidInput)?;
        let place = PathBuf::from(args.next().ok_or(io::ErrorKind::InvalidInput)?);
        let folder = PathBuf::from(env::var_os("HOME").ok_or(io::ErrorKind::NotFound)?)
            .join("Library/Application Support/lalia-versions");
        let bundles = Bundles { place, folder };
        if mode == "check" {
            if bundles.higher()? {
                println!("newer");
            }
            return Ok(());
        }
        wait(
            mode.to_str()
                .and_then(|p| p.parse().ok())
                .filter(|&n| n > 0)
                .ok_or(io::ErrorKind::InvalidInput)?,
        )?;
        bundles.start(
            |app, older, failed| {
                let mut place = std::ffi::OsString::from("LALIA_PLACE=");
                place.push(&bundles.place);
                let status = Command::new("/usr/bin/open")
                    .args(["-n", "-W", "--env"])
                    .arg(place)
                    .arg("--env")
                    .arg(format!("LALIA_OLDER={}", u8::from(older)))
                    .arg("--env")
                    .arg(format!("LALIA_FAILED={}", failed.unwrap_or_default()))
                    .arg(app)
                    .status()?;
                if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other("could not open Lalia"))
                }
            },
            swap,
        )
    }
}

fn main() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    return darwin::run();
    #[cfg(not(target_os = "macos"))]
    Ok(())
}
