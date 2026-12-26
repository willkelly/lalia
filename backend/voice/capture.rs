//! A capture device and playback device need not share a crystal. Buffer
//! a small amount of post-gate input, then resample it on the render clock.
//! Any discontinuity retires the entire queue and the associated APM.
use crate::BLOCK;

const CAPACITY: usize = 12 * BLOCK;
/// How much waits here, so that the reader never finds it empty.
const WAIT: usize = 3 * BLOCK;
const UNIT: usize = 100_000;

pub(crate) struct Capture {
    data: [f32; CAPACITY],
    head: usize,
    len: usize,
    fraction: usize,
    average: i32,
    started: bool,
    failed: bool,
}

pub(crate) fn create() -> Box<Capture> {
    Box::new(Capture {
        data: [0.; CAPACITY],
        head: 0,
        len: 0,
        fraction: 0,
        average: 0,
        started: false,
        failed: false,
    })
}

pub(crate) unsafe fn push(capture: Option<&mut Capture>, samples: *const f32, len: usize) -> bool {
    let Some(capture) = capture else { return false };
    if !capture.started {
        // A speaker that is still waking up asks for nothing. Until it does,
        // only the newest sound is worth keeping, and none was sent before it.
        let old = capture.len.saturating_sub(WAIT);
        capture.head = (capture.head + old) % CAPACITY;
        capture.len -= old;
    }
    if capture.failed || samples.is_null() || len > CAPACITY - capture.len {
        capture.failed = true;
        return false;
    }
    // SAFETY: caller lends this many initialized mono samples from the
    // current device fragment; len is bounded above by the fixed buffer.
    for &value in unsafe { std::slice::from_raw_parts(samples, len) } {
        if !value.is_finite() {
            capture.failed = true;
            return false;
        }
        capture.data[(capture.head + capture.len) % CAPACITY] = value.clamp(-1., 1.);
        capture.len += 1;
    }
    true
}

// Return the pre-read queue depth in post-APM samples.
// 0 = priming, -1 = terminal input discontinuity.
pub(crate) fn read(capture: Option<&mut Capture>, block: Option<&mut [f32; BLOCK]>) -> i32 {
    let Some(block) = block else { return -1 };
    block.fill(0.);
    let Some(c) = capture else { return -1 };
    if c.failed {
        return -1;
    }
    if !c.started && c.len < WAIT {
        return 0;
    }
    if c.len < BLOCK + 4 {
        c.failed = true;
        return -1;
    }
    c.started = true;
    let depth = i32::try_from(c.len).unwrap();
    // Smooth fragment boundaries over 64 blocks. One sample of sustained
    // error adds 10 ppm; bound pitch change to 0.5% in either direction.
    let error = depth - i32::try_from(WAIT).unwrap();
    c.average += error - c.average / 64;
    let step =
        UNIT.saturating_add_signed(isize::try_from((c.average / 64).clamp(-500, 500)).unwrap());
    for sample in block {
        let a = c.data[c.head];
        let b = c.data[(c.head + 1) % CAPACITY];
        *sample = a + (b - a) * (c.fraction as f32 / UNIT as f32);
        c.fraction += step;
        let advance = c.fraction / UNIT;
        c.fraction %= UNIT;
        c.head = (c.head + advance) % CAPACITY;
        c.len -= advance;
    }
    depth
}

#[cfg(test)]
mod tests {
    use super::*;

    use hegel::{TestCase, generators as gs};

    fn feed(input: &mut Capture, samples: &[f32]) -> bool {
        // SAFETY: length and base pointer come from the same slice.
        unsafe { push(Some(input), samples.as_ptr(), samples.len()) }
    }

    #[hegel::test(test_cases = 24)]
    fn independent_clocks_keep_live_samples_with_bounded_delay(tc: TestCase) {
        let jitter = tc.draw(
            gs::vecs(gs::integers::<i32>().min_value(-120).max_value(120))
                .min_size(128)
                .max_size(128),
        );
        for delta in [-1, 1] {
            let mut input = create();
            let mut at = 0;
            let mut lag = 0;
            let mut previous = None;
            for period in 0..3000 {
                let next = jitter[period % jitter.len()];
                let count = usize::try_from(480 + delta + next - lag).unwrap();
                lag = next;
                let mut samples = [0.; 721];
                for value in &mut samples[..count] {
                    *value = (at as f32 * 0.03).sin();
                    at += 1;
                }
                assert!(feed(&mut input, &samples[..count]));
                let mut out = [1.; BLOCK];
                let depth = read(Some(&mut input), Some(&mut out));
                if depth == 0 {
                    assert!(previous.is_none() && out == [0.; BLOCK]);
                    continue;
                }
                assert!((750..=2200).contains(&depth));
                let mut energy = 0.;
                for value in out {
                    if let Some(last) = previous {
                        assert!(f32::abs(value - last) < 0.04);
                    }
                    energy += value * value;
                    previous = Some(value);
                }
                assert!(energy > 180.);
            }
            assert!(previous.is_some());
        }
    }

    #[test]
    fn clocks_beyond_the_correction_limit_fail_instead_of_splicing() {
        for n in [474, 486] {
            let mut input = create();
            let mut out = [0.; BLOCK];
            for _ in 0..1500 {
                if !feed(&mut input, &[0.2; 486][..n]) || read(Some(&mut input), Some(&mut out)) < 0
                {
                    break;
                }
            }
            assert_eq!(read(Some(&mut input), Some(&mut out)), -1);
            assert_eq!(out, [0.; BLOCK]);
        }
    }

    #[test]
    fn a_speaker_that_starts_late_gets_the_newest_sound() {
        let mut input = create();
        for n in 0..500_u16 {
            assert!(feed(&mut input, &[f32::from(n) / 1000.; BLOCK]));
        }
        let mut out = [0.; BLOCK];
        let depth = usize::try_from(read(Some(&mut input), Some(&mut out))).unwrap();
        assert!((WAIT..=WAIT + BLOCK).contains(&depth));
        let oldest = u16::try_from(500 - depth / BLOCK).unwrap();
        assert!(
            out[..BLOCK - 4]
                .iter()
                .all(|v| *v == f32::from(oldest) / 1000.)
        );
    }

    #[test]
    fn overflow_holes_and_starvation_retire_the_whole_queue() {
        for fault in 0..3 {
            let mut input = create();
            let samples = [0.5; WAIT];
            let mut out = [0.; BLOCK];
            assert!(feed(&mut input, &samples));
            assert!(read(Some(&mut input), Some(&mut out)) > 0);
            match fault {
                0 => assert!(!feed(&mut input, &[f32::NAN])),
                1 => assert!(!feed(&mut input, &[0.; CAPACITY])),
                _ => assert!(read(Some(&mut input), Some(&mut out)) > 0),
            }
            assert_eq!(read(Some(&mut input), Some(&mut out)), -1);
            assert_eq!(out, [0.; BLOCK]);
            assert!(!feed(&mut input, &samples));
        }
    }
}
