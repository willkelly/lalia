use super::*;
use hegel::{TestCase, generators as gs};
use std::{cell::Cell, rc::Rc};

/// Gives back what it hears, one block later, and takes as long as it is told.
struct Fake {
    before: Block,
    cost: Rc<Cell<Option<u32>>>,
}

impl Strong for Fake {
    fn run(&mut self, input: &Block, output: &mut Block) -> Option<u32> {
        *output = std::mem::replace(&mut self.before, *input);
        self.cost.get()
    }
    fn hush(&mut self) {
        self.before = [0.; BLOCK];
    }
}

/// The strong one gives the sound as it is, the light one at half its size,
/// so each sample tells which one is heard.
#[hegel::test(test_cases = 96)]
fn every_block_comes_out_once_and_in_time_whatever_happens(tc: TestCase) {
    let up_to = |max| tc.draw(gs::integers::<u32>().max_value(max));
    let cost = Rc::new(Cell::new(Some(1000)));
    let mut noise = Noise::default();
    // Each block has a level of its own.
    let sound = |block: u32| [1. + (block * 7 % 11) as f32; BLOCK];
    let mut on = up_to(4) > 0;
    assert!(!noise.turn(on), "it is loading already");
    let (mut block, mut opened, mut quiet) = (0, 0, 0);
    // Nothing is known of it while the microphone gives no sound yet.
    let mut last = None;
    let mut costs = Vec::new();
    for _ in 0..1 + up_to(12) {
        let voice = tc.draw(gs::booleans());
        cost.set(Some(1000));
        let mut burst = u32::MAX;
        match up_to(9) {
            0 | 1 => {
                let strong = (up_to(4) > 0).then(|| Fake {
                    before: [0.; BLOCK],
                    cost: cost.clone(),
                });
                let now = match (noise.state(), &strong) {
                    (State::Loading, Some(_)) => State::Strong,
                    (State::Loading, None) => State::Broken,
                    (state, _) => state,
                };
                if now != noise.state() {
                    (quiet, costs) = (0, Vec::new());
                }
                noise.loaded(strong);
                assert_eq!(noise.state(), now);
            }
            2 => {
                on = !on;
                let was = noise.state();
                let loads = noise.turn(on);
                assert_eq!(loads, on && was == State::Broken, "switched");
                if on {
                    (quiet, costs) = (0, Vec::new());
                    assert_ne!(noise.state(), State::Slow, "on tries again");
                }
            }
            3 => {
                noise.pause();
                (quiet, opened) = (PAUSE, block);
            }
            4 => {
                // Off and on while the microphone is closed: no block sees it.
                let was = noise.state();
                let loads = noise.turn(!on) | noise.turn(on);
                assert_eq!(loads, was == State::Broken, "off and on, no block");
                if was == State::Slow {
                    assert_eq!(noise.state(), State::Strong, "off and on, no block");
                    (quiet, costs) = (0, Vec::new());
                }
            }
            5 => cost.set(None),
            6 => cost.set(Some(5100)),
            7 | 8 => {
                cost.set(Some(30_000));
                burst = 1 + up_to(5);
            }
            _ => {}
        }
        for n in 0..1 + up_to(600) {
            if n == burst {
                cost.set(Some(1000));
            }
            let was = noise.state();
            // The worker tells it in each of its rounds.
            assert!(!noise.turn(on), "nobody switched");
            assert_eq!(noise.state(), was, "nobody switched");
            if block == opened && on && was == State::Strong {
                quiet = PAUSE;
            }
            let old = if block >= opened + 2 {
                sound(block - 2)
            } else {
                [0.; BLOCK]
            };
            let light = old.map(|x| x / 2.);
            let mut output = [9.; BLOCK];
            let sure = if voice { SURE } else { SURE - 0.1 };
            noise.run(on, &sound(block), &light, sure, &mut output);
            quiet = if voice { 0 } else { quiet + 1 };
            block += 1;

            let mut expected = was;
            if on && was == State::Strong {
                expected = match cost.get() {
                    None => State::Broken,
                    Some(now) => {
                        costs.push(now);
                        let recent = &costs[costs.len().saturating_sub(500)..];
                        let slow = recent.iter().sum::<u32>() > 2_500_000
                            || recent.iter().filter(|&&c| c == 30_000).count() > 3;
                        if slow { State::Slow } else { State::Strong }
                    }
                };
            }
            assert_eq!(noise.state(), expected);

            if block <= opened + 2 {
                let silent = output == [0.; BLOCK];
                assert!(silent, "the last press is heard");
                last = None;
                continue;
            }
            // 0 is the light one, 1 the strong one.
            let part = output.map(|x| (x / old[0] - 0.5) * 2.);
            let before = last.unwrap_or(part[0]);
            let mut end = before;
            for now in part {
                assert!((-0.01..1.01).contains(&now), "not the sound of its time");
                assert!((now - end).abs() < 0.004, "a click");
                end = now;
            }
            last = Some(end);
            let strong = end > 0.5;
            assert_eq!(strong, end > 0.99, "stays between the two");
            let may = on && expected == State::Strong;
            assert!(may || !strong, "the strong one is heard");
            assert!(
                !strong || before > 0.5 || quiet >= PAUSE,
                "changes in a word"
            );
            assert!(!may || quiet < PAUSE || strong, "it waits for nothing");
        }
    }
}
