//! DeepFilterNet 3 in its variant with low delay: noise out, voice stays.
//!
//! Adapted from libDF of <https://github.com/Rikorose/DeepFilterNet> for this
//! one model and one channel. Copyright 2021 Hendrik Schröter, MIT or
//! Apache-2.0.
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::{array, collections::VecDeque, io::Cursor, sync::Arc};
use tract_onnx::prelude::*;
use tract_onnx::tract_hir::shapefactoid;
use tract_pulse::{internal::ToDim, model::*};

pub const BLOCK: usize = 480;
const WINDOW: usize = 2 * BLOCK;
const LINES: usize = BLOCK + 1;
/// The lines that get a filter over time of their own.
const LOW: usize = 96;
const ORDER: usize = 5;
/// How many lines each of the bands has.
const BANDS: [usize; 32] = [
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 5, 5, 7, 7, 8, 10, 12, 13, 15, 18, 20, 24, 28, 31, 37,
    42, 50, 56, 67,
];
const CHANNELS: usize = 64;
/// How much of the old average stays: one second.
const KEEP: f32 = 0.99;

type Lines = [Complex32; LINES];
type Plan = Arc<TypedSimplePlan<TypedModel>>;
type Net = SimpleState<TypedFact, Box<dyn TypedOp>, TypedModel, Plan>;

/// The three files of the model.
pub struct Files<'a> {
    pub encoder: &'a [u8],
    pub bands: &'a [u8],
    pub filter: &'a [u8],
}

/// The model, ready to run. A copy shares all of it.
#[derive(Clone)]
pub struct Model {
    encoder: Plan,
    bands: Plan,
    filter: Plan,
}

pub struct Deep {
    encoder: Net,
    bands: Net,
    filter: Net,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
    window: [f32; WINDOW],
    before: [f32; BLOCK],
    rest: [f32; BLOCK],
    /// The last spectra, the oldest first.
    spectra: VecDeque<Lines>,
    loudness: [f32; BANDS.len()],
    size: [f32; LOW],
    silent: u8,
}

impl Model {
    /// It takes seconds.
    pub fn read(files: &Files) -> TractResult<Self> {
        let fact = |shape| InferenceFact::dt_shape(f32::datum_type(), shape);
        let bands = BANDS.len();
        let hidden = CHANNELS * bands / 4;
        let encoder = net(
            files.encoder,
            &[
                ("feat_erb", &|s| fact(shapefactoid!(1, 1, s, bands))),
                ("feat_spec", &|s| fact(shapefactoid!(1, 2, s, LOW))),
            ],
            &["e0", "e1", "e2", "e3", "emb", "c0"],
        )?;
        let quarter = bands / 4;
        let half = bands / 2;
        let gains = net(
            files.bands,
            &[
                ("emb", &|s| fact(shapefactoid!(1, s, hidden))),
                ("e3", &|s| fact(shapefactoid!(1, CHANNELS, s, quarter))),
                ("e2", &|s| fact(shapefactoid!(1, CHANNELS, s, quarter))),
                ("e1", &|s| fact(shapefactoid!(1, CHANNELS, s, half))),
                ("e0", &|s| fact(shapefactoid!(1, CHANNELS, s, bands))),
            ],
            &["m"],
        )?;
        let filter = net(
            files.filter,
            &[
                ("emb", &|s| fact(shapefactoid!(1, s, hidden))),
                ("c0", &|s| fact(shapefactoid!(1, CHANNELS, s, LOW))),
            ],
            &["coefs"],
        )?;
        Ok(Self {
            encoder,
            bands: gains,
            filter,
        })
    }
}

impl Deep {
    pub fn new(model: &Model) -> TractResult<Self> {
        let mut plan = RealFftPlanner::new();
        let forward = plan.plan_fft_forward(WINDOW);
        let inverse = plan.plan_fft_inverse(WINDOW);
        let longest = forward.get_scratch_len().max(inverse.get_scratch_len());
        let half_pi = std::f64::consts::FRAC_PI_2;
        let slope =
            |from: f32, to: f32, i: usize, n: usize| from + (to - from) / (n - 1) as f32 * i as f32;
        Ok(Self {
            encoder: SimpleState::new(model.encoder.clone())?,
            bands: SimpleState::new(model.bands.clone())?,
            filter: SimpleState::new(model.filter.clone())?,
            forward,
            inverse,
            scratch: vec![Complex32::default(); longest],
            window: array::from_fn(|i| {
                let sin = (half_pi * (i as f64 + 0.5) / BLOCK as f64).sin();
                (half_pi * sin * sin).sin() as f32
            }),
            before: [0.; BLOCK],
            rest: [0.; BLOCK],
            spectra: vec![[Complex32::default(); LINES]; ORDER].into(),
            loudness: array::from_fn(|i| slope(-60., -90., i, BANDS.len())),
            size: array::from_fn(|i| slope(0.001, 0.0001, i, LOW)),
            silent: 0,
        })
    }

    /// Forgets the sound, and keeps what it knows of the room.
    pub fn hush(&mut self) {
        self.before = [0.; BLOCK];
        self.rest = [0.; BLOCK];
        self.spectra
            .iter_mut()
            .for_each(|s| *s = [Complex32::default(); LINES]);
    }

    /// The sound comes out one block later.
    pub fn run(&mut self, input: &[f32; BLOCK], output: &mut [f32; BLOCK]) -> TractResult<()> {
        let power = input.iter().map(|x| x * x).sum::<f32>() / BLOCK as f32;
        self.silent = if power < 1e-7 {
            self.silent.saturating_add(1)
        } else {
            0
        };
        if self.silent > 5 {
            // Its averages must not follow digital silence.
            output.fill(0.);
            return Ok(());
        }
        let now = self.spectrum(input)?;
        self.spectra.pop_front();
        self.spectra.push_back(now);

        let mut from = 0;
        let mut loud = [0f32; BANDS.len()];
        for ((loud, average), width) in loud.iter_mut().zip(&mut self.loudness).zip(BANDS) {
            let sum: f32 = now[from..from + width]
                .iter()
                .map(|x| x.norm_sqr() * (1. / width as f32))
                .sum();
            from += width;
            let level = (sum + 1e-10).log10() * 10.;
            *average = level * (1. - KEEP) + *average * KEEP;
            *loud = (level - *average) / 40.;
        }
        let mut parts = [0f32; 2 * LOW];
        for (i, (x, average)) in now.iter().zip(&mut self.size).enumerate() {
            *average = x.norm() * (1. - KEEP) + *average * KEEP;
            let x = x / average.sqrt();
            parts[i] = x.re;
            parts[LOW + i] = x.im;
        }

        let loud = Tensor::from_shape(&[1, 1, 1, BANDS.len()], &loud)?;
        let parts = Tensor::from_shape(&[1, 2, 1, LOW], &parts)?;
        let known = self.encoder.run(tvec!(loud.into(), parts.into()))?;
        let [e0, e1, e2, e3, all, low] = known.as_slice() else {
            tract_onnx::tract_core::anyhow::bail!("not this model")
        };
        let gains = self.bands.run(tvec!(
            all.clone(),
            e3.clone(),
            e2.clone(),
            e1.clone(),
            e0.clone()
        ))?;
        let filter = self.filter.run(tvec!(all.clone(), low.clone()))?;

        let mut clean = now;
        let mut lines = clean.iter_mut();
        for (gain, width) in gains[0].as_slice::<f32>()?.iter().zip(BANDS) {
            lines.by_ref().take(width).for_each(|x| *x *= *gain);
        }
        let filter = filter[0].as_slice::<f32>()?;
        for (i, x) in clean[..LOW].iter_mut().enumerate() {
            let taps = filter[i * 2 * ORDER..][..2 * ORDER].as_chunks::<2>().0;
            *x = self
                .spectra
                .iter()
                .zip(taps)
                .map(|(s, t)| s[i] * Complex32::new(t[0], t[1]))
                .sum();
        }
        self.sound(&mut clean, output)
    }

    fn spectrum(&mut self, input: &[f32; BLOCK]) -> TractResult<Lines> {
        let mut sound = [0f32; WINDOW];
        for (x, (y, w)) in sound
            .iter_mut()
            .zip(self.before.iter().chain(input).zip(&self.window))
        {
            *x = y * w;
        }
        self.before = *input;
        let mut lines = [Complex32::default(); LINES];
        self.forward
            .process_with_scratch(&mut sound, &mut lines, &mut self.scratch)?;
        Ok(lines.map(|x| x * (1. / WINDOW as f32)))
    }

    fn sound(&mut self, lines: &mut Lines, output: &mut [f32; BLOCK]) -> TractResult<()> {
        // A real sound has nothing there.
        lines[0].im = 0.;
        lines[LINES - 1].im = 0.;
        let mut sound = [0f32; WINDOW];
        self.inverse
            .process_with_scratch(lines, &mut sound, &mut self.scratch)?;
        for i in 0..BLOCK {
            output[i] = sound[i] * self.window[i] + self.rest[i];
            self.rest[i] = sound[BLOCK + i] * self.window[BLOCK + i];
        }
        Ok(())
    }
}

type Shape<'a> = &'a dyn Fn(Symbol) -> InferenceFact;

/// Reads a part of the model and makes it work on one block after another.
fn net(file: &[u8], inputs: &[(&str, Shape)], outputs: &[&str]) -> TractResult<Plan> {
    let mut model = tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .model_for_read(&mut Cursor::new(file))?;
    let time = model.symbol_table.sym("S");
    for (i, (_, fact)) in inputs.iter().enumerate() {
        model = model.with_input_fact(i, fact(time.clone()))?;
    }
    model = model
        .with_input_names(inputs.iter().map(|(name, _)| name))?
        .with_output_names(outputs)?;
    model.analyse(true)?;
    let mut model = model.into_typed()?;
    model.declutter()?;
    let model = PulsedModel::new(&model, time, &1.to_dim())?
        .into_typed()?
        .into_optimized()?;
    Ok(Arc::new(model.into_runnable()?))
}
