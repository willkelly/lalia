//! A made MKV head. Track 3, UID 7, forced. One line from 1 to 21 ms.
use std::ffi::c_void;

pub const HEAD: &[u8] = b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska\x18\x53\x80\x67\xff\
    \x16\x54\xae\x6b\x9d\xae\x9b\xd7\x81\x03\x73\xc5\x81\x07\x83\x81\x11\
    \x86\x8bS_TEXT/UTF8\x55\xaa\x81\x01\
    \x1c\x53\xbb\x6b\x93\xbb\x91\xb3\x81\x01\xb7\x8c\xf7\x81\x03\xf1\x81\x3a\xf0\x81\x03\xb2\x81\x14\
    \x1f\x43\xb6\x75\x93\xe7\x81\x00\xa0\x8e\xa1\x89\x83\x00\x01\x00words\x9b\x81\x14";

unsafe extern "C" {
    fn lalia_film_subtitles_through(
        session: u64,
        film: u32,
        track: u64,
        place_ns: u64,
        through_ns: u64,
        state: *mut c_void,
        on_track: extern "C" fn(*mut c_void, u64, u64, bool, bool, bool, bool),
        on_line: extern "C" fn(*mut c_void, u64, u64, *const u8, usize),
    ) -> bool;
    fn lalia_subtitle_file(
        session: u64,
        opening: u32,
        revision: u32,
        state: *mut c_void,
        on_script: extern "C" fn(*mut c_void, u8, *const u8, usize) -> bool,
        on_line: extern "C" fn(*mut c_void, u64, u64, *const u8, usize),
    ) -> bool;
    fn lalia_subtitle_dvd(
        session: u64,
        opening: u32,
        revision: u32,
        stream: u8,
        place: u64,
        state: *mut c_void,
        picture: extern "C" fn(*mut c_void, u64, u64, *const u8, usize, *const u8, usize),
    ) -> bool;
}

pub fn dvd(session: u64, opening: u32, revision: u32, stream: u8, place: u64) -> Option<Vec<Item>> {
    extern "C" fn picture(
        state: *mut c_void,
        start: u64,
        next: u64,
        header: *const u8,
        length: usize,
        packet: *const u8,
        bytes: usize,
    ) {
        script(state, 5, header, length);
        line(state, start, next, packet, bytes);
    }
    let mut items = Vec::new();
    let state = std::ptr::from_mut(&mut items).cast();
    // SAFETY: items remains live until the synchronous callback returns.
    let found =
        unsafe { lalia_subtitle_dvd(session, opening, revision, stream, place, state, picture) };
    found.then_some(items)
}

#[derive(Debug, PartialEq)]
pub enum Item {
    Track(u64, u64, bool, bool, bool, bool),
    Script(u8, Vec<u8>),
    Line(u64, u64, Vec<u8>),
}

extern "C" fn script(state: *mut c_void, format: u8, data: *const u8, len: usize) -> bool {
    // SAFETY: file lends the vector and the core lends the script until return.
    let items = unsafe { &mut *state.cast::<Vec<Item>>() };
    let bytes = if len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }.to_vec()
    };
    items.push(Item::Script(format, bytes));
    true
}

pub fn file(session: u64, opening: u32, revision: u32) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    let state = std::ptr::from_mut(&mut items).cast();
    // SAFETY: items remains live through the synchronous callbacks.
    let found = unsafe { lalia_subtitle_file(session, opening, revision, state, script, line) };
    found.then_some(items)
}

extern "C" fn track(
    state: *mut c_void,
    n: u64,
    uid: u64,
    forced: bool,
    hard: bool,
    commentary: bool,
    vtt: bool,
) {
    // SAFETY: lookup lends the callback exclusive access.
    let items = unsafe { &mut *state.cast::<Vec<Item>>() };
    items.push(Item::Track(n, uid, forced, hard, commentary, vtt));
}

extern "C" fn line(state: *mut c_void, start: u64, duration: u64, data: *const u8, len: usize) {
    // SAFETY: lookup lends the vector and the core lends the bytes until return.
    let items = unsafe { &mut *state.cast::<Vec<Item>>() };
    let data = unsafe { std::slice::from_raw_parts(data, len) };
    items.push(Item::Line(start, duration, data.to_vec()));
}

pub fn lookup(session: u64, film: u32, number: u64) -> Option<Vec<Item>> {
    through(session, film, number, 10_000_000, 10_000_000)
}

fn through(session: u64, film: u32, number: u64, start: u64, end: u64) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    let state = std::ptr::from_mut(&mut items).cast();
    // SAFETY: items remains live through the synchronous callbacks.
    let found = unsafe {
        lalia_film_subtitles_through(session, film, number, start, end, state, track, line)
    };
    found.then_some(items)
}

pub fn check(session: u64, film: u32) {
    assert_eq!(
        lookup(session, film, 0).unwrap(),
        [Item::Track(3, 7, true, false, false, false)]
    );
    assert_eq!(
        lookup(session, film, 3).unwrap(),
        [Item::Line(1_000_000, 20_000_000, b"words".to_vec())]
    );
    assert!(lookup(session, film, 4).is_none());
    assert!(through(session, film, 3, 0, 999_999).unwrap().is_empty());
    assert_eq!(
        through(session, film, 3, 0, 1_000_000),
        lookup(session, film, 3)
    );
}
