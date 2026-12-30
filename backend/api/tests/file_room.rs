//! What a device lets go of when files take too much room
//! (`doc/design/files.md` 6, "Bytes that nobody needs").
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_node::{FileRow, Save};
use tokio::runtime::Runtime;

/// Larger than what the store keeps inside its database.
const SIZE: usize = 100_000;

/// A picture of one pixel with a long end that differs with `n`.
fn picture(n: u8) -> Vec<u8> {
    let mut gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
    gif.extend(b"\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\x3b");
    gif.resize(SIZE, n);
    gif
}

/// Whether the file store of this profile has a file with these bytes.
fn on_disk(folder: &Path, hash: &str) -> bool {
    fs::read_dir(folder).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            return on_disk(&path, hash);
        }
        path.extension().is_some_and(|e| e == "data") && path.file_stem().unwrap() == hash
    })
}

struct Device<'a> {
    rt: &'a Runtime,
    session: u64,
    folder: String,
    last: u64,
}

impl Device<'_> {
    /// The states of these files, as soon as they are as expected.
    fn becomes(&mut self, expected: &[(&FileKeyDto, Option<FileStateDto>)]) {
        loop {
            let frame = self.rt.block_on(next_frame(self.session, self.last));
            let frame = frame.unwrap().unwrap();
            self.last = frame.number;
            let Some(files) = frame.files else { continue };
            let of = |key: &FileKeyDto| files.iter().find(|f| f.key == *key).map(|f| f.state);
            if expected.iter().all(|&(key, state)| of(key) == state) {
                return;
            }
        }
    }

    /// The store deletes some time after the row has gone, and tells nobody.
    fn waits_until_on_disk(&self, hash: &str, there: bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while on_disk(Path::new(&self.folder), hash) != there {
            assert!(Instant::now() < end, "{hash}: not {there}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn over_the_limit_the_oldest_goes_and_comes_back_when_asked_for() {
    use FileStateDto::{Here, Saved};
    let rt = Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let chat = founder.default_chat_id_hex;
    let request = prepare_join(sub("b"), "two".into(), None, export_join(a).unwrap()).unwrap();
    let join = admit_member_device(a, request).unwrap();
    let b = open_joined_session(sub("b"), join, true).unwrap();
    let b = b.session_id;
    assert_eq!(do_file_room(b).unwrap().limit, Some(10_000_000_000));
    connect_sessions(a, b).unwrap();
    for session in [a, b] {
        let window = WindowRequestDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 10,
            at: None,
        };
        show_windows(session, 1, vec![window], vec![]).unwrap();
    }

    // The sender may keep nothing that is not its own.
    do_set_file_limit(a, Some(0)).unwrap();
    let mut files = Vec::new();
    for n in 0..4 {
        let name = format!("{n}.bin");
        fs::write(sub(&name), picture(n)).unwrap();
        // As it is, because the end would be cut off.
        let added = choose_file(a, chat.clone(), sub(&name), true);
        files.push(added.unwrap().unwrap());
    }
    let sent = do_send_post(
        a,
        chat.clone(),
        "x".into(),
        String::new(),
        String::new(),
        None,
        looked(a, files.clone()).unwrap(),
    );
    let item = sent.unwrap().item.unwrap();
    let keys = [0, 1, 2, 3].map(|part| FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: item.clone(),
        part,
    });
    let [x, y, z, w] = [&keys[0], &keys[1], &keys[2], &keys[3]];
    let hash = |n: usize| files[n].file.hash_hex.as_str();

    let mut b = Device {
        rt: &rt,
        session: b,
        folder: sub("b"),
        last: 0,
    };
    while !wait(do_want_file(b.session, y.clone(), None)).unwrap() {
        b.last = rt
            .block_on(next_frame(b.session, b.last))
            .unwrap()
            .unwrap()
            .number;
    }
    b.becomes(&[(y, Some(Here))]);
    assert!(wait(do_want_file(b.session, x.clone(), None)).unwrap());
    b.becomes(&[(x, Some(Here)), (y, Some(Here))]);
    assert!(on_disk(Path::new(&b.folder), hash(0)));

    // `y` was asked for first, but then the person looked at it. Two fit, so
    // the third drives out `x`.
    assert!(
        wait(do_picture(b.session, files[1].file.clone(), 100))
            .unwrap()
            .is_some()
    );
    let two = u64::try_from(2 * SIZE).unwrap();
    do_set_file_limit(b.session, Some(two)).unwrap();
    assert!(wait(do_want_file(b.session, z.clone(), None)).unwrap());
    b.becomes(&[(x, None), (y, Some(Here)), (z, Some(Here))]);
    b.waits_until_on_disk(hash(0), false);

    // It comes back from its sender, and a saved file goes before others.
    let folder = Some(SaveToDto {
        folder: sub("saved"),
        is_own: true,
    });
    assert!(wait(do_want_file(b.session, z.clone(), folder)).unwrap());
    b.becomes(&[(z, Some(Saved))]);
    assert!(wait(do_want_file(b.session, x.clone(), None)).unwrap());
    b.becomes(&[(x, Some(Here)), (y, Some(Here)), (z, Some(Saved))]);
    b.waits_until_on_disk(hash(2), false);
    assert_eq!(fs::read(sub("saved/2.bin")).unwrap(), picture(2));

    // The saved one on the screen: its bytes come back, the copy stays known.
    do_set_file_limit(b.session, None).unwrap();
    assert!(wait(do_want_file(b.session, z.clone(), None)).unwrap());
    b.waits_until_on_disk(hash(2), true);
    // No frame may say so: for the person nothing has changed.
    let rows = session_node(b.session).unwrap().file_table().unwrap();
    let saved = |row: &FileRow| row.file.name == "2.bin" && matches!(row.save, Save::Done { .. });
    assert!(rows.iter().any(saved), "{rows:?}");
    // Lalia marks its own folder with the first file.
    let saved = fs::read_dir(sub("saved")).unwrap();
    let mut saved: Vec<_> = saved.map(|e| e.unwrap().file_name()).collect();
    saved.sort();
    assert_eq!(saved, [".lalia-own", "2.bin"]);

    // Three files lie on a disk for three and a half. Only one goes for the
    // fourth, however many runs follow.
    let node = session_node(b.session).unwrap();
    rt.block_on(node.stored_files()).unwrap();
    do_set_file_limit(b.session, Some(10_000_000_000)).unwrap();
    rt.block_on(node.set_disk_size(u64::try_from(3 * SIZE + SIZE / 2).unwrap()))
        .unwrap();
    assert!(wait(do_want_file(b.session, w.clone(), None)).unwrap());
    b.becomes(&[(x, Some(Here)), (y, Some(Here)), (w, Some(Here))]);
    rt.block_on(node.stored_files()).unwrap();
    let left = [0, 1, 2, 3].map(|n| on_disk(Path::new(&b.folder), hash(n)));
    assert_eq!(left, [true, true, false, true]);

    // The sender has kept all of its own all the time.
    let own = u64::try_from(4 * SIZE).unwrap();
    let room = do_file_room(a).unwrap();
    assert_eq!((room.limit, room.own), (Some(0), own));
    assert_eq!(do_file_room(b.session).unwrap().own, 0);
    for n in 0..4 {
        assert!(on_disk(Path::new(&sub("a")), hash(n)), "own file {n}");
    }
    close_session(a).unwrap();
    close_session(b.session).unwrap();
}
