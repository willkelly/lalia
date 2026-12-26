use super::*;
use hegel::{TestCase, generators as gs};

/// As if it had been there since before the sound.
fn at(degrees: i8) -> Talker {
    let mut talker = Talker::default();
    talker.place(degrees);
    talker.place.head(degrees.into());
    talker.place.jump();
    talker
}

fn positional() -> Mixer {
    Mixer {
        positional: true,
        ..Mixer::default()
    }
}

#[test]
fn removing_a_binding_preserves_the_exact_surviving_audio_in_lookahead() {
    let mut retired = at(-36);
    let mut survivor = at(36);
    let mut reference = at(36);
    let mut mixed = positional();
    let mut expected = positional();
    let mut out = [[0.; 2]; BLOCK];
    let mut control = out;
    let media = [[0.002, -0.004]; BLOCK];
    for n in 0..3 {
        let samples = [0.013; BLOCK];
        let source = if n == 1 { Source::Silent } else { Source::Real };
        mixed.remote(&mut survivor, source, &samples);
        expected.remote(&mut reference, source, &samples);
        if n < 2 {
            mixed.remote(&mut retired, Source::Real, &[0.1; BLOCK]);
        }
        mixed.render(&media, None, false, &mut out);
        expected.render(&media, None, false, &mut control);
        if n > 0 {
            assert_eq!(out[..240], control[..240]);
        }
        mixed.rebuild(std::iter::once(&survivor));
    }
}

/// Whatever I drag and switch, a voice stays as loud as it is, nothing jumps,
/// and soon it sounds as if it had always been there.
#[hegel::test(test_cases = 128)]
fn a_move_changes_only_where_a_voice_is(tc: TestCase) {
    // A steady sound shows every step, and its delay does not matter.
    const SENT: f32 = 0.05;
    const LOUD: f32 = SENT * LIFT;
    let mut mixer = Mixer {
        positional: tc.draw(gs::booleans()),
        ..Mixer::default()
    };
    let mut talker = Talker::default();
    let (mut place, mut last) = (0, None::<[f32; 2]>);
    let mut silent = true;
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(30)) {
        match tc.draw(gs::integers::<u8>().max_value(4)) {
            0..=2 => {
                place = tc.draw(gs::integers::<i8>().min_value(-90).max_value(90));
                talker.place(place);
            }
            3 => mixer.positional = tc.draw(gs::booleans()),
            // They stop talking and begin again.
            _ => silent = true,
        }
        let mut calm = 0;
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(40)) {
            if std::mem::take(&mut silent) {
                mixer.remote(&mut talker, Source::Silent, &[0.; BLOCK]);
                mixer.voices.fill([0.; 2]);
                (last, calm) = (None, 30);
            }
            mixer.remote(&mut talker, Source::Real, &[SENT; BLOCK]);
            let heard = std::mem::replace(&mut mixer.voices, [[0.; 2]; BLOCK]);
            calm += 1;
            // The far ear hears the beginning later.
            let begins = if last.is_none() { HISTORY } else { 0 };
            for [left, right] in heard.into_iter().skip(begins) {
                assert!((left.hypot(right) / LOUD - 1.).abs() < 0.003);
                let before = last.replace([left, right]).unwrap_or([left, right]);
                let step = (left - before[0]).abs().max((right - before[1]).abs());
                assert!(step < LOUD * 0.0005, "a step of {step}");
            }
            if calm > 25 {
                let there = if mixer.positional { place } else { 0 };
                let ears = at(there).place.ears().gain;
                let now = last.unwrap();
                assert!((0..2).all(|ear| (now[ear] - LOUD * ears[ear]).abs() < 1e-6));
            }
        }
    }
}

/// The delay itself, which a steady sound does not show.
#[test]
fn the_farther_ear_hears_later_and_mute_purges_it() {
    let mut impulse = [0.; BLOCK];
    impulse[0] = 1.;
    for (degrees, late) in [(0, 0), (4, 2), (36, 18), (60, 30), (90, 30)] {
        for side in [1, -1] {
            let mut talker = at(degrees * side);
            let far = usize::from(side < 0);
            let mut heard = [[0.; 2]; BLOCK];
            assert!(talker.add(&impulse, &mut heard));
            let ears = talker.place.ears().gain;
            for (i, frame) in heard.iter().enumerate() {
                let near = if i == 0 { LIFT * ears[1 - far] } else { 0. };
                let later = if i == late { LIFT * ears[far] } else { 0. };
                assert_eq!((frame[1 - far], frame[far]), (near, later));
            }
            let mut tail = [0.; BLOCK];
            tail[BLOCK - 1] = 1.;
            talker.add(&tail, &mut heard);
            talker.volume(0.);
            let mut silent = [[0.; 2]; BLOCK];
            assert!(!talker.add(&impulse, &mut silent));
            talker.volume(1.);
            talker.add(&[0.; BLOCK], &mut silent);
            assert_eq!(silent, [[0.; 2]; BLOCK]);
        }
    }
}

/// While somebody moves, their voice stays a clean tone: no clicks.
#[test]
fn a_tone_stays_clean_on_the_way() {
    use std::f64::consts::TAU;
    let mut mixer = positional();
    let mut talker = at(-90);
    let mut phase = 0.;
    let mut heard = Vec::new();
    for n in 0..60 {
        if n == 10 {
            talker.place(90);
        }
        let tone = std::array::from_fn(|_| {
            phase += TAU * 1000. / 48000.;
            0.05 * phase.sin() as f32
        });
        mixer.remote(&mut talker, Source::Real, &tone);
        heard.extend(std::mem::replace(&mut mixer.voices, [[0.; 2]; BLOCK]));
    }
    // A pure tone obeys x(n+1) + x(n-1) = 2 cos(w) x(n). A click does not.
    let c = 2. * (TAU * 1000. / 48000.).cos() as f32;
    let odd = heard[HISTORY..]
        .windows(3)
        .flat_map(|w| (0..2).map(|ear| (w[2][ear] + w[0][ear] - c * w[1][ear]).abs()));
    let worst = odd.fold(0., f32::max);
    println!(
        "worst break in a moving tone: {:.1} dB",
        20. * (worst / (0.05 * LIFT)).log10()
    );
    assert!(worst < 0.05 * LIFT * 0.004, "{worst}");
}

#[test]
fn measured_compression_curve_attack_and_release() {
    // Constant signals have RMS equal to their amplitude. Read the
    // envelope from output power across both ears, not internal state.
    let level = |x: [f32; 2]| x[0].hypot(x[1]) / LIFT;
    for (db, expected) in [
        (-36., -36.),
        (-21., -21.),
        (-18., -18.5),
        (-15., -17.),
        (-12., -16.),
        (-6., -14.),
        (0., -12.),
    ] {
        let mut talker = Talker::default();
        let input = [10f32.powf(db / 20.); BLOCK];
        let mut bus = [[0.; 2]; BLOCK];
        for _ in 0..12 {
            bus.fill([0.; 2]);
            talker.add(&input, &mut bus);
        }
        assert!((20. * level(bus[BLOCK - 1]).log10() - expected).abs() < 0.01);
    }
    let mut talker = Talker::default();
    let mut bus = [[0.; 2]; BLOCK];
    talker.add(&[1.; BLOCK], &mut bus);
    let target = 10f32.powf(-12. / 20.);
    assert!((level(bus[383]) - (target + (1. - target) / std::f32::consts::E)).abs() < 0.0001);
    let start = level(bus[BLOCK - 1]);
    for _ in 0..12 {
        bus.fill([0.; 2]);
        talker.add(&[0.05; BLOCK], &mut bus);
    }
    assert!(
        (level(bus[BLOCK - 1]) / 0.05 - (1. - (1. - start) / std::f32::consts::E)).abs() < 0.0001
    );
}

#[test]
fn overlapping_talkers_keep_independent_dynamics_and_existing_transfer() {
    let mut quiet = at(0);
    let mut reference = [[0.; 2]; BLOCK];
    quiet.add(&[0.04; BLOCK], &mut reference);
    let mut loud = at(36);
    for _ in 0..12 {
        let mut bus = [[0.; 2]; BLOCK];
        quiet.add(&[0.04; BLOCK], &mut bus);
        assert_eq!(bus, reference);
        loud.add(&[1.; BLOCK], &mut bus);
        assert!(bus[BLOCK - 1][1] > bus[BLOCK - 1][0]);
    }
    let mut bus = [[0.; 2]; BLOCK];
    loud.add(&[1.; BLOCK], &mut bus);
    let last = bus[BLOCK - 1];
    let db = 20. * (last[0].hypot(last[1]) / LIFT).log10();
    assert!((db + 12.).abs() < 0.02, "{db} dB");
    let prior = bus;
    assert!(!loud.add(&[f32::NAN; BLOCK], &mut bus));
    assert_eq!(bus, prior);
}

/// A voice at the level that the gain of a microphone aims at, over a film:
/// the limiter must not be heard at work, and a volume must do something.
#[test]
fn a_voice_is_loud_and_leaves_the_limiter_alone() {
    // Syllables of a buzz at about -25 dBFS, with peaks 19 dB above.
    let voice = |at: usize| {
        let phase = (at % 320) as f32;
        let swell = (at % 12_000) as f32 / 12_000. * std::f32::consts::PI;
        0.5 * (-phase / 25.).exp() * (phase * 0.09).cos() * swell.sin()
    };
    let heard = |volume: f32, film: f32| {
        let mut talker = at(0);
        talker.volume(volume);
        let mut limiter = Limiter::default();
        let (mut before, mut held, mut power) = (vec![[0.; 2]; Limiter::LATENCY], 0, 0.);
        for block in 0..400 {
            let mut bus = [[0.; 2]; BLOCK];
            let sent = std::array::from_fn(|i| voice(block * BLOCK + i));
            talker.add(&sent, &mut bus);
            for (i, frame) in bus.iter_mut().enumerate() {
                let film = film * ((block * BLOCK + i) as f32 * 0.013).sin();
                *frame = frame.map(|v| v + film);
            }
            before.extend(bus);
            limiter.process(&mut bus);
            let mut gain = 1f32;
            for (i, frame) in bus.iter().enumerate() {
                let came = before[block * BLOCK + i][0];
                if came.abs() > 0.1 {
                    gain = gain.min(frame[0] / came);
                }
                power += frame[0] * frame[0];
            }
            // More than 1 dB.
            held += u32::from(gain < 0.89);
        }
        let loud = 10. * (power / (400. * BLOCK as f32)).log10();
        (held / 4, loud)
    };
    let (held, loud) = heard(1., 0.15);
    let (alone, louder) = (heard(1., 0.).1, heard(2., 0.).1);
    println!("A voice and a film: {loud:.1} dBFS, held in {held} % of the time");
    println!("Alone: {alone:.1} dBFS, and {louder:.1} dBFS with 200 %");
    assert!(held <= 10, "a voice is held in {held} % of the time");
    assert!(louder > alone + 1.5, "200 % does nothing");
    let mut bus = [[0.; 2]; BLOCK];
    at(0).add(&[0.05; BLOCK], &mut bus);
    assert!(bus[BLOCK - 1][0] > 0.05, "softer in front than it was sent");
}
