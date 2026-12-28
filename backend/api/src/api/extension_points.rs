//! Pure host policy. Exercised by the ordinary API suite as well as
//! the optional end-to-end trial. No guest runtime, network or storage.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Silent,
    Notify,
    Friends,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vote {
    Abstain,
    Suppress,
    Notify,
    Friends,
    Missing { suppress: bool },
    Skipped { suppress: bool },
    Paused,
}

#[derive(Default, Debug)]
pub struct ProviderReport {
    pub abstained: usize,
    pub suppressed: usize,
    pub notified: usize,
    pub highlighted: usize,
    pub failed: usize,
    pub paused: bool,
    /// Whether the last failure was an IPC timeout. False before any failure.
    pub timed_out: bool,
}

#[derive(Default)]
pub struct Provider {
    failures: usize,
    pub report: ProviderReport,
}

impl Provider {
    pub fn record(&mut self, raise: bool, suppress: bool, reply: std::io::Result<u8>) -> Vote {
        let (vote, count) = match reply {
            Ok(0) => (Vote::Abstain, &mut self.report.abstained),
            Ok(1) if suppress => (Vote::Suppress, &mut self.report.suppressed),
            Ok(2) if raise => (Vote::Notify, &mut self.report.notified),
            Ok(3) if raise => (Vote::Friends, &mut self.report.highlighted),
            _ => {
                self.report.failed += 1;
                self.failures += 1;
                // Broken framing retires immediately. Guest faults leave
                // the wire intact and get two more chances.
                self.report.paused = self.failures == 3 || reply.is_err();
                self.report.timed_out =
                    reply.is_err_and(|e| e.kind() == std::io::ErrorKind::TimedOut);
                return Vote::Missing { suppress };
            }
        };
        self.failures = 0;
        *count += 1;
        vote
    }
}

// An unavailable suppressor blocks extra interruptions, never a native alert.
pub fn decide(normal: bool, votes: &[Vote]) -> Decision {
    if votes.contains(&Vote::Suppress) {
        return Decision::Silent;
    }
    if !votes.contains(&Vote::Missing { suppress: true })
        && !votes.contains(&Vote::Skipped { suppress: true })
    {
        if votes.contains(&Vote::Friends) {
            return Decision::Friends;
        }
        if votes.contains(&Vote::Notify) {
            return Decision::Notify;
        }
    }
    if normal {
        Decision::Notify
    } else {
        Decision::Silent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    #[test]
    fn decision_table() {
        let mut cases = vec![];
        for raise in [false, true] {
            for suppress in [false, true] {
                for code in 0..=u8::MAX {
                    let allowed =
                        code == 0 || (code == 1 && suppress) || ((2..=3).contains(&code) && raise);
                    let vote = Provider::default().record(raise, suppress, Ok(code));
                    assert_eq!(matches!(vote, Vote::Missing { .. }), !allowed);
                    if code <= 4 {
                        cases.push((raise, suppress, code, vote));
                    }
                }
                cases.push((raise, suppress, 4, Vote::Skipped { suppress }));
            }
        }
        cases.push((false, false, 0, Vote::Paused));
        // Independent oracle over grants and raw replies. Try every
        // ordering of three bindings and both native decisions.
        for &a in &cases {
            for &b in &cases {
                for &c in &cases {
                    let inputs = [a, b, c];
                    let veto = inputs.iter().any(|&(_, s, n, _)| s && n == 1);
                    let unknown = inputs
                        .iter()
                        .any(|&(r, s, n, _)| s && (n == 4 || (n >= 2 && !r)));
                    let best = inputs
                        .iter()
                        .filter_map(|&(r, _, n, _)| (r && (2..=3).contains(&n)).then_some(n))
                        .max();
                    let votes = inputs.map(|(_, _, _, vote)| vote);
                    for normal in [false, true] {
                        let want = match (veto, unknown, best, normal) {
                            (true, ..) => Decision::Silent,
                            (_, false, Some(3), _) => Decision::Friends,
                            (_, false, Some(2), _) | (_, _, _, true) => Decision::Notify,
                            _ => Decision::Silent,
                        };
                        assert_eq!(decide(normal, &votes), want, "{inputs:?}, native={normal}");
                    }
                }
            }
        }
    }

    #[hegel::test]
    fn faults_are_per_provider_and_consecutive(tc: TestCase) {
        let mut providers = [Provider::default(), Provider::default()];
        let mut histories = [Vec::new(), Vec::new()];
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(60)) {
            let i = tc.draw(gs::integers::<usize>().max_value(1));
            if providers[i].report.paused {
                continue;
            }
            let code = tc.draw(gs::integers::<u8>().max_value(5));
            let reply = if code == 5 {
                Err(std::io::ErrorKind::BrokenPipe.into())
            } else {
                Ok(code)
            };
            providers[i].record(true, false, reply);
            histories[i].push(code);
            for (p, h) in providers.iter().zip(&histories) {
                let bad = |n: &&u8| !matches!(**n, 0 | 2 | 3);
                assert_eq!(p.report.failed, h.iter().filter(bad).count());
                assert_eq!(
                    p.report.paused,
                    h.last() == Some(&5) || h.iter().rev().take_while(bad).count() >= 3
                );
            }
        }
    }
}
