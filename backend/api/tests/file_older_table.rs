//! The database of a device comes back from an older copy, or begins anew,
//! while its file store stays (`doc/design/files.md` 6, "An older table").
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_node::Bytes;
use tokio::runtime::Runtime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Older {
    /// It knows neither the messages nor the files.
    BeforeTheMessages,
    /// It knows the message, but not that its file was fetched.
    BeforeTheDownload,
    /// The database is lost, and the device joins again with the same key.
    Anew,
}

struct Device {
    rt: Runtime,
    session: u64,
    last: u64,
}

impl Device {
    fn next(&mut self) {
        let frame = self.rt.block_on(next_frame(self.session, self.last));
        self.last = frame.unwrap().unwrap().number;
    }

    /// The bytes of this file as the table has them.
    fn bytes(&self, name: &str) -> Option<Bytes> {
        let rows = session_node(self.session).unwrap().file_table().unwrap();
        let mut rows = rows.into_iter().filter(|row| !row.key.item.is_empty());
        rows.find(|row| row.file.name == name).map(|row| row.bytes)
    }

    fn becomes(&self, name: &str, bytes: Bytes) {
        let node = session_node(self.session).unwrap();
        let mut changed = node.watch_files();
        while self.bytes(name) != Some(bytes) {
            self.rt.block_on(changed.changed()).unwrap();
        }
    }

    /// Wait until the app says this of the file.
    fn says(&mut self, key: &FileKeyDto, state: FileStateDto) {
        let end = Instant::now() + Duration::from_secs(60);
        let mut last = None;
        while last != Some(state) {
            let left = end.saturating_duration_since(Instant::now());
            let next = next_frame(self.session, self.last);
            let frame = self
                .rt
                .block_on(async { tokio::time::timeout(left, next).await });
            let frame = frame.unwrap_or_else(|_| panic!("not {state:?}, but {last:?}"));
            let frame = frame.unwrap().unwrap();
            self.last = frame.number;
            let files = frame.files.into_iter().flatten();
            let mut files = files.filter(|file| file.key == *key);
            last = files.next().map(|file| file.state).or(last);
        }
    }

    /// What the store has after it has let go of what nobody needs.
    fn stored(&self) -> Vec<String> {
        let node = session_node(self.session).unwrap();
        self.rt.block_on(node.files_ready()).unwrap();
        let stored = self.rt.block_on(node.stored_files()).unwrap();
        let stored = stored.into_iter().flatten();
        stored.map(|hash| hex::encode(hash.as_bytes())).collect()
    }

    /// Wait for the message of this file, without the file.
    fn has_message(&mut self, key: &FileKeyDto) {
        let node = session_node(self.session).unwrap();
        self.rt.block_on(node.set_free_room(Some(-1))).unwrap();
        while !wait(do_want_file(self.session, key.clone(), None)).unwrap() {
            self.next();
        }
        do_cancel_file(self.session, key.clone()).unwrap();
        self.rt.block_on(node.set_free_room(None)).unwrap();
    }

    fn shows(&self, chats: &[&String]) {
        let window = |chat: &&String| WindowRequestDto {
            chat_id_hex: (*chat).clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 10,
            at: None,
        };
        show_windows(self.session, 1, chats.iter().map(window).collect(), vec![]).unwrap();
    }

    fn opened(session: u64) -> Self {
        Self {
            rt: Runtime::new().unwrap(),
            session,
            last: 0,
        }
    }
}

fn database(profile: &Path) -> Vec<PathBuf> {
    let files = ["", "-wal", "-shm", "-journal"].map(|end| format!("lalia.sqlite3{end}"));
    let files = files.into_iter().map(|name| profile.join(name));
    files.filter(|path| path.exists()).collect()
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for path in database(from) {
        fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
    }
}

#[test]
fn an_older_table_deletes_no_file_that_a_message_can_still_name() {
    for older in [
        Older::BeforeTheMessages,
        Older::BeforeTheDownload,
        Older::Anew,
    ] {
        for limit in [None, Some(0)] {
            history(older, limit);
        }
    }
}

fn history(older: Older, limit: Option<u64>) {
    let case = format!("{older:?}, limit {limit:?}");
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let (profile, saved) = (dir.path().join("b"), dir.path().join("copy"));
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let mut a = Device::opened(founder.session_id);
    let chat = founder.default_chat_id_hex;
    // As after a new sign-in, which a device without its table needs.
    let join = |a: u64, name: &str| {
        let link = export_join(a).unwrap();
        let request = prepare_join(sub(name), name.into(), None, link).unwrap();
        let join = admit_member_device(a, request).unwrap();
        let now = UNIX_EPOCH.elapsed().unwrap().as_millis();
        let now = Some(u64::try_from(now).unwrap());
        let opened = open_signed_in_session(sub(name), join, now, true).unwrap();
        (Device::opened(opened.session_id), opened.member_id_hex)
    };
    let reopen = |b: Device, change: &dyn Fn()| {
        close_session(b.session).unwrap();
        change();
        Device::opened(open_local_session(sub("b"), true).unwrap().session_id)
    };
    let (mut b, _) = join(a.session, "b");
    let (mut c, third) = join(a.session, "c");
    a.shows(&[&chat]);
    if older == Older::BeforeTheMessages {
        b = reopen(b, &|| copy(&profile, &saved));
    }
    connect_sessions(a.session, b.session).unwrap();
    b.shows(&[&chat]);

    let choose = |device: &Device, chat: &str, name: &str| {
        // Some are larger than what the store keeps inside its database.
        let size = if name == "own.bin" { 100_000 } else { 1_000 };
        fs::write(sub(name), name.repeat(size)).unwrap();
        let added = choose_file(device.session, chat.to_owned(), sub(name), false);
        added.unwrap().unwrap()
    };
    let send = |device: &Device, chat: &str, name: &str| {
        let file = choose(device, chat, name);
        let hash = file.file.hash_hex.clone();
        let files = looked(device.session, vec![file]).unwrap();
        let sent = do_send_post(
            device.session,
            chat.to_owned(),
            name.into(),
            String::new(),
            String::new(),
            None,
            files,
        );
        let key = FileKeyDto {
            chat_id_hex: chat.to_owned(),
            feature: FeatureDto::Chat,
            item: sent.unwrap().item.unwrap(),
            part: 0,
        };
        (key, hash)
    };
    let (of_theirs, theirs) = send(&a, &chat, "theirs.bin");
    b.has_message(&of_theirs);
    if older == Older::BeforeTheDownload {
        b = reopen(b, &|| copy(&profile, &saved));
        connect_sessions(a.session, b.session).unwrap();
        b.shows(&[&chat]);
    }
    assert!(wait(do_want_file(b.session, of_theirs, None)).unwrap());
    b.becomes("theirs.bin", Bytes::Here);
    let (of_own, own) = send(&b, &chat, "own.bin");
    a.has_message(&of_own);
    // The first device never learns of this chat.
    let private = do_create_dm(b.session, vec![third]).unwrap().dm_id_hex;
    connect_sessions(b.session, c.session).unwrap();
    let (of_secret, secret) = send(&b, &private, "secret.bin");
    c.shows(&[&chat, &private]);
    c.has_message(&of_secret);
    // Nothing ever names this one.
    let nobodys = choose(&b, &chat, "nobodys.bin").file.hash_hex;

    let remove = || {
        for path in database(&profile) {
            fs::remove_file(path).unwrap();
        }
    };
    let mut b = if older == Older::Anew {
        close_session(b.session).unwrap();
        remove();
        join(a.session, "b").0
    } else {
        reopen(b, &|| {
            remove();
            copy(&saved, &profile);
        })
    };
    do_set_file_limit(b.session, limit).unwrap();
    let stored = b.stored();
    for hash in [&theirs, &own, &secret, &nobodys] {
        assert!(stored.contains(hash), "{case}: alone it deleted {hash}");
    }

    connect_sessions(a.session, b.session).unwrap();
    b.becomes("own.bin", Bytes::Here);
    if limit.is_none() {
        // It is not offered: this device does not know any more who gave it.
        b.becomes("theirs.bin", Bytes::Local);
    }
    // "General" is complete, but the third member could know other chats.
    for _ in 0..5 {
        let stored = b.stored();
        for hash in [&secret, &nobodys] {
            assert!(stored.contains(hash), "{case}: without c it deleted {hash}");
        }
    }

    connect_sessions(b.session, c.session).unwrap();
    b.becomes("secret.bin", Bytes::Here);
    // Everything catches up, so the one without a message goes at last.
    let end = Instant::now() + Duration::from_secs(60);
    while b.stored().contains(&nobodys) {
        assert!(Instant::now() < end, "{case}: it stays for ever");
    }
    let stored = b.stored();
    for hash in [&own, &secret] {
        assert!(stored.contains(hash), "{case}: the own file {hash} is gone");
    }
    assert_eq!(stored.contains(&theirs), limit.is_none(), "{case}");
    if older == Older::Anew && limit.is_none() {
        // Now the file store is lost too, and exactly the reserve is free. What
        // comes back needs room like any other file.
        close_session(b.session).unwrap();
        remove();
        fs::remove_dir_all(profile.join("lalia.sqlite3-files")).unwrap();
        b = join(a.session, "b").0;
        let node = session_node(b.session).unwrap();
        b.rt.block_on(node.set_free_room(Some(0))).unwrap();
        b.shows(&[&chat]);
        connect_sessions(a.session, b.session).unwrap();
        b.says(&of_own, FileStateDto::NoRoom);
        assert_eq!(b.bytes("own.bin"), Some(Bytes::Wanted));
        b.rt.block_on(node.set_free_room(None)).unwrap();
    }
    for device in [a, b, c] {
        close_session(device.session).unwrap();
    }
}
