//! PickedSound.h. The runner owns the line and reader together. Only a
//! wake signal crosses back into the runner, never a pointer to a recorder.
use std::ffi::c_void;
use std::mem::MaybeUninit;

use lalia_node::voice::SoundLine;
use lalia_screen::PickedPcm;

type Data = *mut c_void;
type Signal = unsafe extern "C" fn(Data);

#[repr(C)]
pub struct LaliaPcm {
    data: Data,
    read: unsafe extern "C" fn(Data, *mut f32, usize) -> isize,
    wakes: unsafe extern "C" fn(Data, Option<Signal>, Data),
    drop: unsafe extern "C" fn(Data),
}

impl From<PickedPcm> for LaliaPcm {
    fn from(reader: PickedPcm) -> Self {
        Self {
            data: Box::into_raw(Box::new(reader)).cast(),
            read,
            wakes,
            drop: release,
        }
    }
}

unsafe extern "C" fn read(data: Data, samples: *mut f32, frames: usize) -> isize {
    if samples.is_null() || frames > isize::MAX as usize / size_of::<[f32; 2]>() {
        return -1;
    }
    // SAFETY: the owner lends its live reader and an initialized buffer
    // of `frames` interleaved pairs for this call. Arrays have no padding.
    let reader = unsafe { &*data.cast::<PickedPcm>() };
    let out = unsafe { std::slice::from_raw_parts_mut(samples.cast::<[f32; 2]>(), frames) };
    reader.read(out).map_or(-1, usize::cast_signed)
}

struct Wake(Signal, Data);

// SAFETY: the runner's signal may be called from any thread.
unsafe impl Send for Wake {}

impl Wake {
    fn signal(&self) {
        // SAFETY: the runner keeps the context until synchronous unregister.
        unsafe { (self.0)(self.1) }
    }
}

unsafe extern "C" fn wakes(data: Data, signal: Option<Signal>, context: Data) {
    let wake = signal.map(|signal| -> Box<dyn Fn() + Send> {
        let wake = Wake(signal, context);
        Box::new(move || wake.signal())
    });
    // SAFETY: the owner lends its live reader for this call.
    unsafe { &*data.cast::<PickedPcm>() }.wakes(wake);
}

unsafe extern "C" fn release(data: Data) {
    // SAFETY: returned once, after the last call, by the sole owner.
    let reader = unsafe { Box::from_raw(data.cast::<PickedPcm>()) };
    reader.wakes(None);
}

/// False leaves both outputs alone. Check both before consuming either.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_take_picked_sound(
    session: u64,
    number: u64,
    line: Option<&mut MaybeUninit<SoundLine>>,
    pcm: Option<&mut MaybeUninit<LaliaPcm>>,
) -> bool {
    let Some(pcm) = pcm else { return false };
    super::give(line, || {
        let (end, reader) = crate::api::voice::take_picked_sound(session, number)?;
        pcm.write(reader.into());
        Some(end.into())
    })
}

#[test]
fn native_read_counts_stereo_frames_and_unregisters_before_release() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    unsafe extern "C" fn signal(context: Data) {
        // SAFETY: the test keeps the counter until after unregister.
        unsafe { &*context.cast::<AtomicUsize>() }.fetch_add(1, Ordering::Relaxed);
    }

    let (source, picker) = lalia_screen::PickedSource::simulated();
    source.replace(Some("Safari"));
    let (gate, reader) = picker.enable(&picker.current().unwrap().key).unwrap();
    let pcm = LaliaPcm::from(reader);
    let count = AtomicUsize::new(0);
    let context = std::ptr::from_ref(&count).cast_mut().cast();
    let mut buffer = [0.; 4];
    let id = source.wanted().unwrap();
    // SAFETY: one owner, a live counter, and room for two stereo frames.
    unsafe {
        (pcm.wakes)(pcm.data, Some(signal), context);
        assert_eq!((pcm.read)(pcm.data, buffer.as_mut_ptr(), 2), 0);
        source.push(id, &[[1., -1.], [2., -2.]]);
        assert_eq!(count.load(Ordering::Relaxed), 2);
        assert_eq!((pcm.read)(pcm.data, buffer.as_mut_ptr(), 1), 1);
        assert_eq!(buffer, [1., -1., 0., 0.]);
        (pcm.wakes)(pcm.data, None, std::ptr::null_mut());
        source.push(id, &[[3., -3.]]);
        assert_eq!((pcm.read)(pcm.data, buffer.as_mut_ptr(), 2), 2);
        assert_eq!(buffer, [2., -2., 3., -3.]);
        gate.stop();
        assert_eq!((pcm.read)(pcm.data, buffer.as_mut_ptr(), 2), -1);
        (pcm.drop)(pcm.data);
    }
    assert_eq!(count.load(Ordering::Relaxed), 2);
    assert!(!gate.failed());
}
