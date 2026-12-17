use super::*;
use crate::codec::Encoder;
use hegel::{TestCase, generators as gs};

fn packet() -> Vec<u8> {
    let mut encoder = Encoder::new().unwrap();
    let input = std::array::from_fn(|i| {
        (f32::from(u16::try_from(i).unwrap()) * std::f32::consts::TAU / 96.).sin() * 0.25
    });
    assert!(encoder.capture(0, &input).unwrap().is_none());
    encoder.capture(480, &input).unwrap().unwrap().to_vec()
}

#[test]
fn a_single_frame_starts_at_the_deadline_then_conceals_fades_and_stops() {
    let data = packet();
    let mut playout = Playout::new().unwrap();
    let mut block = [1.; BLOCK];
    assert!(playout.push(23, 0, &data).unwrap());
    for at in [0, 480, 960, 1440] {
        assert_eq!(playout.render(at, &mut block).unwrap(), Source::Silent);
        assert_eq!(block, [0.; BLOCK]);
    }
    assert_eq!(playout.render(1920, &mut block).unwrap(), Source::Real);
    assert_eq!(playout.render(2400, &mut block).unwrap(), Source::Real);
    assert!(block.iter().any(|x| x.abs() > 0.05));
    for at in [2880, 3360, 3840, 4320] {
        assert_eq!(playout.render(at, &mut block).unwrap(), Source::Concealed);
        assert!(!playout.push(23, at, &data).unwrap());
    }
    assert!(block[BLOCK - 1].abs() < 0.005);
    assert_eq!(playout.render(4800, &mut block).unwrap(), Source::Silent);
    assert_eq!(block, [0.; BLOCK]);
    assert!(!playout.push(25, 4800, &data).unwrap());
    assert!(playout.push(500, 4800, &data).unwrap());
    assert_eq!(playout.render(5280, &mut block).unwrap(), Source::Silent);
    assert_eq!(playout.render(6720, &mut block).unwrap(), Source::Silent);
    assert_eq!(playout.buffered(), 0);
    assert!(!playout.push(500, 7200, &data).unwrap());
}

#[test]
fn a_later_packet_is_kept_after_recovery_and_a_late_original_never_rewinds() {
    let data = packet();
    let mut playout = Playout::new().unwrap();
    let mut block = [0.; BLOCK];
    playout.push(0, 0, &data).unwrap();
    playout.push(2, 1920, &data).unwrap();
    let mut phases = Vec::new();
    for n in 0..6 {
        let at = 1920 + 480 * n;
        phases.push(playout.render(at, &mut block).unwrap());
        if n == 2 {
            assert_eq!(playout.buffered(), 1);
            assert!(!playout.push(1, at, &data).unwrap());
            // Keep the next position available: fractional resampling
            // can cross into packet 3 before the end of the sixth block.
            assert!(playout.push(3, at, &data).unwrap());
        }
    }
    assert_eq!(phases[0], Source::Real);
    assert!(phases.contains(&Source::Concealed));
    assert_eq!(phases[5], Source::Real);
    assert!(block.iter().any(|x| x.abs() > 0.05));
}

#[test]
fn independent_capture_clocks_stay_audible_without_periodic_gaps() {
    let data = packet();
    for interval in [956, 959, 961, 964] {
        let mut playout = Playout::new().unwrap();
        let mut seq = 0;
        for n in 0..3200 {
            let at = n * 480;
            let arrival = u64::from(seq) * interval + u64::from(seq % 3) * 3;
            if arrival <= at {
                assert!(playout.push(seq, arrival, &data).unwrap());
                seq += 1;
            }
            let source = playout.render(at, &mut [0.; BLOCK]).unwrap();
            if n >= 4 {
                assert_eq!(source, Source::Real, "block {n} at interval {interval}");
            }
            assert!(playout.buffered() <= 3);
            if n >= 1600 && n % 2 == 0 {
                // At a render boundary, the next queued packet is at
                // most one frame beyond the target delay. The P servo's
                // steady-state error is drift times two seconds.
                let queued = u64::from(seq) - u64::try_from(playout.buffered()).unwrap();
                let target = u64::try_from(playout.target_packets()).unwrap() * PERIOD;
                let end = queued * interval + target;
                assert!(
                    (at + 480).abs_diff(end) <= 960 + 420,
                    "{interval} {n} {end}"
                );
            }
        }
    }
}

#[hegel::test(test_cases = 48)]
fn reorder_loss_and_bursts_never_replay_or_exceed_the_target_plus_two(tc: TestCase) {
    let data = packet();
    let mut playout = Playout::new().unwrap();
    let mut block = [0.; BLOCK];
    // Start with one known, fully rendered sequence. This gives the
    // unrestricted burst model a public replay probe even across resets.
    let anchor = tc.draw(gs::integers::<u32>().max_value(1000));
    playout.push(anchor, 0, &data).unwrap();
    playout.push(anchor + 1, 960, &data).unwrap();
    for at in [960, 1440] {
        assert_eq!(playout.render(at, &mut block).unwrap(), Source::Real);
    }
    let mut highest = anchor + 1;
    let mut pending = std::collections::BTreeSet::from([highest]);
    let mut recent = anchor;
    for n in 4..84 {
        let at = n * 480;
        let count = tc.draw(gs::integers::<u8>().max_value(4));
        for _ in 0..count {
            let seq = tc.draw(
                gs::integers::<u32>()
                    .max_value(highest + 5)
                    .min_value(highest.saturating_sub(5)),
            );
            highest = highest.max(seq);
            if playout.push(seq, at, &data).unwrap() {
                assert!(!playout.push(seq, at, &data).unwrap());
                // A new spurt can replace the entire queue with one packet.
                if playout.buffered() == 1 {
                    pending.clear();
                }
                assert!(pending.insert(seq));
            }
            // Overflow and target shrink drop the furthest future audio.
            while pending.len() > playout.buffered() {
                pending.pop_last();
            }
            assert_eq!(pending.len(), playout.buffered());
            assert!((1..=6).contains(&playout.target_packets()));
            assert!(playout.buffered() <= playout.target_packets() + 2);
        }
        let source = playout.render(at, &mut block).unwrap();
        // Only rendering consumes the front. Probe the newest consumed
        // sequence even on later ticks with no new audio or after a reset.
        while pending.len() > playout.buffered() {
            recent = pending.pop_first().unwrap();
        }
        assert!(!playout.push(recent, at, &data).unwrap());
        assert!(!playout.push(anchor, at, &data).unwrap());
        assert!(block.iter().all(|x| x.is_finite()));
        if source == Source::Silent {
            assert_eq!(block, [0.; BLOCK]);
        }
    }
    playout.flush().unwrap();
    assert_eq!(
        playout.render(84 * 480, &mut block).unwrap(),
        Source::Silent
    );
    assert_eq!(block, [0.; BLOCK]);
}

#[test]
fn discontinuities_fade_before_new_audio_but_revocation_never_drains() {
    let data = packet();
    for (seq, arrival) in [(9, 1440), (2, 3841)] {
        for revoke in [false, true] {
            let mut p = Playout::new().unwrap();
            let mut block = [0.; BLOCK];
            p.push(0, 0, &data).unwrap();
            p.push(1, 960, &data).unwrap();
            // Delay the first render in the long-gap case so the
            // previous talk spurt is active, not already silent.
            let mut at = if seq == 2 { 2880 } else { 960 };
            while at < arrival {
                p.render(at, &mut block).unwrap();
                at += 480;
            }
            let last = block[BLOCK - 1];
            assert_ne!(last, 0.);
            assert!(p.push(seq, arrival, &data).unwrap());
            assert_eq!(p.target_packets(), if seq == 2 { 2 } else { 1 });
            assert!(!p.push(seq - 1, arrival, &data).unwrap());
            assert!(!p.push(u32::MAX, arrival, &data).unwrap());
            if revoke {
                p.flush().unwrap();
                assert_eq!(p.render(at, &mut block).unwrap(), Source::Silent);
                assert_eq!(block, [0.; BLOCK]);
            } else {
                assert_eq!(p.render(at, &mut block).unwrap(), Source::Concealed);
                assert_eq!(block[0], last);
                assert!(block.windows(2).all(|w| w[0].abs() >= w[1].abs()));
                assert_eq!(block[BLOCK - 1], 0.);
                assert!(p.push(seq + 1, arrival + 480, &data).unwrap());
                assert_eq!(p.render(at + 480, &mut block).unwrap(), Source::Real);
            }
        }
    }
}

#[test]
fn repeated_seventy_ms_stalls_deepen_the_queue_even_after_underrun() {
    let mut p = Playout::new().unwrap();
    let data = packet();
    p.push(0, 0, &data).unwrap();
    p.push(1, 960, &data).unwrap();
    assert_eq!(p.target_packets(), 1);
    let mut at = 960;
    for seq in 2..=5 {
        let arrival = 960 + u64::from(seq - 1) * 3360;
        while at < arrival {
            p.render(at, &mut [0.; BLOCK]).unwrap();
            at += 480;
        }
        p.push(seq, arrival, &data).unwrap();
        assert!(!p.push(0, arrival, &data).unwrap());
    }
    assert!(p.target_packets() >= 3);
}

#[test]
fn beyond_the_drift_limit_a_late_clock_reprimes_and_resumes() {
    let data = packet();
    let mut p = Playout::new().unwrap();
    let mut seq = 0;
    let mut interrupted = false;
    let mut consecutive = 0;
    for n in 0..1600 {
        let at = n * 480;
        // Slow for eight seconds, then back at nominal speed.
        let arrival = u64::from(seq) * 960 + u64::from(seq.min(400)) * 16;
        if arrival <= at {
            p.push(seq, arrival, &data).unwrap();
            seq += 1;
        }
        if p.render(at, &mut [0.; BLOCK]).unwrap() == Source::Real {
            consecutive += 1;
        } else if n > 4 {
            interrupted = true;
            consecutive = 0;
        }
        assert!(p.buffered() <= p.target_packets() + 2);
    }
    assert!(interrupted);
    assert!(consecutive > 700, "last run {consecutive}");
}

#[test]
fn failed_recovery_fades_like_an_absent_packet() {
    let data = packet();
    let mut tails = Vec::new();
    for malformed in [false, true] {
        let mut p = Playout::new().unwrap();
        p.push(0, 0, &data).unwrap();
        p.push(1, 960, &data).unwrap();
        let mut block = [0.; BLOCK];
        for n in 2..8 {
            if n == 6 && malformed {
                p.push(3, 2880, &[4; 80]).unwrap();
            }
            p.render(n * 480, &mut block).unwrap();
        }
        tails.push(block);
    }
    assert_eq!(tails[0], tails[1]);
    assert!(tails[0][BLOCK - 1].abs() < 0.005);
}

#[test]
fn queued_speech_redundancy_improves_correlation_over_late_delivery() {
    let (source, packets, delay) = crate::codec::tests::syllables();
    let mut correlation = [0.; 2];
    for i in 5..packets.len() - 1 {
        for (score, early) in correlation.iter_mut().zip([true, false]) {
            let mut p = Playout::new().unwrap();
            let mut block = [0.; BLOCK];
            let mut dot = 0.;
            let mut power = 0.;
            for (k, packet) in packets[i - 5..=i + 1].iter().enumerate() {
                let at = u64::try_from(k).unwrap() * PERIOD;
                if k != 5 && (k != 6 || early) {
                    p.push(u32::try_from(k).unwrap(), at, packet).unwrap();
                }
                if k == 0 {
                    continue;
                }
                for half in 0..2 {
                    let source_kind = p.render(at + 480 * half, &mut block).unwrap();
                    if k == 6 {
                        assert_eq!(source_kind, Source::Concealed);
                        let start = i * FRAME - delay - 1 + usize::try_from(half).unwrap() * BLOCK;
                        for (&original, sample) in source[start..].iter().zip(block) {
                            dot += f64::from(original * sample);
                            power += f64::from(sample * sample);
                        }
                    }
                }
            }
            *score += dot / power.max(1e-12).sqrt();
        }
    }
    assert!(correlation[0] > correlation[1], "{correlation:?}");
}

#[hegel::test(test_cases = 32)]
fn deadline_model_matches_each_played_sample_and_concealment(tc: TestCase) {
    // Small arrival perturbations stay within one resampler quantum.
    // This gives an exact oracle from the capture timeline, independent
    // of queue indices, buffering or decoder cursor representation.
    let (_, packets, _) = crate::codec::tests::syllables();
    let mut p = Playout::new().unwrap();
    let mut decoder = Decoder::new().unwrap();
    let mut last = 0.;
    let mut previous_loss = false;
    let mut missing = false;
    p.push(0, 0, &packets[0]).unwrap();
    for i in 0..32 {
        let now = u64::try_from(i + 1).unwrap() * PERIOD;
        let next_missing = i > 0 && !missing && tc.draw(gs::booleans());
        if !next_missing {
            let early = tc.draw(gs::integers::<u64>().max_value(8));
            assert!(
                p.push(u32::try_from(i + 1).unwrap(), now - early, &packets[i + 1])
                    .unwrap()
            );
        }
        let mut expected = [0.; FRAME];
        let input = if missing {
            Input::Recovery(&packets[i + 1])
        } else {
            Input::Packet(&packets[i])
        };
        decoder.decode(input, &mut expected).unwrap();
        for half in 0..2 {
            let mut block = [0.; BLOCK];
            let kind = p.render(now + 480 * half, &mut block).unwrap();
            let concealed = missing || (previous_loss && half == 0);
            assert_eq!(
                kind,
                if concealed {
                    Source::Concealed
                } else {
                    Source::Real
                }
            );
            let offset = usize::try_from(half).unwrap() * BLOCK;
            for (sample, &original) in block.iter().zip(&expected[offset..]) {
                assert_eq!(*sample, last);
                last = original;
            }
            assert!(!p.push(u32::try_from(i).unwrap(), now, &packets[i]).unwrap());
        }
        previous_loss = missing;
        missing = next_missing;
    }
}
