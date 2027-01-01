//! The desktop and the codec of one node. The test answers the picker and
//! paints numbers, and the decoder tells which number came last. As a real
//! screen does, it repeats its picture all the time, so what a cut loses
//! comes again.
use std::sync::Arc;
use std::time::Duration;

use lalia_screen::{Captured, Decoded, Demand, Feed, Picture, Screen, Shown};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::time::{MissedTickBehavior, interval};

pub const SIZE: (u32, u32) = (1280, 720);
/// The process of every window that is shared here.
pub const WINDOW: Option<u32> = Some(7);
const GROUP: u32 = 20;

/// What the desktop does with a question that is open, or with a capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Asks,
    Shows(u32),
    /// It sends nothing for a while.
    StandsStill,
    Cancels,
    /// The window is closed.
    Closes,
    Fails(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Open {
    /// Pickers and captures.
    pub shares: usize,
    pub decoders: usize,
    /// The number that was decoded last.
    pub shown: Option<u32>,
}

pub struct Desktop {
    pub answer: watch::Sender<Answer>,
    pub open: watch::Sender<Open>,
    /// This computer cannot decode what comes.
    pub refuses: watch::Sender<bool>,
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            answer: watch::Sender::new(Answer::Asks),
            open: watch::Sender::default(),
            refuses: watch::Sender::default(),
        }
    }
}

impl Screen for Desktop {
    fn share(&self, demand: watch::Receiver<Demand>, out: mpsc::Sender<Captured>) {
        // An answer is for one question.
        self.answer.send_replace(Answer::Asks);
        self.open.send_modify(|open| open.shares += 1);
        let (answer, open) = (self.answer.subscribe(), self.open.clone());
        Handle::current().spawn(async move {
            share(answer, demand, out).await;
            open.send_modify(|open| open.shares -= 1);
        });
    }

    fn show(
        &self,
        mut pictures: mpsc::Receiver<Picture>,
        feed: Arc<Feed>,
        out: mpsc::Sender<Decoded>,
    ) {
        let (open, refuses) = (self.open.clone(), self.refuses.subscribe());
        open.send_modify(|open| {
            open.decoders += 1;
            open.shown = None;
        });
        Handle::current().spawn(async move {
            let mut last = None;
            while let Some(picture) = pictures.recv().await {
                let word = |at: usize| {
                    let raw = picture.data[at..at + 4].try_into().unwrap();
                    u32::from_be_bytes(raw)
                };
                let (place, number) = (word(0), word(4));
                assert_eq!(place == 0, picture.starts_group);
                assert!(place == 0 || last == Some(place - 1), "a hole in a group");
                last = Some(place);
                if *refuses.borrow() {
                    if out.send(Decoded::Refused).await.is_err() {
                        break;
                    }
                    continue;
                }
                feed.put(Shown {
                    at: picture.at,
                    width: SIZE.0,
                    height: SIZE.1,
                    rgba: Vec::new(),
                });
                open.send_if_modified(|open| open.shown.replace(number) != Some(number));
                if out.send(Decoded::Shown).await.is_err() {
                    break;
                }
            }
            open.send_modify(|open| open.decoders -= 1);
        });
    }
}

async fn share(
    mut answer: watch::Receiver<Answer>,
    mut demand: watch::Receiver<Demand>,
    out: mpsc::Sender<Captured>,
) {
    let said = tokio::select! {
        said = answer.wait_for(|answer| *answer != Answer::Asks) => said.unwrap().clone(),
        () = gone(demand.clone()) => return,
    };
    let (width, height) = SIZE;
    let first = match said {
        Answer::Cancels => Captured::Cancelled,
        Answer::Fails(why) => Captured::Failed(why),
        Answer::Closes => Captured::Ended,
        Answer::Asks | Answer::Shows(_) | Answer::StandsStill => Captured::Opened { width, height },
    };
    let goes_on = matches!(first, Captured::Opened { .. });
    if out.send(first).await.is_err() || !goes_on {
        return;
    }
    let window = Captured::Window { process: WINDOW };
    if out.send(window).await.is_err() {
        return;
    }
    let mut ticks = interval(Duration::from_millis(10));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let (mut place, mut groups) = (0, 0);
    loop {
        tokio::select! {
            changed = demand.changed() => if changed.is_err() {
                return;
            },
            _ = ticks.tick() => {}
        }
        let wanted = *demand.borrow();
        let now = answer.borrow().clone();
        let number = match now {
            Answer::Shows(number) => number,
            Answer::StandsStill => continue,
            Answer::Fails(why) => {
                out.send(Captured::Failed(why)).await.ok();
                return;
            }
            Answer::Closes => {
                out.send(Captured::Ended).await.ok();
                return;
            }
            // The node dropped this share before opening the next picker.
            // Its demand can close a turn later than the new question.
            Answer::Asks => return,
            Answer::Cancels => unreachable!("picked before"),
        };
        if wanted.quality.is_none() {
            continue;
        }
        if groups != wanted.groups || place == GROUP {
            (groups, place) = (wanted.groups, 0);
        }
        let picture = Picture {
            at: Duration::ZERO,
            starts_group: place == 0,
            data: [place.to_be_bytes(), number.to_be_bytes()].concat().into(),
        };
        place += 1;
        if out.send(Captured::Picture(picture)).await.is_err() {
            return;
        }
    }
}

async fn gone(mut demand: watch::Receiver<Demand>) {
    while demand.changed().await.is_ok() {}
}
