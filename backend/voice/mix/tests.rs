use super::*;
use hegel::{TestCase, generators as gs};

#[test]
fn removing_a_binding_preserves_the_exact_surviving_audio_in_lookahead() {
    let mut seats = Seats::new([0; 32], [1; 32]);
    let left = seats.reserve([0; 32]);
    let right = seats.reserve([1; 32]);
    let mut retired = Talker::new(left, Layout::Headphones);
    let mut survivor = Talker::new(right, Layout::Headphones);
    let mut reference = Talker::new(right, Layout::Headphones);
    let mut mixed = Mixer::new(Layout::Headphones);
    let mut expected = Mixer::new(Layout::Headphones);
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
        mixed.render(&media, None, &mut out);
        expected.render(&media, None, &mut control);
        if n > 0 {
            assert_eq!(out[..240], control[..240]);
        }
        mixed.rebuild(std::iter::once(&survivor));
    }
}

#[hegel::test(test_cases = 48)]
fn joins_and_returns_never_move_a_speaker(tc: TestCase) {
    let mut seats = Seats::new(
        [tc.draw(gs::integers::<u8>()); 32],
        [tc.draw(gs::integers::<u8>()); 32],
    );
    let mut assigned = Vec::new();
    for _ in 0..64 {
        let account = [tc.draw(gs::integers::<u8>().max_value(47)); 32];
        let position = seats.reserve(account);
        if let Some((_, known)) = assigned.iter().find(|(id, _)| *id == account) {
            assert_eq!(known, &position);
            continue;
        }
        let nearest = |point: f32| {
            assigned
                .iter()
                .map(|(_, p): &(_, Position)| (point - p.degrees).abs())
                .fold(72., f32::min)
        };
        if assigned.is_empty() {
            assert_eq!(position.degrees, 0.);
        } else {
            // Independent grid of possible alternatives, including both
            // endpoints. A reserved position can never be reused.
            let distance = nearest(position.degrees);
            assert!(distance > 0.);
            assert!((-288i16..=288).all(|i| nearest(f32::from(i) / 8.) <= distance));
        }
        assert!(position.degrees.abs() <= 36.);
        assigned.push((account, position));
        for &(id, old) in &assigned {
            assert_eq!(seats.reserve(id), old);
        }
    }
}

#[test]
fn headphones_delay_only_the_far_ear_mono_has_no_delay_and_mute_purges_it() {
    let mut seats = Seats::new([0; 32], [0; 32]);
    let mut impulse = [0.; BLOCK];
    impulse[0] = 1.;
    for (id, angle) in [(0, 0.), (1, 36.), (2, -36.)] {
        let pos = seats.reserve([id; 32]);
        assert_eq!(pos.degrees, angle);
        let mut stereo = Talker::new(pos, Layout::Headphones);
        let mut mono = Talker::new(pos, Layout::Mono);
        let mut speakers = Talker::new(pos, Layout::Stereo);
        let mut direct = [[0.; 2]; BLOCK];
        assert!(speakers.add(&impulse, &mut direct));
        assert_eq!(direct[1..], [[0.; 2]; BLOCK - 1]);
        let mut left = [[0.; 2]; BLOCK];
        let mut right = left;
        assert!(stereo.add(&impulse, &mut left));
        assert!(mono.add(&impulse, &mut right));
        assert_eq!(right[0], [std::f32::consts::FRAC_1_SQRT_2; 2]);
        assert_eq!(right[1..], [[0.; 2]; BLOCK - 1]);
        assert!((left.iter().flatten().map(|v| v * v).sum::<f32>() - 1.).abs() < 1e-6);
        if angle != 0. {
            let far = usize::from(angle < 0.);
            assert!(left[0][1 - far] > left[18][far]);
            assert_eq!(left[0][far], 0.);
            assert!(left[18][far] > 0.);
            assert_eq!(direct[0][far], left[18][far]);
            assert_eq!(direct[0][1 - far], left[0][1 - far]);
        }
        let mut tail = [0.; BLOCK];
        tail[BLOCK - 1] = 1.;
        stereo.add(&tail, &mut left);
        stereo.volume(0.);
        let mut silent = [[0.; 2]; BLOCK];
        assert!(!stereo.add(&impulse, &mut silent));
        stereo.volume(1.);
        stereo.add(&[0.; BLOCK], &mut silent);
        assert_eq!(silent, [[0.; 2]; BLOCK]);
    }
}

#[test]
fn measured_compression_curve_attack_and_release() {
    let pos = Seats::new([0; 32], [0; 32]).reserve([1; 32]);
    // Constant signals have RMS equal to their amplitude. Read the
    // envelope from output power across both ears, not internal state.
    let level = |x: [f32; 2]| x[0].hypot(x[1]);
    for (db, expected) in [
        (-36., -36.),
        (-21., -21.),
        (-18., -18.5),
        (-15., -17.),
        (-12., -16.),
        (-6., -14.),
        (0., -12.),
    ] {
        let mut talker = Talker::new(pos, Layout::Mono);
        let input = [10f32.powf(db / 20.); BLOCK];
        let mut bus = [[0.; 2]; BLOCK];
        for _ in 0..12 {
            bus.fill([0.; 2]);
            talker.add(&input, &mut bus);
        }
        assert!((20. * level(bus[BLOCK - 1]).log10() - expected).abs() < 0.01);
    }
    let mut talker = Talker::new(pos, Layout::Mono);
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
    let mut seats = Seats::new([0; 32], [0; 32]);
    let mut quiet = Talker::new(seats.reserve([0; 32]), Layout::Headphones);
    let mut reference = [[0.; 2]; BLOCK];
    quiet.add(&[0.04; BLOCK], &mut reference);
    let mut loud = Talker::new(seats.reserve([1; 32]), Layout::Headphones);
    for n in 2..=32 {
        seats.reserve([n; 32]);
    }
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
    let db = 10. * (last[0] * last[0] + last[1] * last[1]).log10();
    assert!((db + 12.).abs() < 0.02, "{db} dB");
    let prior = bus;
    assert!(!loud.add(&[f32::NAN; BLOCK], &mut bus));
    assert_eq!(bus, prior);
}
