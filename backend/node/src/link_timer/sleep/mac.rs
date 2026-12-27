//! Darwin's raw monotonic time includes sleep; raw uptime stops. Both
//! are already in nanoseconds, including on Apple silicon.
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{io, ptr};

unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: u32) -> u64;
    fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
}

pub(super) fn since_boot_ns() -> u64 {
    const CLOCK_MONOTONIC_RAW: u32 = 4;
    // SAFETY: a supported clock in Darwin's <time.h> on macOS 14 and later.
    unsafe { clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) }
}

pub(in crate::link_timer) fn awake_ns() -> u64 {
    const CLOCK_UPTIME_RAW: u32 = 8;
    // SAFETY: likewise.
    unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegisterForSystemPower(
        context: *mut c_void,
        port: *mut *mut c_void,
        callback: extern "C" fn(*mut c_void, u32, u32, *mut c_void),
        notifier: *mut u32,
    ) -> u32;
    fn IONotificationPortSetDispatchQueue(port: *mut c_void, queue: *mut c_void);
    fn IOAllowPowerChange(connection: u32, token: isize) -> i32;
    fn IODeregisterForSystemPower(notifier: *mut u32) -> i32;
    fn IOServiceClose(connection: u32) -> i32;
    fn IONotificationPortDestroy(port: *mut c_void);
}

// IOKit needs an answer on the connection it handed back at registration.
// Pass only a number to the queue: even a callback still on its way when a
// profile closes must never follow a dangling pointer or use a recycled port.
static NEXT: AtomicUsize = AtomicUsize::new(1);
static CONNECTIONS: Mutex<BTreeMap<usize, u32>> = Mutex::new(BTreeMap::new());

pub(super) extern "C" fn power(context: *mut c_void, _: u32, message: u32, argument: *mut c_void) {
    // IOKit/IOMessage.h: iokit_common_msg.
    const CAN_SLEEP: u32 = 0xe000_0270;
    const WILL_SLEEP: u32 = 0xe000_0280;
    const HAS_POWERED_ON: u32 = 0xe000_0300;
    match message {
        CAN_SLEEP | WILL_SLEEP => {
            // Never hold up or veto sleep. Keep the connection open until
            // the acknowledgement is through, even during shutdown.
            let connections = CONNECTIONS.lock().unwrap();
            if let Some(&connection) = connections.get(&context.addr()) {
                // SAFETY: a live connection and the token IOKit just sent.
                unsafe { IOAllowPowerChange(connection, argument.addr().cast_signed()) };
            }
        }
        HAS_POWERED_ON => super::WAKES.wake(),
        _ => {}
    }
}

pub(super) struct Listener {
    id: usize,
    port: *mut c_void,
    notifier: u32,
}

// SAFETY: IOKit delivers on a dispatch queue with no thread affinity.
// Only Drop touches these handles once they have been installed.
unsafe impl Send for Listener {}
unsafe impl Sync for Listener {}

pub(super) fn listen() -> io::Result<Listener> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut port = ptr::null_mut();
    let mut notifier = 0;
    // SAFETY: the context is an opaque number, never dereferenced. Both
    // outputs are writable. Delivery starts only when the queue is set.
    let connection = unsafe {
        IORegisterForSystemPower(
            ptr::without_provenance_mut(id),
            &mut port,
            power,
            &mut notifier,
        )
    };
    if connection == 0 {
        return Err(io::Error::other("IORegisterForSystemPower failed"));
    }
    CONNECTIONS.lock().unwrap().insert(id, connection);
    // SAFETY: a newly created port and the system's default global queue.
    unsafe { IONotificationPortSetDispatchQueue(port, dispatch_get_global_queue(0, 0)) };
    Ok(Listener { id, port, notifier })
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: the listener owns all three handles. Stop new messages,
        // then exclude any acknowledgement in progress before closing.
        unsafe { IODeregisterForSystemPower(&mut self.notifier) };
        let connection = CONNECTIONS.lock().unwrap().remove(&self.id).unwrap();
        unsafe {
            IOServiceClose(connection);
            IONotificationPortDestroy(self.port);
        }
    }
}
