//! My share and the stream that I watch. They follow the live state, and end
//! when it no longer wants them. The driver owns them, so nothing here waits.
use std::collections::BTreeMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use lalia_proto::ids::DeviceId;
use lalia_proto::link::Handle;
use lalia_proto::live::{Event, Live, Pictures, Wanted};
use lalia_proto::note::Kind;
use lalia_screen::{Feed, Group, Header, IoFuture, Lane, Reader, Said, Screen, Share, Watch};
use lalia_screen::{PickedApp, PickedSound};
use n0_future::{FuturesUnordered, StreamExt};
use tokio::io::AsyncWrite;
use tokio::runtime;
use tokio::sync::{mpsc, oneshot, watch};

use crate::link_io::{OneWay, Socket};

/// The device that shares, and the number of its stream.
pub type Stream = (DeviceId, u64);

/// Each names its stream, so an old one changes nothing.
pub(super) enum FromScreen {
    Share(u64, Said),
    Watch(Stream, Pictures),
}

impl FromScreen {
    /// With the reason of a failure.
    pub fn event(self) -> (Event, Option<String>) {
        match self {
            Self::Share(stream, Said::Picked { width, height }) => {
                let size = Some((width, height));
                (Event::Picked { stream, size }, None)
            }
            Self::Share(stream, Said::Window { process }) => {
                (Event::ShareWindow { stream, process }, None)
            }
            Self::Share(stream, Said::Cancelled) => (Event::Picked { stream, size: None }, None),
            Self::Share(stream, Said::Ended) => (Event::ShareEnded { stream }, None),
            Self::Share(stream, Said::Failed(why)) => (Event::ShareFailed { stream }, Some(why)),
            Self::Watch((device, stream), state) => {
                let event = Event::Pictures {
                    device,
                    stream,
                    state,
                };
                (event, None)
            }
        }
    }
}

/// The pictures of the stream that I watch, for the app.
pub(super) type Watched = Arc<Mutex<Option<(Stream, Arc<Feed>)>>>;

pub(super) struct Screens {
    screen: Arc<dyn Screen>,
    said: mpsc::UnboundedSender<FromScreen>,
    share: Option<(u64, Share<Destination>)>,
    picks: Option<watch::Receiver<Option<PickedApp>>>,
    limited: Option<watch::Receiver<bool>>,
    watch: Option<(Stream, Watch)>,
    watched: Watched,
}

#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
enum Destination {
    Link(Handle),
    Server(u64),
}

impl Screens {
    pub fn new(
        screen: Arc<dyn Screen>,
        watched: Watched,
    ) -> (Self, mpsc::UnboundedReceiver<FromScreen>) {
        let (said, says) = mpsc::unbounded_channel();
        let new = Self {
            screen,
            said,
            share: None,
            picks: None,
            limited: None,
            watch: None,
            watched,
        };
        (new, says)
    }

    pub fn picker(&self) -> Option<PickedSound> {
        self.share.as_ref()?.1.picked_sound()
    }

    pub fn relay_limited(&self) -> bool {
        self.limited.as_ref().is_some_and(|status| *status.borrow())
    }

    /// A new encoder, owner, retirement or audio failure. Read the latest state in
    /// settle, also on the first picture if an offer preceded it.
    pub async fn changed(&mut self) {
        async fn changed<T>(source: &mut Option<watch::Receiver<T>>) {
            if let Some(rx) = source
                && rx.changed().await.is_ok()
            {
                return;
            }
            std::future::pending().await
        }
        tokio::select! {
            () = changed(&mut self.picks) => {}
            () = changed(&mut self.limited) => {}
        }
    }

    pub fn group(&self) -> u64 {
        self.share.as_ref().map_or(0, |(_, share)| share.group())
    }

    /// `path` finds the one of a Link.
    pub fn settle(
        &mut self,
        live: &Live,
        wanted: &Wanted,
        upload: Option<(u64, Arc<dyn Lane>)>,
        path: impl Fn(Handle) -> Option<Path>,
    ) {
        let runtime = runtime::Handle::current();
        let mine = live.mine();
        if self.share.as_ref().map(|(stream, _)| *stream) != wanted.capture {
            // First, so that two are never open.
            self.share = None;
            self.share = mine.zip(wanted.capture).map(|(mine, stream)| {
                let said = self.said.clone();
                let say = move |what| {
                    said.send(FromScreen::Share(stream, what)).ok();
                };
                let share = Share::start(&self.screen, &runtime, mine.number, stream, say);
                (stream, share)
            });
            self.picks = self.picker().map(|picker| picker.subscribe());
            self.limited = self.share.as_ref().map(|(_, share)| share.relay_limited());
        }
        if let Some((_, share)) = &self.share {
            let lane = |&link| {
                Some((
                    Destination::Link(link),
                    Arc::new(path(link)?) as Arc<dyn Lane>,
                ))
            };
            let mut lanes: BTreeMap<_, _> = wanted.pictures.iter().filter_map(lane).collect();
            if let Some((serial, lane)) = upload {
                lanes.insert(Destination::Server(serial), lane);
            }
            share.settle(wanted.quality, lanes);
        }
        let watching = mine.and_then(|mine| mine.watching);
        if self.watch.as_ref().map(|(stream, _)| *stream) != watching {
            self.watch = watching.map(|stream| {
                let said = self.said.clone();
                let say = move |state| {
                    said.send(FromScreen::Watch(stream, state)).ok();
                };
                (stream, Watch::start(&self.screen, &runtime, say))
            });
            let feed = self.watch.as_ref().map(|(s, watch)| (*s, watch.feed()));
            *self.watched.lock().unwrap() = feed;
        }
    }

    /// The caller has checked that it comes from the present join.
    pub fn arrive(&self, from: DeviceId, header: Header, recv: Reader) {
        if let Some((stream, watch)) = &self.watch
            && *stream == (from, header.stream)
        {
            watch.arrive(header.group, recv);
        }
    }
}

/// A group waits here for its stream.
pub(super) type Opening = oneshot::Sender<io::Result<Pictured>>;

/// The job of the Link opens the streams, so that nothing here holds the
/// connection. A group that is given up takes its question back.
pub(super) async fn open_all(socket: &dyn Socket, mut openings: mpsc::UnboundedReceiver<Opening>) {
    let mut opening = FuturesUnordered::new();
    loop {
        tokio::select! {
            Some(answer) = openings.recv() => opening.push(open(socket, answer)),
            Some(()) = opening.next() => {}
            else => return,
        }
    }
}

async fn open(socket: &dyn Socket, mut answer: Opening) {
    let stream = tokio::select! {
        biased;
        () = answer.closed() => return,
        stream = socket.open_one_way(Kind::Pictures) => stream,
    };
    let pictured = stream.map(|stream| Pictured {
        stream,
        arrived: false,
    });
    answer.send(pictured.map_err(io::Error::other)).ok();
}

pub(super) struct Path(pub mpsc::UnboundedSender<Opening>);

impl Lane for Path {
    fn open(&self) -> IoFuture<'_, Box<dyn Group>> {
        Box::pin(async {
            // The Link has ended if nobody answers.
            let (answer, stream) = oneshot::channel();
            self.0.send(answer).ok();
            let stream = stream.await.map_err(io::Error::other)??;
            Ok(Box::new(stream) as Box<dyn Group>)
        })
    }
}

/// A late picture is useless, so what has not arrived is cut off.
pub(super) struct Pictured {
    stream: Box<dyn OneWay>,
    arrived: bool,
}

impl Drop for Pictured {
    fn drop(&mut self) {
        if !self.arrived {
            self.stream.cut();
        }
    }
}

impl Group for Pictured {
    fn arrived(mut self: Pin<&mut Self>) -> IoFuture<'_, ()> {
        Box::pin(async move {
            self.stream.arrived().await.map_err(io::Error::other)?;
            self.arrived = true;
            Ok(())
        })
    }
}

impl AsyncWrite for Pictured {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
