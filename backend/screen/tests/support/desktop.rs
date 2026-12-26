//! Drawn histories of a real capture: portal, PipeWire, encoder, Link and
//! decoder. The desktop is a private one with an invented screen and nobody
//! at it (tool/screen-trial), and this test plays the person. It never may run
//! in a session that somebody uses, so it is not part of the usual tests.
use std::collections::BTreeSet;
use std::process::Stdio;
use std::time::Duration;

use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_node::voice::{Command, Notice, SoundOffer, Stream, View};
use lalia_screen::Shown;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout};

use super::Nodes;

/// The person, their portal and their screen: tool/screen-trial/desktop.py.
/// It ends when nobody can tell it anything any more.
struct Desktop {
    tell: ChildStdin,
    says: Lines<BufReader<ChildStdout>>,
}

impl Desktop {
    /// With these kinds of sources, as the portal counts them.
    async fn new(kinds: u32) -> Self {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tool/screen-trial/desktop.py"
        );
        let mut process = tokio::process::Command::new("python3")
            .arg(script)
            .arg(kinds.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut desktop = Self {
            tell: process.stdin.take().unwrap(),
            says: BufReader::new(process.stdout.take().unwrap()).lines(),
        };
        desktop.said("ready").await;
        desktop
    }

    async fn tell(&mut self, what: String) {
        self.tell
            .write_all(format!("{what}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn said(&mut self, what: &str) {
        assert_eq!(self.says.next_line().await.unwrap().as_deref(), Some(what));
    }
}

const ENDED: &str = "the program that captures what you share ended";

type Colour = [u8; 3];

/// The last one is a window that is narrower than the encoder takes.
const SIZES: [(u32, u32); 4] = [(640, 480), (1920, 1080), (322, 242), (10, 300)];

/// Of a source that has nothing to show.
const EMPTY: (u32, u32) = (1, 1);

/// The size of the stream for a screen of [`SIZES`].
fn fit(screen: (u32, u32)) -> (u32, u32) {
    match screen {
        EMPTY => (1280, 720),
        (1281.., _) => (1280, 720),
        (width, height) => (width.max(16), height),
    }
}

/// The decoded middle and corners are all of this colour.
fn is(shown: &Shown, colour: Colour) -> bool {
    let (width, height) = (shown.width as usize, shown.height as usize);
    let places = [(1, 1), (width / 2, height / 2), (width - 2, height - 2)];
    places.iter().all(|(x, y)| {
        let pixel = &shown.rgba[(y * width + x) * 4..][..3];
        pixel.iter().zip(colour).all(|(a, b)| a.abs_diff(b) < 24)
    })
}

#[derive(Clone, Copy, Debug)]
enum Act {
    Share,
    /// A screen is 1 and a window is 2, as the portal counts.
    Grant(u32, (u32, u32), Colour),
    Refuse,
    Break,
    Paint(Colour),
    /// Somebody pulls at an edge. The last size stays.
    Resize([(u32, u32); 3]),
    /// It has nothing to show any more.
    Empty,
    /// The window is closed.
    Vanish,
    Kill,
    Stop,
    Watch,
    Unwatch,
}

struct Live {
    stream: Stream,
    size: (u32, u32),
    colour: Colour,
    watched: bool,
    empty: bool,
    offer: SoundOffer,
}

/// What the shares have done so far.
enum Share {
    Not,
    Asked,
    Live(Live),
}

/// The program that this test started, by its number.
fn program() -> Option<String> {
    let threads = std::fs::read_dir("/proc/self/task").unwrap();
    let mut children = threads
        .filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("children")).ok())
        .flat_map(|list| {
            list.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
    children.find(|child| {
        let name = std::fs::read_to_string(format!("/proc/{child}/comm"));
        name.is_ok_and(|name| name.trim() == "lalia-share")
    })
}

fn share_of(view: &View) -> Option<bool> {
    let share = view.mine.as_ref()?.share.as_ref()?;
    Some(share.picking)
}

/// As `desktop.py` says it of each window.
const PROCESS: u32 = 4242;

fn offer_of(view: &View) -> Option<SoundOffer> {
    Some(view.mine.as_ref()?.share.as_ref()?.offer)
}

fn failures(view: &View) -> u64 {
    match view.notice {
        Some((number, Notice::ShareFailed)) => number,
        _ => 0,
    }
}

fn endings(view: &View) -> u64 {
    match view.notice {
        Some((number, Notice::ShareEnded)) => number,
        _ => 0,
    }
}

/// The desktop and two computers. They serve one history after another, as an
/// app serves many shares, since they take longer to start than a share.
struct Trial {
    desktop: Desktop,
    two: Nodes,
}

/// Returns the acts that happened while somebody watched, or at the picker.
async fn history(Trial { desktop, two }: &mut Trial, tc: &TestCase) -> BTreeSet<String> {
    let colour = || {
        tc.draw(gs::sampled_from(vec![
            [200, 40, 40],
            [40, 160, 60],
            [50, 60, 200],
        ]))
    };
    let mut share = Share::Not;
    let before = two.sees(0, |_| true).await;
    let mut failed = failures(&before);
    let mut closed = endings(&before);
    let mut seen = BTreeSet::new();
    for _ in 0..tc.draw(gs::integers::<u32>().min_value(4).max_value(12)) {
        let size = || tc.draw(gs::sampled_from(SIZES.to_vec()));
        let acts = match &share {
            Share::Not => vec![Act::Share],
            // Mostly granted, since everything else comes after it.
            Share::Asked => {
                let kind = tc.draw(gs::sampled_from(vec![1, 2]));
                let mut acts = vec![Act::Grant(kind, size(), colour()); 6];
                acts.extend([Act::Grant(2, EMPTY, colour()); 2]);
                acts.extend([Act::Refuse, Act::Break, Act::Stop, Act::Kill]);
                acts
            }
            Share::Live(live) => {
                let mut acts = vec![Act::Paint(colour()); 3];
                // Mostly watched, since only then somebody sees the rest.
                acts.extend(if live.watched {
                    vec![Act::Unwatch; 2]
                } else {
                    vec![Act::Watch; 15]
                });
                acts.extend([Act::Resize([size(), size(), size()]); 3]);
                acts.extend([Act::Empty; 3]);
                acts.extend([Act::Vanish, Act::Kill, Act::Stop].repeat(2));
                acts
            }
        };
        let act = tc.draw(gs::sampled_from(acts));
        eprintln!("desktop {act:?}");
        let place = match &share {
            Share::Not => "nobody shares",
            Share::Asked => "the picker is open",
            Share::Live(live) if live.watched => "somebody watches",
            Share::Live(_) => "nobody watches",
        };
        let name = format!("{act:?}");
        let name = name.split('(').next().unwrap();
        seen.insert(format!("{name} while {place}"));
        // The reason that the person reads, if the share fails now.
        let mut why = None;
        match act {
            Act::Share => {
                two.click(0, Command::Share);
                // Screens and windows, no virtual screen, and no permission
                // that stays.
                desktop.said("asked 3 0").await;
                share = Share::Asked;
            }
            Act::Grant(kind, (width, height), colour) => {
                let [r, g, b] = colour;
                desktop
                    .tell(format!("grant {kind} {width} {height} {r} {g} {b}"))
                    .await;
                let view = two.sees(0, |view| share_of(view) != Some(true)).await;
                assert_eq!(share_of(&view), Some(false), "{:?}", view.reason);
                let (stream, size) = two.offered().await;
                assert_eq!(size, fit((width, height)));
                share = Share::Live(Live {
                    stream,
                    size,
                    colour,
                    watched: false,
                    empty: (width, height) == EMPTY,
                    offer: match kind {
                        2 => SoundOffer::Window(Some(PROCESS)),
                        _ => SoundOffer::No,
                    },
                });
            }
            Act::Paint(new) => {
                let [r, g, b] = new;
                desktop.tell(format!("paint {r} {g} {b}")).await;
                if let Share::Live(live) = &mut share {
                    live.colour = new;
                }
            }
            Act::Watch | Act::Unwatch => {
                if let Share::Live(live) = &mut share {
                    live.watched = !live.watched;
                    two.click(
                        1,
                        if live.watched {
                            Command::Watch(live.stream)
                        } else {
                            Command::StopWatching
                        },
                    );
                }
            }
            Act::Stop => {
                two.click(0, Command::StopShare);
                share = Share::Not;
            }
            Act::Refuse => {
                desktop.tell("refuse".into()).await;
                share = Share::Not;
            }
            Act::Break => {
                desktop.tell("break".into()).await;
                why = Some("the desktop refused");
            }
            Act::Resize(sizes) => {
                for (width, height) in sizes {
                    desktop.tell(format!("resize {width} {height}")).await;
                }
                if let Share::Live(live) = &mut share {
                    live.size = fit(sizes[2]);
                    live.empty = false;
                }
            }
            Act::Empty => {
                let (width, height) = EMPTY;
                desktop.tell(format!("resize {width} {height}")).await;
                if let Share::Live(live) = &mut share {
                    live.empty = true;
                }
            }
            Act::Vanish => {
                desktop.tell("vanish".into()).await;
                let view = two.sees(0, |view| endings(view) > closed).await;
                closed = endings(&view);
                share = Share::Not;
            }
            Act::Kill => {
                let program = program().unwrap();
                let killed = tokio::process::Command::new("kill")
                    .args(["-9", &program])
                    .status()
                    .await;
                assert!(killed.unwrap().success());
                why = Some(ENDED);
            }
        }
        if let Some(why) = why {
            let view = two.sees(0, |view| failures(view) > failed).await;
            failed = failures(&view);
            let reason = view.reason.as_deref().unwrap();
            eprintln!("desktop says {reason}");
            assert!(reason.contains(why), "{act:?}: {reason}");
            share = Share::Not;
        }

        match &share {
            Share::Not => {
                ended(desktop, two).await;
                let view = two.sees(0, |_| true).await;
                // Only the last notice is there, and each has a new number.
                assert!(failures(&view) <= failed, "{act:?} is no failure");
                assert!(endings(&view) <= closed, "{act:?} closes no window");
            }
            Share::Asked => {
                two.sees(0, |view| share_of(view) == Some(true)).await;
            }
            Share::Live(live) => {
                let view = two.sees(0, |view| share_of(view) != Some(true)).await;
                assert_eq!(share_of(&view), Some(false), "{:?}", view.reason);
                // Its answer may come after the first picture.
                two.sees(0, |view| offer_of(view) == Some(live.offer)).await;
                // The same stream goes on, also in another size.
                let offer = Some((live.stream, live.size));
                two.sees(1, |view| two.offer(view) == offer).await;
                if live.watched && !live.empty {
                    two.shows(live.stream, |shown| {
                        (shown.width, shown.height) == live.size && is(shown, live.colour)
                    })
                    .await;
                } else if !live.watched {
                    // A texture from before this must not count later.
                    two.sees(1, |view| !two.watches(view)).await;
                }
            }
        }
    }
    // The next history starts with nothing shared.
    if !matches!(share, Share::Not) {
        two.click(0, Command::StopShare);
        ended(desktop, two).await;
    }
    seen
}

/// Nobody shares any more, and nothing of it is left.
async fn ended(desktop: &mut Desktop, two: &Nodes) {
    two.sees(0, |view| share_of(view).is_none()).await;
    two.sees(1, |view| {
        view.places[&two.place]
            .iter()
            .all(|person| person.shared.is_none())
    })
    .await;
    // Each session of the portal ends, whatever became of the program, and so
    // does the program.
    desktop.said("closed").await;
    let left = async {
        while program().is_some() {
            tokio::task::yield_now().await;
        }
    };
    let left = tokio::time::timeout(Duration::from_secs(60), left).await;
    assert!(left.is_ok(), "the program is still there");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the private desktop of tool/screen-trial"]
async fn a_desktop_without_windows_gives_its_screens() {
    let mut desktop = Desktop::new(1).await;
    let two = Nodes::new(2, &[]).await;
    two.click(0, Command::Share);
    desktop.said("asked 1 0").await;
    let colour = [200, 40, 40];
    desktop.tell("grant 1 640 480 200 40 40".into()).await;
    let (stream, size) = two.offered().await;
    assert_eq!(size, (640, 480));
    two.click(1, Command::Watch(stream));
    two.shows(stream, |shown| is(shown, colour)).await;
    two.end().await;
}

#[test]
#[ignore = "needs the private desktop of tool/screen-trial"]
fn a_real_capture_reaches_the_other_computer() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut seen = BTreeSet::new();
    // Gone after a red history, so the next one starts anew.
    let mut kept = None;
    Hegel::new(|tc| {
        let mut trial = kept.take().unwrap_or_else(|| {
            eprintln!("desktop starts, or starts anew after a red history");
            runtime.block_on(async {
                Trial {
                    desktop: Desktop::new(7).await,
                    two: Nodes::new(2, &[]).await,
                }
            })
        });
        let history =
            async { tokio::time::timeout(Duration::from_secs(60), history(&mut trial, &tc)).await };
        seen.extend(runtime.block_on(history).expect("something never came"));
        kept = Some(trial);
    })
    .settings(Settings::new().test_cases(60))
    .run();
    runtime.block_on(kept.unwrap().two.end());
    for act in [
        "Paint", "Unwatch", "Resize", "Empty", "Vanish", "Kill", "Stop",
    ] {
        let act = format!("{act} while somebody watches");
        assert!(seen.contains(&act), "never: {act}");
    }
    for act in ["Grant", "Refuse", "Break", "Stop", "Kill"] {
        let act = format!("{act} while the picker is open");
        assert!(seen.contains(&act), "never: {act}");
    }
}
