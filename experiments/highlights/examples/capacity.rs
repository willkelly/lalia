//! Independent installed workers share a limit. The check has its own place.
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    use lalia_highlight_desktop::{Filters, Installed, Owner, Startup, WORKER_LIMIT, cleanup};
    use std::io::ErrorKind;
    use std::time::{Duration, Instant};

    const EXAMPLE: &[u8] = include_bytes!("../friends.wat");
    assert!(Filters::reserve(0).is_err(), "empty set");
    assert!(Filters::reserve(WORKER_LIMIT + 1).is_err(), "over capacity");
    let mut set = Filters::reserve(WORKER_LIMIT).unwrap();
    assert!(Filters::reserve(1).is_err(), "all places assigned");
    let check = Installed::prepare().unwrap();
    assert!(Installed::prepare().is_err(), "second check");
    // Start under the original deadline, before synchronously hashing
    // fifteen unrelated images. Keep this check live through all of them.
    let check = check.start(EXAMPLE).unwrap();
    for _ in 0..WORKER_LIMIT - 1 {
        // Cancelling a preparation cannot add places to this Start.
        drop(set.prepare().unwrap());
    }
    let image = set.prepare().unwrap();
    assert!(set.prepare().is_err(), "reused a place");
    drop(set);
    // Every cancelled preparation has released exactly one place.
    assert!(Filters::reserve(WORKER_LIMIT).is_err());
    let spare = Filters::reserve(WORKER_LIMIT - 2).unwrap();
    let owner = Owner::default();
    let mut beside = owner.reserve().unwrap();
    static WAKES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn wake() {
        WAKES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    assert!(owner.place(wake).is_none());
    assert!(Filters::reserve(1).is_err(), "prepared filter");
    let mut survivor = beside.prepare().unwrap().start(EXAMPLE).unwrap();
    let mut filter = image.start(EXAMPLE).unwrap();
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
    assert_eq!(WAKES.load(std::sync::atomic::Ordering::SeqCst), 1);
    let next = Filters::reserve(1).unwrap();
    let late = filter.filter(String::new(), false, false, deadline);
    assert_eq!(late.unwrap_err().kind(), ErrorKind::BrokenPipe);
    filter.shutdown().unwrap();
    assert!(Filters::reserve(1).is_err(), "old stop released new set");
    let answer = survivor.filter("film".into(), false, false, deadline);
    assert_eq!(answer.unwrap(), 3);
    drop(next);
    assert!(Filters::reserve(2).is_err(), "lost the surviving worker");
    let mut place = owner.place(wake).unwrap();
    let mut crash = place
        .prepare_for(Startup::default())
        .unwrap()
        .start(include_bytes!("../reducing-list.wat"))
        .unwrap();
    assert!(place.prepare_for(Startup::default()).is_err());
    // An invalid header traps inside the worker. Its broken pipe and
    // cleanup cannot retire a sibling, even under the same owner.
    let failed = crash.draw(vec![0xff], deadline).unwrap_err();
    assert_eq!(failed.kind(), ErrorKind::UnexpectedEof);
    crash.shutdown().unwrap();
    owner.cleanup().unwrap();
    assert!(Filters::reserve(1).is_err(), "restart lost its place");
    drop(place.prepare_for(Startup::default()).unwrap());
    drop(place);
    let answer = survivor.filter("tea".into(), false, false, deadline);
    assert_eq!(answer.unwrap(), 0);
    survivor.shutdown().unwrap();
    // Both features are linked here. The developer comparison's diagnostic
    // veto must never reach an installed caller.
    let mut quiet = Installed::prepare()
        .unwrap()
        .start(include_bytes!("../quiet.wat"))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let request = vec![0x82, 1, 0x81, 0x84, 1, 0x41, 0xf6, 1, 0xf4];
    let reply = quiet.reduce(request, deadline).unwrap();
    assert_eq!(reply, [0x82, 0x80, 0x80]);
    let other = quiet.filter("hello".into(), false, true, deadline);
    assert_eq!(other.unwrap(), 0);
    let veto = quiet.filter("hello".into(), true, false, deadline);
    assert_eq!(veto.unwrap_err().kind(), ErrorKind::InvalidData);
    quiet.shutdown().unwrap();
    drop(Filters::reserve(2).unwrap());
    drop(spare);
    cleanup().unwrap();
    drop(Filters::reserve(WORKER_LIMIT).unwrap());
}
