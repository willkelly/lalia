use std::ffi::c_void;

pub(super) type Post = unsafe extern "C" fn(i64, *mut c_void) -> bool;

unsafe extern "C" {
    fn lalia_post_record(post: Post, port: i64, bytes: *const u8, len: usize) -> bool;
    fn lalia_post_credit(post: Post, port: i64, count: i64) -> bool;
    fn lalia_post_end(post: Post, port: i64, ok: bool);
}

// The VM's Dart_PostCObject may be called from any thread. No isolate
// function pointer or Dart heap pointer crosses the worker boundary.
#[derive(Clone, Copy)]
pub(super) struct Port {
    pub post: Post,
    pub port: i64,
}

impl Port {
    pub fn record(self, bytes: &[u8]) -> bool {
        // SAFETY: kTypedData copies the whole slice during this call.
        unsafe { lalia_post_record(self.post, self.port, bytes.as_ptr(), bytes.len()) }
    }

    pub fn credit(self, count: i64) -> bool {
        unsafe { lalia_post_credit(self.post, self.port, count) }
    }

    pub fn end(self, ok: bool) {
        unsafe { lalia_post_end(self.post, self.port, ok) }
    }
}
