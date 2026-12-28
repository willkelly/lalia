//! Play on the speaker's clock. Only the echo canceller gets this copy
//! on the microphone's clock. Neither clock waits for the other.
use crate::BLOCK;

pub(super) const OPEN: usize = 5;
// Half a second of measured delay, the opening history and interpolation.
const CAPACITY: usize = (50 + OPEN + 1) * BLOCK;
const UNIT: i64 = 100_000;
const STEP: i64 = BLOCK as i64;

#[derive(Default)]
struct Cursor {
    next: i64,
    average: i64,
    waiting: bool,
}

pub(super) struct Reference {
    data: Box<[f32]>,
    end: i64,
    cursor: Option<Cursor>,
}

impl Reference {
    pub(super) fn new() -> Self {
        Self {
            data: vec![0.; CAPACITY].into_boxed_slice(),
            end: 0,
            cursor: None,
        }
    }

    pub(super) fn clear(&mut self) {
        self.end = 0;
        self.cursor = None;
    }

    pub(super) fn played(&mut self, samples: &[f32; BLOCK]) {
        let start = (self.end % CAPACITY as i64) as usize;
        self.data[start..start + BLOCK].copy_from_slice(samples);
        self.end += STEP;
    }

    fn at(&self, index: i64) -> f32 {
        if index < 0 || index >= self.end || self.end - index > CAPACITY as i64 {
            return 0.;
        }
        self.data[(index % CAPACITY as i64) as usize]
    }

    /// Age of the selected block, measured back from the latest write.
    /// Only the remaining delay belongs to the canceller. At opening, also
    /// give it the preceding four blocks, including any silence.
    pub(super) fn read(
        &mut self,
        delay_us: i64,
        opening: bool,
        out: &mut [[f32; BLOCK]; OPEN],
    ) -> i32 {
        if self.end == 0 {
            out.fill([0.; BLOCK]);
            return 0;
        }
        let delay = delay_us * 48 / 1000;
        // Keep two blocks of lead for the canceller when available. The
        // tail of a burst waits in the ring instead of going to AEC at once.
        let newest = self.end - STEP;
        let want = newest - (delay - 2 * STEP).max(0);
        let mut cursor = self.cursor.take().filter(|_| !opening).unwrap_or(Cursor {
            next: want * UNIT,
            ..Cursor::default()
        });
        let mut start = cursor.next.div_euclid(UNIT);
        let error = want - start;
        // After a gap in reading, take only recent sound. Never turn back
        // to replay a block when the speaker has stopped advancing.
        if error > 2 * STEP {
            start = want;
            cursor.next = start * UNIT;
            cursor.average = 0;
        } else if error < -2 * STEP || start >= self.end {
            out.fill([0.; BLOCK]);
            // At short delays the microphone can run just before the
            // next write. Wait one block at the first unread sample. A
            // second miss is a stop, so forget the history as well.
            if error >= -2 * STEP && !cursor.waiting {
                cursor.waiting = true;
                self.cursor = Some(cursor);
            } else {
                self.clear();
            }
            return 0;
        } else {
            // Smooth fragment boundaries over 64 blocks. Ten ppm per
            // sample of sustained error, limited to 0.5% in either direction.
            cursor.average += error - cursor.average / 64;
        }
        if opening {
            for (i, sample) in out[..OPEN - 1].iter_mut().flatten().rev().enumerate() {
                *sample = self.at(start - 1 - i as i64);
            }
        }
        let step = UNIT + (cursor.average / 64).clamp(-500, 500);
        for sample in &mut out[OPEN - 1] {
            let at = cursor.next.div_euclid(UNIT);
            let fraction = cursor.next.rem_euclid(UNIT) as f32 / UNIT as f32;
            let a = self.at(at);
            *sample = a + (self.at(at + 1) - a) * fraction;
            cursor.next += step;
        }
        // A fractional step may have left less than a block. The silent
        // tail hasn't consumed any part of the following write.
        cursor.next = cursor.next.min(self.end * UNIT);
        cursor.waiting = false;
        self.cursor = Some(cursor);
        i32::try_from(((newest - start).clamp(0, delay) + 24) / 48).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    #[hegel::test(test_cases = 24)]
    fn independent_clocks_keep_live_samples_with_bounded_delay(tc: TestCase) {
        let queued = tc.draw(gs::integers::<i64>().min_value(0).max_value(5));
        let late = tc.draw(gs::vecs(gs::booleans()).min_size(128).max_size(128));
        // When two callbacks trade places we get two reads, then two
        // writes. Even with no spare block, the first write must be heard.
        let mut reference = Reference::new();
        let mut out = [[0.; BLOCK]; OPEN];
        let mut previous = None;
        let mut missing = 0;
        for n in 0..8 {
            reference.played(&[n as f32 / 256.; BLOCK]);
        }
        for (n, after) in [false, true, false].into_iter().chain(late).enumerate() {
            let sound = [(n + 8) as f32 / 256.; BLOCK];
            if !after {
                reference.played(&sound);
            }
            let delay = (queued + i64::from(!after)) * 10_000;
            let age = reference.read(delay, n == 0, &mut out);
            assert!((0..=delay / 1000).contains(&i64::from(age)));
            if after {
                reference.played(&sound);
            }
            let marker = out[OPEN - 1][BLOCK / 2] * 256.;
            if marker == 0. {
                missing += 1;
                assert!(missing <= 1, "repeated silence at {n}, queue {queued}");
            } else {
                if let Some(last) = previous {
                    assert_eq!(marker, last + 1., "block {n}, queue {queued}");
                }
                previous = Some(marker);
            }
        }
        let jitter = tc.draw(
            gs::vecs(gs::integers::<i64>().min_value(-120).max_value(120))
                .min_size(128)
                .max_size(128),
        );
        for delta in [-1, 1] {
            let mut reference = Reference::new();
            let mut out = [[0.; BLOCK]; OPEN];
            let mut previous = None;
            let mut written = 0;
            for period in 0..3000 {
                let played = (period + 8) * (STEP + delta);
                // Whole writes on the other clock; the measurement of the
                // queue can be off by part of a fragment either way.
                while written < played + 5 * STEP {
                    let samples =
                        std::array::from_fn(|i| ((written + i as i64) as f32 * 0.03).sin());
                    reference.played(&samples);
                    written += STEP;
                }
                let delay = written - played + jitter[period as usize % jitter.len()];
                let age = reference.read(delay * 1000 / 48, period == 0, &mut out);
                assert!((10..=30).contains(&(delay / 48 - i64::from(age))));
                let mut energy = 0.;
                for value in out[OPEN - 1] {
                    if let Some(last) = previous {
                        assert!(f32::abs(value - last) < 0.04);
                    }
                    energy += value * value;
                    previous = Some(value);
                }
                assert!(energy > 180.);
            }
        }
    }

    #[test]
    fn opening_takes_the_latest_five_blocks_at_the_measured_position() {
        let mut reference = Reference::new();
        for n in 0..500_u16 {
            reference.played(&[f32::from(n) / 1000.; BLOCK]);
        }
        let mut out = [[0.; BLOCK]; OPEN];
        assert_eq!(reference.read(60_000, true, &mut out), 40);
        for (block, n) in out.iter().zip(491..=495_u16) {
            assert_eq!(block, &[f32::from(n) / 1000.; BLOCK]);
        }
    }

    #[test]
    fn a_stopped_speaker_never_repeats_a_block() {
        let mut reference = Reference::new();
        let mut out = [[0.; BLOCK]; OPEN];
        for n in 1..=8_u16 {
            reference.played(&[f32::from(n) / 10.; BLOCK]);
        }
        for n in 4..=8_u16 {
            let delay = 60_000 - i64::from(n - 4) * 10_000;
            reference.read(delay, n == 4, &mut out);
            assert_eq!(out[OPEN - 1], [f32::from(n) / 10.; BLOCK]);
        }
        for _ in 0..100 {
            reference.read(20_000, false, &mut out);
            assert_eq!(out[OPEN - 1], [0.; BLOCK]);
        }
    }

    #[test]
    fn a_new_route_keeps_neither_old_sound_nor_drift() {
        let mut reference = Reference::new();
        let mut out = [[0.; BLOCK]; OPEN];
        for n in 0..50 {
            reference.played(&[0.7; BLOCK]);
            reference.read(40_000 + n * 100, n == 0, &mut out);
        }
        assert_ne!(reference.cursor.as_ref().unwrap().average, 0);
        reference.clear();
        reference.played(&[0.2; BLOCK]);
        assert_eq!(reference.read(10_000, true, &mut out), 0);
        assert_eq!(out[..OPEN - 1], [[0.; BLOCK]; OPEN - 1]);
        assert_eq!(out[OPEN - 1], [0.2; BLOCK]);
        assert_eq!(reference.cursor.as_ref().unwrap().average, 0);
    }
}
