//! §3, "Retry after an own fault". The model is that table: a wait is one
//! second after a sign of a working store and doubles only without one.
use super::*;
use lalia_proto::sync::retry::{Retry, State};

const LAST: u64 = 15 * 60_000;

#[derive(Clone, Copy)]
enum Model {
    Off,
    Waiting { due: u64, wait: u64 },
    Trying { wait: u64, since: u64 },
}

impl Model {
    fn name(self, now: u64) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Waiting { wait: LAST, .. } => "waitingLongest",
            Self::Waiting { .. } => "waiting",
            Self::Trying { since, .. } if now - since < LAST => "trying",
            Self::Trying { .. } => "triedLongAgo",
        }
    }
}

const ROWS: [[&str; 5]; 19] = [
    ["R", "retry", "off", "ownFault", "waiting"],
    ["R", "retry", "off", "time", "off"],
    ["R", "retry", "off", "storeWorks", "off"],
    ["R", "retry", "waiting", "ownFault", "waiting"],
    ["R", "retry", "waiting", "time", "waiting"],
    ["R", "retry", "waiting", "due", "trying"],
    ["R", "retry", "waiting", "storeWorks", "off"],
    ["R", "retry", "trying", "ownFault", "waiting"],
    ["R", "retry", "trying", "ownFault", "waitingLongest"],
    ["R", "retry", "trying", "time", "trying"],
    ["R", "retry", "trying", "time", "triedLongAgo"],
    ["R", "retry", "trying", "storeWorks", "off"],
    ["R", "retry", "triedLongAgo", "ownFault", "waiting"],
    ["R", "retry", "triedLongAgo", "time", "triedLongAgo"],
    ["R", "retry", "triedLongAgo", "storeWorks", "off"],
    ["R", "retry", "waitingLongest", "ownFault", "waitingLongest"],
    ["R", "retry", "waitingLongest", "time", "waitingLongest"],
    ["R", "retry", "waitingLongest", "due", "trying"],
    ["R", "retry", "waitingLongest", "storeWorks", "off"],
];

#[test]
fn own_faults_wait_longer_until_the_store_works() {
    evidence::owning("retry", 100, &ROWS, |tc, t| {
        let mut retry = Retry::default();
        let mut model = Model::Off;
        let mut now = tc.draw(gs::integers::<u64>().max_value(1 << 40));
        let mut steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(60));
        // By chance few histories get to the longest wait. So some go there
        // first and then take their steps.
        let mut grows = tc.draw(gs::booleans());
        while steps > 0 {
            let from = model.name(now);
            grows &= from != "waitingLongest";
            let pick = match model {
                Model::Waiting { .. } if grows => 8,
                Model::Off | Model::Trying { .. } if grows => 0,
                Model::Off | Model::Waiting { .. } | Model::Trying { .. } => {
                    steps -= 1;
                    tc.draw(gs::integers::<u8>().max_value(15))
                }
            };
            // Mostly a disk that stays broken, so that the wait can grow.
            let (event, next) = match pick {
                0..=6 => {
                    let jitter = tc.draw(gs::integers::<u8>());
                    let started = retry.fault(now, jitter);
                    let wait = match model {
                        Model::Off => Some(1000),
                        // A fault so long after the try is a new one.
                        Model::Trying { since, .. } if now - since >= LAST => Some(1000),
                        Model::Trying { wait, .. } => Some((2 * wait).min(LAST)),
                        Model::Waiting { .. } => None,
                    };
                    assert_eq!(started, wait.is_some());
                    let next = wait.map_or(model, |wait| {
                        let due = retry.due().unwrap();
                        assert!((now + wait - wait / 10..=now + wait).contains(&due));
                        assert!(jitter > 0 || due == now + wait);
                        Model::Waiting { due, wait }
                    });
                    ("ownFault", next)
                }
                7 => {
                    retry.reset();
                    ("storeWorks", Model::Off)
                }
                pick => {
                    let left = if let Model::Waiting { due, .. } = model {
                        due - now
                    } else {
                        LAST
                    };
                    now += if pick < 15 {
                        left + tc.draw(gs::integers::<u64>().max_value(1000))
                    } else {
                        tc.draw(gs::integers::<u64>().max_value(left - 1))
                    };
                    let ran = retry.expire(now);
                    if let Model::Waiting { due, wait } = model
                        && due <= now
                    {
                        assert!(ran);
                        ("due", Model::Trying { wait, since: now })
                    } else {
                        assert!(!ran);
                        ("time", model)
                    }
                }
            };
            t.observed("R", "retry", from, event, next.name(now));
            model = next;
            let state = match model {
                Model::Off => State::Off,
                Model::Waiting { due, .. } => State::Waiting { due_ms: due },
                Model::Trying { .. } => State::Trying,
            };
            assert_eq!(retry.state(), state);
        }
    });
}
