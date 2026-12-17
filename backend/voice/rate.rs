//! One common encode for the whole call. A new path invalidates the
//! observation window, not the rate already in use.
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rate {
    Low,
    Medium,
    #[default]
    High,
}

impl Rate {
    pub fn bits_per_second(self) -> i32 {
        match self {
            Self::Low => 16_000,
            Self::Medium => 24_000,
            Self::High => 32_000,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Path {
    pub sent: u64,
    pub lost: u64,
    pub rtt: Duration,
    pub minimum: Duration,
}

#[derive(Default)]
pub struct Controller {
    rate: Rate,
    bad: u8,
    good: u8,
    // Smoothed worst loss in basis points.
    loss: u32,
}

impl Controller {
    pub fn rate(&self) -> Rate {
        self.rate
    }

    pub fn loss_percent(&self) -> u32 {
        self.loss.div_ceil(100)
    }

    pub fn migrated(&mut self) {
        self.bad = 0;
        self.good = 0;
    }

    /// One observation per active path, once per complete second. A
    /// missing measurement cannot be evidence that it is safe to step up.
    pub fn observe(&mut self, paths: &[Path]) {
        let mut worst = 0;
        let mut measured = false;
        let mut bad = false;
        let mut good = !paths.is_empty();
        for p in paths {
            if p.sent == 0 || p.lost > p.sent || p.minimum.is_zero() || p.rtt < p.minimum {
                good = false;
                continue;
            }
            let lost = u128::from(p.lost) * 100;
            measured = true;
            let sent = u128::from(p.sent);
            worst = worst.max(u32::try_from(lost * 100 / sent).unwrap());
            bad |= lost > sent * 5 || p.rtt.as_nanos() > 2 * p.minimum.as_nanos();
            good &= lost < sent && 4 * p.rtt.as_nanos() < 5 * p.minimum.as_nanos();
        }
        if measured {
            self.loss = (3 * self.loss + worst) / 4;
        }
        self.bad = if bad { self.bad + 1 } else { 0 };
        self.good = if good { self.good + 1 } else { 0 };
        if self.bad == 2 {
            self.rate = match self.rate {
                Rate::High => Rate::Medium,
                Rate::Medium | Rate::Low => Rate::Low,
            };
            self.bad = 0;
        } else if self.good == 10 {
            self.rate = match self.rate {
                Rate::Low => Rate::Medium,
                Rate::Medium | Rate::High => Rate::High,
            };
            self.good = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    #[test]
    fn no_observations_interrupt_streaks_without_clearing_loss() {
        let mut controller = Controller::default();
        let impaired = Path {
            sent: 100,
            lost: 12,
            minimum: Duration::from_millis(1),
            rtt: Duration::from_millis(1),
        };
        controller.observe(&[impaired]);
        controller.observe(&[]);
        assert_eq!(controller.loss_percent(), 3);
        controller.observe(&[impaired]);
        assert_eq!(controller.rate(), Rate::High);
    }

    #[hegel::test(test_cases = 64)]
    fn two_bad_or_ten_good_windows_are_consecutive_across_all_paths(tc: TestCase) {
        let mut controller = Controller::default();
        let healthy = Path {
            sent: 100,
            lost: 0,
            minimum: Duration::from_millis(20),
            rtt: Duration::from_millis(20),
        };
        let mut expected = 32;
        let mut loss = 0u32;
        let mut streak = 0;
        for _ in 0..16 {
            let (path, direction) = match tc.draw(gs::integers::<u8>().max_value(8)) {
                0 => (Path { lost: 6, ..healthy }, -1),
                1 => (
                    Path {
                        rtt: Duration::from_millis(41),
                        ..healthy
                    },
                    -1,
                ),
                2 => (healthy, 1),
                3 => (Path { lost: 1, ..healthy }, 0),
                4 => (Path { lost: 5, ..healthy }, 0),
                5 => (
                    Path {
                        rtt: Duration::from_millis(40),
                        ..healthy
                    },
                    0,
                ),
                6 => (Path { sent: 0, ..healthy }, 0),
                7 => (
                    Path {
                        lost: 101,
                        ..healthy
                    },
                    0,
                ),
                _ => (
                    Path {
                        rtt: Duration::from_millis(25),
                        ..healthy
                    },
                    0,
                ),
            };
            if tc.draw(gs::booleans()) {
                controller.migrated();
                streak = 0;
                assert_eq!(controller.loss_percent(), loss.div_ceil(100));
            }
            let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(15));
            let mut paths = vec![healthy; count];
            paths[tc.draw(gs::integers::<usize>().max_value(count - 1))] = path;
            let windows = tc.draw(gs::integers::<i32>().min_value(1).max_value(22));
            for _ in 0..windows {
                controller.observe(&paths);
                let valid = path.lost <= path.sent && path.sent != 0;
                if valid || count > 1 {
                    let worst = if valid {
                        u32::try_from(path.lost).unwrap() * 100
                    } else {
                        0
                    };
                    loss = (3 * loss + worst) / 4;
                }
                assert_eq!(controller.loss_percent(), loss.div_ceil(100));
                streak = if streak * direction > 0 {
                    streak + direction
                } else {
                    direction
                };
                if matches!(streak, -2 | 10) {
                    expected = (expected + 8 * direction).clamp(16, 32);
                    streak = 0;
                }
                assert_eq!(controller.rate().bits_per_second(), expected * 1000);
            }
        }
    }
}
