//! Only a current listener's transport can say that sound is going out.
use super::Way;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outgoing {
    Quiet,
    Sending,
    Alone,
    NoConnection,
    Stopped,
}

#[derive(Default)]
pub(super) struct Progress {
    open: Option<(u64, u64)>,
    alone: bool,
    last_packet: i64,
    last_sent: Option<i64>,
    missed: u8,
    stale: bool,
}

impl Progress {
    pub fn follow(&mut self, open: Option<(u64, u64)>, alone: bool, now: i64) {
        // Packets missed while alone say nothing about a new listener.
        // In Speak the next word may be a long time coming.
        if self.open != open || (self.alone && !alone) {
            *self = Self {
                open,
                last_packet: now,
                ..Self::default()
            };
        }
        self.alone = alone;
    }

    pub fn packet(&mut self, now: i64, accepted: bool, stale: bool) {
        if !stale || accepted {
            self.last_packet = now;
        }
        if accepted {
            self.last_sent = Some(now);
            self.missed = 0;
            self.stale = false;
        } else {
            self.missed = self.missed.saturating_add(1);
            self.stale |= stale;
        }
    }

    pub fn expired(&mut self) {
        self.stale = true;
    }

    pub fn shown(&self, now: i64, way: Way) -> Outgoing {
        if self.open.is_none() {
            return Outgoing::Quiet;
        }
        let recent = |at| (0..1_000_000).contains(&now.saturating_sub(at));
        let stalled = !recent(self.last_packet) && (way != Way::Speak || self.stale);
        if self.missed >= 50 || stalled {
            if self.alone {
                Outgoing::Alone
            } else if stalled || self.stale {
                Outgoing::Stopped
            } else {
                Outgoing::NoConnection
            }
        } else if !self.alone && self.last_sent.is_some_and(recent) {
            Outgoing::Sending
        } else {
            Outgoing::Quiet
        }
    }
}

#[test]
fn only_an_accepted_packet_says_sending_and_only_for_its_own_press() {
    let press = Some((1, 1));
    for stale in [false, true] {
        let mut p = Progress::default();
        p.follow(press, true, 0);
        for n in 1..50 {
            p.packet(n * 20_000, false, false);
            assert_eq!(p.shown(n * 20_000, Way::Speak), Outgoing::Quiet);
        }
        p.packet(1_000_000, false, false);
        if stale {
            p.expired();
        }
        assert_eq!(p.shown(1_000_000, Way::Speak), Outgoing::Alone);
        p.follow(press, false, 1_000_000);
        assert_eq!(p.shown(3_000_000, Way::Speak), Outgoing::Quiet);
    }
    let mut p = Progress::default();
    p.follow(press, false, 0);
    for n in 1..50 {
        p.packet(n * 20_000, false, false);
        p.follow(press, false, n * 20_000);
        assert_eq!(p.shown(n * 20_000, Way::Hold), Outgoing::Quiet);
    }
    p.packet(1_000_000, false, false);
    assert_eq!(p.shown(1_000_000, Way::Hold), Outgoing::NoConnection);
    p.packet(1_020_000, true, false);
    assert_eq!(p.shown(2_019_999, Way::Hold), Outgoing::Sending);
    assert_eq!(p.shown(2_020_000, Way::Hold), Outgoing::Stopped);
    assert_eq!(p.shown(2_020_000, Way::Speak), Outgoing::Quiet);
    p.expired();
    assert_eq!(p.shown(2_020_000, Way::Speak), Outgoing::Stopped);
    p.packet(2_020_000, true, false);
    p.packet(2_020_000, false, true);
    assert_eq!(p.shown(3_020_000, Way::Speak), Outgoing::Stopped);
    p.packet(3_020_000, true, false);
    assert_eq!(p.shown(3_020_000, Way::Speak), Outgoing::Sending);
    for open in [Some((1, 2)), Some((2, 2)), None] {
        p.follow(open, false, 3_020_000);
        assert_eq!(p.shown(3_020_000, Way::Hold), Outgoing::Quiet);
        p.packet(3_020_000, true, false);
    }
    assert_eq!(p.shown(3_020_000, Way::Hold), Outgoing::Quiet);
}
