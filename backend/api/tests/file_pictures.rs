//! A picture from one session to another (`doc/design/files.md` 7).
use std::fs;
use std::io::{Seek, SeekFrom, Write};

use hegel::TestCase;
use hegel::generators as gs;
use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_pictures::MAX_BYTES;
use tokio::runtime::Runtime;

const SECRET: &[u8] = b"Comment\x0051.4778N 0.0015W";

/// Three pixels in a row: red, green, blue.
fn pixels() -> Vec<u8> {
    let mut bmp = b"BM".to_vec();
    bmp.extend([66, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
    bmp.extend([3, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0]);
    bmp.extend([0; 24]);
    bmp.extend([0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0]);
    bmp
}

/// Another picture: four times the first pixel.
fn wide() -> Vec<u8> {
    let mut bmp = pixels();
    bmp[18] = 4;
    bmp.truncate(54);
    bmp.extend([0, 0, 255].repeat(4));
    bmp
}

/// Text behind the header of a PNG, as a camera writes it.
fn with_text(png: &[u8]) -> Vec<u8> {
    let len = u32::try_from(SECRET.len()).unwrap().to_be_bytes();
    let text = [&len, b"tEXt".as_slice(), SECRET, &[0; 4]].concat();
    [&png[..33], &text, &png[33..]].concat()
}

/// The files of the next frame that says something of them.
fn files(rt: &Runtime, session: u64, last: &mut u64) -> Vec<FileDto> {
    loop {
        let frame = rt.block_on(next_frame(session, *last)).unwrap().unwrap();
        *last = frame.number;
        if let Some(files) = frame.files {
            return files;
        }
    }
}

#[test]
fn a_failed_inventory_keeps_the_picture_and_text_until_send() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap().to_owned();
    let opened = create_profile(path.clone(), "one".into(), true).unwrap();
    let chat = opened.default_chat_id_hex;
    let a = opened.session_id;
    let picture = choose_picture(a, chat.clone(), "Paste.bmp".into(), pixels()).unwrap();
    let draft = DraftDto {
        chat_id_hex: chat.clone(),
        item_hex: String::new(),
        action_id: "paste".into(),
        text: "Three colours".into(),
        base_fp_hex: String::new(),
        files: vec![picture.file.clone()],
    };
    do_save_drafts(a, chat.clone(), vec![draft.clone()]).unwrap();
    close_session(a).unwrap();

    // The first inventory removes a line for bytes no longer in the store.
    let db = rusqlite::Connection::open(dir.path().join("lalia.sqlite3")).unwrap();
    db.execute_batch(
        "INSERT INTO pending_strays(hash,size) VALUES(zeroblob(32),1);
         CREATE TRIGGER refuse BEFORE DELETE ON pending_strays
         BEGIN SELECT RAISE(ABORT,'inventory failed'); END;",
    )
    .unwrap();
    let a = open_local_session(path, true).unwrap().session_id;
    let mut last = 0;
    let problem = loop {
        let frame = wait(next_frame(a, last)).unwrap().unwrap();
        last = frame.number;
        if let Some(error) = frame.channels.last_error {
            break error;
        }
    };
    assert!(problem.contains("Files stalled: "), "{problem}");
    assert!(problem.contains("inventory failed"), "{problem}");
    let send = || {
        do_send_post(
            a,
            chat.clone(),
            draft.action_id.clone(),
            draft.text.clone(),
            draft.text.clone(),
            None,
            looked(a, vec![picture.clone()]).unwrap(),
        )
    };
    let error = send().unwrap_err();
    assert!(error.to_string().contains("inventory failed"), "{error}");
    let drafts = do_load_drafts(a).unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].action_id, draft.action_id);
    assert_eq!(drafts[0].text, draft.text);
    let node = session_node(a).unwrap();
    wait(node.files_loaded()).unwrap();
    let rows = read_files(a, &chat).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, FileStateDto::Draft);
    assert_eq!(rows[0].key.part, picture.number);
    assert_eq!(rows[0].file, picture.file);

    db.execute_batch("DROP TRIGGER refuse").unwrap();
    do_set_file_limit(a, Some(10_000_000)).unwrap();
    let sent = send().unwrap();
    assert!(sent.entry.is_some(), "{sent:?}");
    assert!(do_load_drafts(a).unwrap().is_empty());
    wait(node.files_loaded()).unwrap();
    let rows = read_files(a, &chat).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key.item, sent.item.unwrap());
    assert_eq!(rows[0].file, picture.file);
    assert_eq!(rows[0].state, FileStateDto::Here);
    let recovered = wait(next_frame(a, last)).unwrap().unwrap();
    assert_eq!(recovered.channels.last_error, None);
    close_session(a).unwrap();
}

#[test]
fn a_picture_arrives_with_its_shape_and_without_its_place() {
    let rt = Runtime::new().unwrap();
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
    let add = |name: &str, original| choose_file(a, chat.clone(), sub(name), original);

    let png = lalia_pictures::pasted(pixels());
    let photo = with_text(&png);
    fs::write(sub("photo.png"), &photo).unwrap();
    fs::write(sub("half.png"), &photo[..photo.len() - 5]).unwrap();
    fs::write(sub("film.mov"), b"\0\0\0\x14ftypqt  \0\0\0\0").unwrap();
    // The place cannot be removed: nothing waits until the person decides.
    assert_eq!(add("half.png", false).unwrap(), None);
    let half = add("half.png", true).unwrap().unwrap();
    let film = add("film.mov", false).unwrap().unwrap();
    assert_eq!((film.file.width, film.file.height), (None, None));
    let photo = add("photo.png", false).unwrap().unwrap();
    assert_eq!((photo.file.width, photo.file.height), (Some(3), Some(1)));
    let paste = choose_picture(a, chat.clone(), "Paste.bmp".into(), pixels()).unwrap();
    assert_eq!(paste.file.name, "Paste.png");
    // Without its text it is the same file as the pasted one.
    assert_eq!(photo.file.hash_hex, paste.file.hash_hex);
    // Bytes of any other kind are an ordinary file.
    let bill = b"%PDF-1.7\n\x01\xff".to_vec();
    let bill = choose_picture(a, chat.clone(), "bill.pdf".into(), bill).unwrap();
    assert_eq!(
        (bill.file.name.as_str(), bill.file.width),
        ("bill.pdf", None)
    );

    let mut last = 0;
    let waiting = loop {
        let files = files(&rt, a, &mut last);
        if files.len() == 5 {
            break files;
        }
    };
    let said: Vec<_> = waiting.iter().map(|f| (f.key.part, f.place_data)).collect();
    let expected = [
        (half.number, Some(PlaceDataDto::Kept)),
        (film.number, Some(PlaceDataDto::Unknown)),
        (photo.number, Some(PlaceDataDto::Removed)),
        (paste.number, None),
        (bill.number, None),
    ];
    assert_eq!(said, expected);
    for draft in [&half, &film, &photo, &paste, &bill] {
        assert_eq!(draft.may_have_place, draft.number == film.number);
    }

    let named = looked(a, vec![photo.clone(), film]).unwrap();
    let sent = do_send_post(
        a,
        chat.clone(),
        "x".into(),
        String::new(),
        String::new(),
        None,
        named,
    );
    let item = sent.unwrap().item.unwrap();
    // Another device draws the box from the message alone, and has no pixels
    // before it has asked for them.
    let key = |part| FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: item.clone(),
        part,
    };
    assert!(
        wait(do_picture(b, photo.file.clone(), 100))
            .unwrap()
            .is_none()
    );
    let mut last = 0;
    for part in [0, 1] {
        while !wait(do_want_file(b, key(part), None)).unwrap() {
            last = rt.block_on(next_frame(b, last)).unwrap().unwrap().number;
        }
    }
    let here = loop {
        let files = files(&rt, b, &mut last);
        if files.len() == 2 && files.iter().all(|f| f.state == FileStateDto::Here) {
            break files;
        }
    };
    let part = |n| here.iter().find(|f| f.key.part == n).unwrap().file.clone();
    assert_eq!(part(0), photo.file);
    let shown = wait(do_picture(b, part(0), 100)).unwrap().unwrap();
    assert!(shown.motion.is_none());
    assert_eq!((shown.width, shown.height), (3, 1));
    let colours = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255];
    assert_eq!(shown.rgba, colours);
    let small = wait(do_picture(b, part(0), 1)).unwrap().unwrap();
    assert_eq!((small.width, small.height, small.rgba.len()), (1, 1, 4));
    assert!(
        wait(do_picture(b, part(1), 100)).unwrap().is_none(),
        "a film"
    );
    // Asked for, but nobody can give it: there are no pixels, and no error.
    let paste = choose_picture(a, chat.clone(), "Paste.bmp".into(), wide()).unwrap();
    let sent = do_send_post(
        a,
        chat.clone(),
        "z".into(),
        String::new(),
        String::new(),
        None,
        looked(a, vec![paste.clone()]).unwrap(),
    );
    let key = FileKeyDto {
        item: sent.unwrap().item.unwrap(),
        ..key(0)
    };
    loop {
        let frame = rt.block_on(next_frame(b, last)).unwrap().unwrap();
        last = frame.number;
        let mut rows = frame
            .windows
            .iter()
            .filter_map(|w| w.rows.as_ref())
            .flatten();
        if rows.any(|row| row.id == key.item) {
            break;
        }
    }
    close_session(a).unwrap();
    assert!(wait(do_want_file(b, key, None)).unwrap());
    assert!(wait(do_picture(b, paste.file, 100)).unwrap().is_none());
    close_session(b).unwrap();
}

/// Its bytes stay in the store, but the row says that nothing may use them.
#[test]
fn a_picture_of_a_chat_that_was_left_stays_closed() {
    let rt = Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let [b, c] = ["b", "c"].map(|name| {
        let request = prepare_join(sub(name), name.into(), None, export_join(a).unwrap()).unwrap();
        let join = admit_member_device(a, request).unwrap();
        let session = open_joined_session(sub(name), join, true).unwrap();
        connect_sessions(a, session.session_id).unwrap();
        session
    });
    let members = [&b, &c].map(|s| s.member_id_hex.clone());
    let b = b.session_id;
    let chat = do_create_dm(a, members.to_vec()).unwrap().dm_id_hex;
    let picture = choose_picture(a, chat.clone(), "x.bmp".into(), pixels()).unwrap();
    // Nobody has sent it yet, and the message field shows it.
    let file = picture.file.clone();
    assert!(wait(do_picture(a, file.clone(), 100)).unwrap().is_some());
    let sent = do_send_post(
        a,
        chat.clone(),
        "x".into(),
        String::new(),
        String::new(),
        None,
        looked(a, vec![picture]).unwrap(),
    );
    let key = FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: sent.unwrap().item.unwrap(),
        part: 0,
    };
    let known = |frame: &SessionFrameDto| frame.channels.channels.iter().any(|c| c.id_hex == chat);
    let mut last = 0;
    loop {
        let frame = rt.block_on(next_frame(b, last)).unwrap().unwrap();
        last = frame.number;
        if known(&frame) {
            break;
        }
    }
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(b, 1, vec![window], vec![]).unwrap();
    while !wait(do_want_file(b, key.clone(), None)).unwrap() {
        last = rt.block_on(next_frame(b, last)).unwrap().unwrap().number;
    }
    let state = |last: &mut u64| files(&rt, b, last).first().map(|f| f.state);
    while state(&mut last) != Some(FileStateDto::Here) {}
    assert!(wait(do_picture(b, file.clone(), 100)).unwrap().is_some());

    do_leave_dm(b, chat.clone()).unwrap();
    // Nothing is waited for: the right is gone with the answer.
    let error = wait(do_picture(b, file.clone(), 100)).unwrap_err();
    assert!(format!("{error:?}").contains("no longer read"), "{error:?}");
    // It is not saved either.
    fs::create_dir(sub("saved")).unwrap();
    assert!(
        !wait(do_want_file(
            b,
            key,
            Some(SaveToDto {
                folder: sub("saved"),
                is_own: false
            })
        ))
        .unwrap_or(false)
    );
    let node = session_node(b).unwrap();
    rt.block_on(node.files_loaded()).unwrap();
    assert_eq!(fs::read_dir(sub("saved")).unwrap().count(), 0);
    // The same picture in another chat opens it again.
    let own = choose_picture(b, founder.default_chat_id_hex, "x.bmp".into(), pixels());
    assert_eq!(own.unwrap().file.hash_hex, file.hash_hex);
    assert!(wait(do_picture(b, file, 100)).unwrap().is_some());
    for session in [a, b, c.session_id] {
        close_session(session).unwrap();
    }
}

/// A picture of exactly `len` bytes that has nothing to remove.
fn picture_of(kind: usize, len: usize) -> Vec<u8> {
    let mut picture;
    if kind == 0 {
        // A scan of zeros, up to the end.
        picture = b"\xff\xd8\xff\xda\0\x02".to_vec();
        picture.resize(len - 2, 0);
        picture.extend(b"\xff\xd9");
    } else {
        // One frame of many blocks. The end of the file is left out.
        picture = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
        picture.extend(b"\x2c\0\0\0\0\x01\0\x01\0\0\x02");
        while picture.len() + 1 < len {
            let block = (len - 2 - picture.len()).min(255);
            // One byte alone cannot be a block.
            let block = if len - 2 - picture.len() == 256 {
                254
            } else {
                block
            };
            picture.push(u8::try_from(block).unwrap());
            picture.resize(picture.len() + block, 7);
        }
        picture.push(0);
    }
    assert_eq!(picture.len(), len);
    picture
}

/// What is judged by its start only, and read again for the copy.
#[test]
fn a_large_file_is_sent_as_it_was_judged_or_not_at_all() {
    let rt = Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("a").to_str().unwrap().to_owned();
    let founder = create_profile(folder, "one".into(), true).unwrap();
    let (a, chat) = (founder.session_id, founder.default_chat_id_hex);
    // A frame lists the files of the chats that are shown.
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(a, 1, vec![window], vec![]).unwrap();
    let node = session_node(a).unwrap();
    let below = |tc: &TestCase, n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let max = usize::try_from(MAX_BYTES).unwrap();
    let (mut last, mut seen) = (0, [0; 4]);
    hegel::Hegel::new(|tc| {
        let kind = below(&tc, 5);
        let ending = ["jpg", "gif", "txt", "bin", "mts"][kind];
        // Around the part that is read. A picture can end before the file.
        let end = max - 1 + below(&tc, 4);
        let behind = below(&tc, 3);
        let len = end + behind;
        let mut bytes = match kind {
            0 | 1 => picture_of(kind, end),
            2 => vec![b'a'; end],
            _ => vec![0xfe; end],
        };
        // What stands there is no part of a GIF, so it needs its end.
        bytes.resize(len, if kind == 1 { 0x3b } else { b'b' });
        let path = dir.path().join(format!("x.{ending}"));
        fs::write(&path, &bytes).unwrap();
        // While it is copied: nothing, another start, another end, cut off.
        let change = below(&tc, 4);
        let changed = path.clone();
        node.before_next_copy(move || {
            let mut file = fs::OpenOptions::new().write(true).open(changed).unwrap();
            let at = match change {
                0 => return,
                1 => 40,
                2 => len - 1,
                _ => return file.set_len(50).unwrap(),
            };
            file.seek(SeekFrom::Start(at.try_into().unwrap())).unwrap();
            file.write_all(b"c").unwrap();
        });
        let added = choose_file(a, chat.clone(), path.to_str().unwrap().into(), false);
        let large = len > max;
        if kind < 2 && large {
            assert_eq!(added.unwrap(), None, "a part of a picture is no picture");
            seen[0] += 1;
            return;
        }
        // The first byte behind the judged start is read too.
        let judged = change == 0 || change == 2 && len > max + 1;
        if large && !judged {
            let error = format!("{:?}", added.unwrap_err());
            assert!(error.contains("has changed"), "{error}");
            seen[1] += 1;
            return;
        }
        let added = added.unwrap().unwrap();
        let waits = loop {
            let files = files(&rt, a, &mut last);
            if let Some(file) = files.into_iter().find(|f| f.key.part == added.number) {
                break file;
            }
        };
        let expected = match kind {
            // One 0x3b is the end of the GIF.
            0 | 1 if behind > kind => Some(PlaceDataDto::Removed),
            4 => Some(PlaceDataDto::Unknown),
            _ => None,
        };
        assert_eq!(waits.place_data, expected, "{ending} of {len}, {behind}");
        assert_eq!(
            added.may_have_place,
            expected == Some(PlaceDataDto::Unknown)
        );
        if large {
            bytes[len - 1] = if change == 2 { b'c' } else { bytes[len - 1] };
            seen[2] += 1;
        } else {
            seen[3] += 1;
        }
        if expected != Some(PlaceDataDto::Removed) {
            let hash = iroh_blobs::Hash::new(&bytes).to_string();
            assert_eq!(added.file.hash_hex, hash);
        }
        do_remove_draft_file(a, added.number).unwrap();
    })
    .settings(hegel::Settings::new().test_cases(60))
    .run();
    assert!(seen.iter().all(|&n| n > 0), "{seen:?}");
    close_session(a).unwrap();
}
