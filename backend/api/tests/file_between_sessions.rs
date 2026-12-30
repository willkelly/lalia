//! A file from one session to another (`doc/design/files.md`). Closing them
//! leaves nothing of the file store behind. One test, since it looks at the
//! threads and open files of its process.
#![cfg(target_os = "linux")]
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_node::Bytes;
use tokio::runtime::Runtime;

/// Only a broken build takes this long.
const LIMIT: Duration = Duration::from_secs(60);

/// The frames of one session.
struct Frames(Runtime, u64, u64);

impl Frames {
    fn of(session: u64) -> Self {
        Self(Runtime::new().unwrap(), session, 0)
    }

    fn next(&mut self) -> SessionFrameDto {
        let frame = self
            .0
            .block_on(next_frame(self.1, self.2))
            .unwrap()
            .unwrap();
        self.2 = frame.number;
        frame
    }

    /// Click on Download once the message is there, and wait for the file.
    fn save(&mut self, key: &FileKeyDto, folder: &str) -> FileDto {
        std::fs::create_dir_all(folder).unwrap();
        while !wait(do_want_file(
            self.1,
            key.clone(),
            Some(SaveToDto {
                folder: folder.to_owned(),
                is_own: false,
            }),
        ))
        .unwrap()
        {
            self.next();
        }
        self.file(|f| f.key == *key && f.state == FileStateDto::Saved)
    }

    fn file(&mut self, done: impl Fn(&FileDto) -> bool) -> FileDto {
        loop {
            let files = self.next().files;
            if let Some(found) = files.into_iter().flatten().find(&done) {
                return found;
            }
        }
    }
}

/// What this process still has of the profiles in `dir`.
fn left(dir: &Path) -> (Vec<String>, usize) {
    let open = fs::read_dir("/proc/self/fd").unwrap();
    let open = open
        .filter_map(|fd| fs::read_link(fd.unwrap().path()).ok())
        .filter(|path| path.starts_with(dir))
        .map(|path| path.display().to_string())
        .collect();
    let threads = fs::read_dir("/proc/self/task").unwrap();
    let threads = threads
        .filter_map(|task| fs::read_to_string(task.unwrap().path().join("comm")).ok())
        .filter(|name| name.starts_with("iroh-blob"))
        .count();
    (open, threads)
}

#[test]
fn a_file_goes_to_another_session_and_closing_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let chat = founder.default_chat_id_hex;
    let request = prepare_join(sub("b"), "two".into(), None, export_join(a).unwrap()).unwrap();
    let join = admit_member_device(a, request).unwrap();
    let b = open_joined_session(sub("b"), join, true)
        .unwrap()
        .session_id;
    connect_sessions(a, b).unwrap();

    // Not a multiple of the piece size, and more than one piece.
    let content: Vec<u8> = (0..300_001_u32).map(|n| n.to_le_bytes()[1]).collect();
    fs::write(dir.path().join("a list.bin"), &content).unwrap();
    let named = choose_file(a, chat.clone(), sub("a list.bin"), false)
        .unwrap()
        .unwrap();
    assert_eq!(
        (&*named.file.name, named.file.size),
        ("a list.bin", 300_001)
    );
    // A folder is no file, and nothing waits after the refusal.
    choose_file(a, chat.clone(), sub("b"), false).unwrap_err();
    let send = |files| {
        do_send_post(
            a,
            chat.clone(),
            "x".into(),
            String::new(),
            String::new(),
            None,
            files,
        )
    };
    let number = || {
        let rows = session_node(a).unwrap().file_table().unwrap();
        let mut waiting = rows.iter().filter(|row| row.bytes == Bytes::Draft);
        waiting.next().unwrap().key.part
    };
    let first_number = number();
    let files = looked(a, vec![named]).unwrap();
    let item = send(files.clone()).unwrap().item.unwrap();
    // The same action again is the same message, though its draft is gone.
    assert_eq!(send(files).unwrap().item, Some(item.clone()));

    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(b, 1, vec![window.clone()], vec![]).unwrap();
    let key = FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item,
        part: 0,
    };
    let mut frames = Frames::of(b);
    let saved = frames.save(&key, &sub("Lalia"));
    assert_eq!(saved.key, key);
    assert_eq!(saved.saved_path, Some(sub("Lalia/a list.bin")));
    assert_eq!(fs::read(saved.saved_path.unwrap()).unwrap(), content);

    // The same file again, after its first message is gone. The bytes are
    // still here, and it is known that they came through this chat.
    let first = key.item.clone();
    do_withdraw_post(a, chat.clone(), "y".into(), first, false).unwrap();
    let named = choose_file(a, chat.clone(), sub("a list.bin"), false)
        .unwrap()
        .unwrap();
    assert_ne!(number(), first_number, "it named the sent file");
    // Somebody else's app sends whatever name it likes.
    let raw = "a\u{202e} l\u{2066}ist.\u{200b}bin";
    let file = FileRefDto {
        name: raw.into(),
        ..named.file
    };
    let named = DraftFileDto { file, ..named };
    let sent = do_send_post(
        a,
        chat,
        "z".into(),
        String::new(),
        String::new(),
        None,
        looked(a, vec![named]).unwrap(),
    );
    let key = FileKeyDto {
        item: sent.unwrap().item.unwrap(),
        ..key
    };
    let saved = frames.save(&key, &sub("Lalia"));
    // One clean name wherever it is seen, and on the disk.
    let shown = "a list.bin";
    assert_eq!(saved.file.name, shown);
    let posted = Runtime::new()
        .unwrap()
        .block_on(do_file_name(b, key.clone()));
    assert_eq!(posted.unwrap().as_deref(), Some(shown));
    // Nothing that the person already has is changed.
    assert_eq!(saved.saved_path, Some(sub("Lalia/a list (2).bin")));
    let rows = session_node(b).unwrap().file_table().unwrap();
    assert_eq!(rows.len(), 1, "the first message is gone: {rows:?}");
    assert_eq!(rows[0].bytes, Bytes::Here);

    // The size limit is enforced before the core returns any bytes.
    assert_eq!(
        wait(do_posted_bytes(b, key.clone(), saved.file)).unwrap(),
        None
    );
    let mut layout =
        br#"{"arrangement":"strip","columns":[{"items":[{"part":"current-chat"}]}]}"#.to_vec();
    layout.resize(64 * 1024, b' ');
    let path = sub("example.lalia-layout");
    fs::write(&path, &layout).unwrap();
    let chat = key.chat_id_hex.clone();
    let draft = choose_file(a, chat.clone(), path, false).unwrap().unwrap();
    let file = draft.file.clone();
    let posted = do_send_post(
        a,
        chat.clone(),
        "layout".into(),
        String::new(),
        String::new(),
        None,
        looked(a, vec![draft]).unwrap(),
    )
    .unwrap();
    let post = FileKeyDto {
        item: posted.item.unwrap(),
        ..key.clone()
    };
    let read = |sid, key, file| wait(do_posted_bytes(sid, key, file)).unwrap();
    assert_eq!(read(a, post.clone(), file.clone()).as_ref(), Some(&layout));
    let saved = frames.save(&post, &sub("Lalia"));
    // Bytes in the store still belong to the post even if the user
    // edited the downloaded copy to another file of exactly that size.
    let copy = saved.saved_path.unwrap();
    fs::write(&copy, vec![0; layout.len()]).unwrap();
    assert_eq!(read(b, post.clone(), file.clone()).as_ref(), Some(&layout));
    let mut renamed = file.clone();
    renamed.name = "different.lalia-layout".into();
    assert_eq!(read(a, post.clone(), renamed), None);
    let mut other = file.clone();
    other.hash_hex = "00".repeat(32);
    assert_eq!(read(a, post.clone(), other), None);
    let mut short = file.clone();
    short.size -= 1;
    assert_eq!(read(a, post.clone(), short), None);
    assert_eq!(
        read(
            a,
            FileKeyDto {
                part: 1,
                ..post.clone()
            },
            file.clone()
        ),
        None
    );
    // Make the list the most recently requested file, then release the
    // layout from the cache. Only the exact saved bytes can now answer.
    assert!(wait(do_want_file(b, key.clone(), None)).unwrap());
    do_set_file_limit(b, Some(0)).unwrap();
    {
        let receiver = session_node(b).unwrap();
        let released = || {
            wait(receiver.files_rest()).unwrap();
            let rows = receiver.file_table().unwrap();
            let row = rows.iter().find(|r| r.file.name == file.name).unwrap();
            assert_eq!(row.bytes, Bytes::Gone);
        };
        released();
        assert_eq!(read(b, post.clone(), file.clone()), None);
        fs::write(&copy, &layout).unwrap();
        assert_eq!(read(b, post.clone(), file.clone()), Some(layout));
        released();
    }
    do_withdraw_post(a, chat, "withdraw".into(), post.item.clone(), false).unwrap();
    assert_eq!(read(a, post, file), None);

    assert_ne!(left(dir.path()).1, 0, "the stores run threads of their own");
    close_session(a).unwrap();
    close_session(b).unwrap();
    let (open, _) = left(dir.path());
    assert_eq!(open, Vec::<String>::new());
    // The library lets its idle threads go right after it has answered, and
    // has no way to wait for them.
    let begun = Instant::now();
    while left(dir.path()).1 > 0 {
        assert!(begun.elapsed() < LIMIT, "the stores keep their threads");
        std::thread::yield_now();
    }
    // Nothing holds the profile, and the file is still known.
    let b = open_local_session(sub("b"), true).unwrap().session_id;
    show_windows(b, 1, vec![window], vec![]).unwrap();
    let again = Frames::of(b).file(|f| f.key == key);
    assert_eq!(again.state, FileStateDto::Saved);
    close_session(b).unwrap();
}
