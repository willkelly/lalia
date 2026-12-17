//! Convert cumulative QUIC path counters into complete voice intervals.
use super::*;
use iroh::endpoint::{PathId, PathStats};
use lalia_voice::rate::Path;

struct Baseline {
    id: PathId,
    sent: u64,
    lost: u64,
    minimum: Duration,
}

#[derive(Default)]
pub(super) struct Window(Option<Baseline>);

impl Window {
    pub(super) fn sample(&mut self, connection: &Connection) -> Option<Path> {
        let paths = connection.paths();
        let Some(path) = paths.iter().find(|p| p.is_selected()) else {
            self.0 = None;
            return None;
        };
        self.advance(path.id(), path.stats())
    }

    fn advance(&mut self, id: PathId, stats: PathStats) -> Option<Path> {
        let rtt = stats.rtt;
        let sent = stats.sent_packets.saturating_sub(stats.sent_plpmtud_probes);
        let lost = stats.lost_packets.saturating_sub(stats.lost_plpmtud_probes);
        let old = self
            .0
            .take()
            .filter(|old| old.id == id && sent >= old.sent && lost >= old.lost);
        let minimum = match old.as_ref().map(|s| s.minimum) {
            Some(previous) if rtt.is_zero() => previous,
            Some(previous) if !previous.is_zero() => previous.min(rtt),
            _ => rtt,
        };
        self.0 = Some(Baseline {
            id,
            sent,
            lost,
            minimum,
        });
        let old = old?;
        Some(Path {
            sent: sent - old.sent,
            lost: lost - old.lost,
            rtt,
            minimum,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_voice::rate::{Controller, Rate};

    #[test]
    fn migration_and_probe_losses_do_not_lower_the_shared_rate() {
        let mut window = Window::default();
        let mut controller = Controller::default();
        let mut stats = PathStats::default();
        stats.rtt = Duration::from_millis(20);
        stats.sent_packets = 1000;
        stats.lost_packets = 200;
        assert!(window.advance(PathId::ZERO, stats).is_none());
        for _ in 0..2 {
            stats.sent_packets += 50;
            stats.lost_packets += 5;
            stats.sent_plpmtud_probes += 5;
            stats.lost_plpmtud_probes += 5;
            controller.observe(&[window.advance(PathId::ZERO, stats).unwrap()]);
        }
        assert_eq!(controller.loss_percent(), 0);
        stats.rtt = Duration::from_millis(60);
        assert!(window.advance(PathId::MAX, stats).is_none());
        for expected in [Rate::High, Rate::High, Rate::Medium] {
            stats.sent_packets += 50;
            controller.observe(&[window.advance(PathId::MAX, stats).unwrap()]);
            assert_eq!(controller.rate(), expected);
            stats.rtt = Duration::from_millis(121);
        }
        assert!(window.advance(PathId::MAX, PathStats::default()).is_none());
    }
}
