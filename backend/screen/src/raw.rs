//! The feed for the runner, which is C++ (`feed.h`). The runner cannot link
//! the core, since the app loads it later, so the functions come with the
//! address.
use std::ffi::c_void;
use std::sync::Arc;

use crate::{Feed, Shown};

#[repr(C)]
pub struct RawPicture {
    rgba: *const u8,
    width: u32,
    height: u32,
    owner: *mut c_void,
}

type Wake = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
pub struct RawFeed {
    take: unsafe extern "C" fn(*const RawFeed, *mut RawPicture) -> bool,
    drop: unsafe extern "C" fn(RawPicture),
    listen: unsafe extern "C" fn(*const RawFeed, Option<Wake>, *mut c_void),
    release: unsafe extern "C" fn(*const RawFeed),
    /// Not in the header: only we read it.
    feed: Arc<Feed>,
}

impl RawFeed {
    /// The one owner of the address must call `release`.
    pub fn give(feed: Arc<Feed>) -> *const Self {
        Box::into_raw(Box::new(Self {
            take,
            drop: drop_picture,
            listen,
            release,
            feed,
        }))
    }
}

/// # Safety
/// `raw` is from [`RawFeed::give`] and not released, `out` can be written.
unsafe extern "C" fn take(raw: *const RawFeed, out: *mut RawPicture) -> bool {
    // SAFETY: the caller's promise.
    let Some(shown) = (unsafe { &*raw }).feed.take() else {
        return false;
    };
    let shown = Box::new(shown);
    let picture = RawPicture {
        rgba: shown.rgba.as_ptr(),
        width: shown.width,
        height: shown.height,
        owner: Box::into_raw(shown).cast(),
    };
    // SAFETY: the caller's promise.
    unsafe { out.write(picture) };
    true
}

/// # Safety
/// `picture` is from `take` and comes back once.
unsafe extern "C" fn drop_picture(picture: RawPicture) {
    // SAFETY: `take` made it from such a box.
    drop(unsafe { Box::from_raw(picture.owner.cast::<Shown>()) });
}

struct Listener(Wake, *mut c_void);
// SAFETY: the header says that `wake` runs on another thread.
unsafe impl Send for Listener {}

impl Listener {
    fn wake(&self) {
        // SAFETY: the listener keeps `data` valid until it stops listening.
        unsafe { self.0(self.1) }
    }
}

/// # Safety
/// `raw` is from [`RawFeed::give`] and not released. `data` stays valid for
/// `wake` until the next call or the release.
unsafe extern "C" fn listen(raw: *const RawFeed, wake: Option<Wake>, data: *mut c_void) {
    let wake = wake.map(|wake| {
        let listener = Listener(wake, data);
        Box::new(move || listener.wake()) as Box<dyn Fn() + Send>
    });
    // SAFETY: the caller's promise.
    unsafe { &*raw }.feed.listen(wake);
}

/// # Safety
/// `raw` is from [`RawFeed::give`], and this is its last use.
unsafe extern "C" fn release(raw: *const RawFeed) {
    // SAFETY: the caller's promise.
    let raw = unsafe { Box::from_raw(raw.cast_mut()) };
    raw.feed.listen(None);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use super::*;

    unsafe extern "C" fn count(data: *mut c_void) {
        // SAFETY: the test passes such a counter, which outlives the feed.
        unsafe { &*data.cast::<AtomicU32>() }.fetch_add(1, Ordering::Relaxed);
    }

    fn shown(side: u32) -> Shown {
        Shown {
            at: Duration::ZERO,
            width: side,
            height: 1,
            rgba: vec![side.try_into().unwrap(); 4 * side as usize],
        }
    }

    /// The runner's part, without the runner.
    #[test]
    fn the_runner_takes_the_newest_picture_and_keeps_it() {
        let feed = Arc::<Feed>::default();
        let woken = AtomicU32::new(0);
        let data = (&raw const woken).cast_mut().cast();
        feed.put(shown(1));
        // SAFETY: used as the header says, on one thread.
        unsafe {
            let raw = RawFeed::give(feed.clone());
            ((*raw).listen)(raw, Some(count), data);
            assert_eq!(woken.load(Ordering::Relaxed), 1, "one was there already");
            feed.put(shown(2));
            feed.put(shown(3));
            assert_eq!(woken.load(Ordering::Relaxed), 3);
            let mut picture = std::mem::MaybeUninit::uninit();
            assert!(((*raw).take)(raw, picture.as_mut_ptr()));
            let picture = picture.assume_init();
            assert!(!((*raw).take)(raw, std::ptr::null_mut()));
            let drop_later = (*raw).drop;
            ((*raw).release)(raw);
            feed.put(shown(4));
            assert_eq!(woken.load(Ordering::Relaxed), 3, "woken after the release");
            assert_eq!((picture.width, picture.height), (3, 1));
            assert_eq!(std::slice::from_raw_parts(picture.rgba, 12), [3; 12]);
            drop_later(picture);
        }
        assert_eq!(Arc::strong_count(&feed), 1);
    }
}
