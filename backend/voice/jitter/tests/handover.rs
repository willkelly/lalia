//! The first copy sets the clock. Measure a handover on the actual Opus
//! decoder, including the cost if continuous speech forces a change.
use super::*;
use std::collections::BTreeSet;

#[derive(Default, Debug)]
struct Heard {
    decoded: BTreeSet<u32>,
    concealed: usize,
    repeated: usize,
    silent: usize,
}

/// Times in ten-millisecond blocks. Count concealment only *within* a
/// sentence: the normal fade at its end is present on a Link alone too.
fn play(
    arrivals: &mut [(u32, u32, Vec<u8>)],
    ends: &[u32],
    mut record: impl FnMut(&[f32; BLOCK]),
) -> Heard {
    arrivals.sort_by_key(|a| a.0);
    let mut playout = Playout::new().unwrap();
    let mut heard = Heard::default();
    let mut packets = arrivals.iter().peekable();
    let mut output = [0.; BLOCK];
    for block in 0..arrivals.last().unwrap().0 + 30 {
        let at = u64::from(block) * 480;
        while packets.peek().is_some_and(|p| p.0 == block) {
            let (_, sequence, bytes) = packets.next().unwrap();
            if !playout.push(*sequence, at, bytes).unwrap() {
                heard.repeated += 1;
            }
        }
        let missing = playout.missing;
        let before = playout.decoded;
        let source = playout.render(at, &mut output).unwrap();
        record(&output);
        if let Some(n) = playout.decoded {
            if before != Some(n) {
                assert!(heard.decoded.insert(n));
            }
            if !ends.contains(&n) {
                heard.concealed += usize::from(playout.missing > missing);
                heard.silent += usize::from(source == Source::Silent);
            }
        }
    }
    heard
}

#[test]
fn a_pause_absorbs_the_longer_way_without_losing_a_syllable() {
    let mut encoder = Encoder::new().unwrap();
    let mut data = Vec::new();
    for block in 0..1200u32 {
        let input = std::array::from_fn(|i| {
            let phase = u16::try_from((i + usize::try_from(block).unwrap() * BLOCK) % 155).unwrap();
            (f32::from(phase) * std::f32::consts::TAU / 155.).sin() * 0.2
        });
        if let Some(packet) = encoder.capture(u64::from(block) * 480, &input).unwrap() {
            data.push((block / 2, packet.to_vec()));
        }
    }
    for extra in [2, 4, 7] {
        for (pause, loss) in [(true, false), (false, false), (true, true)] {
            let mut arrivals = Vec::new();
            let mut expected = BTreeSet::new();
            let mut copies = 0;
            for (n, bytes) in &data {
                let n = *n;
                // Confirmed after 20 packets. The first sentence ends
                // after 100 packets, or runs past the 500-copy limit.
                if pause && (100..120).contains(&n) || loss && n == 200 {
                    continue;
                }
                expected.insert(n);
                let direct = n < if pause { 100 } else { 520 };
                if direct {
                    arrivals.push((2 * n + 1, n, bytes.clone()));
                    copies += 1;
                }
                arrivals.push((2 * n + 1 + extra, n, bytes.clone()));
            }
            let ends: &[u32] = if pause { &[99, 599] } else { &[599] };
            let result = play(&mut arrivals, ends, |_| {});
            eprintln!(
                "extra {} ms pause {pause} loss {loss}: {} concealed frames, {} silent blocks, {} duplicate or late copies",
                extra * 10,
                result.concealed,
                result.silent,
                result.repeated
            );
            assert_eq!(result.repeated, copies);
            assert_eq!(result.decoded, expected);
            if pause && !loss {
                assert_eq!((result.concealed, result.silent), (0, 0));
            }
            if loss {
                assert!(result.concealed > 0);
            }
        }
    }
}
