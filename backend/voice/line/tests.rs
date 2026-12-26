use super::*;
use hegel::{TestCase, generators as gs};
use std::sync::atomic::{AtomicU32, Ordering};

#[test]
fn a_native_frame_waits_whole_and_wakes_when_there_is_room() {
    let [writer, reader] = pair();
    let calls = Arc::new(AtomicU32::new(0));
    let wake = Arc::clone(&calls);
    writer.wakes(Some(Box::new(move || {
        wake.fetch_add(1, Ordering::Relaxed);
    })));
    (&writer).write_all(&vec![1; MOST - 1]).unwrap();
    let line = Line::from(writer);
    // SAFETY: this thread owns the line until after the last write.
    let mut lent = &unsafe { Lent::new(line) };
    let frame = [2, 3];
    assert_eq!(
        lent.write(&frame).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    (&reader).read_exact(&mut [0]).unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    lent.write_all(&frame).unwrap();
    // SAFETY: this is the sole owner and the last use of the line.
    unsafe { line.drop() };
    let mut bytes = Vec::new();
    (&reader).read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len(), MOST);
    assert!(bytes[..MOST - 2].iter().all(|&b| b == 1));
    assert_eq!(bytes[MOST - 2..], frame);
}

#[test]
fn only_the_current_listener_hears_about_room_and_the_end() {
    let [writer, reader] = pair();
    let calls = Arc::new(AtomicU32::new(0));
    let listen = |amount| {
        let calls = Arc::clone(&calls);
        writer.wakes(Some(Box::new(move || {
            calls.fetch_add(amount, Ordering::Relaxed);
        })));
    };
    listen(1);
    assert_eq!((&writer).write(&vec![1; MOST + 1]).unwrap(), MOST);
    assert!(!writer.ready(true));
    listen(10);
    assert_eq!(calls.load(Ordering::Relaxed), 11);
    (&reader).read_exact(&mut [0]).unwrap();
    assert!(writer.ready(true));
    assert_eq!(calls.load(Ordering::Relaxed), 21);
    drop(reader);
    assert_eq!(calls.load(Ordering::Relaxed), 31);
    writer.wakes(None);
    writer.again();
    assert_eq!(calls.load(Ordering::Relaxed), 31);
}

/// Two ends in any order of reads, writes, wakes and the end, beside a plain
/// list of what was written. Whoever was told to wait must be woken before
/// they would get on again, and nobody has to look without being woken.
#[hegel::test(test_cases = 300)]
fn bytes_come_once_in_order_and_nobody_sleeps_too_long(tc: TestCase) {
    let up_to = |most: usize| tc.draw(gs::integers::<usize>().max_value(most));
    let ends = pair();
    let woken: [Arc<AtomicU32>; 2] = Default::default();
    for (end, woken) in ends.iter().zip(&woken) {
        let woken = Arc::clone(woken);
        end.wakes(Some(Box::new(move || {
            woken.fetch_add(1, Ordering::Relaxed);
        })));
    }
    let woken = |me: usize| woken[me].swap(0, Ordering::Relaxed) > 0;
    assert!(
        woken(0) && woken(1),
        "the first wake is for what came before"
    );
    // For each reader, what it has yet to get, and whether each end sleeps
    // because it could not read or write.
    let mut wait: [VecDeque<u8>; 2] = Default::default();
    let mut reads = [false; 2];
    let mut writes = [false; 2];
    let mut next = 0u8;
    let mut ended = false;
    for _ in 0..up_to(60) {
        let me = up_to(1);
        match up_to(9) {
            0..=4 => {
                // Often more than fits.
                let some: Vec<u8> = (0..1 + up_to(MOST / 2))
                    .map(|_| {
                        next = next.wrapping_add(1);
                        next
                    })
                    .collect();
                match (&ends[me]).write(&some) {
                    Ok(count) => {
                        assert!(!ended && count > 0);
                        assert!(count == some.len() || wait[1 - me].len() + count == MOST);
                        if std::mem::take(&mut reads[1 - me]) {
                            assert!(woken(1 - me), "the reader sleeps on");
                        }
                        wait[1 - me].extend(&some[..count]);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        assert!(!ended && wait[1 - me].len() == MOST);
                        writes[me] = true;
                        woken(me);
                    }
                    Err(_) => assert!(ended),
                }
            }
            5..=8 => {
                let mut some = vec![0; 1 + up_to(MOST / 2)];
                match (&ends[me]).read(&mut some) {
                    Ok(0) => assert!(ended && wait[me].is_empty()),
                    Ok(count) => {
                        let right: Vec<u8> = wait[me].drain(..count).collect();
                        assert!(some[..count] == right);
                        if std::mem::take(&mut writes[1 - me]) {
                            assert!(woken(1 - me), "the writer sleeps on");
                        }
                    }
                    Err(e) => {
                        assert!(e.kind() == io::ErrorKind::WouldBlock);
                        assert!(!ended && wait[me].is_empty());
                        reads[me] = true;
                        woken(me);
                    }
                }
            }
            _ if up_to(5) == 0 => {
                woken(0);
                woken(1);
                ends[me].end();
                ended = true;
                assert!(woken(0) && woken(1), "the end wakes nobody");
            }
            _ => {
                ends[me].again();
                assert!(woken(me));
            }
        }
        for (me, end) in ends.iter().enumerate() {
            assert_eq!(end.ready(false), ended || !wait[me].is_empty());
            assert_eq!(
                end.ready(true),
                end.ready(false) || wait[1 - me].len() < MOST
            );
        }
    }
}

/// The same through plain C, as the other library uses it, with each end in a
/// thread of its own. Each sleeps until it is woken.
#[test]
fn two_threads_tell_each_other_everything() {
    const ALL: usize = 1 << 21;
    fn bytes(from: usize) -> impl Iterator<Item = u8> {
        (from..).map(|at| u8::try_from(at % 251).unwrap())
    }
    unsafe extern "C" fn unpark(thread: Data) {
        // SAFETY: `run` names its own handle, which outlives the line.
        unsafe { &*thread.cast::<std::thread::Thread>() }.unpark();
    }
    struct Sent(Line);
    // SAFETY: line.h allows it to go to another thread.
    unsafe impl Send for Sent {}
    impl Drop for Sent {
        fn drop(&mut self) {
            // SAFETY: this is the sole owner, including during unwinding.
            unsafe { self.0.drop() };
        }
    }
    let run = |sent: Sent| {
        let me = std::thread::current();
        // Drop the line before its wake target, even on a failed assertion.
        let owner = sent;
        let line = owner.0;
        // SAFETY: the line is dropped at the end, and `me` lives longer.
        let mut lent = &unsafe { Lent::new(line) };
        // SAFETY: as above.
        unsafe { (line.wakes)(line.end, Some(unpark), (&raw const me).cast_mut().cast()) };
        let (mut sent, mut got) = (0, 0);
        let mut some = [0; 3000];
        while sent < ALL || got < ALL {
            let mut on = false;
            if sent < ALL {
                let next: Vec<u8> = bytes(sent).take(2000.min(ALL - sent)).collect();
                if let Ok(count) = lent.write(&next) {
                    sent += count;
                    on = true;
                }
            }
            if got < ALL
                && let Ok(count) = lent.read(&mut some)
            {
                assert!(count > 0, "it ended after {got}");
                assert!(some[..count].iter().copied().eq(bytes(got).take(count)));
                got += count;
                on = true;
            }
            if !on {
                std::thread::park();
            }
        }
        drop(owner);
    };
    let [one, other] = pair().map(|end| Sent(Line::from(end)));
    let other = std::thread::spawn(move || run(other));
    run(one);
    other.join().unwrap();
}
