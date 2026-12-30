//! A cleaned picture and its original change places in the message field
//! (`doc/design/files.md` 7): whole histories with real files, against a model
//! that knows only what the tables say.
use std::fs;
use std::path::{Path, PathBuf};

use hegel::TestCase;
use hegel::generators as gs;
use image::ImageFormat;
use lalia_api::api::files::*;
use lalia_api::api::*;
use tokio::runtime::Runtime;

#[path = "../../pictures/tests/camera/mod.rs"]
mod camera;

use camera::{below, holds, painted, tagged};

/// Closed also when a case fails, because the next one runs in this process.
struct Open(u64);

impl Drop for Open {
    fn drop(&mut self) {
        let closed = close_session(self.0);
        assert!(closed.is_ok() || std::thread::panicking());
    }
}

/// The files in `dir` that this process has open.
fn left(dir: &Path) -> Vec<PathBuf> {
    let open = fs::read_dir("/proc/self/fd").unwrap();
    let open = open.filter_map(|fd| fs::read_link(fd.unwrap().path()).ok());
    open.filter(|path| path.starts_with(dir)).collect()
}

/// The same three pixels, each time with another place in a text of the file.
fn photo(place: u8) -> Vec<u8> {
    let mut bmp = b"BM".to_vec();
    bmp.extend([66, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
    bmp.extend([3, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0]);
    bmp.extend([0; 24]);
    bmp.extend([0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0]);
    let png = lalia_pictures::pasted(bmp);
    let text = [b"Comment\x0051.4778N ".as_slice(), &[b'A' + place]].concat();
    let len = u32::try_from(text.len()).unwrap().to_be_bytes();
    [&png[..33], &len, b"tEXt", &text, &[0; 4], &png[33..]].concat()
}

fn hash(bytes: &[u8]) -> String {
    iroh_blobs::Hash::new(bytes).to_hex().to_string()
}

/// A picture that waits in the field.
#[derive(Clone, Debug)]
struct Waits {
    number: u32,
    /// Which photo was chosen, and in which file it lay.
    place: u8,
    file: usize,
    original: bool,
    known: bool,
}

impl Waits {
    fn hash(&self) -> String {
        let photo = photo(self.place);
        if self.original {
            return hash(&photo);
        }
        let lalia_pictures::Place::Removed(clean) = lalia_pictures::without_place(&photo) else {
            panic!("the photo has a place");
        };
        hash(&clean)
    }
}

/// The files that wait in the field, once the session has heard of all.
fn waiting(rt: &Runtime, session: u64, chat: &str) -> Vec<FileDto> {
    let node = session_node(session).unwrap();
    rt.block_on(node.files_loaded()).unwrap();
    let files = read_files(session, chat).unwrap();
    files
        .into_iter()
        .filter(|f| f.key.item.is_empty())
        .collect()
}

fn waiting_file(row: FileDto) -> DraftFileDto {
    DraftFileDto {
        number: row.key.part,
        file: row.file,
        may_have_place: row.place_data == Some(PlaceDataDto::Unknown),
    }
}

#[hegel::test(test_cases = 60)]
fn a_picture_and_its_original_change_places(tc: TestCase) {
    let rt = Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = |name: String| dir.path().join(name).to_str().unwrap().to_owned();
    let profile = path("profile".into());
    let opened = create_profile(profile.clone(), "one".into(), true).unwrap();
    let chat = opened.default_chat_id_hex;
    let mut open = Open(opened.session_id);
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 1,
        at: None,
    };
    show_windows(open.0, 1, vec![window.clone()], vec![]).unwrap();
    // What lies at each path now. A folder is no file that can be read.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Disk {
        Photo(u8),
        Folder,
        Nothing,
    }
    let reason = |disk| match disk {
        Disk::Photo(_) => "This file has changed.",
        Disk::Folder => "This file cannot be read.",
        Disk::Nothing => "This file is no longer there.",
    };
    let mut disk = [Disk::Nothing; 3];
    let mut waits: Vec<Waits> = Vec::new();
    let mut posts = 0;
    let mut notes = Vec::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(3).max_value(14)) {
        let deed = below(&tc, if waits.is_empty() { 2 } else { 12 });
        let note = format!("{deed} {disk:?} {waits:?}");
        tc.note(&note);
        // An intermittent failure may never reach the replay that prints notes.
        notes.push(note);
        let a = open.0;
        match deed {
            0 | 1 => {
                let (file, place) = (below(&tc, 3), u8::try_from(below(&tc, 3)).unwrap());
                let path = path(format!("{file}.png"));
                if Path::new(&path).is_dir() {
                    fs::remove_dir(&path).unwrap();
                }
                fs::write(&path, photo(place)).unwrap();
                disk[file] = Disk::Photo(place);
                let added = choose_file(a, chat.clone(), path, false);
                let number = added.unwrap().unwrap().number;
                assert!(waits.iter().all(|w| w.number < number));
                waits.push(Waits {
                    number,
                    place,
                    file,
                    original: false,
                    known: true,
                });
            }
            2..=6 => {
                let at = below(&tc, waits.len());
                let original = tc.draw(gs::booleans());
                let w = &mut waits[at];
                let done = wait(do_use_original(a, w.number, original));
                if !w.known || w.original == original {
                    done.unwrap();
                } else if !original || disk[w.file] == Disk::Photo(w.place) {
                    done.unwrap();
                    w.original = original;
                } else {
                    // The content decides, and then the original is forgotten.
                    let error = format!("{:?}", done.unwrap_err());
                    assert!(error.contains(reason(disk[w.file])), "{error}");
                    assert!(!error.contains(".png"), "the path is not said: {error}");
                    w.known = false;
                }
            }
            7 | 8 => {
                let file = below(&tc, 3);
                let path = path(format!("{file}.png"));
                if Path::new(&path).is_dir() {
                    fs::remove_dir(&path).unwrap();
                } else if Path::new(&path).exists() {
                    fs::remove_file(&path).unwrap();
                }
                disk[file] = match below(&tc, 4) {
                    0 => Disk::Nothing,
                    1 => {
                        fs::create_dir(&path).unwrap();
                        Disk::Folder
                    }
                    place => {
                        let place = u8::try_from(place - 1).unwrap();
                        fs::write(&path, photo(place)).unwrap();
                        Disk::Photo(place)
                    }
                };
            }
            9 => {
                // Two wishes at once, and perhaps the file is removed.
                let at = below(&tc, waits.len());
                let w = &mut waits[at];
                let (first, last) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
                let leaves = tc.draw(gs::booleans());
                let node = session_node(a).unwrap();
                let readable = disk[w.file] == Disk::Photo(w.place);
                let number = w.number;
                let answers = rt.block_on(async {
                    let removed = async {
                        if leaves {
                            node.remove_draft_file(number).await.unwrap();
                        }
                    };
                    let (one, (), two) = tokio::join!(
                        node.use_original(number, first),
                        removed,
                        node.use_original(number, last),
                    );
                    [one, two]
                });
                notes.push(format!(
                    "draft {number}: {first} then {last}, leaves={leaves}: {answers:?}"
                ));
                for (original, answer) in [first, last].into_iter().zip(answers) {
                    if w.known && !w.original && original && !readable {
                        // Removal can win before the read starts.
                        if let Err(error) = answer {
                            let said = reason(disk[w.file]);
                            assert!(error.to_string().starts_with(said), "{notes:#?}");
                        } else {
                            assert!(leaves, "{notes:#?}");
                        }
                        w.known = false;
                    } else {
                        assert!(answer.is_ok(), "{notes:#?}");
                        if w.known {
                            w.original = original;
                        }
                    }
                }
                if leaves {
                    waits.remove(at);
                    // A late wish touches no other file.
                    wait(do_use_original(a, number, true)).unwrap();
                }
            }
            10 => {
                let w = waits.remove(below(&tc, waits.len()));
                do_remove_draft_file(a, w.number).unwrap();
            }
            _ if tc.draw(gs::booleans()) => {
                posts += 1;
                let files = waiting(&rt, a, &chat).into_iter();
                let named = files.map(waiting_file).collect();
                let id = format!("post {posts}");
                let named = looked(a, named).unwrap();
                let sent = do_send_post(
                    a,
                    chat.clone(),
                    id,
                    String::new(),
                    String::new(),
                    None,
                    named,
                );
                sent.unwrap();
                let shown = read_window(a, &window).unwrap().rows.unwrap();
                let post = shown[0].body.chat.as_ref().unwrap();
                let sent: Vec<_> = post.files.iter().map(|f| f.hash_hex.clone()).collect();
                assert_eq!(sent, waits.iter().map(Waits::hash).collect::<Vec<_>>());
                for w in waits.drain(..) {
                    wait(do_use_original(a, w.number, true)).unwrap();
                }
            }
            _ => {
                close_session(a).unwrap();
                assert_eq!(left(dir.path()), Vec::<PathBuf>::new());
                open = Open(
                    open_local_session(profile.clone(), true)
                        .unwrap()
                        .session_id,
                );
                show_windows(open.0, 1, vec![window.clone()], vec![]).unwrap();
                for w in &mut waits {
                    w.known = false;
                }
            }
        }
        let seen: Vec<_> = waiting(&rt, open.0, &chat)
            .into_iter()
            .map(|f| (f.key.part, f.file.hash_hex, f.place_data, f.original_known))
            .collect();
        let expected: Vec<_> = waits
            .iter()
            .map(|w| {
                let place = if w.original {
                    PlaceDataDto::Kept
                } else {
                    PlaceDataDto::Removed
                };
                (w.number, w.hash(), Some(place), w.known)
            })
            .collect();
        assert_eq!(seen, expected, "{notes:#?}");
    }
    drop(open);
    assert_eq!(left(dir.path()), Vec::<PathBuf>::new());
}

/// Whatever the kind of the picture, its name and the way in which it came:
/// the file that a message gives away has no place, unless the person asked
/// for the original.
#[hegel::test(test_cases = 100)]
fn the_place_goes_along_only_if_somebody_says_so(tc: TestCase) {
    let rt = Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let opened = create_profile(path("profile"), "one".into(), true).unwrap();
    let (open, chat) = (Open(opened.session_id), opened.default_chat_id_hex);
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 1,
        at: None,
    };
    show_windows(open.0, 1, vec![window], vec![]).unwrap();
    let mut photos = Vec::new();
    for number in 0..=below(&tc, 3) {
        let kind = [
            ImageFormat::Jpeg,
            ImageFormat::Png,
            ImageFormat::WebP,
            ImageFormat::Gif,
        ][below(&tc, 4)];
        let (paint, plain) = painted(&tc, kind);
        let turn = [None, Some(1), Some(6)][below(&tc, 3)];
        let photo = tagged(&tc, kind, &plain, paint.dimensions(), turn);
        // The bytes say what it is, never the name.
        let name = format!("{number}{}", [".jpg", ".txt", ""][below(&tc, 3)]);
        let added = if tc.draw(gs::booleans()) {
            fs::write(path(&name), &photo).unwrap();
            choose_file(open.0, chat.clone(), path(&name), false)
                .unwrap()
                .unwrap()
        } else {
            choose_picture(open.0, chat.clone(), name.clone(), photo.clone()).unwrap()
        };
        assert!(!added.may_have_place, "a cleaned picture has a warning");
        let original = tc.draw(gs::booleans());
        wait(do_use_original(open.0, added.number, original)).unwrap();
        tc.note(&format!("{name} {kind:?} {turn:?} original: {original}"));
        photos.push((photo, original));
    }
    let waits = waiting(&rt, open.0, &chat);
    assert_eq!(waits.len(), photos.len());
    let named = waits.iter().cloned().map(waiting_file).collect();
    let named = looked(open.0, named).unwrap();
    let sent = do_send_post(
        open.0,
        chat.clone(),
        "x".into(),
        String::new(),
        String::new(),
        None,
        named,
    );
    let item = sent.unwrap().item.unwrap();
    std::fs::create_dir(path("saved")).unwrap();
    for (part, ((photo, original), said)) in photos.iter().zip(&waits).enumerate() {
        let key = FileKeyDto {
            chat_id_hex: chat.clone(),
            feature: FeatureDto::Chat,
            item: item.clone(),
            part: u32::try_from(part).unwrap(),
        };
        assert!(
            wait(do_want_file(
                open.0,
                key.clone(),
                Some(SaveToDto {
                    folder: path("saved"),
                    is_own: false
                })
            ))
            .unwrap()
        );
        let mut last = 0;
        let saved = loop {
            let frame = rt.block_on(next_frame(open.0, last)).unwrap().unwrap();
            last = frame.number;
            let mut files = frame.files.into_iter().flatten();
            if let Some(path) = files.find(|f| f.key == key).and_then(|f| f.saved_path) {
                break fs::read(path).unwrap();
            }
        };
        // What the person read beside it before they sent it.
        let expected = match (holds(photo), said.original_known && *original) {
            (_, true) => Some(PlaceDataDto::Kept),
            (true, false) => Some(PlaceDataDto::Removed),
            (false, false) => None,
        };
        assert_eq!(said.place_data, expected);
        assert_eq!(holds(&saved), expected == Some(PlaceDataDto::Kept));
        assert!(saved == *photo || expected == Some(PlaceDataDto::Removed));
    }
}
