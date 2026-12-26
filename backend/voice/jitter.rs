//! One decoder and playout clock per binding. There is one clock: a packet
//! arrives at the render position where the speaker is at that moment. So
//! the queue follows an uneven network and an uneven speaker alike.
use super::{
    BLOCK, FRAME, SHARED,
    codec::{Decoder, Error, Input, Sample},
};

/// 320 ms: what waits, and what comes at once after the network stood still.
const LIMIT: usize = 16;
const PERIOD: u64 = 960;
const UNIT: u16 = 10_000;
/// 50 dB below the loudest.
const QUIET: f32 = 0.003;
/// 5 ms from what was made up to what was said.
const JOINT: u16 = 240;

#[cfg(test)]
mod tests;

pub use super::mix::Source;

struct Packet {
    sequence: u32,
    data: [u8; SHARED],
    len: usize,
}

impl Packet {
    fn bytes(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

pub struct Playout<S = f32> {
    decoder: Decoder<S>,
    // Sorted and preallocated; never more than LIMIT.
    packets: Vec<Packet>,
    priming: Option<u64>,
    latest: Option<(u32, u64)>,
    // Timing includes late arrivals, even after PLC has run out.
    observed: Option<(u32, u64)>,
    /// A turn starts with some packets at once. That is no uneven network.
    starts: bool,
    next: Option<u32>,
    /// The last packet that was decoded.
    decoded: Option<u32>,
    /// Packets were left out. What the decoder knows of the past would
    /// distort the next word.
    jumped: bool,
    clock: Option<u64>,
    variation: u64,
    target: usize,
    missing: usize,
    frame: [S; FRAME],
    cursor: usize,
    previous: S,
    previous_concealed: bool,
    fraction: u16,
    step: u16,
    /// How it follows the other clock: so many samples off for twice the
    /// speed, and at most so many parts of `UNIT` faster or slower.
    follows: (u64, u16),
}

impl Playout {
    /// For a voice.
    pub fn new() -> Result<Self, Error> {
        Ok(Self::with(Decoder::new()?, (96_000, 50)))
    }
}

impl Playout<[f32; 2]> {
    /// For the sound of an app. In music one hears a change of speed, so it
    /// is a tenth of a percent at most. Two clocks differ by less.
    pub fn stereo() -> Result<Self, Error> {
        Ok(Self::with(Decoder::stereo()?, (960_000, 10)))
    }
}

impl<S: Sample> Playout<S> {
    fn with(decoder: Decoder<S>, follows: (u64, u16)) -> Self {
        Self {
            decoder,
            packets: Vec::with_capacity(LIMIT),
            priming: None,
            latest: None,
            observed: None,
            starts: false,
            next: None,
            decoded: None,
            jumped: false,
            clock: None,
            variation: 0,
            target: 2,
            missing: 0,
            frame: [S::default(); FRAME],
            cursor: FRAME,
            previous: S::default(),
            previous_concealed: false,
            fraction: 0,
            step: UNIT,
            follows,
        }
    }

    pub fn buffered(&self) -> usize {
        self.packets.len()
    }
    pub fn target_packets(&self) -> usize {
        self.target
    }

    /// Flush pending audio without making already played sequences eligible
    /// again. A replacement binding always gets its own new instance.
    pub fn flush(&mut self) {
        self.observed = None;
        self.reset_playout();
    }

    fn reset_playout(&mut self) {
        if let Some((seq, _)) = self.latest {
            self.next = Some(self.next.unwrap_or(0).max(seq.saturating_add(1)));
        }
        self.packets.clear();
        self.priming = None;
        self.latest = None;
        self.clock = None;
        self.missing = 0;
        self.frame.fill(S::default());
        self.cursor = FRAME;
        self.previous = S::default();
        self.previous_concealed = false;
        self.fraction = 0;
        self.step = UNIT;
        self.jumped = true;
    }

    /// The speaker stood still. Go on with the newest sound when it wakes up.
    pub fn catch_up(&mut self) {
        let extra = (self.packets.len() + 1).saturating_sub(self.target);
        // That says nothing about how the next packets will come.
        self.observed = None;
        self.drop_oldest(extra);
    }

    fn drop_oldest(&mut self, n: usize) {
        if let Some(last) = self.packets.drain(..n).next_back() {
            self.next = Some(last.sequence + 1);
            self.jumped = true;
        }
    }

    fn decode(&mut self, packet: &Packet) -> Result<(), Error> {
        let next = self.decoded.and_then(|last| last.checked_add(1)) == Some(packet.sequence);
        self.decoded = Some(packet.sequence);
        let joint = if next {
            // After a pause the last sound faded away before its end.
            self.decoder.go_back() | self.jumped
        } else {
            self.after_jump()?;
            false
        };
        self.jumped = false;
        self.decoder
            .decode(Input::Packet(packet.bytes()), &mut self.frame)?;
        if joint {
            let step = self.previous.with(self.frame[0], |a, b| a - b);
            for (left, sample) in (1..=JOINT).rev().zip(&mut self.frame) {
                *sample = sample.with(step, |x, y| x + y * f32::from(left) / f32::from(JOINT));
            }
        }
        Ok(())
    }

    fn after_jump(&mut self) -> Result<(), Error> {
        if std::mem::take(&mut self.jumped) {
            self.decoder.reset()?;
        }
        Ok(())
    }

    fn observe(&mut self, sequence: u32, arrival: u64) {
        if let Some((prior, time)) = self.observed {
            if sequence <= prior {
                return;
            }
            let distance = u64::from(sequence - prior);
            // Large sequence gaps can be intentional (mute). For small
            // gaps, even packets too late to play are timing evidence.
            let near = distance <= u64::try_from(self.target + 1).unwrap();
            let passed = arrival.saturating_sub(time);
            self.starts = !near || self.starts && passed < PERIOD / 2;
            if !self.starts {
                let delta = passed.abs_diff(PERIOD * distance).min(8 * PERIOD);
                self.variation = (15 * self.variation + delta) / 16;
                let wanted =
                    usize::try_from((PERIOD + 4 * self.variation).div_ceil(PERIOD)).unwrap();
                self.target = wanted
                    .clamp(self.target.saturating_sub(1), self.target + 1)
                    .clamp(1, 6);
            }
        } else {
            self.starts = true;
        }
        self.observed = Some((sequence, arrival));
    }

    /// Return false for old packets and duplicates.
    pub fn push(&mut self, sequence: u32, arrival: u64, data: &[u8]) -> Result<bool, Error> {
        if sequence == u32::MAX {
            return Ok(false);
        }
        if !S::fits(data.len()) {
            return Err(Error::InvalidInput);
        }
        self.observe(sequence, arrival);
        if self.next.is_some_and(|n| sequence < n)
            || self.packets.iter().any(|p| p.sequence == sequence)
        {
            return Ok(false);
        }
        let old = |highest| u64::from(sequence) + u64::try_from(LIMIT).unwrap() <= highest;
        if self.latest.is_some_and(|(seq, _)| old(u64::from(seq))) {
            return Ok(false);
        }
        // The oldest makes room. Without the newest there would be a hole for
        // each one that is played, and the queue would stay full for good.
        let extra = usize::from(self.packets.len() == LIMIT);
        let at = self.packets.partition_point(|p| p.sequence < sequence);
        if at < extra {
            return Ok(false);
        }
        self.drop_oldest(extra);
        let mut packet = Packet {
            sequence,
            data: [0; SHARED],
            len: data.len(),
        };
        packet.data[..data.len()].copy_from_slice(data);
        self.packets.insert(at - extra, packet);
        if self.latest.is_none() {
            self.priming = Some(arrival);
        }
        if self.latest.is_none_or(|(seq, _)| sequence > seq) {
            self.latest = Some((sequence, arrival));
        }
        Ok(true)
    }

    fn advance(&mut self, at: u64) -> Result<bool, Error> {
        let Some(sequence) = self.next else {
            return Ok(false);
        };
        let real = self.packets.first().is_some_and(|p| p.sequence == sequence);
        // Only a later packet shows that this one is lost. With an empty
        // queue it is late: wait for it, which also adds the delay that was
        // too short.
        let late = self.packets.is_empty();
        if real {
            let packet = self.packets.remove(0);
            if self.decode(&packet).is_ok() {
                self.missing = 0;
                // Silence is where to catch up: nobody hears that it is
                // shorter. Speech is never cut.
                if self.packets.len() > self.target
                    && self.frame.iter().all(|x| x.all(|x| x.abs() < QUIET))
                {
                    self.next = Some(sequence.saturating_add(1));
                    return self.advance(at);
                }
            } else {
                self.conceal(sequence)?;
            }
        } else {
            self.conceal(sequence)?;
        }
        if self.missing > self.target {
            // A shrinking target or an out-of-order packet may leave a
            // newer talk spurt queued. Start from it, never synthesize the
            // whole interval or throw away the first useful packet.
            if let Some(packet) = self.packets.first() {
                self.next = Some(packet.sequence);
                self.priming = self.latest.map(|(_, arrival)| arrival);
                self.previous = S::default();
                self.previous_concealed = false;
                self.fraction = 0;
                self.missing = 0;
                self.jumped = true;
            } else {
                self.reset_playout();
            }
            return Ok(false);
        }
        self.next = Some(sequence.saturating_add(u32::from(!late)));
        self.cursor = 0;
        // Servo toward the target delay over two seconds, bounded at
        // half a percent. Count fractional packet time since arrival;
        // queue length alone misses a slow sender until it underruns.
        self.step = UNIT;
        if self.missing == 0
            && let Some((last, arrival)) = self.latest
        {
            let depth = at
                .saturating_sub(arrival)
                .saturating_add(u64::from(last.saturating_sub(sequence)) * PERIOD);
            let target = u64::try_from(self.target).unwrap() * PERIOD;
            let adjustment = u16::try_from(
                (depth.abs_diff(target).saturating_mul(u64::from(UNIT)) / self.follows.0)
                    .min(self.follows.1.into()),
            )
            .unwrap();
            self.step = if depth >= target {
                UNIT + adjustment
            } else {
                UNIT - adjustment
            };
        }
        Ok(true)
    }

    fn conceal(&mut self, sequence: u32) -> Result<(), Error> {
        self.missing += 1;
        if self.missing > self.target {
            return Ok(());
        }
        self.after_jump()?;
        let recovery = self
            .packets
            .first()
            .filter(|p| p.sequence == sequence.saturating_add(1));
        let recovered = recovery.is_some_and(|next| {
            self.decoder
                .decode(Input::Recovery(next.bytes()), &mut self.frame)
                .is_ok()
        });
        if !recovered {
            self.decoder.decode(Input::Lost, &mut self.frame)?;
        }
        if self.missing == self.target && !recovered {
            let mut gain = 1.;
            for sample in &mut self.frame {
                *sample = sample.with(*sample, |x, _| x * gain);
                gain = (gain - 1. / 960.).max(0.);
            }
        }
        Ok(())
    }

    /// Render exactly one 10 ms block. No allocation and no wall clock.
    pub fn render(&mut self, at: u64, out: &mut [S; BLOCK]) -> Result<Source, Error> {
        out.fill(S::default());
        if self.clock.is_some_and(|next| next != at) {
            self.flush();
            return Ok(Source::Silent);
        }
        self.clock = Some(at.checked_add(480).ok_or(Error::Discontinuity)?);
        if self.latest.is_none() {
            return Ok(Source::Silent);
        }
        if let Some(start) = self.priming {
            let delay = u64::try_from(self.target).unwrap() * PERIOD;
            if at < start || self.packets.len() < self.target && at - start < delay {
                return Ok(Source::Silent);
            }
            self.priming = None;
            self.next = Some(self.packets[0].sequence);
        }
        let mut source = Source::Real;
        for (i, sample) in out.iter_mut().enumerate() {
            // At most two steps, possibly across a decode boundary.
            loop {
                if self.cursor == FRAME && !self.advance(at + u64::try_from(i).unwrap())? {
                    return Ok(if i == 0 {
                        Source::Silent
                    } else {
                        Source::Concealed
                    });
                }
                if self.fraction < UNIT {
                    break;
                }
                self.fraction -= UNIT;
                self.previous = self.frame[self.cursor];
                self.previous_concealed = self.missing != 0;
                self.cursor += 1;
            }
            if self.previous_concealed || self.missing != 0 {
                source = Source::Concealed;
            }
            let current = self.frame[self.cursor];
            let part = f32::from(self.fraction) / f32::from(UNIT);
            *sample = self.previous.with(current, |a, b| a + (b - a) * part);
            self.fraction += self.step;
        }
        Ok(source)
    }
}
