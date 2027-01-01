use super::*;
use crate::codec::Encoder;
use hegel::{TestCase, generators as gs};

mod handover;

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
    assert!(!playout.push(23, 4800, &data).unwrap());
    assert!(playout.push(500, 4800, &data).unwrap());
    assert_eq!(playout.render(5280, &mut block).unwrap(), Source::Silent);
    assert_eq!(playout.render(6720, &mut block).unwrap(), Source::Silent);
    assert_eq!(playout.buffered(), 0);
    assert!(!playout.push(500, 7200, &data).unwrap());
}

#[test]
fn a_packet_that_is_only_late_is_heard() {
    let data = packet();
    let mut playout = Playout::new().unwrap();
    let mut block = [0.; BLOCK];
    playout.push(23, 0, &data).unwrap();
    for (at, source) in [
        (1920, Source::Real),
        (2400, Source::Real),
        (2880, Source::Concealed),
    ] {
        assert_eq!(playout.render(at, &mut block).unwrap(), source);
    }
    assert!(playout.push(24, 3360, &data).unwrap());
    // After the 20 ms that are filled already.
    let sources = [3360, 3840, 4320].map(|at| playout.render(at, &mut block).unwrap());
    assert_eq!(sources[2], Source::Real);
    assert!(!playout.push(24, 4800, &data).unwrap());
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
fn reorder_loss_and_bursts_never_replay_or_exceed_the_limit(tc: TestCase) {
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
                assert!(pending.insert(seq));
            }
            // Overflow drops the oldest audio.
            while pending.len() > playout.buffered() {
                recent = pending.pop_first().unwrap();
            }
            assert_eq!(pending.len(), playout.buffered());
            assert!((1..=6).contains(&playout.target_packets()));
            assert!(playout.buffered() <= LIMIT);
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
    playout.flush();
    assert_eq!(
        playout.render(84 * 480, &mut block).unwrap(),
        Source::Silent
    );
    assert_eq!(block, [0.; BLOCK]);
}

#[test]
fn a_gap_fades_before_new_audio_but_revocation_never_drains() {
    let data = packet();
    for revoke in [false, true] {
        let mut p = Playout::new().unwrap();
        let mut block = [0.; BLOCK];
        for (seq, arrival) in [(0, 0), (1, 960), (9, 960), (10, 960)] {
            assert!(p.push(seq, arrival, &data).unwrap());
        }
        // What was said before the gap is heard to its end.
        for n in 2..5 {
            assert_eq!(p.render(480 * n, &mut block).unwrap(), Source::Real);
        }
        if revoke {
            p.flush();
            assert_eq!(p.render(2400, &mut block).unwrap(), Source::Silent);
            assert_eq!(block, [0.; BLOCK]);
            continue;
        }
        p.render(2400, &mut block).unwrap();
        let gap: Vec<_> = (6..16)
            .map(|n| {
                let source = p.render(480 * n, &mut block).unwrap();
                (source, block[BLOCK - 1].abs())
            })
            .collect();
        let real = gap.iter().position(|(s, _)| *s == Source::Real).unwrap();
        assert!(real > 0 && gap[real - 1].1 < 0.005, "{gap:?}");
        assert!(!p.push(8, 7680, &data).unwrap());
    }
}

/// A tone whose packets are late now and then. What fills the gap fades away,
/// and the tone comes back in the middle of a wave: that must not click.
#[hegel::test(test_cases = 48)]
fn sound_that_comes_late_goes_on_without_a_click(tc: TestCase) {
    let up_to = |max| tc.draw(gs::integers::<u32>().max_value(max));
    let mut encoder = Encoder::new().unwrap();
    let mut p = Playout::new().unwrap();
    let mut out = [0.; BLOCK];
    // One wave does not fit into a packet, so each gap ends elsewhere in it.
    let pitch = 0.02 + 0.0001 * up_to(100) as f32;
    let mut packets = Vec::new();
    let mut late = 0;
    let mut last = 0.;
    for n in 0..160_u32 {
        let mut opus = Vec::new();
        for half in 0..2 {
            let at = usize::try_from(2 * n + half).unwrap() * BLOCK;
            let tone = std::array::from_fn(|i| 0.3 * ((at + i) as f32 * pitch).sin());
            let at = u64::try_from(at).unwrap();
            if let Some(packet) = encoder.capture(at, &tone).unwrap() {
                opus = packet.to_vec();
            }
        }
        packets.push((n, opus));
        if late == 0 && n % 20 == 10 {
            late = 3 + up_to(6);
        }
        late = late.saturating_sub(1);
        let at = u64::from(n) * PERIOD;
        if late == 0 {
            for (sequence, opus) in packets.drain(..) {
                p.push(sequence, at, &opus).unwrap();
            }
        }
        for half in 0..2 {
            p.render(at + half * 480, &mut out).unwrap();
            for sample in out {
                // The first packet may begin loud.
                assert!(n < 8 || f32::abs(sample - last) < 0.03, "a click");
                last = sample;
            }
        }
    }
}

/// A turn begins with eight packets at once. The silent ones are skipped at
/// once, and the first pause gives back the delay of the others.
#[hegel::test(test_cases = 48)]
fn a_turn_that_begins_with_its_past_is_soon_in_time(tc: TestCase) {
    let up_to = |max| tc.draw(gs::integers::<u32>().max_value(max));
    let mut encoder = Encoder::new().unwrap();
    let mut p = Playout::new().unwrap();
    let mut out = [0.; BLOCK];
    let mut speaks = |n: u32, spoken: bool| {
        let mut opus = None;
        for half in 0..2 {
            let at = usize::try_from(2 * n + half).unwrap() * BLOCK;
            let tone = std::array::from_fn(|i| {
                0.2 * f32::from(u8::from(spoken)) * ((at + i) as f32 * 0.05).sin()
            });
            let at = u64::try_from(at).unwrap();
            opus = encoder.capture(at, &tone).unwrap().map(<[u8]>::to_vec);
        }
        opus.unwrap()
    };
    let mut n = 0;
    for _ in 0..12 {
        // How much of the past is silent, then words, a pause, words.
        let silent = up_to(7);
        let words = 9 + up_to(40);
        let pause = 15;
        let mut waiting = Vec::new();
        let begins = n;
        for turn in 0..words + pause + 10 {
            let spoken = turn >= silent && !(words..words + pause).contains(&turn);
            waiting.push((n, speaks(n, spoken)));
            n += 1;
            let at = u64::from(n) * PERIOD;
            if turn >= 7 {
                for (sequence, opus) in waiting.drain(..) {
                    assert!(p.push(sequence, at, &opus).unwrap());
                }
            }
            for half in 0..2 {
                p.render(at + half * 480, &mut out).unwrap();
            }
            // A target of one packet, and one more while a frame is played.
            let extra = match turn {
                0..=12 => 9,
                _ if turn < words + pause => 10 - silent as usize,
                _ => 2,
            };
            assert!(
                p.buffered() <= extra && p.target_packets() <= 2,
                "{} wait for {} in turn {begins}, packet {turn}, {silent} silent",
                p.buffered(),
                p.target_packets()
            );
        }
        // Nothing is sent, and my speaker goes on.
        let gap = 20 + up_to(100);
        for _ in 0..gap {
            speaks(n, false);
            n += 1;
            for half in 0..2 {
                p.render(u64::from(n) * PERIOD + half * 480, &mut out)
                    .unwrap();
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
