//! Which noise suppression is heard: the strong one, or the light one while
//! the strong one loads, is too slow for this computer, or is broken.
use crate::BLOCK;
use std::collections::VecDeque;

#[cfg(feature = "strong")]
mod deep;
#[cfg(feature = "strong")]
mod native;
#[cfg(test)]
mod tests;

pub type Block = [f32; BLOCK];

/// As sure must the light one be that it hears a voice.
pub const SURE: f32 = 0.8;
/// 1 s without a voice.
const PAUSE: usize = 100;
/// The cost of work is judged over 5 s of sound.
const JUDGED: usize = 500;
/// 10 ms, in us.
const REAL: u32 = 10_000;

pub trait Strong {
    /// Its sound comes out one block later. It says how long it worked, in
    /// us, or nothing if it failed.
    fn run(&mut self, input: &Block, output: &mut Block) -> Option<u32>;
    /// Forgets the sound, and keeps what it has learned of the room.
    fn hush(&mut self);
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Loading,
    Strong,
    /// People would have heard that this computer is too busy.
    Slow,
    Broken,
}

pub struct Noise<S> {
    state: State,
    strong: Option<S>,
    /// The switch, and what the last block was told of it.
    wished: bool,
    on: bool,
    heard: bool,
    /// Nothing was heard since the microphone opened.
    fresh: bool,
    /// The light one is one block later.
    held: Block,
    /// Blocks since the last voice.
    quiet: usize,
    costs: VecDeque<u32>,
}

impl<S: Strong> Default for Noise<S> {
    fn default() -> Self {
        Self {
            state: State::Loading,
            strong: None,
            wished: false,
            on: false,
            heard: false,
            fresh: true,
            held: [0.; BLOCK],
            quiet: 0,
            costs: VecDeque::with_capacity(JUDGED),
        }
    }
}

impl<S: Strong> Noise<S> {
    pub fn state(&self) -> State {
        self.state
    }

    /// The work on the four slowest blocks of the last 5 s, in us, for the log.
    pub fn slowest(&self) -> [u32; 4] {
        let mut costs: Vec<_> = self.costs.iter().copied().collect();
        costs.sort_unstable_by(|a, b| b.cmp(a));
        std::array::from_fn(|i| costs.get(i).copied().unwrap_or(0))
    }

    /// The end of loading, with nothing if it failed.
    pub fn loaded(&mut self, strong: Option<S>) {
        if self.state == State::Loading {
            self.state = if strong.is_some() {
                State::Strong
            } else {
                State::Broken
            };
            self.strong = strong;
            self.begin();
        }
    }

    /// What the person's switch says, also while the microphone is closed and
    /// no block comes. Off and on again tries again what was too slow or
    /// broken. True: it has to be loaded.
    pub fn turn(&mut self, on: bool) -> bool {
        let back = on && !self.wished;
        self.wished = on;
        back && self.again()
    }

    fn again(&mut self) -> bool {
        match self.state {
            State::Loading | State::Strong => false,
            State::Slow => {
                self.state = State::Strong;
                self.begin();
                false
            }
            State::Broken => {
                self.state = State::Loading;
                true
            }
        }
    }

    /// The microphone was closed: nothing of it is heard later.
    pub fn pause(&mut self) {
        self.held = [0.; BLOCK];
        if let Some(strong) = &mut self.strong {
            strong.hush();
        }
        self.fresh = true;
    }

    /// It listens from now on, and is heard after the next pause.
    fn begin(&mut self) {
        self.quiet = 0;
        self.costs.clear();
        if let Some(strong) = &mut self.strong {
            strong.hush();
        }
    }

    /// `light` is the sound of the light one, two blocks late, and so is
    /// `output`. `sure` is how sure that one is of a voice in `input`.
    pub fn run(&mut self, on: bool, input: &Block, light: &Block, sure: f32, output: &mut Block) {
        if on && !self.on {
            self.begin();
        }
        self.on = on;
        self.quiet = if sure < SURE { self.quiet + 1 } else { 0 };
        let mut next = [0.; BLOCK];
        if on && self.state == State::Strong {
            self.state = self.work(input, &mut next);
        }
        let may = on && self.state == State::Strong;
        if std::mem::take(&mut self.fresh) {
            self.heard = may;
        }
        let before = self.heard;
        self.heard = may && (before || self.quiet >= PAUSE);
        for (i, sample) in output.iter_mut().enumerate() {
            let step = (i + 1) as f32 / BLOCK as f32;
            let part = match (before, self.heard) {
                (false, false) => 0.,
                (false, true) => step,
                (true, false) => 1. - step,
                (true, true) => 1.,
            };
            *sample = light[i] + part * (self.held[i] - light[i]);
        }
        self.held = next;
    }

    fn work(&mut self, input: &Block, next: &mut Block) -> State {
        let cost = self.strong.as_mut().and_then(|s| s.run(input, next));
        let Some(cost) = cost.filter(|_| next.iter().all(|x| x.is_finite())) else {
            self.strong = None;
            *next = [0.; BLOCK];
            return State::Broken;
        };
        if self.costs.len() == JUDGED {
            self.costs.pop_front();
        }
        self.costs.push_back(cost);
        let late = self.costs.iter().filter(|&&cost| cost > REAL).count();
        let all: u64 = self.costs.iter().map(|&cost| u64::from(cost)).sum();
        if late > 3 || all > JUDGED as u64 * u64::from(REAL) / 2 {
            State::Slow
        } else {
            State::Strong
        }
    }
}
