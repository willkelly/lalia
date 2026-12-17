//! One decoder and playout clock per binding. Arrival and render positions
//! are on the same local 48 kHz clock, not the sender's sequence clock.
use super::{
    BLOCK, FRAME,
    codec::{Decoder, Error, Input},
};

const LIMIT: usize = 8;
const PERIOD: u64 = 960;
const UNIT: u16 = 10_000;

#[cfg(test)]
mod tests;

pub use super::mix::Source;

struct Packet {
    sequence: u32,
    data: [u8; 80],
    len: usize,
}

impl Packet {
    fn bytes(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

pub struct Playout {
    decoder: Decoder,
    // Sorted and preallocated; never push a ninth entry.
    packets: Vec<Packet>,
    priming: Option<u64>,
    latest: Option<(u32, u64)>,
    // Timing includes late arrivals, even after PLC has run out.
    observed: Option<(u32, u64)>,
    next: Option<u32>,
    clock: Option<u64>,
    variation: u64,
    target: usize,
    missing: usize,
    frame: [f32; FRAME],
    cursor: usize,
    previous: f32,
    previous_concealed: bool,
    last_output: f32,
    fading: bool,
    fraction: u16,
    step: u16,
}

impl Playout {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            decoder: Decoder::new()?,
            packets: Vec::with_capacity(LIMIT),
            priming: None,
            latest: None,
            observed: None,
            next: None,
            clock: None,
            variation: 0,
            target: 2,
            missing: 0,
            frame: [0.; FRAME],
            cursor: FRAME,
            previous: 0.,
            previous_concealed: false,
            last_output: 0.,
            fading: false,
            fraction: 0,
            step: UNIT,
        })
    }

    pub fn buffered(&self) -> usize {
        self.packets.len()
    }
    pub fn target_packets(&self) -> usize {
        self.target
    }

    /// Flush pending audio without making already played sequences eligible
    /// again. A replacement binding always gets its own new instance.
    pub fn flush(&mut self) -> Result<(), Error> {
        self.observed = None;
        self.reset_playout()
    }

    fn reset_playout(&mut self) -> Result<(), Error> {
        if let Some((seq, _)) = self.latest {
            self.next = Some(self.next.unwrap_or(0).max(seq.saturating_add(1)));
        }
        self.packets.clear();
        self.priming = None;
        self.latest = None;
        self.clock = None;
        self.missing = 0;
        self.frame.fill(0.);
        self.cursor = FRAME;
        self.previous = 0.;
        self.previous_concealed = false;
        self.last_output = 0.;
        self.fading = false;
        self.fraction = 0;
        self.step = UNIT;
        self.decoder.reset()
    }

    fn observe(&mut self, sequence: u32, arrival: u64) {
        if let Some((prior, time)) = self.observed {
            if sequence <= prior {
                return;
            }
            let distance = u64::from(sequence - prior);
            // Large sequence gaps can be intentional (mute). For small
            // gaps, even packets too late to play are timing evidence.
            if distance <= u64::try_from(self.target + 1).unwrap() {
                let delta = arrival
                    .saturating_sub(time)
                    .abs_diff(PERIOD * distance)
                    .min(8 * PERIOD);
                self.variation = (15 * self.variation + delta) / 16;
                let wanted =
                    usize::try_from((PERIOD + 4 * self.variation).div_ceil(PERIOD)).unwrap();
                self.target = wanted
                    .clamp(self.target.saturating_sub(1), self.target + 1)
                    .clamp(1, 6);
                self.packets.truncate(self.target + 2);
            }
        }
        self.observed = Some((sequence, arrival));
    }

    /// Return false for old packets, duplicates and dropped overflow.
    pub fn push(&mut self, sequence: u32, arrival: u64, data: &[u8]) -> Result<bool, Error> {
        if sequence == u32::MAX {
            return Ok(false);
        }
        if !matches!(data.len(), 40 | 60 | 80) {
            return Err(Error::InvalidInput);
        }
        let horizon = u64::try_from(self.target + 1).unwrap();
        self.observe(sequence, arrival);
        if self.next.is_some_and(|n| sequence < n)
            || self.packets.iter().any(|p| p.sequence == sequence)
        {
            return Ok(false);
        }
        if let Some((highest, last)) = self.latest {
            if sequence < highest && u64::from(highest - sequence) >= u64::try_from(LIMIT).unwrap()
            {
                return Ok(false);
            }
            if sequence > highest {
                let distance = u64::from(sequence - highest);
                let elapsed = arrival.saturating_sub(last);
                if distance > horizon || elapsed > PERIOD * (horizon + 1) {
                    // Keep only the last output value for a short ramp. No
                    // packets from before the jump may re-seed this spurt.
                    let (last_output, clock) = (self.last_output, self.clock);
                    self.reset_playout()?;
                    self.next = Some(sequence);
                    self.clock = clock;
                    self.last_output = last_output;
                    self.fading = last_output != 0.;
                }
            }
        }
        let capacity = self.target + 2;
        let at = self.packets.partition_point(|p| p.sequence < sequence);
        if at == capacity {
            return Ok(false);
        }
        if self.packets.len() == capacity {
            self.packets.pop();
        }
        let mut packet = Packet {
            sequence,
            data: [0; 80],
            len: data.len(),
        };
        packet.data[..data.len()].copy_from_slice(data);
        self.packets.insert(at, packet);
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
        if real {
            let packet = self.packets.remove(0);
            if self
                .decoder
                .decode(Input::Packet(packet.bytes()), &mut self.frame)
                .is_ok()
            {
                self.missing = 0;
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
                self.previous = 0.;
                self.previous_concealed = false;
                self.fraction = 0;
                self.missing = 0;
                self.decoder.reset()?;
            } else {
                self.reset_playout()?;
            }
            return Ok(false);
        }
        self.next = Some(sequence.saturating_add(1));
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
                (depth.abs_diff(target).saturating_mul(u64::from(UNIT)) / 96_000).min(50),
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
                *sample *= gain;
                gain = (gain - 1. / 960.).max(0.);
            }
        }
        Ok(())
    }

    /// Render exactly one 10 ms block. No allocation and no wall clock.
    pub fn render(&mut self, at: u64, out: &mut [f32; BLOCK]) -> Result<Source, Error> {
        out.fill(0.);
        if self.clock.is_some_and(|next| next != at) {
            self.flush()?;
            return Ok(Source::Silent);
        }
        self.clock = Some(at.checked_add(480).ok_or(Error::Discontinuity)?);
        if self.fading {
            for (i, sample) in out[..240].iter_mut().enumerate() {
                *sample = self.last_output * (1. - f32::from(u8::try_from(i).unwrap()) / 240.);
            }
            self.last_output = 0.;
            self.fading = false;
            return Ok(Source::Concealed);
        }
        self.last_output = 0.;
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
            *sample = self.previous
                + (current - self.previous) * (f32::from(self.fraction) / f32::from(UNIT));
            self.fraction += self.step;
        }
        self.last_output = out[BLOCK - 1];
        Ok(source)
    }
}
