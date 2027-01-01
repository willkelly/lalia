//! Drawn shares through the real encoder and decoder, from an invented screen
//! to the picture that a texture takes: the answers of the picker, viewers
//! who come and go, a change of the screen, a window that somebody pulls at,
//! hides or closes, and what is left at the end.
//!
//! The screen repeats its picture until the test paints another one, as a
//! real one does, so every picture arrives in the end and nothing is timed.
use std::collections::BTreeMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_proto::live::Quality;
use lalia_screen::{
    Capture, Codec, Desk, Group, Header, Image, IoFuture, Lane, Refused, Said, Screen, Share,
    Source, Watch,
};
use tokio::io::{AsyncWrite, DuplexStream};
use tokio::sync::{mpsc, oneshot, watch};

mod support;
use support::{looks_like, paint};

/// The last one is larger than a stream may be.
const SIZES: [(u32, u32); 4] = [(160, 96), (320, 176), (96, 160), (1600, 480)];

/// The size of the stream for a source of [`SIZES`].
fn fit((width, height): (u32, u32)) -> (u32, u32) {
    if width > 1280 {
        (1280, 384)
    } else {
        (width, height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Picker {
    Asks,
    Cancels,
    Refuses,
    /// The person picked something on which nothing was drawn yet.
    Grants {
        size: usize,
    },
    /// At first, `pulls` pictures of which each has another size than the one
    /// before, as while somebody pulls at the edge of a window.
    Shows {
        size: usize,
        n: usize,
        pulls: usize,
    },
    /// Nothing comes, as from a window that is hidden.
    Hidden,
    /// The window is closed.
    Closed,
    Breaks,
}

/// The desktop. `open` counts pickers and captures that are not closed.
struct Desktop {
    does: watch::Receiver<Picker>,
    open: watch::Sender<u32>,
    window: Option<watch::Receiver<Option<Owner>>>,
}

/// What the desktop says of the process that has the window.
#[derive(Clone, Copy, Debug)]
enum Owner {
    Process(u32),
    Unknown,
    /// Nobody answers there any more.
    Broken,
}

struct Opened(watch::Sender<u32>);

impl Opened {
    fn new(open: &watch::Sender<u32>) -> Self {
        open.send_modify(|n| *n += 1);
        Self(open.clone())
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

struct Running {
    does: watch::Receiver<Picker>,
    window: Option<watch::Receiver<Option<Owner>>>,
    size: (u32, u32),
    at: Duration,
    /// What it does since then, and the pictures of that.
    now: Option<Picker>,
    drawn: usize,
    _open: Opened,
}

impl Source for Desktop {
    fn open(mut self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
        Box::pin(async move {
            let opened = Opened::new(&self.open);
            let answer = self.does.wait_for(|does| *does != Picker::Asks).await;
            let answer = *answer.map_err(io::Error::other)?;
            Ok(match answer {
                Picker::Grants { size } => Ok(Box::new(Running {
                    size: SIZES[size],
                    does: self.does.clone(),
                    window: self.window.take(),
                    at: Duration::ZERO,
                    now: None,
                    drawn: 0,
                    _open: opened,
                }) as Box<dyn Capture>),
                Picker::Cancels => Err(Refused::Cancelled),
                Picker::Asks
                | Picker::Refuses
                | Picker::Shows { .. }
                | Picker::Hidden
                | Picker::Closed
                | Picker::Breaks => Err(Refused::Failed("no permission".into())),
            })
        })
    }
}

impl Capture for Running {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn window(&self) -> Option<IoFuture<'static, Option<u32>>> {
        let mut window = self.window.clone()?;
        Some(Box::pin(async move {
            let told = window.wait_for(Option::is_some).await;
            match told.map_err(io::Error::other)?.unwrap() {
                Owner::Process(process) => Ok(Some(process)),
                Owner::Unknown => Ok(None),
                Owner::Broken => Err(io::Error::other("the desktop hung up")),
            }
        }))
    }

    fn next(&mut self) -> IoFuture<'_, Option<Image>> {
        Box::pin(async {
            let waits = |does: &Picker| matches!(does, Picker::Grants { .. } | Picker::Hidden);
            let does = *self
                .does
                .wait_for(|does| !waits(does))
                .await
                .map_err(io::Error::other)?;
            let (size, n, pulls) = match does {
                Picker::Shows { size, n, pulls } => (size, n, pulls),
                Picker::Closed => return Ok(None),
                Picker::Asks
                | Picker::Cancels
                | Picker::Refuses
                | Picker::Grants { .. }
                | Picker::Hidden
                | Picker::Breaks => return Err(io::Error::other("the desktop broke")),
            };
            if self.now.replace(does) != Some(does) {
                self.drawn = 0;
            }
            // Lets a change of the demand come first.
            tokio::task::yield_now().await;
            self.at += Duration::from_millis(100);
            let left = pulls.saturating_sub(self.drawn);
            self.drawn += 1;
            let (width, height) = SIZES[(size + left) % SIZES.len()];
            let rgba = paint(width as usize, height as usize, n);
            Image::rgba(self.at, width, height, &rgba)
                .map(Some)
                .map_err(io::Error::other)
        })
    }
}

/// A Link that carries everything.
struct Wire(Arc<Mutex<Option<Watch>>>);

struct Sending {
    pipe: DuplexStream,
    read: Option<oneshot::Receiver<()>>,
}

struct Receiving {
    pipe: DuplexStream,
    _done: oneshot::Sender<()>,
}

impl Lane for Wire {
    fn open(&self) -> IoFuture<'_, Box<dyn Group>> {
        Box::pin(async {
            let (ours, pipe) = tokio::io::duplex(1 << 16);
            let (_done, read) = oneshot::channel();
            let watch = self.0.clone();
            tokio::spawn(async move {
                let mut recv = Receiving { pipe, _done };
                if let Ok(header) = Header::read(&mut recv).await
                    && let Some(watch) = &*watch.lock().unwrap()
                {
                    watch.arrive(header.group, Box::new(recv));
                }
            });
            Ok(Box::new(Sending {
                pipe: ours,
                read: Some(read),
            }) as Box<dyn Group>)
        })
    }
}

impl tokio::io::AsyncRead for Receiving {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_read(cx, buf)
    }
}

impl AsyncWrite for Sending {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.pipe).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_shutdown(cx)
    }
}

impl Group for Sending {
    fn arrived(mut self: Pin<&mut Self>) -> IoFuture<'_, ()> {
        Box::pin(async move {
            self.read.take().expect("asked once").await.ok();
            Ok(())
        })
    }
}

struct Viewer {
    lane: Arc<dyn Lane>,
    watch: Arc<Mutex<Option<Watch>>>,
    fresh: watch::Receiver<()>,
}

impl Viewer {
    /// Until the texture would show this picture.
    async fn sees(&mut self, size: (u32, u32), n: usize) {
        loop {
            self.fresh.changed().await.unwrap();
            let shown = self.watch.lock().unwrap().as_ref().unwrap().feed().take();
            let Some(shown) = shown else { continue };
            // An older one may still have the size before.
            if (shown.width, shown.height) == size
                && looks_like(&shown.rgba, size.0 as usize, size.1 as usize, n)
            {
                return;
            }
        }
    }
}

async fn history(tc: TestCase) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let runtime = tokio::runtime::Handle::current();
    let (does, doing) = watch::channel(Picker::Asks);
    let (open, mut left) = watch::channel(0);
    let is_window = tc.draw(gs::booleans());
    let (tell_owner, owner) = watch::channel(None);
    let desk = Desk::new(runtime.clone(), Codec::Software, move || {
        Box::new(Desktop {
            does: doing.clone(),
            open: open.clone(),
            window: is_window.then(|| owner.clone()),
        }) as Box<dyn Source>
    });
    let screen: Arc<dyn Screen> = Arc::new(desk);
    let (say, mut said) = mpsc::unbounded_channel();
    let share = Share::<usize>::start(&screen, &runtime, 1, 2, move |s| {
        say.send(s).ok();
    });
    left.wait_for(|open| *open == 1).await.unwrap();

    let mut size = below(SIZES.len());
    let mut n = 0;
    match below(8) {
        // The person stops before they picked anything.
        0 => {
            drop(share);
            left.wait_for(|open| *open == 0).await.unwrap();
            assert_eq!(said.recv().await, None);
            return;
        }
        1 => {
            does.send_replace(Picker::Cancels);
            assert_eq!(said.recv().await, Some(Said::Cancelled));
            left.wait_for(|open| *open == 0).await.unwrap();
            return;
        }
        2 => {
            does.send_replace(Picker::Refuses);
            assert_eq!(
                said.recv().await,
                Some(Said::Failed("no permission".into()))
            );
            left.wait_for(|open| *open == 0).await.unwrap();
            return;
        }
        _ => does.send_replace(Picker::Grants { size }),
    };
    let picked = |size: usize| {
        let (width, height) = fit(SIZES[size]);
        Some(Said::Picked { width, height })
    };
    assert_eq!(said.recv().await, picked(size));
    // What comes can have another size than the desktop said.
    let mut hidden = below(4) == 0;
    if !hidden {
        let first = below(SIZES.len());
        does.send_replace(Picker::Shows {
            size: first,
            n,
            pulls: 0,
        });
        if first != size {
            size = first;
            assert_eq!(said.recv().await, picked(size));
        }
    }
    let mut seen_any = !hidden;

    let mut viewers = BTreeMap::<usize, Viewer>::new();
    let mut made = 0;
    // Before this step, or never. Until then the share does all it does.
    let told_at = below(16);
    for step in 0..12 {
        if step == told_at {
            let (owner, process) = [
                (Owner::Process(7), Some(7)),
                (Owner::Unknown, None),
                (Owner::Broken, None),
            ][below(3)];
            tell_owner.send_replace(Some(owner));
            if is_window {
                assert_eq!(said.recv().await, Some(Said::Window { process }));
            }
        }
        match below(6) {
            0 if viewers.len() < 3 => {
                let watch = Watch::start(&screen, &runtime, |_| {});
                let (wake, fresh) = watch::channel(());
                watch.feed().listen(Some(Box::new(move || {
                    wake.send_replace(());
                })));
                let watch = Arc::new(Mutex::new(Some(watch)));
                let lane = Arc::new(Wire(watch.clone()));
                viewers.insert(made, Viewer { lane, watch, fresh });
                made += 1;
            }
            1 if !viewers.is_empty() => {
                let id = *viewers.keys().nth(below(viewers.len())).unwrap();
                viewers.remove(&id).unwrap().watch.lock().unwrap().take();
            }
            2 | 3 => {
                let new = below(SIZES.len());
                // The first picture of all counts at once.
                let pulls = if seen_any { below(3) * 4 } else { 0 };
                n = (n + 7) % 23;
                does.send_replace(Picker::Shows {
                    size: new,
                    n,
                    pulls,
                });
                (hidden, seen_any) = (false, true);
                // The sizes on the way are told to nobody.
                if new != size {
                    size = new;
                    assert_eq!(said.recv().await, picked(size));
                }
            }
            4 => {
                does.send_replace(Picker::Hidden);
                hidden = true;
            }
            _ => {
                n = (n + 7) % 23;
                does.send_replace(Picker::Shows { size, n, pulls: 0 });
                (hidden, seen_any) = (false, true);
            }
        }
        let lanes = viewers.iter().map(|(id, v)| (*id, v.lane.clone()));
        let quality = [Quality::Normal, Quality::Light][below(2)];
        share.settle(Some(quality), lanes.collect());
        if hidden {
            continue;
        }
        for viewer in viewers.values_mut() {
            viewer.sees(fit(SIZES[size]), n).await;
        }
        assert!(
            !*share.relay_limited().borrow(),
            "software is already at 30"
        );
    }

    match below(3) {
        0 => {
            does.send_replace(Picker::Closed);
            assert_eq!(said.recv().await, Some(Said::Ended));
        }
        1 => {
            does.send_replace(Picker::Breaks);
            let why = Some(Said::Failed("the desktop broke".into()));
            assert_eq!(said.recv().await, why);
        }
        _ => drop(share),
    }
    left.wait_for(|open| *open == 0).await.unwrap();
    assert_eq!(said.recv().await, None, "nothing more after the end");
}

#[test]
fn a_viewer_sees_what_the_screen_shows() {
    Hegel::new(|tc| {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_time()
            .build()
            .unwrap();
        let end = runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(30), history(tc)).await });
        assert!(end.is_ok(), "something never came");
    })
    .settings(Settings::new().test_cases(40))
    .run();
}
