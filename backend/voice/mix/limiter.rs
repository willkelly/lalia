//! Linked output dynamics. Measure the combined signal at eighth-sample
//! intervals, then apply one smooth gain to both channels at device rate.
use super::Stereo;
use std::{collections::VecDeque, f32::consts::PI};

const DELAY: usize = 240;
const TAPS: usize = 40;
const ATTACK: usize = DELAY - TAPS;
// Interpolator group delay is about 20 samples. Reserve all 40 taps
// (even the oldest contributing sample), not just the centre.
const _: () = assert!(ATTACK + TAPS <= DELAY);
const WINDOW: f64 = 200.;
const _: () = assert!(ATTACK == 200);
// -1 dBTP, with 0.3 dB margin for interpolation and gain modulation.
const CEILING: f32 = 0.86099374;

pub struct Limiter {
    kernel: [[f32; TAPS]; 7],
    history: [[f32; 2]; TAPS],
    delay: [[f32; 2]; DELAY],
    cursor: usize,
    // Increasing gains, in arrival order. The front covers the strongest
    // peak still in the delay line. One extra slot for the outgoing sample.
    minima: VecDeque<(usize, f32)>,
    envelope: f32,
    ramp: [f32; ATTACK],
    total: f64,
    index: usize,
}

impl Default for Limiter {
    fn default() -> Self {
        // Hann-windowed sinc, centered between taps 19 and 20. The eighth
        // phase is the input sample itself and needs no interpolation.
        let kernel = std::array::from_fn(|phase| {
            let centre = 19. + f32::from(u8::try_from(phase + 1).unwrap()) * 0.125;
            let mut taps = std::array::from_fn(|i| {
                let x = PI * (f32::from(u8::try_from(i).unwrap()) - centre);
                x.sin() / x * (1. + (x / 20.).cos()) * 0.5
            });
            let sum = taps.iter().sum::<f32>();
            for tap in &mut taps {
                *tap /= sum;
            }
            taps
        });
        Self {
            kernel,
            history: [[0.; 2]; TAPS],
            delay: [[0.; 2]; DELAY],
            cursor: 0,
            minima: VecDeque::with_capacity(DELAY + 1),
            envelope: 1.,
            ramp: [1.; ATTACK],
            total: WINDOW,
            index: 0,
        }
    }
}

impl Limiter {
    pub const LATENCY: usize = DELAY;

    /// Discard already mixed samples on any revocation, even if other
    /// streams remain active. No previously mixed tail can be recovered.
    pub fn flush(&mut self) {
        self.history.fill([0.; 2]);
        self.delay.fill([0.; 2]);
        self.minima.clear();
        self.envelope = 1.;
        self.ramp.fill(1.);
        self.total = WINDOW;
    }

    fn peak(&mut self, input: [f32; 2]) -> f32 {
        self.history.copy_within(1.., 0);
        self.history[TAPS - 1] = input;
        let mut peak = input[0].abs().max(input[1].abs());
        for taps in &self.kernel {
            let mut pair = [0.; 2];
            for (frame, &coeff) in self.history.iter().zip(taps) {
                pair[0] += frame[0] * coeff;
                pair[1] += frame[1] * coeff;
            }
            peak = peak.max(pair[0].abs()).max(pair[1].abs());
        }
        peak
    }

    pub fn process(&mut self, bus: &mut Stereo) {
        for frame in bus {
            // Reject both channels together. Bound the interpolator's
            // input far above any legitimate full-scale mesh overlap.
            if !frame.iter().all(|v| v.abs() <= 65_536.) {
                *frame = [0.; 2];
            }
            let peak = self.peak(*frame);
            let required = if peak > CEILING { CEILING / peak } else { 1. };
            let slot = self.cursor;
            // Include the outgoing sample itself in the minimum before
            // recycling its slot, even for an isolated impulse.
            let limit = self
                .minima
                .front()
                .map_or(required, |&(_, gain)| gain.min(required));
            if self.minima.front().is_some_and(|&(i, _)| i == slot) {
                self.minima.pop_front();
            }
            while self
                .minima
                .back()
                .is_some_and(|&(_, gain)| gain >= required)
            {
                self.minima.pop_back();
            }
            self.minima.push_back((slot, required));
            // A 100 ms release followed by a boxcar attack. All samples
            // contributing to a peak are still in the delay line when
            // the attack completes, even for the oldest sinc tap.
            let release = ((1. - self.envelope) / 4800.).max(f32::EPSILON);
            self.envelope = (self.envelope + release).min(limit);
            self.total += f64::from(self.envelope) - f64::from(self.ramp[self.index]);
            self.ramp[self.index] = self.envelope;
            self.index = (self.index + 1) % ATTACK;
            // Round once at the output, never inside the running sum.
            let gain = (self.total / WINDOW).clamp(0., 1.) as f32;
            let delayed = std::mem::replace(&mut self.delay[slot], *frame);
            *frame = [delayed[0] * gain, delayed[1] * gain];
            self.cursor = (slot + 1) % DELAY;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BLOCK,
        mix::{Layout, Seats, Talker},
    };

    #[test]
    fn isolated_peak_at_a_block_boundary_and_return_to_unity() {
        let mut limiter = Limiter::default();
        let mut bus = [[0.; 2]; BLOCK];
        bus[BLOCK - 1] = [65536., -32768.];
        limiter.process(&mut bus);
        bus.fill([0.; 2]);
        limiter.process(&mut bus);
        assert_eq!(bus[239], [CEILING, -0.5 * CEILING]);
        for _ in 0..100 {
            bus.fill([0.1, -0.1]);
            limiter.process(&mut bus);
        }
        assert_eq!(bus, [[0.1, -0.1]; BLOCK]);
    }

    #[test]
    fn exact_latency_unity_and_immediate_purge_of_both_channels() {
        let mut limiter = Limiter::default();
        let mut bus = [[0.; 2]; BLOCK];
        bus[0] = [0.12, -0.08];
        bus[BLOCK - 1] = [1., -1.];
        limiter.process(&mut bus);
        assert_eq!(bus[240], [0.12, -0.08]);
        bus[240] = [0.; 2];
        assert_eq!(bus, [[0.; 2]; BLOCK]);
        limiter.flush();
        bus[0] = [f32::NAN, 0.5];
        bus[1] = [f32::MAX, f32::INFINITY];
        limiter.process(&mut bus);
        assert_eq!(bus, [[0.; 2]; BLOCK]);
    }

    #[test]
    fn intersample_peaks_drive_both_channels_with_one_gain() {
        let mut limiter = Limiter::default();
        // At Fs/4 this has a continuous peak sqrt(2) times the sample
        // peak. A sample-only limiter would leave the input unchanged.
        for n in 0..5 {
            let mut bus = std::array::from_fn(|i| {
                let a = if i % 4 < 2 { 0.82 } else { -0.82 };
                [a, -0.25 * a]
            });
            limiter.process(&mut bus);
            for frame in bus {
                assert_eq!(frame[1], -0.25 * frame[0]);
                assert!(frame[0].abs() * std::f32::consts::SQRT_2 <= 0.89126);
                if n >= 2 {
                    assert!(frame[0].abs() > 0.56);
                }
            }
        }
    }

    #[test]
    fn fifteen_full_scale_onsets_plus_media_stay_below_minus_one_dbtp() {
        let mut seats = Seats::new([1; 32], [2; 32]);
        let mut talkers: Vec<_> = (0..15)
            .map(|id| {
                let mut t = Talker::new(seats.reserve([id; 32]), Layout::Headphones);
                t.volume(2.);
                t.add(&[0.; BLOCK], &mut [[0.; 2]; BLOCK]);
                t
            })
            .collect();
        let mut limiter = Limiter::default();
        let mut rendered = Vec::new();
        for n in 0..8 {
            let mut bus = [[0.; 2]; BLOCK];
            if n < 6 {
                let signal = std::array::from_fn(|i| if i % 4 < 2 { 1. } else { -1. });
                for talker in &mut talkers {
                    talker.add(&signal, &mut bus);
                }
                for (frame, v) in bus.iter_mut().zip(signal) {
                    frame[0] += v;
                    frame[1] -= v;
                }
                if n == 0 {
                    assert!(bus[0][0] > 10.);
                }
            }
            limiter.process(&mut bus);
            rendered.extend(bus);
        }
        let db = reconstructed(&rendered);
        println!("15 full-scale voices plus media: {db:.3} dBTP");
        assert!((-2.5..=-1.).contains(&db), "{db} dBTP");
    }

    #[test]
    fn off_grid_high_frequency_peaks_remain_below_minus_one_dbtp() {
        let mut worst = f64::NEG_INFINITY;
        for hz in [12000., 13500., 16000., 18000., 19200., 20000.] {
            for phase in 0..12 {
                let mut limiter = Limiter::default();
                let mut rendered = Vec::new();
                for n in 0..4 {
                    let mut bus = std::array::from_fn(|i| {
                        if n == 3 {
                            return [0.; 2];
                        }
                        let time = f64::from(u16::try_from(n * BLOCK + i).unwrap()) / 48000.;
                        let x = std::f64::consts::TAU * (time * hz + f64::from(phase) / 48.);
                        let sample = (2. * x.sin()) as f32;
                        [sample, -sample * 0.3]
                    });
                    limiter.process(&mut bus);
                    rendered.extend(bus);
                }
                worst = worst.max(reconstructed(&rendered));
            }
        }
        println!("Worst 12–20 kHz phase sweep: {worst:.3} dBTP");
        assert!(worst <= -1., "{worst} dBTP");
    }

    // Independent 16x, 48-tap Blackman-windowed reconstruction.
    fn reconstructed(rendered: &[[f32; 2]]) -> f64 {
        let mut peak = 0f64;
        for phase in 0..16 {
            let taps: [f64; 48] = std::array::from_fn(|i| {
                let x = std::f64::consts::PI
                    * (f64::from(u8::try_from(i).unwrap()) - 23. - f64::from(phase) / 16.);
                if x == 0. {
                    1.
                } else {
                    x.sin() / x * (0.42 + 0.5 * (x / 24.).cos() + 0.08 * (x / 12.).cos())
                }
            });
            for window in rendered.windows(48) {
                for ear in 0..2 {
                    let sample: f64 = window
                        .iter()
                        .zip(taps)
                        .map(|(f, c)| f64::from(f[ear]) * c)
                        .sum();
                    peak = peak.max(sample.abs());
                }
            }
        }
        20. * peak.log10()
    }
}
