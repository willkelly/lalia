//! One import-free Wasm instance per verification. The host writes only
//! to the input extent we allocate. No host pointers enter Rust.
use crate::signed::worker;
use std::cell::RefCell;

thread_local! {
    static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

const INPUT_LIMIT: usize = 12 * 1024 * 1024;
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

#[unsafe(no_mangle)]
pub extern "C" fn recovery_input(length: usize) -> *mut u8 {
    if !(1..=INPUT_LIMIT).contains(&length) {
        return std::ptr::null_mut();
    }
    BUFFER.with_borrow_mut(|bytes| {
        bytes.resize(length, 0);
        bytes.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn recovery_verify(reserved: bool) -> usize {
    BUFFER.with_borrow_mut(|bytes| {
        worker::start();
        let facts = super::certify_json(bytes);
        if worker::finish(reserved) {
            // -1 in the i32 ABI: persist work, but no facts or frontier.
            return usize::MAX;
        }
        let Some(facts) = facts else {
            return 0;
        };
        bytes.clear();
        if serde_json::to_writer(&mut *bytes, &facts).is_err() || bytes.len() > OUTPUT_LIMIT {
            return 0;
        }
        bytes.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn recovery_output() -> *const u8 {
    BUFFER.with_borrow(|bytes| bytes.as_ptr())
}
