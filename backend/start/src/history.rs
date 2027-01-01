//! Compare starts on disk with a model that knows only the two releases,
//! their marks and whether a copy is running. Run on NTFS when packing.
use super::*;
use Place::{App, Parked, Version as V};

struct Download(PathBuf);

impl Drop for Download {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn unpack(folder: &Path, n: u64) {
    let path = V(n).path(folder);
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("lalia.exe"), n.to_string()).unwrap();
    fs::write(path.join("lalia-release-number"), n.to_string()).unwrap();
    fs::write(folder.join(format!("{n}.chosen")), "").unwrap();
}

fn contains(path: &Path, n: u64) -> bool {
    fs::read_to_string(path.join("lalia.exe")).ok() == Some(n.to_string())
}

#[test]
fn each_refusal_has_a_window() {
    let old = Version {
        number: 4,
        opened: true,
        chosen: true,
    };
    let new = Version {
        number: 5,
        opened: false,
        chosen: true,
    };
    for mask in 0..8 {
        let place = |app: Option<Version>, available: Version, back| {
            let switch = Switch::choose(app.is_some(), app, &[available], back).unwrap();
            let mut moves = 0;
            switch.place(|_, _| {
                let allowed = mask & (1 << moves) == 0;
                moves += 1;
                allowed
            })
        };
        assert_eq!(
            place(None, old, None),
            (4, if mask & 1 == 0 { App } else { V(4) })
        );
        let forward = match mask {
            0 | 4 => (5, App),
            6 => (4, V(4)), // neither bringing 5 in nor putting 4 back worked
            _ => (4, App),
        };
        assert_eq!(place(Some(old), new, None), forward);
        let back = if mask & 3 == 0 { App } else { V(4) };
        assert_eq!(place(Some(new), old, Some(4)), (4, back));
    }
}

#[test]
fn a_window_and_a_way_back_after_each_move() {
    let root = env::temp_dir().join(format!("switch-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let download = Download(root);
    let folder = download.0.join("versions");
    let app = App.path(&folder);
    let parked = Parked.path(&folder);
    let mut seed = 17_u32;
    let mut draw = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 16
    };
    let mut seen = [false; 8];
    for _ in 0..64 {
        unpack(&folder, 4);
        fs::write(folder.join("4.opened"), "").unwrap();
        let mut chosen = false;
        let mut rollback = false;
        let mut held = None;
        for _ in 0..24 {
            let event = draw() % 8;
            if !rollback && held.is_none() {
                match event {
                    0 => unpack(&folder, 3), // older zip over this one
                    1 | 2 => {
                        unpack(&folder, 5);
                        chosen = true;
                    }
                    3 | 4 if contains(&app, 4) && !chosen => {
                        if event == 3 {
                            fs::remove_file(app.join("lalia.exe")).unwrap();
                        }
                        unpack(&folder, 4);
                    }
                    _ => {}
                }
            }
            let wanted = if chosen && !rollback { 5 } else { 4 };
            let before = contains(&app, 4);
            let refusal = draw() & 7;
            // After a cut ignore the answer. No further move takes effect;
            // the next start sees precisely the prefix left on disk.
            let cut = draw() % 6;
            let mut moves = 0;
            let mut stopped = false;
            let mut blocked = false;
            let (run, path, n) = select(&folder, rollback.then_some(4), |from| {
                if moves == cut {
                    stopped = true;
                }
                let refuse = held == Some(from) || refusal & (1 << moves) != 0;
                blocked |= refuse;
                moves += 1;
                !stopped && !refuse
            })
            .unwrap();
            assert!(
                contains(&app, 4) || contains(&V(4).path(&folder), 4),
                "lost the opened copy"
            );
            if let Some(place) = held.take() {
                assert!(place.path(&folder).join("lalia.exe").is_file());
                seen[0] = true;
            }
            if stopped {
                seen[1] |= moves >= 2;
                rollback = false;
                continue;
            }
            // A blocked forward switch can reopen the working app. On
            // rollback it must always be 4, wherever the files now lie.
            assert!(contains(&path, n), "wrong number for the window");
            if n != wanted {
                assert!(before && wanted == 5 && blocked);
                assert_eq!(n, 4);
            }
            assert_eq!(run.watch(), n == 5);
            assert_eq!(run.has_older(), n == 5);
            if path != app {
                assert_eq!(path, V(n).path(&folder));
                seen[2] = true;
            }
            if !blocked && !parked.exists() {
                assert_eq!(path, app);
            }
            if rollback {
                assert_eq!(n, 4, "tried a failed candidate again");
                seen[3] = true;
                if event.is_multiple_of(2) {
                    fs::rename(folder.join("5.chosen"), folder.join("5.failed")).unwrap();
                    chosen = false;
                } else {
                    seen[4] = true; // exit 75 keeps the choice
                }
            }
            rollback = n == 5 && event < 6;
            if !rollback && event == 7 {
                held = Some(if path == app { App } else { V(n) });
            }
            if path == app && n == 4 && parked.exists() {
                fs::remove_dir_all(&parked).unwrap();
                seen[5] = true;
            }
            seen[6] |= before && n == 4 && wanted == 5 && path != app;
            seen[7] |= rollback && path == app;
        }
        fs::remove_dir_all(&folder).unwrap();
        if app.exists() {
            fs::remove_dir_all(&app).unwrap();
        }
    }
    assert_eq!(seen, [true; 8]);
}
