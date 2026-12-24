//! DeepFilterNet 3: hiss goes, a voice in it stays, and it is quick enough.
//!
//!     cargo run --release --locked -- FOLDER
//!
//! FOLDER holds enc.onnx, erb_dec.onnx and df_dec.onnx.
use std::{env, f64::consts::TAU, fs, path::PathBuf, time::Instant};

#[path = "../../../../backend/voice/noise/deep.rs"]
#[expect(dead_code, reason = "the app also stops and goes on")]
mod deep;
use deep::{BLOCK, Deep, Files, Model};

const SECOND: usize = 48_000;

/// Vowels of 150 ms with pauses of 100 ms, as in ../sound.h, but only from the
/// fourth second on, and hiss all the time.
fn sound() -> Vec<f32> {
    let mut draw = 23u64;
    let mut phase = 0f64;
    (0..8 * SECOND)
        .map(|i| {
            draw = draw * 48_271 % 2_147_483_647;
            let hiss = 0.02 * (2. * draw as f64 / 2_147_483_647. - 1.);
            let t = i as f64 / SECOND as f64;
            let part = t % 0.25;
            phase += TAU * (130. + 25. * (5. * t).sin()) / SECOND as f64;
            if t < 4. || part >= 0.15 {
                return hiss as f32;
            }
            let first = [400., 700.][(t / 0.25) as usize % 2];
            let sum: f64 = (1..=24)
                .map(|n| {
                    let n = f64::from(n);
                    let peak = |at: f64, width: f64| (-((130. * n - at) / width).powi(2)).exp();
                    (0.05 + peak(first, 180.) + 0.5 * peak(1500., 250.)) * (n * phase).sin()
                })
                .sum();
            (hiss + 0.1 * sum * (TAU / 2. * part / 0.15).sin()) as f32
        })
        .collect()
}

/// In dB, between two seconds.
fn loudness(sound: &[f32], from: usize, to: usize) -> f64 {
    let part = &sound[from * SECOND..to * SECOND];
    let sum: f64 = part.iter().map(|x| f64::from(*x).powi(2)).sum();
    10. * (sum / part.len() as f64 + 1e-12).log10()
}

fn main() {
    let folder = PathBuf::from(env::args_os().nth(1).expect("the folder of the model"));
    let part = |name| fs::read(folder.join(name)).expect(name);
    let (encoder, bands, filter) = (part("enc.onnx"), part("erb_dec.onnx"), part("df_dec.onnx"));
    let start = Instant::now();
    let model = Model::read(&Files {
        encoder: &encoder,
        bands: &bands,
        filter: &filter,
    })
    .expect("the model");
    let mut deep = Deep::new(&model).expect("the suppressor");
    let loaded = start.elapsed();

    let input = sound();
    let mut output = Vec::new();
    let start = Instant::now();
    for block in input.as_chunks::<BLOCK>().0 {
        let mut out = [0.; BLOCK];
        deep.run(block, &mut out).expect("a block");
        output.extend(out);
    }
    let each = start.elapsed().as_secs_f64() * 1000. / (input.len() / BLOCK) as f64;
    let hiss = loudness(&output, 2, 4) - loudness(&input, 2, 4);
    let voice = loudness(&output, 5, 8) - loudness(&input, 5, 8);
    println!(
        "DeepFilterNet 3: hiss {hiss:.1} dB, voice {voice:.1} dB, {each:.2} ms for 10 ms of sound, read in {:.1} s",
        loaded.as_secs_f64()
    );
    assert!(hiss < -15., "the hiss stays");
    assert!(
        voice > -3. && voice < 1.,
        "the voice does not stay as it is"
    );
    // The machines of others are busy, so this is only the end of all patience.
    assert!(each < 10., "slower than the sound");
}
