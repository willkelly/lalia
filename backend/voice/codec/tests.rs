use super::*;
use hegel::{TestCase, generators as gs};
use std::f32::consts::TAU;

unsafe extern "C" {
    fn opus_packet_has_lbrr(packet: *const u8, len: c_int) -> c_int;
}

fn tone() -> [f32; BLOCK] {
    // Five complete cycles per block, no phase jump at packet edges.
    std::array::from_fn(|i| (TAU * f32::from(u16::try_from(i).unwrap()) / 96.).sin() * 0.2)
}

#[test]
fn real_opus_keeps_twenty_ms_cbr_for_tones_and_silence_at_every_tier() {
    let mut encoder = Encoder::new().unwrap();
    let mut decoder = Decoder::new().unwrap();
    let mut at = 0;
    let mut decoded = [0.; FRAME];
    for (rate, size) in [(Rate::High, 80), (Rate::Medium, 60), (Rate::Low, 40)] {
        encoder.configure(rate, 8).unwrap();
        for block in [tone(), [0.; BLOCK]] {
            let mut total = 0.;
            for _ in 0..30 {
                assert_eq!(encoder.capture(at, &block), Ok(None));
                let packet = encoder.capture(at + 480, &block).unwrap().unwrap();
                assert_eq!(packet.len(), size);
                decoder.decode(Input::Packet(packet), &mut decoded).unwrap();
                total += decoded.iter().map(|v| v * v).sum::<f32>();
                at += 960;
            }
            let energy: f32 = decoded.iter().map(|v| v * v).sum();
            if block[1] == 0. {
                assert!(energy < 0.01, "silence energy {energy}");
            } else {
                assert!(total > 300., "{rate:?} sustained tone energy {total}");
                let correlation: f32 = decoded.iter().zip(&decoded[96..]).map(|(a, b)| a * b).sum();
                assert!(
                    energy > 1. && correlation > 0.75 * energy,
                    "tone {energy}, {correlation}"
                );
            }
        }
    }
}

#[test]
fn recovery_does_not_consume_the_following_packet_and_reset_discards_prediction() {
    let mut encoder = Encoder::new().unwrap();
    let mut decoder = Decoder::new().unwrap();
    let mut out = [0.; FRAME];
    encoder.configure(Rate::High, 15).unwrap();
    for n in 0..16 {
        let _ = encoder.capture(n * 960, &tone()).unwrap();
        let packet = encoder.capture(n * 960 + 480, &tone()).unwrap().unwrap();
        match n {
            7 => continue,
            8 => decoder.decode(Input::Recovery(packet), &mut out).unwrap(),
            12 => {
                decoder.decode(Input::Lost, &mut out).unwrap();
                continue;
            }
            _ => {}
        }
        decoder.decode(Input::Packet(packet), &mut out).unwrap();
        assert!(out.iter().all(|x| x.is_finite()));
    }
    assert!(out.iter().any(|x| x.abs() > 0.05));
    decoder.reset().unwrap();
    decoder.decode(Input::Lost, &mut out).unwrap();
    assert!(out.iter().all(|x| x.abs() < 1e-6));
    for packet in [&[][..], &[4; 80], &[0; 80], &[0; 81]] {
        out.fill(1.);
        assert_eq!(
            decoder.decode(Input::Packet(packet), &mut out),
            Err(Error::InvalidInput)
        );
        assert_eq!(out, [0.; FRAME]);
    }
}

/// While packets are only late, sound is made up. When they come, each of them
/// sounds as if it had come in time.
#[hegel::test(test_cases = 64)]
fn made_up_sound_changes_no_packet_that_comes_after_it(tc: TestCase) {
    let mut encoder = Encoder::new().unwrap();
    let (mut steady, mut waits) = (Decoder::new().unwrap(), Decoder::new().unwrap());
    let loss = tc.draw(gs::integers::<u32>().max_value(20));
    encoder.configure(Rate::High, loss).unwrap();
    for n in 0..tc.draw(gs::integers::<u64>().min_value(1).max_value(40)) {
        let pitch = tc.draw(gs::integers::<u16>().min_value(100).max_value(4000));
        let word = std::array::from_fn(|i| {
            let i = f32::from(u16::try_from(i).unwrap());
            (TAU * f32::from(pitch) * i / 48_000.).sin() * 0.2
        });
        let _ = encoder.capture(n * 960, &word).unwrap();
        let packet = encoder.capture(n * 960 + 480, &word).unwrap().unwrap();
        let (mut wants, mut is) = ([0.; FRAME], [0.; FRAME]);
        let late = tc.draw(gs::integers::<u8>().max_value(4));
        for _ in 0..late {
            waits.decode(Input::Lost, &mut is).unwrap();
        }
        assert_eq!(waits.go_back(), late > 0);
        steady.decode(Input::Packet(packet), &mut wants).unwrap();
        waits.decode(Input::Packet(packet), &mut is).unwrap();
        assert_eq!(wants, is);
    }
}

#[test]
fn a_gap_or_invalid_sample_permanently_closes_this_encoder() {
    for (at, sample, error) in [
        (481, 0., Error::Discontinuity),
        (480, f32::NAN, Error::InvalidInput),
    ] {
        let mut encoder = Encoder::new().unwrap();
        assert_eq!(encoder.capture(0, &tone()), Ok(None));
        assert_eq!(encoder.capture(at, &[sample; BLOCK]), Err(error));
        assert_eq!(encoder.capture(480, &tone()), Err(Error::Codec));
        assert_eq!(encoder.configure(Rate::High, 0), Err(Error::Codec));
    }
}

pub(crate) fn syllables() -> (Vec<f32>, Vec<Vec<u8>>, usize) {
    let mut encoder = Encoder::new().unwrap();
    encoder.configure(Rate::High, 15).unwrap();
    let mut delay: c_int = 0;
    // SAFETY: OPUS_GET_LOOKAHEAD takes one writable opus_int32 pointer.
    assert_eq!(
        unsafe { opus_encoder_ctl(encoder.handle.0.as_ptr(), 4027, &raw mut delay) },
        0
    );
    let delay = usize::try_from(delay).unwrap();
    let mut source = Vec::new();
    let mut packets = Vec::new();
    let mut phase = 0f32;
    for n in 0..240u16 {
        let block = std::array::from_fn(|i| {
            let time = f32::from(n) / 100. + f32::from(u16::try_from(i).unwrap()) / 48000.;
            phase = (phase + TAU * (160. + 42. * (time * TAU * 2.7).sin()) / 48000.) % TAU;
            let envelope = (0.55 + 0.45 * (TAU * 4.3 * time).sin()).powi(2);
            0.22 * envelope * (phase.sin() + 0.6 * (3. * phase).sin() + 0.3 * (7. * phase).sin())
        });
        source.extend(block);
        if let Some(packet) = encoder.capture(u64::from(n) * 480, &block).unwrap() {
            packets.push(packet.to_vec());
        }
    }
    (source, packets, delay)
}

#[test]
fn in_band_redundancy_reconstructs_missing_syllables_better_than_prediction() {
    let (source, packets, delay) = syllables();
    let mut recovered = 0;
    let mut errors = [0f64; 2];
    for i in 5..packets.len() - 1 {
        let next = &packets[i + 1];
        // SAFETY: immutable complete packet and its actual byte count.
        if unsafe { opus_packet_has_lbrr(next.as_ptr(), c_int::try_from(next.len()).unwrap()) } != 1
        {
            continue;
        }
        recovered += 1;
        let start = i * FRAME - delay;
        for (err, input) in errors.iter_mut().zip([Input::Recovery(next), Input::Lost]) {
            let mut decoder = Decoder::new().unwrap();
            let mut out = [0.; FRAME];
            for packet in &packets[i - 5..i] {
                decoder.decode(Input::Packet(packet), &mut out).unwrap();
            }
            decoder.decode(input, &mut out).unwrap();
            *err += source[start..start + FRAME]
                .iter()
                .zip(out)
                .map(|(a, b)| f64::from(a - b).powi(2))
                .sum::<f64>();
        }
    }
    assert!(recovered >= 10, "only {recovered} redundant frames");
    // Require at least 1 dB less residual energy, not just a difference
    // from PLC. This synthetic pitch sweep measures about 1.8 dB.
    assert!(
        10. * (errors[1] / errors[0]).log10() >= 1.,
        "FEC vs PLC: {errors:?}"
    );
}

#[hegel::test(test_cases = 64)]
fn malformed_and_arbitrary_frames_never_leave_stale_samples(tc: TestCase) {
    let mut decoder = Decoder::new().unwrap();
    let mut bytes = [0; 80];
    for size in [40, 60, 80] {
        let mut block = [1.; FRAME];
        for byte in &mut bytes[..size] {
            *byte = tc.draw(gs::integers::<u8>());
        }
        let result = decoder.decode(Input::Packet(&bytes[..size]), &mut block);
        if result.is_err() {
            assert_eq!(block, [0.; FRAME]);
        }
        assert!(block.iter().all(|x| x.is_finite()));
        for header in [[4, 0], [0, 0], [11, 65]] {
            bytes[..2].copy_from_slice(&header);
            // Code 3, one 20 ms frame with an impossible padding length.
            bytes[2] = 255;
            block.fill(1.);
            assert!(
                decoder
                    .decode(Input::Packet(&bytes[..size]), &mut block)
                    .is_err()
            );
            assert_eq!(block, [0.; FRAME]);
        }
    }
}
