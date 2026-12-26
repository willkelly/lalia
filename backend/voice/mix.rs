//! What I hear: each voice at its place, a film, and the loudness of all.
use super::BLOCK;
use std::f32::consts::FRAC_PI_4;

mod speech;
use speech::{Activity, Duck};

pub type Stereo = [[f32; 2]; BLOCK];
/// The farther ear hears a voice later, by so many samples at most.
const LATEST: f32 = 30.;
const HISTORY: usize = 32;

/// Where a voice is heard, in degrees. On the way to another place it moves
/// evenly from block to block, so that nothing in the sound jumps.
#[derive(Clone, Copy, Default)]
struct Place {
    at: f32,
    to: f32,
    step: f32,
}

/// For the left and the right ear.
struct Ears {
    gain: [f32; 2],
    late: [f32; 2],
}

impl Place {
    /// 50 ms for the smallest way and 250 ms for the widest.
    fn head(&mut self, to: f32) {
        if self.to.to_bits() != to.to_bits() {
            self.to = to;
            let way = to - self.at;
            self.step = way / (5. + 20. * way.abs() / 180.);
        }
    }

    /// Nobody hears the way.
    fn jump(&mut self) {
        self.at = self.to;
    }

    fn advance(&mut self) {
        if (self.to - self.at).abs() <= self.step.abs() {
            self.at = self.to;
        } else {
            self.at += self.step;
        }
    }

    /// Both ears together are equally loud at every place.
    fn ears(&self) -> Ears {
        let pan = FRAC_PI_4 + self.at.to_radians() * 0.5;
        let late = |side: f32| (side * self.at / 2.).clamp(0., LATEST);
        Ears {
            gain: [pan.cos(), pan.sin()],
            late: [late(1.), late(-1.)],
        }
    }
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

/// The newest sample is at the cursor.
struct History {
    samples: [f32; HISTORY],
    cursor: usize,
}

impl History {
    fn push(&mut self, sample: f32) {
        self.cursor = (self.cursor + 1) % HISTORY;
        self.samples[self.cursor] = sample;
    }

    /// So many samples ago, which can lie between two of them.
    fn earlier(&self, late: f32) -> f32 {
        let whole = late as usize;
        let sample = |n| self.samples[(self.cursor + HISTORY - n) % HISTORY];
        let part = late - whole as f32;
        sample(whole) * (1. - part) + sample(whole + 1) * part
    }
}

/// Construct fresh on binding or route change. The delay line and compressor
/// belong to this stream, not to the person.
pub struct Talker {
    chosen: f32,
    place: Place,
    history: History,
    compression: f32,
    gain: f32,
    requested: f32,
    activity: Activity,
    // Last contribution in isolation. Never subtract a revoked stream
    // from a rounded sum: cancellation can leave its audio behind.
    contribution: Stereo,
}

impl Default for Talker {
    fn default() -> Self {
        Self {
            chosen: 0.,
            place: Place::default(),
            history: History {
                samples: [0.; HISTORY],
                cursor: 0,
            },
            compression: 1.,
            gain: 1.,
            requested: 1.,
            activity: Activity::default(),
            contribution: [[0.; 2]; BLOCK],
        }
    }
}

impl Talker {
    /// In degrees. It counts while positional audio is on.
    pub fn place(&mut self, degrees: i8) {
        self.chosen = f32::from(degrees);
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
            self.history.samples.fill(0.);
            self.activity = Activity::default();
        }
    }

    /// Mix one mono block into an unbounded floating-point accumulator.
    /// The return value tells the speech detector whether the user hears
    /// this source. Concealment is excluded separately by the jitter state.
    fn add(&mut self, input: &[f32; BLOCK], bus: &mut Stereo) -> bool {
        self.contribution.fill([0.; 2]);
        if self.requested == 0. {
            self.place.jump();
            return false;
        }
        let power = input.iter().map(|v| v * v).sum::<f32>() / 480.;
        if !power.is_finite() {
            self.history.samples.fill(0.);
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
        let from = self.place.ears();
        self.place.advance();
        let to = self.place.ears();
        for (i, (&sample, frame)) in input.iter().zip(&mut self.contribution).enumerate() {
            self.compression += (target - self.compression) * alpha;
            self.gain += ramp;
            let voice = sample * LIFT * self.compression * self.gain;
            self.history.push(voice);
            let part = (i + 1) as f32 / BLOCK as f32;
            for (ear, out) in frame.iter_mut().enumerate() {
                let between = |a: [f32; 2], b: [f32; 2]| a[ear] + (b[ear] - a[ear]) * part;
                *out =
                    self.history.earlier(between(from.late, to.late)) * between(from.gain, to.gain);
            }
        }
        sum(bus, &self.contribution);
        self.gain = self.requested;
        true
    }
}

/// Loudspeakers play softer while I talk, so that their echo leaves my voice
/// alone. Each block of my sound asks for it anew: whatever ends a press, the
/// loudness comes back by itself.
struct Yield {
    /// For each sample of the last block.
    gains: [f32; BLOCK],
}

impl Default for Yield {
    fn default() -> Self {
        Self { gains: [1.; BLOCK] }
    }
}

impl Yield {
    /// 6 dB, 50 ms down and 200 ms up.
    const SOFT: f32 = 0.5;
    const DOWN: f32 = (1. - Self::SOFT) / 2400.;
    const UP: f32 = (1. - Self::SOFT) / 9600.;

    fn advance(&mut self, soft: bool) {
        let mut now = self.gains[BLOCK - 1];
        for gain in &mut self.gains {
            now = if soft {
                (now - Self::DOWN).max(Self::SOFT)
            } else {
                (now + Self::UP).min(1.)
            };
            *gain = now;
        }
    }

    fn apply(&self, bus: &mut Stereo) {
        for (frame, gain) in bus.iter_mut().zip(self.gains) {
            *frame = frame.map(|v| v * gain);
        }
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
    /// Without it everyone is in the middle. A film keeps its two channels.
    pub positional: bool,
    voices: Stereo,
    media: Stereo,
    speaking: bool,
    local: Activity,
    duck: Duck,
    yields: Yield,
    limiter: Limiter,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            positional: false,
            voices: [[0.; 2]; BLOCK],
            media: [[0.; 2]; BLOCK],
            speaking: false,
            local: Activity::default(),
            duck: Duck::default(),
            yields: Yield::default(),
            limiter: Limiter::default(),
        }
    }
}

impl Mixer {
    pub fn remote(&mut self, talker: &mut Talker, source: Source, samples: &[f32; BLOCK]) {
        talker
            .place
            .head(if self.positional { talker.chosen } else { 0. });
        if source == Source::Silent {
            talker.place.jump();
            talker.history.samples.fill(0.);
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
    /// capture permit.
    /// Feed the result, including limiter delay, to playback and AEC.
    /// With `echoes`, everything is softer while the microphone is open, and
    /// my voice needs no other room.
    pub fn render(
        &mut self,
        media: &Stereo,
        capture: Option<&[f32; BLOCK]>,
        echoes: bool,
        output: &mut Stereo,
    ) {
        if let Some(input) = capture.filter(|_| !echoes) {
            self.speaking |= self.local.detect(input);
        } else {
            self.local = Activity::default();
        }
        self.duck.apply(media, self.speaking, &mut self.media);
        *output = self.media;
        sum(output, &self.voices);
        self.yields.advance(echoes && capture.is_some());
        self.yields.apply(output);
        self.limiter.process(output);
        self.voices.fill([0.; 2]);
        self.speaking = false;
    }

    /// Between ticks, after removing a stream, re-prime only from the
    /// surviving streams in their original order and shaped local media.
    pub fn rebuild<'a>(&mut self, survivors: impl Iterator<Item = &'a Talker>) {
        let mut voices = [[0.; 2]; BLOCK];
        for talker in survivors {
            sum(&mut voices, &talker.contribution);
        }
        self.limiter.flush();
        let mut media = self.media;
        sum(&mut media, &voices);
        self.yields.apply(&mut media);
        self.limiter.process(&mut media);
    }
}

/// A voice comes at about -24 dBFS while it speaks, and one in front loses
/// 3 dB in each ear, which is far below other sound of a computer. 6 dB more
/// leave three voices and a film almost untouched by the limiter, and room for
/// a person's volume of 200 %. With 9 dB it works in every fourth moment.
pub(crate) const LIFT: f32 = 2.;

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
