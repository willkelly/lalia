use super::*;
use crate::mix::{Limiter, Mixer, Seats, Source, Talker};
use hegel::{TestCase, generators as gs};

fn tone(hz: f32, n: u16) -> Stereo {
    std::array::from_fn(|i| {
        let time = f32::from(n) / 100. + f32::from(u16::try_from(i).unwrap()) / 48000.;
        let v = 0.08 * (TAU * hz * time).sin();
        [v, -v * 0.5]
    })
}

fn energy(block: &Stereo) -> f32 {
    block.iter().flatten().map(|x| x * x).sum()
}

fn syllable(n: u16, phase: &mut f32) -> [f32; BLOCK] {
    std::array::from_fn(|i| {
        let time = f32::from(n) / 100. + f32::from(u16::try_from(i).unwrap()) / 48000.;
        *phase = (*phase + TAU * (180. + 45. * (time * TAU * 2.7).sin()) / 48000.) % TAU;
        let amp = 0.05 * (0.55 + 0.45 * (TAU * 4.3 * time).sin()).powi(2);
        amp * (phase.sin() + 0.6 * (3. * *phase).sin() + 0.4 * (7. * *phase).sin())
    })
}

#[test]
fn fan_tone_chord_and_wideband_noise_do_not_trigger() {
    let mut seed = 1u32;
    for kind in 0..5 {
        let mut activity = Activity::default();
        for n in 0..200u16 {
            let samples = std::array::from_fn(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = f32::from(u16::try_from(seed >> 16).unwrap()) / 32768. - 1.;
                let t = TAU * (f32::from(n) / 100. + f32::from(u16::try_from(i).unwrap()) / 48000.);
                match kind {
                    0 => {
                        (0.05 * (60. * t).sin() + 0.01 * (120. * t).sin())
                            * (0.7 + 0.3 * (3. * t).sin())
                            + 0.002 * noise
                    }
                    1 => 0.14 * (440. * t).sin() * (0.6 + 0.4 * (4. * t).sin()),
                    2 => {
                        0.03 * ((262. * t).sin() + (330. * t).sin() + (392. * t).sin())
                            * (0.6 + 0.4 * (2. * t).sin())
                    }
                    3 => {
                        (0.04 * (175. * t).sin()
                            + 0.018 * (350. * t).sin()
                            + 0.01 * (525. * t).sin())
                            * (0.6 + 0.4 * (4.1 * t).sin())
                            + 0.001 * noise
                    }
                    _ => 0.12 * noise,
                }
            });
            assert!(!activity.detect(&samples), "false trigger {kind} at {n}");
        }
    }
}

#[test]
fn sustained_low_and_high_synthetic_vowels_trigger_across_formant_changes() {
    // A pulse train exciting two independent damped resonances. Neither
    // the pitch period nor the formant centres come from the detector.
    for (period, back) in [
        (480, false),
        (360, false),
        (240, false),
        (165, false),
        (480, true),
        (360, true),
    ] {
        let mut activity = Activity::default();
        let mut duck = Duck::default();
        let mut dipped = 0;
        let mut memory = [[0f32; 2]; 2];
        let mut hits = 0;
        for n in 0..240u16 {
            let t = f32::from(n) / 100.;
            let vowel = (1. + (TAU * 3.4 * t).sin()) * 0.5;
            let formants = if back {
                [300. + 220. * vowel, 850. + 90. * vowel]
            } else {
                [320. + 480. * vowel, 1900. - 850. * vowel]
            };
            let coefficients = formants.map(|hz| 2. * 0.988 * (TAU * hz / 48000.).cos());
            let drive = 0.003 * (0.65 + 0.35 * (TAU * 4.2 * t).sin());
            let samples = std::array::from_fn(|i| {
                let impulse = if (usize::from(n) * BLOCK + i).is_multiple_of(period) {
                    drive
                } else {
                    0.
                };
                let mut value = 0.;
                for (pair, c) in memory.iter_mut().zip(coefficients) {
                    let next = impulse + c * pair[0] - 0.988 * 0.988 * pair[1];
                    *pair = [next, pair[0]];
                    value += next;
                }
                value
            });
            let active = activity.detect(&samples);
            hits += usize::from(active);
            let input = tone(1600., n);
            let mut output = [[0.; 2]; BLOCK];
            duck.apply(&input, Layout::Stereo, active, &mut output);
            dipped += usize::from(energy(&output) < 0.5 * energy(&input));
        }
        println!(
            "period {period}, back vowel {back}: {hits} detections, {dipped}/240 blocks dipped at least 3 dB"
        );
        assert!(dipped >= 200);
    }
}

#[test]
fn band_depth_and_recovery_follow_the_media_clock() {
    for (hz, low, high) in [
        (50., -0.1, 0.),
        (350., -3., -1.),
        (1600., -5.01, -4.99),
        (4000., -4., -2.),
        (16000., -0.3, 0.),
    ] {
        let mut eq = Duck::default();
        let mut out = [[0.; 2]; BLOCK];
        for n in 0..60 {
            let input = tone(hz, n);
            eq.apply(&input, Layout::Stereo, n < 10, &mut out);
            if n == 0 {
                assert_eq!(eq.wet, 16800);
            }
            if n == 1 {
                assert_eq!(eq.wet, 33600);
            }
            if n == 24 {
                let db = 10. * (energy(&out) / energy(&input)).log10();
                assert!((low..=high).contains(&db), "{hz} Hz: {db} dB");
            }
            if n == 25 {
                assert_eq!(eq.wet, 32640);
            }
        }
        let input = tone(hz, 60);
        eq.apply(&input, Layout::Stereo, false, &mut out);
        assert_eq!(out, input);
    }
}

#[test]
fn only_real_audible_speech_drives_one_shared_media_dip() {
    let mut seats = Seats::new([1; 32], [2; 32]);
    let pos = seats.reserve([1; 32]);
    let mut local = Mixer::new(Layout::Stereo);
    let mut remote = Mixer::new(Layout::Stereo);
    let mut both = Mixer::new(Layout::Stereo);
    let mut excluded = Mixer::new(Layout::Stereo);
    let mut voice = Talker::new(pos, Layout::Stereo);
    let mut other = Talker::new(pos, Layout::Stereo);
    let mut muted = Talker::new(pos, Layout::Stereo);
    let mut plc = Talker::new(pos, Layout::Stereo);
    muted.volume(0.);
    let mut phase = 0.;
    let mut dipped = 0;
    let mut out = [[0.; 2]; BLOCK];
    for n in 0..200 {
        let samples = syllable(n, &mut phase);
        let media = tone(1600., n);
        local.render(&media, Some(&samples), &mut out);
        remote.remote(&mut voice, Source::Real, &samples);
        remote.render(&media, None, &mut out);
        both.remote(&mut other, Source::Real, &samples);
        let mut combined = [[0.; 2]; BLOCK];
        both.render(&media, Some(&samples), &mut combined);
        assert_eq!(combined, out, "no sidetone or stacked dips");
        assert_eq!(local.duck.wet, remote.duck.wet);
        excluded.remote(&mut muted, Source::Real, &samples);
        excluded.remote(&mut plc, Source::Concealed, &samples);
        excluded.render(&samples.map(|v| [v, v]), None, &mut out);
        assert_eq!(excluded.duck.wet, 0);
        if local.duck.wet == 33600 {
            dipped += 1;
        }
    }
    assert!(dipped > 60, "only {dipped} dipped blocks");
    both.flush();
    local.flush();
    for _ in 0..35 {
        let mut media_tail = [[0.; 2]; BLOCK];
        local.render(&[[0.; 2]; BLOCK], None, &mut media_tail);
        both.render(&[[0.; 2]; BLOCK], None, &mut out);
        assert_eq!(out, media_tail);
    }
    assert_eq!(out, [[0.; 2]; BLOCK]);
    assert_eq!(both.duck.wet, 0);
}

#[hegel::test(test_cases = 48)]
fn interrupted_envelope_follows_the_last_speech_and_deafen(tc: TestCase) {
    let mut duck = Duck::default();
    // Independent block model, depth in seventieths of the full dip.
    let mut depth = 0;
    let mut quiet = 15;
    for _ in 0..20 {
        let speech = tc.draw(gs::booleans());
        let duration = if speech {
            tc.draw(gs::integers::<u8>().min_value(1).max_value(3))
        } else {
            tc.draw(gs::integers::<u8>().min_value(1).max_value(55))
        };
        if tc.draw(gs::integers::<u8>().max_value(6)) == 0 {
            duck.release();
            quiet = 15;
        }
        for _ in 0..duration {
            if speech {
                depth = (depth + 35).min(70);
                quiet = 0;
            } else {
                quiet += 1;
                if quiet > 15 {
                    depth = (depth - 2).max(0);
                }
            }
            duck.apply(
                &[[0.; 2]; BLOCK],
                Layout::Stereo,
                speech,
                &mut [[0.; 2]; BLOCK],
            );
            assert_eq!(i32::from(duck.wet), depth * 480);
        }
    }
}

#[test]
fn revocation_removes_the_talker_without_a_gap_in_local_media() {
    let mut mixer = Mixer::new(Layout::Stereo);
    let mut out = [[0.; 2]; BLOCK];
    let pos = Seats::new([0; 32], [1; 32]).reserve([3; 32]);
    let mut talker = Talker::new(pos, Layout::Stereo);
    let media = tone(700., 0);
    mixer.remote(&mut talker, Source::Real, &[0.05; BLOCK]);
    mixer.render(&media, None, &mut out);
    mixer.flush();
    mixer.flush();
    mixer.render(&[[0.; 2]; BLOCK], None, &mut out);
    assert_eq!(out[..240], media[240..]);
    assert_eq!(out[240..], [[0.; 2]; 240]);
}

#[test]
fn voice_bypasses_eq_and_mono_reference_includes_media_and_limiter_latency() {
    let mut mixer = Mixer::new(Layout::Mono);
    let mut p = 0.;
    let silence = [[0.; 2]; BLOCK];
    let mut out = silence;
    let mut media = silence;
    media[0] = [0.1, 0.3];
    mixer.render(&media, None, &mut out);
    assert_eq!(out[Limiter::LATENCY], [0.2; 2]);
    let mut plain = Mixer::new(Layout::Mono);
    let pos = Seats::new([0; 32], [1; 32]).reserve([3; 32]);
    let mut a = Talker::new(pos, Layout::Mono);
    let mut b = Talker::new(pos, Layout::Mono);
    let mut expected = silence;
    for n in 0..100 {
        let input = syllable(n, &mut p);
        let sample = [0.05; BLOCK];
        mixer.remote(&mut a, Source::Real, &sample);
        plain.remote(&mut b, Source::Real, &sample);
        mixer.render(&silence, Some(&input), &mut out);
        plain.render(&silence, None, &mut expected);
        assert_eq!(out, expected);
    }
}
