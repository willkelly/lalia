//! Listener-local seat reservations and per-binding voice processing.
//! Reserving positions is a control operation; adding to a bus is not.
use super::BLOCK;
use std::{collections::BTreeMap, f32::consts::FRAC_PI_4};

mod speech;
use speech::{Activity, Duck};

pub type Stereo = [[f32; 2]; BLOCK];
type Id = [u8; 32];
const EDGE: i32 = 36 * 65536;
const MAX_DELAY: usize = 18;

/// Owned for exactly one call. There is deliberately no removal: a
/// handover or a return to this same room reuses the original angle.
pub struct Seats {
    genesis: Id,
    call: Id,
    angles: BTreeMap<Id, i32>,
    sorted: Vec<i32>,
}

impl Seats {
    pub fn new(genesis: Id, call: Id) -> Self {
        Self {
            genesis,
            call,
            angles: BTreeMap::new(),
            sorted: Vec::new(),
        }
    }

    pub fn reserve(&mut self, account: Id) -> Position {
        if let Some(&angle) = self.angles.get(&account) {
            return Position::new(angle);
        }
        // The IDs are already uniformly distributed. Resolve equal gaps
        // locally, without depending on a remote roster or a device key.
        let right = (self.genesis[0] ^ self.call[0] ^ account[0]) & 1 == 1;
        let angle = match self.sorted.as_slice() {
            [] => 0,
            [_] => {
                if right {
                    EDGE
                } else {
                    -EDGE
                }
            }
            [first, _] => {
                if *first == 0 {
                    -EDGE
                } else {
                    EDGE
                }
            }
            angles => {
                let gap = angles
                    .windows(2)
                    .max_by_key(|w| (w[1] - w[0], if right { w[0] } else { -w[0] }))
                    .unwrap();
                gap[0] + (gap[1] - gap[0]) / 2
            }
        };
        self.sorted
            .insert(self.sorted.partition_point(|&n| n < angle), angle);
        self.angles.insert(account, angle);
        Position::new(angle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub degrees: f32,
    pan: [f32; 2],
    delay: usize,
}

impl Position {
    fn new(angle: i32) -> Self {
        // Integer subdivision keeps the tie break exact. Conversion to
        // floating point happens only when building the render coefficients.
        let halves = i16::try_from(angle / 32768).unwrap();
        let remainder = i16::try_from(angle % 32768).unwrap();
        let degrees = f32::from(halves) * 0.5 + f32::from(remainder) / 65536.;
        let pan = FRAC_PI_4 + degrees.to_radians() * 0.5;
        let delay = usize::try_from((angle.abs() * 18 + EDGE / 2) / EDGE).unwrap();
        Self {
            degrees,
            pan: [pan.cos(), pan.sin()],
            delay,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Mono,
    /// Stereo speakers with a verified two-channel echo reference.
    Stereo,
    Headphones,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Silent,
    /// Every output sample is from normal packet decoding.
    Real,
    /// Includes recovery, loss concealment, or the fade into silence.
    /// Never use such a block as evidence of speech.
    Concealed,
}

/// Construct fresh on binding or route change, even when reusing a seat.
/// The delay line and compressor belong to this stream, not the account.
pub struct Talker {
    position: Position,
    layout: Layout,
    delay: [f32; MAX_DELAY],
    cursor: usize,
    compression: f32,
    gain: f32,
    requested: f32,
    activity: Activity,
    // Last contribution in isolation. Never subtract a revoked stream
    // from a rounded sum: cancellation can leave its audio behind.
    contribution: Stereo,
}

impl Talker {
    pub fn new(position: Position, layout: Layout) -> Self {
        Self {
            position,
            layout,
            delay: [0.; MAX_DELAY],
            cursor: 0,
            compression: 1.,
            gain: 1.,
            requested: 1.,
            activity: Activity::default(),
            contribution: [[0.; 2]; BLOCK],
        }
    }

    /// A zero gain is an immediate local mute, including delayed samples.
    pub fn volume(&mut self, value: f32) {
        self.requested = if value.is_finite() {
            value.clamp(0., 2.)
        } else {
            0.
        };
        if self.requested == 0. {
            self.gain = 0.;
            self.contribution.fill([0.; 2]);
            self.delay.fill(0.);
            self.activity = Activity::default();
        }
    }

    /// Mix one mono block into an unbounded floating-point accumulator.
    /// The return value tells the speech detector whether the user hears
    /// this source. Concealment is excluded separately by the jitter state.
    fn add(&mut self, input: &[f32; BLOCK], bus: &mut Stereo) -> bool {
        self.contribution.fill([0.; 2]);
        if self.requested == 0. {
            return false;
        }
        let power = input.iter().map(|v| v * v).sum::<f32>() / 480.;
        if !power.is_finite() {
            self.delay.fill(0.);
            return false;
        }
        let target = compression(power);
        // One-pole attack (8 ms) and release (120 ms) at 48 kHz.
        let alpha = if target < self.compression {
            1. - (-1f32 / 384.).exp()
        } else {
            1. - (-1f32 / 5760.).exp()
        };
        let ramp = (self.requested - self.gain) / 480.;
        let seat = self.position;
        for (&sample, frame) in input.iter().zip(&mut self.contribution) {
            self.compression += (target - self.compression) * alpha;
            self.gain += ramp;
            let voice = sample * self.compression * self.gain;
            if self.layout == Layout::Mono {
                *frame = [voice * std::f32::consts::FRAC_1_SQRT_2; 2];
                continue;
            }
            let mut pair = [voice; 2];
            if self.layout == Layout::Headphones && seat.delay != 0 {
                let far = usize::from(seat.degrees < 0.);
                pair[far] = self.delay[self.cursor];
                self.delay[self.cursor] = voice;
                self.cursor = (self.cursor + 1) % seat.delay;
            }
            *frame = [pair[0] * seat.pan[0], pair[1] * seat.pan[1]];
        }
        sum(bus, &self.contribution);
        self.gain = self.requested;
        true
    }
}

fn sum(bus: &mut Stereo, source: &Stereo) {
    for (frame, pair) in bus.iter_mut().zip(source) {
        frame[0] += pair[0];
        frame[1] += pair[1];
    }
}

/// One local render route. Remote streams accumulate for exactly one
/// block. Capture may trigger the EQ but is never mixed into playback.
pub struct Mixer {
    layout: Layout,
    voices: Stereo,
    media: Stereo,
    speaking: bool,
    local: Activity,
    duck: Duck,
    limiter: Limiter,
}

impl Mixer {
    pub fn new(layout: Layout) -> Self {
        Self {
            layout,
            voices: [[0.; 2]; BLOCK],
            media: [[0.; 2]; BLOCK],
            speaking: false,
            local: Activity::default(),
            duck: Duck::default(),
            limiter: Limiter::default(),
        }
    }

    pub fn remote(&mut self, talker: &mut Talker, source: Source, samples: &[f32; BLOCK]) {
        debug_assert!(talker.layout == self.layout);
        if talker.layout != self.layout || source == Source::Silent {
            talker.delay.fill(0.);
            talker.contribution.fill([0.; 2]);
            talker.activity = Activity::default();
            return;
        }
        let audible = talker.add(samples, &mut self.voices);
        if audible && source == Source::Real {
            self.speaking |= talker.activity.detect(samples);
        } else {
            talker.activity = Activity::default();
        }
    }

    /// `capture` must be post-AEC and present only for an open, current
    /// capture permit. On deafen, call `flush` and pass `None`.
    /// Feed the result, including limiter delay, to playback and AEC.
    pub fn render(&mut self, media: &Stereo, capture: Option<&[f32; BLOCK]>, output: &mut Stereo) {
        if let Some(input) = capture {
            self.speaking |= self.local.detect(input);
        } else {
            self.local = Activity::default();
        }
        self.duck
            .apply(media, self.layout, self.speaking, &mut self.media);
        *output = self.media;
        sum(output, &self.voices);
        self.limiter.process(output);
        self.voices.fill([0.; 2]);
        self.speaking = false;
    }

    /// On revocation discard the invalidated Talker as well. Deafening
    /// or leaving retires all Talkers and releases the dip without hold.
    pub fn flush(&mut self) {
        self.voices.fill([0.; 2]);
        self.speaking = false;
        self.local = Activity::default();
        self.duck.release();
        self.rebuild(std::iter::empty());
    }

    /// Between ticks, after removing a stream, re-prime only from the
    /// surviving streams in their original order and shaped local media.
    pub(crate) fn rebuild<'a>(&mut self, survivors: impl Iterator<Item = &'a Talker>) {
        let mut voices = [[0.; 2]; BLOCK];
        for talker in survivors {
            sum(&mut voices, &talker.contribution);
        }
        self.limiter.flush();
        let mut media = self.media;
        sum(&mut media, &voices);
        self.limiter.process(&mut media);
    }
}

/// -18 dBFS RMS threshold, 6 dB quadratic knee, 3:1 above the knee.
fn compression(power: f32) -> f32 {
    if power <= 0. {
        return 1.;
    }
    let over = 10. * power.log10() + 18.;
    if over <= -3. {
        return 1.;
    }
    let reduction = if over >= 3. {
        over
    } else {
        (over + 3.).powi(2) / 12.
    };
    10f32.powf(-reduction / 30.)
}

#[cfg(test)]
mod tests;

mod limiter;
pub use limiter::Limiter;
