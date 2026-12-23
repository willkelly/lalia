//! Checks that only debug and test builds make.

/// Work runs on a thread where it can stop packets. A panic would only end
/// one connection, and the test would go on.
#[cfg(any(debug_assertions, test, feature = "test-support"))]
pub(crate) fn wrong_thread(what: &str) {
    let place = std::backtrace::Backtrace::force_capture();
    eprintln!("{what}\n{place}");
    std::process::abort();
}

/// The shipped app goes on.
#[cfg(not(any(debug_assertions, test, feature = "test-support")))]
pub(crate) fn wrong_thread(_: &str) {}
