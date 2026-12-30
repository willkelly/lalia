//! Lalia makes only its own folder for files. One that the person chose is
//! waited for (`doc/design/files.md` 6, "A chosen folder that is not there").
#![cfg(target_os = "linux")]
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;

use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_node::sync::files::FileState;
use tokio::runtime::Runtime;

/// Only a broken build takes this long.
const LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

struct One {
    run: Runtime,
    dir: tempfile::TempDir,
    session: u64,
    chat: String,
    seen: u64,
}

impl One {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile").to_str().unwrap().to_owned();
        let founder = create_profile(profile, "one".into(), true).unwrap();
        let one = Self {
            run: Runtime::new().unwrap(),
            dir,
            session: founder.session_id,
            chat: founder.default_chat_id_hex,
            seen: 0,
        };
        one.open();
        one
    }

    fn open(&self) {
        let window = WindowRequestDto {
            chat_id_hex: self.chat.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 10,
            at: None,
        };
        show_windows(self.session, 1, vec![window], vec![]).unwrap();
    }

    fn restart(&mut self) {
        close_session(self.session).unwrap();
        let profile = self.dir.path().join("profile").to_str().unwrap().to_owned();
        self.session = open_local_session(profile, true).unwrap().session_id;
        self.seen = 0;
        self.open();
    }

    fn send(&self, name: &str) -> FileKeyDto {
        let path = self.dir.path().join(name);
        fs::write(&path, name).unwrap();
        let path = path.to_str().unwrap().to_owned();
        let file = choose_file(self.session, self.chat.clone(), path, false);
        let files = looked(self.session, vec![file.unwrap().unwrap()]).unwrap();
        let (chat, action) = (self.chat.clone(), name.to_owned());
        let sent = do_send_post(
            self.session,
            chat,
            action,
            String::new(),
            String::new(),
            None,
            files,
        );
        FileKeyDto {
            chat_id_hex: self.chat.clone(),
            feature: FeatureDto::Chat,
            item: sent.unwrap().item.unwrap(),
            part: 0,
        }
    }

    fn save(&self, key: &FileKeyDto, folder: &Path, is_own: bool) {
        let folder = folder.to_str().unwrap().to_owned();
        let to = Some(SaveToDto { folder, is_own });
        assert!(wait(do_want_file(self.session, key.clone(), to)).unwrap());
    }

    fn try_again(&self, key: &FileKeyDto) {
        assert!(wait(do_want_file(self.session, key.clone(), None)).unwrap());
    }

    /// What the app hears.
    fn until(&mut self, key: &FileKeyDto, state: FileStateDto) -> FileDto {
        loop {
            let next = next_frame(self.session, self.seen);
            let next = async { tokio::time::timeout(LIMIT, next).await };
            let next = self.run.block_on(next);
            let frame = next.expect("no such frame").unwrap().unwrap();
            self.seen = frame.number;
            let mut files = frame.files.into_iter().flatten();
            if let Some(file) = files.find(|f| f.key == *key && f.state == state) {
                return file;
            }
        }
    }

    /// When all looks and copies have ended.
    fn state(&self, key: &FileKeyDto) -> FileState {
        let node = session_node(self.session).unwrap();
        self.run.block_on(node.files_rest()).unwrap();
        let rows = node.files(&[node.file_table().unwrap()[0].key.chat]);
        let mut rows = rows.into_iter();
        let found = rows.find(|(row, _)| hex::encode(&row.key.item) == key.item);
        found.unwrap().1
    }

    fn waits(&self, key: &FileKeyDto) {
        let state = self.state(key);
        assert!(matches!(state, FileState::NotThere(_)), "{state:?}");
        let due = session_node(self.session).unwrap().files_due();
        assert_eq!(due, None, "it would look again by itself");
    }

    fn saved(&self, key: &FileKeyDto) {
        let state = self.state(key);
        assert!(matches!(state, FileState::Saved(_)), "{state:?}");
    }
}

fn names(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder).unwrap();
    all.map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn a_chosen_folder_is_never_made_anew() {
    let mut one = One::start();
    let folder = one.dir.path().join("disk/films");
    let (a, b) = (one.send("a"), one.send("b"));
    one.save(&a, &folder, false);
    one.save(&b, &folder, false);
    one.waits(&a);
    one.waits(&b);
    let said = one.until(&a, FileStateDto::NotThere);
    assert_eq!(said.reason.as_deref(), folder.to_str());
    one.try_again(&a);
    one.waits(&a);
    one.restart();
    one.waits(&b);
    assert!(!one.dir.path().join("disk").exists(), "it was made");

    // It is back, and nobody asks by itself.
    fs::create_dir_all(&folder).unwrap();
    one.send("c");
    one.waits(&a);
    assert_eq!(names(&folder), [""; 0]);
    // One click for one file lets all go on.
    one.try_again(&b);
    one.saved(&a);
    one.saved(&b);
    assert_eq!(fs::read(folder.join("a")).unwrap(), b"a");

    // A file with that name is no folder.
    let file = one.dir.path().join("a");
    let c = one.send("f");
    one.save(&c, &file, false);
    one.waits(&c);
    // Another one takes it, and the usual one is made.
    one.save(&c, &folder, false);
    one.saved(&c);
    let usual = one.dir.path().join("usual/Lalia");
    let d = one.send("g");
    one.save(&d, &usual, true);
    one.saved(&d);
    assert!(usual.join("g").exists());
    close_session(one.session).unwrap();
}

/// Or its disk would be taken as unknown for good.
#[test]
fn a_folder_that_cannot_be_looked_at_is_not_chosen() {
    let one = One::start();
    let closed = one.dir.path().join("closed");
    fs::create_dir(&closed).unwrap();
    let may_enter = |mode| {
        fs::set_permissions(&closed, fs::Permissions::from_mode(mode)).unwrap();
    };
    may_enter(0);
    let a = one.send("a");
    let folder = closed.join("films").to_str().unwrap().to_owned();
    let to = SaveToDto {
        folder: folder.clone(),
        is_own: false,
    };
    let said = wait(do_want_file(one.session, a.clone(), Some(to)));
    may_enter(0o700);
    let said = format!("{:?}", said.unwrap_err());
    assert!(
        said.contains(&format!("Cannot look at {folder}: ")),
        "{said}"
    );
    let state = one.state(&a);
    assert!(
        !matches!(state, FileState::NotThere(_) | FileState::CannotSave(_)),
        "{state:?}"
    );
    close_session(one.session).unwrap();
    let db = rusqlite::Connection::open(one.dir.path().join("profile/lalia.sqlite3")).unwrap();
    let noted = db.query_row("SELECT count(*) FROM chosen_folders", [], |r| r.get(0));
    assert_eq!(noted, Ok(0));
}

/// Without its disk, the place where it is mounted is an ordinary folder of
/// the disk below. A link that leads to another disk is the same to Lalia.
#[test]
fn a_folder_on_another_disk_is_not_the_chosen_one() {
    let mut one = One::start();
    let disk = tempfile::tempdir_in("/dev/shm").unwrap();
    let below = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let device = |at: &Path| fs::metadata(at).unwrap().dev();
    assert_ne!(device(disk.path()), device(below.path()), "one disk only");
    let place = one.dir.path().join("place");
    let lead = |to: &Path| {
        fs::remove_file(&place).unwrap();
        symlink(to, &place).unwrap();
    };
    let may_write = |mode| {
        fs::set_permissions(disk.path(), fs::Permissions::from_mode(mode)).unwrap();
    };

    // Chosen while its disk was there, and not saved yet.
    symlink(disk.path(), &place).unwrap();
    may_write(0o500);
    let a = one.send("a");
    one.save(&a, &place, false);
    one.until(&a, FileStateDto::CannotSave);
    lead(below.path());
    may_write(0o700);
    for _ in 0..2 {
        one.try_again(&a);
        one.waits(&a);
        assert_eq!(names(below.path()), [""; 0], "on the disk below");
    }
    lead(disk.path());
    one.try_again(&a);
    one.saved(&a);
    assert_eq!(names(disk.path()), ["a"]);
    assert_eq!(names(below.path()), [""; 0]);

    // Whoever chooses it anew means what is there now.
    lead(below.path());
    let b = one.send("b");
    one.save(&b, &place, false);
    one.saved(&b);
    assert_eq!(names(below.path()), ["b"]);
    close_session(one.session).unwrap();
}
