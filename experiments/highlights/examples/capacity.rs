//! Exercise installed reservations with one synthetic filter and one check.
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    use lalia_highlight_desktop::{Filters, Installed, cleanup};
    use std::io::ErrorKind;
    use std::time::{Duration, Instant};

    const EXAMPLE: &[u8] = include_bytes!("../friends.wat");
    assert!(Filters::reserve(0).is_err(), "empty set");
    assert!(Filters::reserve(5).is_err(), "fifth filter");
    let mut set = Filters::reserve(4).unwrap();
    assert!(Filters::reserve(1).is_err(), "second set");
    let check = Installed::prepare().unwrap();
    assert!(Installed::prepare().is_err(), "second check");
    for _ in 0..3 {
        // Cancelling a preparation cannot add places to this Start.
        drop(set.prepare().unwrap());
    }
    let image = set.prepare().unwrap();
    assert!(set.prepare().is_err(), "reused a place");
    drop(set);
    assert!(Filters::reserve(1).is_err(), "prepared filter");
    let mut filter = image.start(EXAMPLE).unwrap();
    let check = check.start(EXAMPLE).unwrap();
    assert!(Filters::reserve(1).is_err(), "running filter");
    assert!(Installed::prepare().is_err(), "running check");
    check.shutdown().unwrap();
    drop(Installed::prepare().unwrap());
    assert!(Filters::reserve(1).is_err(), "unrelated shutdown");
    let deadline = Instant::now() + Duration::from_secs(5);
    let answer = filter.filter("film".into(), false, false, deadline);
    assert_eq!(answer.unwrap(), 3);
    let expired = filter.filter(String::new(), false, false, Instant::now());
    assert_eq!(expired.unwrap_err().kind(), ErrorKind::TimedOut);
    let next = Filters::reserve(1).unwrap();
    let late = filter.filter(String::new(), false, false, deadline);
    assert_eq!(late.unwrap_err().kind(), ErrorKind::BrokenPipe);
    filter.shutdown().unwrap();
    assert!(Filters::reserve(1).is_err(), "old stop released new set");
    drop(next);
    cleanup().unwrap();
    drop(Filters::reserve(4).unwrap());
}
