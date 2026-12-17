//! Speech evidence is local to one audible source. The EQ envelope is
//! shared by the whole media bus, independent of the number of speakers.
use super::{BLOCK, Layout, Stereo};
use std::f32::consts::TAU;

const N: usize = 80;
const FLOOR: f32 = 1e-6;

pub(super) struct Activity {
    history: [f32; 2 * N],
    low: f32,
    floor: f32,
    run: usize,
    features: [(f32, f32); 6],
}

impl Default for Activity {
    fn default() -> Self {
        Self {
            history: [0.; 2 * N],
            low: 0.,
            floor: FLOOR,
            run: 0,
            features: [(0., 0.); 6],
        }
    }
}

impl Activity {
    pub(super) fn detect(&mut self, block: &[f32; BLOCK]) -> bool {
        if !block.iter().all(|v| v.is_finite()) {
            *self = Self::default();
            return false;
        }
        // Six-sample averaging and a DC blocker at 8 kHz keep this
        // sidechain cheap. These samples never reach the listener.
        self.history.copy_within(N.., 0);
        for (out, chunk) in self.history[N..].iter_mut().zip(block.as_chunks::<6>().0) {
            let v = chunk.iter().map(|x| x.clamp(-1., 1.)).sum::<f32>() / 6.;
            self.low += 0.14 * (v - self.low);
            *out = v - self.low;
        }
        let now = &self.history[N..];
        if self.low.abs() < 1e-20 {
            self.low = 0.;
        }
        let power = now.iter().map(|v| v * v).sum::<f32>() / 80.;
        let above = power > self.floor * 5.;
        // Normalized autocorrelation over 100–400 Hz. A tonal signal
        // passes this check too; require changing spectral shape below.
        let voiced = above
            && (20..=N).any(|lag| {
                let earlier = &self.history[N - lag..2 * N - lag];
                let mut product = 0.;
                let mut energy = 0.;
                for (&a, &b) in now.iter().zip(earlier) {
                    product += a * b;
                    energy += b * b;
                }
                product > 0. && product * product > 0.6 * power * 80. * energy
            });
        if !voiced {
            // Track background quickly on falling levels, slowly on
            // rises. Do not train on an isolated onset or voiced audio.
            let rate = if power < self.floor { 0.15 } else { 0.005 };
            self.floor = (self.floor + rate * (power - self.floor)).max(FLOOR);
            self.run = 0;
            return false;
        }
        // The ratio of first-difference to signal energy weights upper
        // harmonics independently of level. Look for both spectral and
        // syllabic modulation across six consecutive voiced blocks.
        let shape = now.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / (power * 80.);
        self.features.rotate_left(1);
        self.features[5] = (power, shape);
        self.run = (self.run + 1).min(6);
        if self.run < 6 {
            return false;
        }
        let (mut quiet, mut loud, mut dark, mut bright) = (power, power, shape, shape);
        for (p, s) in self.features {
            quiet = quiet.min(p);
            loud = loud.max(p);
            dark = dark.min(s);
            bright = bright.max(s);
        }
        loud > quiet * 1.8 && bright > dark * 1.25 && bright > 0.08
    }
}

/// Fixed RBJ peaking section; interpolate dry/wet, not coefficients,
/// so fast changes never move the poles or reset the filter state.
pub(super) struct Duck {
    b: [f32; 3],
    a: [f32; 2],
    state: [[f32; 2]; 2],
    wet: u16,
    hold: u16,
}

impl Default for Duck {
    fn default() -> Self {
        let w = TAU * 1600. / 48000.;
        let alpha = w.sin() / (2. * 0.35);
        let gain = 10f32.powf(-5. / 40.);
        let d = 1. + alpha / gain;
        let middle = -2. * w.cos() / d;
        Self {
            b: [(1. + alpha * gain) / d, middle, (1. - alpha * gain) / d],
            a: [middle, (1. - alpha / gain) / d],
            state: [[0.; 2]; 2],
            wet: 0,
            hold: 0,
        }
    }
}

impl Duck {
    pub(super) fn release(&mut self) {
        self.hold = 0;
    }

    pub(super) fn apply(
        &mut self,
        media: &Stereo,
        layout: Layout,
        speech: bool,
        output: &mut Stereo,
    ) {
        // 33,600 is a common multiple of the attack (960 samples) and
        // release (16,800), so interrupted ramps never overshoot unity.
        for (&input, frame) in media.iter().zip(output) {
            if speech {
                self.hold = 7200;
                self.wet = (self.wet + 35).min(33600);
            } else if self.hold != 0 {
                self.hold -= 1;
            } else {
                self.wet = self.wet.saturating_sub(2);
            }
            let mix = f32::from(self.wet) / 33600.;
            let pair = if !input.iter().all(|v| v.abs() <= 65536.) {
                self.state = [[0.; 2]; 2];
                [0.; 2]
            } else if layout == Layout::Mono {
                [(input[0] + input[1]) * 0.5; 2]
            } else {
                input
            };
            for ((out, delay), x) in frame.iter_mut().zip(&mut self.state).zip(pair) {
                let y = self.b[0] * x + delay[0];
                delay[0] = self.b[1] * x - self.a[0] * y + delay[1];
                delay[1] = self.b[2] * x - self.a[1] * y;
                *out = x + (y - x) * mix;
            }
        }
        for value in self.state.iter_mut().flatten() {
            if value.abs() < 1e-20 {
                *value = 0.;
            }
        }
    }
}

#[cfg(test)]
mod tests;
