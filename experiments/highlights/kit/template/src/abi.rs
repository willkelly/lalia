//! Canonical ABI for a pane. The host makes a fresh instance for
//! every call, lowers one list of bytes and copies out one list of bytes.
use std::sync::Mutex;

static INPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

#[unsafe(no_mangle)]
pub extern "C" fn cabi_realloc(old: usize, size: usize, align: usize, len: usize) -> *mut u8 {
    assert_eq!((old, size, align), (0, 0, 1));
    assert!((1..=524_288).contains(&len));
    let mut bytes = INPUT.lock().unwrap();
    assert!(bytes.is_empty());
    bytes.resize(len, 0);
    bytes.as_mut_ptr()
}

fn call(ptr: *const u8, len: usize, run: fn(&[u8]) -> Vec<u8>) -> *const [usize; 2] {
    let bytes = INPUT.lock().unwrap();
    assert_eq!((ptr, len), (bytes.as_ptr(), bytes.len()));
    // The instance owns the result until the worker drops the store.
    let answer = run(&bytes).leak();
    Box::into_raw(Box::new([answer.as_ptr().addr(), answer.len()]))
}

#[unsafe(no_mangle)]
pub extern "C" fn reduce(ptr: *const u8, len: usize) -> *const [usize; 2] {
    call(ptr, len, |data| lalia_pane::reduce(data, super::reduce))
}

#[unsafe(no_mangle)]
pub extern "C" fn draw(ptr: *const u8, len: usize) -> *const [usize; 2] {
    call(ptr, len, |data| lalia_pane::draw(data, super::draw))
}
