//! A made MKV head. Track 3, UID 7, forced. One line from 1 to 21 ms.
use std::ffi::c_void;

pub const HEAD: &[u8] = b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska\x18\x53\x80\x67\xff\
    \x16\x54\xae\x6b\x9d\xae\x9b\xd7\x81\x03\x73\xc5\x81\x07\x83\x81\x11\
    \x86\x8bS_TEXT/UTF8\x55\xaa\x81\x01\
    \x1c\x53\xbb\x6b\x93\xbb\x91\xb3\x81\x01\xb7\x8c\xf7\x81\x03\xf1\x81\x3a\xf0\x81\x03\xb2\x81\x14\
    \x1f\x43\xb6\x75\x93\xe7\x81\x00\xa0\x8e\xa1\x89\x83\x00\x01\x00words\x9b\x81\x14";

unsafe extern "C" {
    fn lalia_film_subtitles(
        session: u64,
        film: u32,
        track: u64,
        place_ns: u64,
        state: *mut c_void,
        on_track: extern "C" fn(*mut c_void, u64, u64, bool, bool, bool, bool),
        on_line: extern "C" fn(*mut c_void, u64, u64, *const u8, usize),
    ) -> bool;
}

#[derive(Debug, PartialEq)]
pub enum Item {
    Track(u64, u64, bool, bool, bool, bool),
    Line(u64, u64, Vec<u8>),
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
    let mut items = Vec::new();
    let state = std::ptr::from_mut(&mut items).cast();
    // SAFETY: items remains live through the synchronous callbacks.
    let found =
        unsafe { lalia_film_subtitles(session, film, number, 10_000_000, state, track, line) };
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
}
