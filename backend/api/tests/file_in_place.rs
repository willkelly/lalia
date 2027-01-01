//! A sent file is given from where it lies, without a copy
//! (`doc/design/files.md` 6, "Files that stay where they are"). Each test
//! goes through rows of the tables there.
#![cfg(unix)]
use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_node::link_io::Transport;
use lalia_node::sync::files::FileState;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::runtime::Runtime;

#[path = "support/player.rs"]
mod player;

/// Only a broken build takes this long.
const LIMIT: Duration = Duration::from_secs(60);
/// More than three blocks of 1 MiB, and no whole number of pieces.
const SIZE: usize = (3 << 20) + 5000;

struct Two {
    run: Runtime,
    dir: tempfile::TempDir,
    chat: String,
    /// Who uses `b`.
    member: String,
    /// Sends.
    a: u64,
    b: u64,
    seen: [u64; 2],
}

impl Two {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let founder = create_profile(sub("a"), "one".into(), true).unwrap();
        let (a, chat) = (founder.session_id, founder.default_chat_id_hex);
        let request = prepare_join(sub("b"), "two".into(), None, export_join(a).unwrap()).unwrap();
        let join = admit_member_device(a, request).unwrap();
        let joined = open_joined_session(sub("b"), join, true).unwrap();
        fs::create_dir(dir.path().join("home")).unwrap();
        let two = Self {
            run: Runtime::new().unwrap(),
            dir,
            chat,
            a,
            b: joined.session_id,
            member: joined.member_id_hex,
            seen: [0; 2],
        };
        two.open(two.a);
        two.open(two.b);
        connect_sessions(two.a, two.b).unwrap();
        two
    }

    fn open(&self, session: u64) {
        let window = WindowRequestDto {
            chat_id_hex: self.chat.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 10,
            at: None,
        };
        show_windows(session, 1, vec![window], vec![]).unwrap();
        session_node(session).unwrap().set_files_stay(true);
    }

    fn restart(&mut self) {
        self.restart_after(|_| {});
    }

    fn restart_after(&mut self, change: impl FnOnce(&Path)) {
        close_session(self.a).unwrap();
        change(self.dir.path());
        let profile = self.dir.path().join("a").to_str().unwrap().to_owned();
        self.a = open_local_session(profile, true).unwrap().session_id;
        self.seen[0] = 0;
        self.open(self.a);
        connect_sessions(self.a, self.b).unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join("home").join(name)
    }

    fn choose(&self, name: &str) -> DraftFileDto {
        let path = self.path(name).to_str().unwrap().to_owned();
        let added = choose_file(self.a, self.chat.clone(), path, false);
        added.unwrap().unwrap()
    }

    fn post(&self, action: &str, file: DraftFileDto) -> Result<AnswerDto, ApiError> {
        let (chat, action) = (self.chat.clone(), action.into());
        let files = looked(self.a, vec![file])?;
        do_send_post(
            self.a,
            chat,
            action,
            String::new(),
            String::new(),
            None,
            files,
        )
    }

    fn send(&self, name: &str) -> FileKeyDto {
        self.key(self.post(name, self.choose(name)).unwrap().item.unwrap())
    }

    fn key(&self, item: String) -> FileKeyDto {
        FileKeyDto {
            chat_id_hex: self.chat.clone(),
            feature: FeatureDto::Chat,
            item,
            part: 0,
        }
    }

    /// A click on Play, and what the player then reads.
    fn play(
        &self,
        key: &FileKeyDto,
    ) -> impl FnMut(usize, usize) -> std::io::Result<Vec<u8>> + use<> {
        let id = do_prepare_film(self.a, key.clone()).unwrap();
        let film = async { tokio::time::timeout(LIMIT, do_film(self.a, id)).await };
        let film = self.run.block_on(film).expect("a click on Play ends");
        let film = film.unwrap().film.expect("it is here");
        let mut player = player::take(self.a, film.id).unwrap();
        move |offset, len| player::read(&mut player, offset as u64, len as u32)
    }

    /// The next frame of this session in which this holds for its files.
    fn until(&mut self, who: usize, what: &str, done: impl Fn(&[FileDto]) -> bool) {
        let session = [self.a, self.b][who];
        let mut last = None;
        let found = async {
            loop {
                let frame = next_frame(session, self.seen[who]).await.unwrap().unwrap();
                self.seen[who] = frame.number;
                if frame.files.as_deref().is_some_and(&done) {
                    return;
                }
                last = frame.files.or(last.take());
            }
        };
        let found = self
            .run
            .block_on(async { tokio::time::timeout(LIMIT, found).await });
        assert!(found.is_ok(), "never {what}, but {last:?}");
    }

    /// The newest state of the sender, once this holds.
    fn frame(&self, done: impl Fn(&SessionFrameDto) -> bool) -> SessionFrameDto {
        let found = async {
            let mut seen = 0;
            loop {
                let frame = next_frame(self.a, seen).await.unwrap().unwrap();
                seen = frame.number;
                if done(&frame) {
                    // With everything in it.
                    return next_frame(self.a, 0).await.unwrap().unwrap();
                }
            }
        };
        let found = async { tokio::time::timeout(LIMIT, found).await };
        self.run.block_on(found).expect("never shown")
    }

    fn state(&mut self, who: usize, key: &FileKeyDto, state: FileStateDto) {
        let what = format!("{state:?} for {who}");
        self.until(who, &what, |files| {
            files.iter().any(|f| f.key == *key && f.state == state)
        });
    }

    fn to(&self) -> SaveToDto {
        let folder = self.dir.path().join("got");
        fs::create_dir_all(&folder).unwrap();
        SaveToDto {
            folder: folder.to_str().unwrap().into(),
            is_own: false,
        }
    }

    /// The other person clicks on Download, once the message is there.
    fn want(&mut self, key: &FileKeyDto) {
        while !wait(do_want_file(self.b, key.clone(), Some(self.to()))).unwrap() {
            let next = next_frame(self.b, self.seen[1]);
            let frame = self
                .run
                .block_on(async { tokio::time::timeout(LIMIT, next).await });
            self.seen[1] = frame.expect("the message comes").unwrap().unwrap().number;
        }
    }

    fn want_again(&mut self, key: &FileKeyDto) {
        do_cancel_file(self.b, key.clone()).unwrap();
        self.until(1, "cancelled", |files| files.iter().all(|f| f.key != *key));
        self.want(key);
    }

    fn got(&mut self, name: &str, key: &FileKeyDto, content: &[u8]) {
        self.state(1, key, FileStateDto::Saved);
        let got = fs::read(self.dir.path().join("got").join(name)).unwrap();
        assert!(got == content, "something else has arrived");
    }

    /// How much Lalia's own folder for files holds.
    fn kept(&self) -> u64 {
        fn size(at: &Path) -> u64 {
            let Ok(entries) = fs::read_dir(at) else {
                return fs::metadata(at).map_or(0, |m| m.len());
            };
            entries.map(|e| size(&e.unwrap().path())).sum()
        }
        size(&self.dir.path().join("a/lalia.sqlite3-files"))
    }

    fn checks(&self) -> usize {
        let checks = self.dir.path().join("a/lalia.sqlite3-files/checks");
        fs::read_dir(checks).map_or(0, Iterator::count)
    }
}

impl Drop for Two {
    fn drop(&mut self) {
        for session in [self.a, self.b] {
            close_session(session).ok();
        }
    }
}

fn content(seed: u32) -> Vec<u8> {
    let words = (0..).map(|n: u32| n.wrapping_mul(2_654_435_761).wrapping_add(seed));
    words.flat_map(u32::to_le_bytes).take(SIZE).collect()
}

/// The time of a file is how it was before.
fn with_time_of(path: &Path, change: impl FnOnce()) {
    let time = fs::metadata(path).unwrap().modified().unwrap();
    change();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

#[test]
fn a_file_is_given_from_its_place_and_nothing_is_copied() {
    let mut two = Two::start();
    for (name, bytes) in [("large.bin", content(1)), ("small.txt", b"hello".to_vec())] {
        fs::write(two.path(name), &bytes).unwrap();
        let key = two.send(name);
        two.state(0, &key, FileStateDto::OnlyHere);
        two.want(&key);
        two.got(name, &key, &bytes);
        // The sender sees that somebody has it.
        two.state(0, &key, FileStateDto::Here);
        assert!(
            two.kept() < SIZE as u64 / 2,
            "it was copied: {}",
            two.kept()
        );
        assert_eq!(fs::read(two.path(name)).unwrap(), bytes);
    }
    // Only the large one needs check values.
    assert_eq!(two.checks(), 1);
}

#[test]
fn it_is_still_given_after_a_restart_and_forgotten_with_its_message() {
    let mut two = Two::start();
    let bytes = content(2);
    fs::write(two.path("a.bin"), &bytes).unwrap();
    let key = two.send("a.bin");
    two.restart();
    two.state(0, &key, FileStateDto::OnlyHere);
    two.want(&key);
    two.got("a.bin", &key, &bytes);
    assert_eq!(two.checks(), 1);

    do_withdraw_post(two.a, two.chat.clone(), "gone".into(), key.item, false).unwrap();
    two.until(0, "without files", <[_]>::is_empty);
    let node = session_node(two.a).unwrap();
    two.run.block_on(async {
        let rests = tokio::time::timeout(LIMIT, async {
            while two.checks() > 0 {
                node.files_rest().await.unwrap();
            }
        });
        rests.await.expect("the check values stay");
    });
    // It is the person's file.
    assert_eq!(fs::read(two.path("a.bin")).unwrap(), bytes);
}

#[test]
fn whatever_replaces_the_file_is_not_given_and_the_file_can_come_back() {
    let mut two = Two::start();
    let bytes = content(3);
    type Change = (&'static str, FileStateDto, fn(&Path));
    let changes: [Change; 6] = [
        ("moved", FileStateDto::Moved, |_| {}),
        ("longer", FileStateDto::Moved, |at| {
            fs::write(at, content(4).repeat(2)).unwrap();
        }),
        ("edited", FileStateDto::Moved, |at| {
            fs::write(at, content(4)).unwrap();
        }),
        ("a folder", FileStateDto::Moved, |at| {
            fs::create_dir(at).unwrap();
        }),
        ("a pipe", FileStateDto::Moved, |at| {
            let made = std::process::Command::new("mkfifo").arg(at).status();
            assert!(made.unwrap().success());
        }),
        ("no right to read", FileStateDto::DiskAway, |at| {
            fs::write(at, content(4)).unwrap();
            fs::set_permissions(at, fs::Permissions::from_mode(0o000)).unwrap();
        }),
    ];
    for (name, says, change) in changes {
        let (path, away) = (two.path(name), two.path("away"));
        let mut own = bytes.clone();
        own.extend_from_slice(name.as_bytes());
        fs::write(&path, &own).unwrap();
        let key = two.send(name);
        fs::rename(&path, &away).unwrap();
        change(&path);
        two.want(&key);
        // The question finds it out.
        two.state(0, &key, says);
        two.state(1, &key, FileStateDto::NobodyLeft);

        // Nobody looks by itself. The next question does.
        if path.is_dir() {
            fs::remove_dir(&path).unwrap();
        }
        fs::rename(&away, &path).unwrap();
        two.want_again(&key);
        two.got(name, &key, &own);
        two.state(0, &key, FileStateDto::Here);
    }
}

/// Everything that comes on one stream after this question.
async fn raw_answer(conn: &iroh::endpoint::Connection, hash: iroh_blobs::Hash) -> Vec<u8> {
    use iroh_blobs::protocol::{GetRequest, Request};
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let request = Request::Get(GetRequest::blob(hash));
    let raw = postcard::to_stdvec(&request).unwrap();
    send.write_all(&raw).await.unwrap();
    send.finish().unwrap();
    let mut got = Vec::new();
    while let Ok(Some(piece)) = recv.read_chunk(1 << 16).await {
        got.extend_from_slice(&piece);
    }
    got
}

#[test]
fn a_private_file_with_the_same_size_and_time_never_leaves() {
    let mut two = Two::start();
    let secret = b"nobody may read this";
    // The first piece differs, and one in the middle.
    for (at, name) in [(0, "a.bin"), (SIZE / 2, "b.bin")] {
        let (path, bytes) = (two.path(name), content(at as u32));
        fs::write(&path, &bytes).unwrap();
        let key = two.send(name);
        two.want(&key);
        two.got(name, &key, &bytes);
        let files = session_node(two.b).unwrap().file_table().unwrap();
        let hash = iroh_blobs::Hash::from_bytes(*files[0].file.hash.as_bytes());
        with_time_of(&path, || {
            let mut other = bytes.clone();
            other[at..at + secret.len()].copy_from_slice(secret);
            fs::write(&path, other).unwrap();
        });
        let giver = session_node(two.a).unwrap().device_id();
        let node = session_node(two.b).unwrap();
        let got = two.run.block_on(async {
            let conn = node.endpoint().files(giver).await.unwrap();
            tokio::time::timeout(LIMIT, raw_answer(&conn, hash))
                .await
                .unwrap()
        });
        let leaked = got.windows(secret.len()).any(|w| w == secret);
        assert!(!leaked, "the changed piece left at {at}");
        // What is before a wrong piece may go out, with its check values.
        assert!(got.len() < at + (1 << 14), "{} bytes for {at}", got.len());
        two.state(0, &key, FileStateDto::Moved);
        do_withdraw_post(two.a, two.chat.clone(), at.to_string(), key.item, false).unwrap();
        two.until(0, "without files", <[_]>::is_empty);
        two.until(1, "without files", <[_]>::is_empty);
        fs::remove_dir_all(two.dir.path().join("got")).unwrap();
    }
}

#[test]
fn check_values_are_trusted_no_more_than_the_file() {
    let mut two = Two::start();
    let path = two.path("a.bin");
    fs::write(&path, content(6)).unwrap();
    let key = two.send("a.bin");
    // Another file, and check values that fit it.
    let other = content(7);
    fs::write(two.path("b.bin"), &other).unwrap();
    two.send("b.bin");
    let checks = two.dir.path().join("a/lalia.sqlite3-files/checks");
    let hex = |bytes: &[u8]| iroh_blobs::Hash::new(bytes).to_hex().to_string();
    fs::copy(checks.join(hex(&other)), checks.join(hex(&content(6)))).unwrap();
    with_time_of(&path, || fs::write(&path, &other).unwrap());
    two.want(&key);
    two.state(0, &key, FileStateDto::Moved);
    two.state(1, &key, FileStateDto::NobodyLeft);
}

#[test]
fn a_draft_that_changed_is_not_sent_and_choosing_again_heals_old_messages() {
    let mut two = Two::start();
    let (path, bytes) = (two.path("a.bin"), content(8));
    fs::write(&path, &bytes).unwrap();
    let key = two.send("a.bin");
    let refused = |two: &Two, name: &str, draft| {
        let error = format!("{:?}", two.post(name, draft).unwrap_err());
        let says = format!("{name} has changed or is gone. Choose it again.");
        assert!(error.contains(&says), "{error}");
    };
    let draft = two.choose("a.bin");
    let moved = two.path("b.bin");
    fs::rename(&path, &moved).unwrap();
    refused(&two, "a.bin", draft);
    // One that was edited and is as long as before.
    fs::write(two.path("c.bin"), content(9)).unwrap();
    let draft = two.choose("c.bin");
    fs::write(two.path("c.bin"), content(10)).unwrap();
    refused(&two, "c.bin", draft);
    // The same look says it of the message that was sent.
    two.state(0, &key, FileStateDto::Moved);
    two.want(&key);
    two.state(1, &key, FileStateDto::NobodyLeft);
    // The first message has it again, and the question is answered.
    two.choose("b.bin");
    two.got("a.bin", &key, &bytes);
}

/// This also changes what an older message says that was sent as a copy.
#[test]
fn a_lost_copy_is_replaced_by_the_file_in_its_place() {
    let mut two = Two::start();
    let (path, bytes) = (two.path("a.bin"), content(12));
    fs::write(&path, &bytes).unwrap();
    session_node(two.a).unwrap().set_files_stay(false);
    let key = two.send("a.bin");
    assert!(two.kept() > 0, "it was not copied");
    // With a saved copy of its own the message does without the store.
    fs::create_dir(two.path("saved")).unwrap();
    let saved = SaveToDto {
        folder: two.path("saved").to_str().unwrap().into(),
        is_own: false,
    };
    assert!(wait(do_want_file(two.a, key.clone(), Some(saved))).unwrap());
    two.state(0, &key, FileStateDto::Saved);
    two.restart_after(|dir| fs::remove_dir_all(dir.join("a/lalia.sqlite3-files")).unwrap());
    two.want(&key);
    two.state(1, &key, FileStateDto::NobodyLeft);
    // Chosen once more, for no message.
    two.choose("a.bin");
    two.got("a.bin", &key, &bytes);
}

#[test]
fn a_disk_that_does_not_answer_holds_up_only_its_reader() {
    let mut two = Two::start();
    let bytes = content(9);
    fs::write(two.path("a.bin"), &bytes).unwrap();
    let key = two.send("a.bin");
    let holds = session_node(two.a).unwrap().disk_holds();
    {
        let _held = holds.lock().unwrap();
        two.want(&key);
        two.until(1, "waiting for the disk", |files| {
            let mut files = files.iter();
            files.any(|f| f.state == FileStateDto::WaitingForDisk && f.from.is_some())
        });
    }
    two.got("a.bin", &key, &bytes);

    fs::write(two.path("b.bin"), content(10)).unwrap();
    let key = two.send("b.bin");
    let _held = holds.lock().unwrap();
    two.want(&key);
    two.state(1, &key, FileStateDto::WaitingForDisk);
    // Cancel is reachable, and closing waits for no disk.
    do_cancel_file(two.b, key.clone()).unwrap();
    two.until(1, "cancelled", |files| files.iter().all(|f| f.key != key));
    let (done, closed) = std::sync::mpsc::channel();
    let a = two.a;
    std::thread::spawn(move || done.send(close_session(a)));
    closed.recv_timeout(LIMIT).expect("closing waits").unwrap();
}

/// The answer, or a red test if something else holds it up.
fn within<T: Send + 'static>(what: &str, run: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(run()).ok());
    let answer = answer.recv_timeout(LIMIT);
    answer.unwrap_or_else(|_| panic!("{what} waits for the other disk"))
}

/// A folder on another disk than this one.
#[cfg(target_os = "linux")]
fn other_disk(than: &Path) -> tempfile::TempDir {
    use std::os::unix::fs::MetadataExt;
    let disk = |path: &Path| fs::metadata(path).unwrap().dev();
    // The folder for temporary files can be on either of them.
    ["/dev/shm", env!("CARGO_TARGET_TMPDIR")]
        .into_iter()
        .find(|other| disk(Path::new(other)) != disk(than))
        .map(|other| tempfile::tempdir_in(other).unwrap())
        .expect("this computer has only one disk")
}

#[cfg(target_os = "linux")]
#[test]
fn a_dead_disk_at_choosing_holds_up_only_its_own_files() {
    let mut two = Two::start();
    let nas = other_disk(two.dir.path());
    let there = |name: &str| nas.path().join(name).to_str().unwrap().to_owned();
    fs::write(there("shown.txt"), "no picture").unwrap();
    fs::write(two.path("here.txt"), "none either").unwrap();
    let (a, chat) = (two.a, two.chat.clone());
    let choose = move |path: String| {
        let chat = chat.clone();
        move || choose_file(a, chat, path, false)
    };
    let file = |added: Result<Option<DraftFileDto>, ApiError>| added.unwrap().unwrap();
    let sent = file(choose(there("shown.txt"))());
    let shown = sent.file.clone();
    let here = file(choose(two.path("here.txt").to_str().unwrap().into())()).file;

    let node = session_node(a).unwrap();
    let holds = node.disk_holds();
    // First nothing says on which disk it is, then its first read hangs, then
    // the one that hashes it.
    for pass in [0, 1, 3, 4] {
        let held = holds.lock().unwrap();
        let mut hanging = Vec::new();
        let hung = node.only_hung(nas.path().into(), pass);
        for n in 0..2 {
            let path = there(&format!("{pass} {n}.bin"));
            fs::write(&path, content(pass as u32)).unwrap();
            hanging.push(std::thread::spawn(choose(path)));
        }
        hung.recv_timeout(LIMIT).expect("nothing hangs");
        let path = two.path(&format!("{pass}.bin"));
        fs::write(&path, content(20 + pass as u32)).unwrap();
        let path = path.to_str().unwrap().to_owned();
        file(within("another file", choose(path)));
        drop(held);
        for hanging in hanging {
            file(hanging.join().unwrap());
        }
    }
    // A picture in the chat, too. These are none, but that is seen only when
    // they are read.
    let held = holds.lock().unwrap();
    let hung = node.only_hung(nas.path().into(), 0);
    let picture = std::thread::spawn(move || wait(do_picture(a, shown, 100)));
    hung.recv_timeout(LIMIT).expect("nothing hangs");
    let other = within("another picture", move || wait(do_picture(a, here, 100)));
    assert!(other.unwrap().is_none());
    // The person leaves one out that hangs. It does not come back.
    let hung = node.only_hung(nas.path().into(), 1);
    let number = do_next_draft_file(a).unwrap();
    let (path, chat) = (there("0 0.bin"), two.chat.clone());
    drop(hung);
    let left_out =
        std::thread::spawn(move || wait(do_add_draft_file(a, number, chat, path, false)));
    within("leaving out", move || do_remove_draft_file(a, number)).unwrap();
    drop(held);
    let error = left_out.join().unwrap().unwrap_err();
    assert_eq!(error.to_string(), "This file was left out.");
    assert!(picture.join().unwrap().unwrap().is_none());
    // 2 texts, 4 here and 8 there. They wait in the order of the clicks.
    two.until(0, "all that was chosen", |files| {
        files.iter().filter(|f| f.key.item.is_empty()).count() == 14
            && files.iter().all(|f| f.key.part != number)
    });

    let _held = holds.lock().unwrap();
    // It dies between choosing and sending. Another chat goes on.
    let hung = node.only_hung(nas.path().into(), 0);
    let sending = std::thread::spawn(move || looked(a, vec![sent]));
    hung.recv_timeout(LIMIT).expect("nothing hangs");
    let other = do_create_dm(a, vec![two.member.clone()]).unwrap().dm_id_hex;
    let (action, text) = ("other".to_owned(), "words".to_owned());
    let post = move || do_send_post(a, other, action, text.clone(), text, None, vec![]);
    assert_eq!(within("another chat", post).unwrap().refusal, None);

    // Nothing says on which disk the first is, and the other is being read.
    let choices = [(0, "1 0.bin"), (1, "0 0.bin")].map(|(pass, name)| {
        let hung = node.only_hung(nas.path().into(), pass);
        let choice = std::thread::spawn(choose(there(name)));
        hung.recv_timeout(LIMIT).expect("nothing hangs");
        choice
    });
    within("closing", move || close_session(a)).unwrap();
    // Its disk still does not answer.
    for choice in choices {
        within("the end of a choice", move || choice.join().unwrap()).unwrap_err();
    }
    within("the end of sending", move || sending.join().unwrap()).unwrap_err();
}

/// Stop after the signature, before even the first 64 MiB have been read.
#[test]
fn the_place_warning_reaches_the_reader_before_the_long_read() {
    use std::os::unix::fs::FileExt;

    let two = Two::start();
    let film = two.path("recording.bin");
    let mut file = fs::File::create(&film).unwrap();
    file.write_all(b"\0\0\0\x18ftypmp42").unwrap();
    file.set_len(lalia_pictures::MAX_BYTES + 1).unwrap();
    let node = session_node(two.a).unwrap();
    two.run.block_on(node.files_loaded()).unwrap();
    let holds = node.disk_holds();
    let held = holds.lock().unwrap();
    let hung = node.only_hung(film.clone(), 2);
    let (a, chat, path) = (two.a, two.chat.clone(), film.to_str().unwrap().to_owned());
    let number = do_next_draft_file(a).unwrap();
    let changes = node.watch_files();
    let reading = std::thread::spawn(move || wait(do_add_draft_file(a, number, chat, path, false)));
    hung.recv_timeout(LIMIT).expect("nothing hangs");
    assert!(
        changes.has_changed().unwrap(),
        "no news for the file reader"
    );
    let frame = App::open(a).next().unwrap();
    assert_eq!(
        frame.reading,
        [ReadingFileDto {
            number,
            done: 0,
            size: 0,
            may_have_place: true,
        }],
        "MP4 without the ending needs its warning before the long read"
    );
    // A change just beyond the signature must be part of the judged bytes.
    // If preparation already read it, the comparison at hashing will fail.
    file.write_all_at(b"x", 4096).unwrap();
    drop(held);
    let added = reading.join().unwrap().unwrap().unwrap();
    assert_eq!(added.number, number);
    assert!(added.may_have_place, "the finished MP4 lost its warning");
}

#[test]
fn the_place_warning_belongs_to_the_draft_even_for_the_same_bytes() {
    let two = Two::start();
    let paste = |name: &str, bytes: &[u8]| {
        choose_picture(two.a, two.chat.clone(), name.into(), bytes.to_vec()).unwrap()
    };
    let mp4 = b"\0\0\0\x18ftypmp42";
    fs::write(two.path("small.bin"), mp4).unwrap();
    let chosen = two.choose("small.bin");
    let pasted = paste("small.bin", mp4);
    assert!(chosen.may_have_place, "a small MP4 needs a warning");
    assert!(pasted.may_have_place, "a pasted MP4 needs a warning");
    assert_ne!(chosen.number, pasted.number);
    assert_eq!(chosen.file, pasted.file);

    // Plain text needs none. If only the start is text, the final answer
    // must take the rest into account, also when another file has its hash.
    let mut bytes = vec![b'a'; 4096];
    assert!(!paste("text.mp4", &bytes).may_have_place);
    bytes.push(0);
    let other = paste("other.bin", &bytes);
    fs::write(two.path("late.mp4"), bytes).unwrap();
    let late = two.choose("late.mp4");
    assert_eq!(other.file.hash_hex, late.file.hash_hex);
    assert_ne!(other.number, late.number);
    assert!(!other.may_have_place);
    assert!(late.may_have_place, "the start alone looked like text");
    do_remove_draft_file(two.a, chosen.number).unwrap();
    two.run
        .block_on(session_node(two.a).unwrap().files_loaded())
        .unwrap();
    let rows = read_files(two.a, &two.chat).unwrap();
    assert!(rows.iter().all(|row| row.key.part != chosen.number));
    // The app hears of them also while no pane shows the chat.
    let waiting = session_node(two.a).unwrap().files(&[]);
    assert_eq!(waiting.len(), 4, "with the text");
    for draft in [pasted, other, late] {
        let row = rows
            .iter()
            .find(|row| row.key.part == draft.number)
            .unwrap();
        assert_eq!(
            row.place_data == Some(PlaceDataDto::Unknown),
            draft.may_have_place
        );
    }
}

/// A small file does not wait for a film on the same disk.
#[test]
fn a_film_that_is_read_holds_up_no_picture() {
    let two = Two::start();
    // The first size that has to wait for others of its kind.
    let film = two.path("film.mkv");
    fs::write(&film, vec![7; 20_000_001]).unwrap();
    fs::write(two.path("photo.txt"), "small").unwrap();
    let node = session_node(two.a).unwrap();
    let holds = node.disk_holds();
    let held = holds.lock().unwrap();
    // Where it lies, its signature, preparation, whether it can stay, then hashing.
    let hung = node.only_hung(film.clone(), 4);
    let number = do_next_draft_file(two.a).unwrap();
    let (a, chat, path) = (two.a, two.chat.clone(), film.to_str().unwrap().to_owned());
    let reading = std::thread::spawn(move || wait(do_add_draft_file(a, number, chat, path, false)));
    hung.recv_timeout(LIMIT).expect("nothing hangs");
    let path = two.path("photo.txt").to_str().unwrap().to_owned();
    let chat = two.chat.clone();
    let photo = within("a photo beside a film", move || {
        choose_file(a, chat, path, false)
    })
    .unwrap()
    .unwrap();
    assert!(photo.number > number);
    let expected = ReadingFileDto {
        number,
        done: 0,
        size: 0,
        may_have_place: true,
    };
    let frame = two.frame(|frame| {
        frame.reading == std::slice::from_ref(&expected)
            && frame
                .files
                .as_ref()
                .is_some_and(|rows| rows.iter().any(|row| row.key.part == photo.number))
    });
    let waits = frame.files.unwrap();
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].key.part, photo.number);
    let chat = two.chat.clone();
    let sent = within("sending the photo", move || {
        let files = looked(a, vec![photo])?;
        do_send_post(
            a,
            chat,
            "photo".into(),
            String::new(),
            String::new(),
            None,
            files,
        )
    });
    let item = sent.unwrap().item.unwrap();
    // A retry with a fresh number but the same signed content is a replay.
    // It has no claim on the file that was chosen for another message.
    let again = two.choose("photo.txt");
    let next = again.number;
    let replay = two.post("photo", again).unwrap();
    assert_eq!(replay.refusal, None);
    assert_eq!(replay.item, Some(item));
    two.run.block_on(node.files_loaded()).unwrap();
    let waits = read_files(a, &two.chat).unwrap();
    assert!(
        waits
            .iter()
            .any(|f| f.key.item.is_empty() && f.key.part == next)
    );

    // The five-byte file needs no check values. Only the film would.
    assert_eq!(two.checks(), 0);
    // Removing just the unfinished read is news, even when every saved
    // row stays the same.
    let mut app = App::open(a);
    assert_eq!(app.next().unwrap().reading, [expected]);
    do_remove_draft_file(a, number).unwrap();
    assert!(app.next().unwrap().reading.is_empty());
    drop(held);
    let error = reading.join().unwrap().unwrap_err();
    assert_eq!(error.to_string(), "This file was left out.");
    assert_eq!(two.checks(), 0, "it was read to its end");
}

/// What the app does when the person closes Lalia while the look before
/// sending hangs: the message is saved without the look, never without the
/// file. What the look would have found comes out later.
#[cfg(target_os = "linux")]
#[test]
fn a_message_saved_while_its_disk_was_dead_still_names_its_file() {
    let mut two = Two::start();
    let nas = other_disk(two.dir.path());
    let names = ["same.bin", "changed.bin"];
    // One content in two places would be given from the other.
    let whole = |name: &str| content(14 + name.len() as u32);
    let files = names.map(|name| {
        let path = nas.path().join(name);
        fs::write(&path, whole(name)).unwrap();
        let path = path.to_str().unwrap().to_owned();
        let added = choose_file(two.a, two.chat.clone(), path, false);
        added.unwrap().unwrap()
    });
    let node = session_node(two.a).unwrap();
    let holds = node.disk_holds();
    let held = holds.lock().unwrap();
    let hung = node.only_hung(nas.path().into(), 0);
    let (a, named) = (two.a, files.to_vec());
    let look = std::thread::spawn(move || looked(a, named));
    hung.recv_timeout(LIMIT).expect("nothing hangs");
    let keys = files.map(|file| {
        let (chat, name) = (two.chat.clone(), file.file.name.clone());
        let unlooked = vec![LookedFileDto { file }];
        let post = move || {
            do_send_post(
                a,
                chat,
                name,
                "words".into(),
                "words".into(),
                None,
                unlooked,
            )
        };
        FileKeyDto {
            chat_id_hex: two.chat.clone(),
            feature: FeatureDto::Chat,
            item: within("saving", post).unwrap().item.unwrap(),
            part: 0,
        }
    });
    drop(node);
    two.restart_after(|_| fs::write(nas.path().join("changed.bin"), content(30)).unwrap());
    look.join().unwrap().unwrap_err();
    drop(held);

    two.until(0, "both files named after the start", |files| {
        let named = |(key, name): (&FileKeyDto, &str)| {
            let own = files.iter().find(|f| f.key == *key);
            own.is_some_and(|f| f.file.name == name && f.state == FileStateDto::OnlyHere)
        };
        keys.iter().zip(names).all(named)
    });
    let [same, changed] = keys;
    two.want(&same);
    two.got("same.bin", &same, &whole("same.bin"));
    two.want(&changed);
    two.state(0, &changed, FileStateDto::Moved);
}

#[test]
fn the_sender_plays_and_saves_it_from_its_place() {
    let mut two = Two::start();
    let (path, bytes) = (two.path("film.mp4"), content(11));
    fs::write(&path, &bytes).unwrap();
    let key = two.send("film.mp4");
    let mut read = two.play(&key);
    // Across two blocks, and at the end.
    for (offset, len) in [(0, 9), ((1 << 20) - 5, 10), (SIZE - 7, 7)] {
        assert!(
            read(offset, len).unwrap() == bytes[offset..][..len],
            "{offset}"
        );
    }

    assert!(wait(do_want_file(two.a, key.clone(), Some(two.to()))).unwrap());
    two.state(0, &key, FileStateDto::Saved);
    let saved = fs::read(two.dir.path().join("got/film.mp4")).unwrap();
    assert!(saved == bytes, "something else was saved");
    assert!(
        two.kept() < SIZE as u64 / 2,
        "it was copied: {}",
        two.kept()
    );

    // Bytes that are not of this film are never shown.
    with_time_of(&path, || fs::write(&path, content(12)).unwrap());
    read(2 << 20, 9).unwrap_err();
}

/// A failed read says nothing about the next use. The store takes no part in
/// giving this file, so nothing of the store decides when it is good again.
#[test]
fn after_a_failed_read_it_is_used_again_from_its_place() {
    let mut two = Two::start();
    fs::write(two.path("a.txt"), b"hello").unwrap();
    let file = two.choose("a.txt");
    let item = two.post("a.txt", file.clone()).unwrap().item.unwrap();
    let key = two.key(item);
    two.state(0, &key, FileStateDto::OnlyHere);
    // What asks the store first fails while the store cannot be opened.
    let store = two.dir.path().join("a/lalia.sqlite3-files/blobs.db");
    assert!(!store.exists(), "nothing was copied so far");
    fs::create_dir_all(store.parent().unwrap()).unwrap();
    let node = session_node(two.a).unwrap();
    let is_good_again = || {
        two.run.block_on(node.files_rest()).unwrap();
        let rows = node.files(&[node.file_table().unwrap()[0].key.chat]);
        assert!(matches!(&rows[..], [(_, FileState::OnlyHere)]), "{rows:?}");
    };
    for first in [true, false] {
        fs::write(&store, "no database").unwrap();
        let picture = do_picture(two.a, file.file.clone(), 100);
        two.run.block_on(picture).unwrap_err();
        fs::remove_file(&store).unwrap();
        // The device tries again at once after the first one, and after the
        // second one by its timer. A click waits for that.
        if first {
            is_good_again();
        }
        assert_eq!(two.play(&key)(0, 5).unwrap(), b"hello");
        is_good_again();
    }
    two.want(&key);
    two.got("a.txt", &key, b"hello");
}

/// The driver learns of a new row only after it was made. A click does not wait
/// for that, and does not take the older answer.
#[test]
fn it_plays_at_once_after_sending() {
    let two = Two::start();
    fs::write(two.path("a.txt"), b"hello").unwrap();
    let node = session_node(two.a).unwrap();
    two.run.block_on(node.files_rest()).unwrap();
    let _held = two.run.block_on(node.hold_file_driver());
    let key = two.send("a.txt");
    assert_eq!(two.play(&key)(0, 5).unwrap(), b"hello");
}

#[test]
fn it_plays_at_once_after_choosing_it_again() {
    let mut two = Two::start();
    let path = two.path("a.txt");
    fs::write(&path, b"hello").unwrap();
    let key = two.send("a.txt");
    fs::write(&path, b"something else").unwrap();
    let node = session_node(two.a).unwrap();
    two.run.block_on(node.look_at_files()).unwrap();
    two.state(0, &key, FileStateDto::Moved);
    two.run.block_on(node.files_rest()).unwrap();
    let _held = two.run.block_on(node.hold_file_driver());
    fs::write(&path, b"hello").unwrap();
    two.choose("a.txt");
    assert_eq!(two.play(&key)(0, 5).unwrap(), b"hello");
}

#[test]
fn without_its_check_values_a_large_file_is_not_given() {
    let mut two = Two::start();
    fs::write(two.path("large.bin"), content(13)).unwrap();
    fs::write(two.path("small.txt"), "hello").unwrap();
    let [large, small] = ["large.bin", "small.txt"].map(|name| two.send(name));
    fs::remove_dir_all(two.dir.path().join("a/lalia.sqlite3-files/checks")).unwrap();
    two.want(&small);
    two.got("small.txt", &small, b"hello");
    two.want(&large);
    two.state(0, &large, FileStateDto::Moved);
    // Choosing it again makes them anew.
    two.choose("large.bin");
    two.got("large.bin", &large, &content(13));
}
