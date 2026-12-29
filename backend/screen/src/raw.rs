//! The feed for the runner, which is C++ (`feed.h`). The runner cannot link
//! the core, since the app loads it later, so the functions come with the
//! address.
use std::ffi::c_void;
use std::sync::Arc;

use crate::{Feed, feed::Pending};

#[repr(C)]
pub struct RawPicture {
    rgba: *const u8,
    width: u32,
    height: u32,
    owner: *mut c_void,
}

impl RawPicture {
    fn new(data: Vec<u8>, width: u32, height: u32) -> Self {
        Self {
            rgba: data.as_ptr(),
            width,
            height,
            owner: Box::into_raw(Box::new(data)).cast(),
        }
    }
}

#[repr(C)]
pub struct RawFrame {
    picture: RawPicture,
    length: usize,
    matrix: u32,
    full: bool,
}

impl RawFrame {
    pub(crate) fn new(data: Vec<u8>, width: u32, height: u32, matrix: u32, full: bool) -> Self {
        Self {
            length: data.len(),
            picture: RawPicture::new(data, width, height),
            matrix,
            full,
        }
    }
}

impl From<crate::Shown> for RawFrame {
    fn from(p: crate::Shown) -> Self {
        Self::new(p.rgba, p.width, p.height, 0, false)
    }
}

/// # Safety
/// `raw` is a live feed from this library, `out` can hold one RawFrame.
/// A successful take transfers the picture to the caller until `drop`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lalia_take_frame(raw: *const RawFeed, out: *mut RawFrame) -> bool {
    // SAFETY: the caller holds the feed.
    let Some(pending) = (unsafe { &*raw }).feed.pending() else {
        return false;
    };
    let frame = match pending {
        Pending::Packed(p) => p.into(),
        #[cfg(feature = "codec")]
        Pending::Planes(planes) => match planes.unpack() {
            Ok(frame) => frame,
            Err(error) => {
                tracing::warn!(%error, "could not convert a shared picture");
                return false;
            }
        },
    };
    // SAFETY: the caller provided space for a frame.
    unsafe { out.write(frame) };
    true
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
    let picture = RawPicture::new(shown.rgba, shown.width, shown.height);
    // SAFETY: the caller's promise.
    unsafe { out.write(picture) };
    true
}

/// # Safety
/// `picture` is from `take` and comes back once.
unsafe extern "C" fn drop_picture(picture: RawPicture) {
    // SAFETY: both accessors use RawPicture::new.
    drop(unsafe { Box::from_raw(picture.owner.cast::<Vec<u8>>()) });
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
    unsafe { &*raw }.feed.listen_for(raw.addr(), wake);
}

/// # Safety
/// `raw` is from [`RawFeed::give`], and this is its last use.
unsafe extern "C" fn release(raw: *const RawFeed) {
    // SAFETY: the caller's promise.
    let handle = unsafe { Box::from_raw(raw.cast_mut()) };
    handle.feed.listen_for(raw.addr(), None);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::Shown;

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
            let mut empty = std::mem::MaybeUninit::uninit();
            assert!(!((*raw).take)(raw, empty.as_mut_ptr()));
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

    #[test]
    fn a_late_release_leaves_the_new_texture_listening() {
        let feed = Arc::<Feed>::default();
        let woken = AtomicU32::new(0);
        let data = (&raw const woken).cast_mut().cast();
        // SAFETY: both handles are live until their release. The counter
        // stays valid until both listeners have stopped.
        unsafe {
            let old = RawFeed::give(feed.clone());
            ((*old).listen)(old, Some(count), data);
            ((*old).listen)(old, None, std::ptr::null_mut());
            let new = RawFeed::give(feed.clone());
            ((*new).listen)(new, Some(count), data);
            ((*old).release)(old);
            feed.put(shown(1));
            ((*new).release)(new);
            assert_eq!(woken.load(Ordering::Relaxed), 1);
            feed.put(shown(2));
            assert_eq!(woken.load(Ordering::Relaxed), 1);
        }
    }

    #[cfg(feature = "codec")]
    #[test]
    fn the_same_share_gives_planes_or_legacy_pixels_when_drawn() {
        use crate::{Codec, Decoder, Encoder, Image, Setting};

        let feed = Arc::<Feed>::default();
        let setting = Setting {
            width: 162,
            height: 98,
            per_second: 30,
            kbit: 1000,
        };
        let pixels = 162 * 98;
        let image = Image::rgba(Duration::ZERO, 162, 98, &vec![255; pixels * 4]).unwrap();
        let mut encoder = Encoder::new(setting, Codec::Software, &image).unwrap();
        let encoded = encoder.encode(&image).unwrap().pop().unwrap();
        // The H.264 encoder is lossy even on a white image. Compare the
        // runner's planes to exactly what the decoder produced.
        let supply = || {
            let mut decoder = Decoder::new(Codec::Software).unwrap();
            assert_eq!(decoder.decode_into(&encoded, &feed).unwrap(), 1);
        };
        let raw = RawFeed::give(feed.clone());
        // SAFETY: one owner, both takes are returned once, including one
        // after the feed and decoder have gone away.
        unsafe {
            let drop_later = (*raw).drop;
            supply();
            let mut planes = std::mem::MaybeUninit::uninit();
            assert!(lalia_take_frame(raw, planes.as_mut_ptr()));
            let planes = planes.assume_init();
            assert_eq!(planes.length, pixels * 3 / 2);
            assert_eq!(planes.matrix, 601);
            assert!(!planes.full);
            let mut empty = std::mem::MaybeUninit::uninit();
            assert!(!lalia_take_frame(raw, empty.as_mut_ptr()));
            supply();
            let mut packed = std::mem::MaybeUninit::uninit();
            assert!(((*raw).take)(raw, packed.as_mut_ptr()));
            let packed = packed.assume_init();
            let rgba = std::slice::from_raw_parts(packed.rgba, pixels * 4);
            assert!(rgba.iter().all(|&value| value >= 248));
            drop_later(packed);
            ((*raw).release)(raw);
            let samples = std::slice::from_raw_parts(planes.picture.rgba, planes.length);
            assert_eq!(samples, crate::codec::tests::decoded_samples(&encoded));
            drop_later(planes.picture);
        }
        assert_eq!(Arc::strong_count(&feed), 1);
    }
}
