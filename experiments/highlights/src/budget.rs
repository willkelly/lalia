//! Live Rust allocations, including compiler allocations. Store limits and
//! platform limits also cover memory outside the global allocator.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const LIMIT: usize = 256 << 20;
static LIVE: AtomicUsize = AtomicUsize::new(0);
struct Budget;
#[global_allocator]
static ALLOCATOR: Budget = Budget;

fn charge(live: &AtomicUsize, n: usize) -> bool {
    live.fetch_update(Relaxed, Relaxed, |old| {
        old.checked_add(n).filter(|new| *new <= LIMIT)
    })
    .is_ok()
}

fn reserve(n: usize) {
    if !charge(&LIVE, n) {
        super::stop(72);
    }
}

#[test]
fn live_bytes_include_previous_allocations() {
    let limit = 256 << 20;
    for total in [limit - 1, limit, limit + 1] {
        let live = AtomicUsize::new(17);
        assert_eq!(charge(&live, total - 17), total <= limit);
        assert_eq!(live.load(Relaxed), if total <= limit { total } else { 17 });
    }
}

fn release(n: usize) {
    if LIVE.fetch_sub(n, Relaxed) < n {
        super::stop(74);
    }
}

// SAFETY: forward the caller's pointer and layouts unchanged. A failed
// realloc leaves the original allocation live, including on shrink.
unsafe impl GlobalAlloc for Budget {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        reserve(layout.size());
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            release(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        reserve(layout.size());
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            release(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) };
        release(layout.size());
    }

    unsafe fn realloc(&self, p: *mut u8, old: Layout, n: usize) -> *mut u8 {
        let growth = n.saturating_sub(old.size());
        reserve(growth);
        let p = unsafe { System.realloc(p, old, n) };
        release(if p.is_null() {
            growth
        } else {
            old.size().saturating_sub(n)
        });
        p
    }
}

#[test]
fn overflow_growth_and_panic_stop_the_worker_silently() {
    const CASE: &str = "LALIA_TEST_BUDGET";
    if let Ok(case) = std::env::var(CASE) {
        super::silent_panics();
        let mut v = Vec::<u8>::with_capacity(1 << 20);
        std::hint::black_box(&mut v);
        match case.as_str() {
            "overflow" => reserve(usize::MAX),
            "zeroed" => drop(std::hint::black_box(vec![0u8; LIMIT])),
            "growth" => v.reserve_exact(std::hint::black_box(LIMIT)),
            "cumulative" => {
                std::hint::black_box(Vec::<u8>::with_capacity(LIMIT - (1 << 19)));
            }
            "panic" => panic!("invented private marker"),
            _ => super::stop(1),
        }
        super::stop(2);
    }
    for (case, code) in [
        ("growth", 72),
        ("zeroed", 72),
        ("overflow", 72),
        ("cumulative", 72),
        ("panic", 82),
    ] {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "budget::overflow_growth_and_panic_stop_the_worker_silently",
            ])
            .env(CASE, case)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(code), "{case}");
        assert!(result.stderr.is_empty(), "{case}");
        assert!(!String::from_utf8_lossy(&result.stdout).contains("invented private marker"));
    }
}
