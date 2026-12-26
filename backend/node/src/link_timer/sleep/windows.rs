//! Windows 10 and later. Both interrupt clocks count in 100 ns units
//! since boot. Only the unbiased clock leaves out sleep and hibernation.
use std::ffi::c_void;
use std::{io, ptr};

#[link(name = "api-ms-win-core-realtime-l1-1-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn QueryInterruptTimePrecise(time: *mut u64);
    fn QueryUnbiasedInterruptTimePrecise(time: *mut u64);
}

pub(super) fn since_boot_ns() -> u64 {
    let mut time = 0;
    // SAFETY: the output is one writable ULONGLONG.
    unsafe { QueryInterruptTimePrecise(&mut time) };
    time.saturating_mul(100)
}

pub(super) fn awake_ns() -> u64 {
    let mut time = 0;
    // SAFETY: the output is one writable ULONGLONG.
    unsafe { QueryUnbiasedInterruptTimePrecise(&mut time) };
    time.saturating_mul(100)
}

// DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS in powrprof.h.
#[repr(C)]
struct Subscription {
    callback: extern "system" fn(*mut c_void, u32, *mut c_void) -> u32,
    context: *mut c_void,
}

#[link(name = "powrprof")]
unsafe extern "system" {
    fn PowerRegisterSuspendResumeNotification(
        flags: u32,
        recipient: *const Subscription,
        registration: *mut *mut c_void,
    ) -> u32;
    fn PowerUnregisterSuspendResumeNotification(registration: *mut c_void) -> u32;
}

pub(super) extern "system" fn power(_: *mut c_void, event: u32, _: *mut c_void) -> u32 {
    const PBT_APMRESUMESUSPEND: u32 = 7;
    const PBT_APMRESUMEAUTOMATIC: u32 = 18;
    if matches!(event, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
        super::WAKES.wake();
    }
    0
}

pub(super) struct Listener(*mut c_void);

// SAFETY: HPOWERNOTIFY is an opaque registration without thread affinity.
// Only Drop uses it, once, and the callback has no reference to it.
unsafe impl Send for Listener {}
unsafe impl Sync for Listener {}

pub(super) fn listen() -> io::Result<Listener> {
    const DEVICE_NOTIFY_CALLBACK: u32 = 2;
    let subscription = Subscription {
        callback: power,
        context: ptr::null_mut(),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: Windows copies the callback and context from the subscription
    // and writes one handle on success. Neither needs an HWND or message loop.
    let error = unsafe {
        PowerRegisterSuspendResumeNotification(DEVICE_NOTIFY_CALLBACK, &subscription, &mut handle)
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error.cast_signed()));
    }
    Ok(Listener(handle))
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: this handle came from a successful registration above.
        let error = unsafe { PowerUnregisterSuspendResumeNotification(self.0) };
        if error != 0 {
            tracing::warn!(error, "could not stop listening for a wake");
        }
    }
}
