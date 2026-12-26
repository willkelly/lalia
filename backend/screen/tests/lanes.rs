//! Drawn histories of a share and its viewers over links that stand still,
//! with decoders that stand still or refuse, against a record of what was
//! encoded. The encoder and the decoder are fakes that number their pictures.
//!
//! Time is virtual: it goes on only when nothing else can happen, so a short
//! sleep means "until all is quiet".
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_proto::live::{Pictures, Quality};
use lalia_screen::{
    Captured, Decoded, Demand, Feed, Group, Header, IoFuture, Lane, PATIENCE, Picture, Said,
    Screen, Share, Shown, Watch,
};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep};

/// The design's limits, on purpose not taken from the code.
const LATE: usize = 10;
const STREAMS: usize = 4;

/// Closed, everything behind it stands still.
#[derive(Default)]
struct Gate(Mutex<(bool, Vec<Waker>)>);

impl Gate {
    fn close(&self) {
        self.0.lock().unwrap().0 = true;
    }

    /// Those who waited go on in the order in which they came, or the last
    /// one first: streams of one Link do not keep an order.
    fn open(&self, backwards: bool) {
        let mut gate = self.0.lock().unwrap();
        gate.0 = false;
        let mut waiting = std::mem::take(&mut gate.1);
        if backwards {
            waiting.reverse();
        }
        waiting.into_iter().for_each(Waker::wake);
    }

    fn poll(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut gate = self.0.lock().unwrap();
        if gate.0 {
            gate.1.push(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(())
    }

    async fn pass(&self) {
        std::future::poll_fn(|cx| self.poll(cx)).await;
    }
}

/// How each stream of a viewer ended, by its group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Open,
    Arrived,
    Cut,
}

#[derive(Default)]
struct Link {
    gate: Gate,
    streams: Mutex<Vec<End>>,
    /// Bytes on their way in all streams that somebody still reads.
    unread: Mutex<BTreeMap<usize, usize>>,
    /// Kept apart, since the Watch comes and goes.
    watch: Mutex<Option<Arc<Watch>>>,
}

struct Wire {
    link: Arc<Link>,
    pipe: usize,
}

struct Sending {
    pipe: DuplexStream,
    link: Arc<Link>,
    index: usize,
    read: Option<oneshot::Receiver<()>>,
}

struct Receiving {
    pipe: DuplexStream,
    index: usize,
    link: Arc<Link>,
    /// Its drop is the sign that the reader is done.
    _done: oneshot::Sender<()>,
}

impl Lane for Wire {
    fn open(&self) -> IoFuture<'_, Box<dyn Group>> {
        Box::pin(async {
            let (ours, theirs) = tokio::io::duplex(self.pipe);
            let (done, read) = oneshot::channel();
            let index = {
                let mut streams = self.link.streams.lock().unwrap();
                streams.push(End::Open);
                streams.len() - 1
            };
            let mut recv = Receiving {
                pipe: theirs,
                index,
                link: self.link.clone(),
                _done: done,
            };
            tokio::spawn(async move {
                let Ok(header) = Header::read(&mut recv).await else {
                    return;
                };
                assert_eq!((header.number, header.stream), (7, 9));
                let watch = recv.link.watch.lock().unwrap().clone();
                if let Some(watch) = watch {
                    watch.arrive(header.group, Box::new(recv));
                }
            });
            Ok(Box::new(Sending {
                pipe: ours,
                link: self.link.clone(),
                index,
                read: Some(read),
            }) as Box<dyn Group>)
        })
    }
}

impl AsyncRead for Receiving {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        std::task::ready!(self.link.gate.poll(cx));
        let before = buf.filled().len();
        let read = Pin::new(&mut self.pipe).poll_read(cx, buf);
        let mut unread = self.link.unread.lock().unwrap();
        *unread.entry(self.index).or_default() -= buf.filled().len() - before;
        read
    }
}

impl Drop for Receiving {
    fn drop(&mut self) {
        self.link.unread.lock().unwrap().insert(self.index, 0);
    }
}

impl AsyncWrite for Sending {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.pipe).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = written {
            let mut unread = self.link.unread.lock().unwrap();
            *unread.entry(self.index).or_default() += n;
        }
        written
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
            let read = self.read.take().expect("asked once");
            read.await.ok();
            self.link.streams.lock().unwrap()[self.index] = End::Arrived;
            Ok(())
        })
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        let end = &mut self.link.streams.lock().unwrap()[self.index];
        if *end == End::Open {
            *end = End::Cut;
        }
    }
}

type Shares = Arc<Mutex<Option<(watch::Receiver<Demand>, mpsc::Sender<Captured>)>>>;

/// The streamer's screen: the test plays the encoder.
#[derive(Default)]
struct Encoder(Shares);

impl Screen for Encoder {
    fn share(&self, demand: watch::Receiver<Demand>, out: mpsc::Sender<Captured>) {
        *self.0.lock().unwrap() = Some((demand, out));
    }
    fn show(&self, _: mpsc::Receiver<Picture>, _: Arc<Feed>, _: mpsc::Sender<Decoded>) {
        unreachable!("the streamer does not watch");
    }
}

/// Group and place in it.
type Name = (u32, u32);

fn name(data: &[u8]) -> Name {
    let word = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
    (word(0), word(4))
}

/// A viewer's screen: remembers what reached the decoder.
#[derive(Default)]
struct Eyes {
    gate: Gate,
    refuses: Mutex<bool>,
    seen: Mutex<Vec<Name>>,
}

impl Screen for EyesOf {
    fn share(&self, _: watch::Receiver<Demand>, _: mpsc::Sender<Captured>) {
        unreachable!("a viewer does not share here");
    }
    fn show(
        &self,
        mut pictures: mpsc::Receiver<Picture>,
        feed: Arc<Feed>,
        out: mpsc::Sender<Decoded>,
    ) {
        let eyes = self.0.clone();
        Handle::current().spawn(async move {
            while let Some(picture) = pictures.recv().await {
                eyes.gate.pass().await;
                let name = name(&picture.data);
                assert_eq!(
                    picture.starts_group,
                    name.1 == 0,
                    "a group starts with its first"
                );
                eyes.seen.lock().unwrap().push(name);
                let refuses = *eyes.refuses.lock().unwrap();
                if !refuses {
                    feed.put(Shown {
                        at: picture.at,
                        width: name.0,
                        height: name.1,
                        rgba: Vec::new(),
                    });
                }
                let answer = if refuses {
                    Decoded::Refused
                } else {
                    Decoded::Shown
                };
                if out.send(answer).await.is_err() {
                    return;
                }
            }
        });
    }
}

struct EyesOf(Arc<Eyes>);

impl Viewer {
    /// The decoder had a picture just now.
    fn answered(&mut self) {
        self.since = Instant::now();
        self.state = if *self.eyes.refuses.lock().unwrap() {
            Pictures::Undecodable
        } else {
            Pictures::Playing
        };
    }
}

/// What a viewer must see, from the history alone.
struct Viewer {
    link: Arc<Link>,
    eyes: Arc<Eyes>,
    states: Arc<Mutex<Vec<Pictures>>>,
    /// Pictures that were encoded while a gate was closed. None: it is open.
    still: Option<usize>,
    /// Nothing of the present group was cut off, so its newest picture is
    /// due at once. Else they wait for the next group.
    whole: bool,
    /// Not one picture since the click.
    fresh: bool,
    /// Stood still at some time, so a cut has a reason.
    slow: bool,
    /// The time of the last answer of the decoder, or of the click.
    since: Instant,
    state: Pictures,
}

async fn quiet() {
    sleep(Duration::from_millis(1)).await;
}

async fn history(tc: TestCase) {
    let below = |n: usize| tc.draw(gs::integers::<usize>().max_value(n - 1));
    let runtime = Handle::current();
    let encoder = Encoder::default();
    let shares = encoder.0.clone();
    let screen: Arc<dyn Screen> = Arc::new(encoder);
    let said = Arc::new(Mutex::new(Vec::new()));
    let log = said.clone();
    let share = Share::<usize>::start(&screen, &runtime, 7, 9, move |s| {
        log.lock().unwrap().push(s)
    });
    let (demand, out) = shares.lock().unwrap().take().unwrap();
    let (width, height) = (1280, 720);
    out.send(Captured::Opened { width, height }).await.unwrap();
    quiet().await;
    assert_eq!(*said.lock().unwrap(), [Said::Picked { width, height }]);

    let mut viewers = BTreeMap::<usize, Viewer>::new();
    let mut gone = Vec::<(Arc<Link>, Option<usize>)>::new();
    let (mut made, mut newest) = (0usize, None::<Name>);
    let mut groups = 0;
    let mut at = Duration::ZERO;
    for _ in 0..60 {
        match below(10) {
            0 if viewers.len() < 3 => {
                let id = made;
                made += 1;
                let link = Arc::new(Link::default());
                let eyes = Arc::new(Eyes::default());
                let states = Arc::new(Mutex::new(Vec::new()));
                let log = states.clone();
                let screen: Arc<dyn Screen> = Arc::new(EyesOf(eyes.clone()));
                let watch = Watch::start(&screen, &runtime, move |s| log.lock().unwrap().push(s));
                *link.watch.lock().unwrap() = Some(Arc::new(watch));
                viewers.insert(
                    id,
                    Viewer {
                        link,
                        eyes,
                        states,
                        still: None,
                        whole: false,
                        fresh: true,
                        slow: false,
                        since: Instant::now(),
                        state: Pictures::Waiting,
                    },
                );
            }
            1 if !viewers.is_empty() => {
                let id = *viewers.keys().nth(below(viewers.len())).unwrap();
                let viewer = viewers.remove(&id).unwrap();
                viewer.link.watch.lock().unwrap().take();
                gone.push((viewer.link, None));
            }
            2 | 3 if !viewers.is_empty() => {
                let id = *viewers.keys().nth(below(viewers.len())).unwrap();
                let viewer = viewers.get_mut(&id).unwrap();
                let network = below(2) == 0;
                match viewer.still.take() {
                    None => {
                        viewer.still = Some(0);
                        viewer.slow = true;
                        if network {
                            viewer.link.gate.close();
                        } else {
                            viewer.eyes.gate.close();
                        }
                    }
                    Some(missed) => {
                        viewer.link.gate.open(below(2) == 0);
                        viewer.eyes.gate.open(false);
                        viewer.whole &= missed < LATE;
                        quiet().await;
                        if viewer.whole && missed > 0 {
                            let seen = viewer.eyes.seen.lock().unwrap().last().copied();
                            assert_eq!(seen, newest, "a short stall was held against a viewer");
                            viewer.answered();
                        }
                    }
                }
            }
            4 if !viewers.is_empty() => {
                let id = *viewers.keys().nth(below(viewers.len())).unwrap();
                let mut refuses = viewers[&id].eyes.refuses.lock().unwrap();
                *refuses = !*refuses;
            }
            5 => sleep([PATIENCE / 3, PATIENCE * 2][below(2)]).await,
            _ => {
                for _ in 0..[1, 1, 4, 12, 90][below(5)] {
                    let wanted = *demand.borrow();
                    assert_eq!(
                        wanted.quality.is_some(),
                        !viewers.is_empty(),
                        "the encoder rests"
                    );
                    if viewers.is_empty() {
                        break;
                    }
                    let new = wanted.groups != groups || below(25) == 0;
                    groups = wanted.groups;
                    let next = match newest {
                        Some((group, n)) if !new => (group, n + 1),
                        Some((group, _)) => (group + 1, 0),
                        None => (1, 0),
                    };
                    newest = Some(next);
                    let mut data = [next.0.to_be_bytes(), next.1.to_be_bytes()].concat();
                    data.resize(8 + below(300), 0);
                    let starts_group = next.1 == 0;
                    let data = data.into();
                    let picture = Picture {
                        at,
                        starts_group,
                        data,
                    };
                    out.send(Captured::Picture(picture)).await.unwrap();
                    at += Duration::from_millis(16);
                    quiet().await;
                    for viewer in viewers.values_mut() {
                        check(viewer, next);
                    }
                }
            }
        }
        let lanes: BTreeMap<usize, Arc<dyn Lane>> = viewers
            .iter()
            .map(|(id, v)| {
                let link = v.link.clone();
                (*id, Arc::new(Wire { link, pipe: 256 }) as Arc<dyn Lane>)
            })
            .collect();
        share.settle(Some(Quality::Normal), lanes);
        quiet().await;
        for (link, count) in &mut gone {
            let streams = link.streams.lock().unwrap();
            let count = *count.get_or_insert(streams.len());
            assert_eq!(streams.len(), count, "a new group for one who left");
            assert!(
                !streams.contains(&End::Open),
                "a viewer left and still gets pictures"
            );
        }
        for viewer in viewers.values_mut() {
            words(viewer);
            let seen = viewer.eyes.seen.lock().unwrap();
            for pair in seen.windows(2) {
                let follows = pair[1] == (pair[0].0, pair[0].1 + 1);
                let starts = pair[1].0 > pair[0].0 && pair[1].1 == 0;
                assert!(
                    follows || starts,
                    "a hole before {:?} after {:?}",
                    pair[1],
                    pair[0]
                );
            }
        }
    }

    // The end, from either side.
    let ends = below(3);
    match ends {
        0 => out.send(Captured::Failed("gone".into())).await.unwrap(),
        1 => drop(out),
        _ => {}
    }
    quiet().await;
    if ends < 2 {
        assert!(matches!(said.lock().unwrap()[..], [_, Said::Failed(_)]));
        assert!(demand.has_changed().is_err(), "the capture stays open");
    }
    drop(share);
    quiet().await;
    assert!(demand.has_changed().is_err(), "the capture stays open");
    for link in viewers
        .values()
        .map(|v| &v.link)
        .chain(gone.iter().map(|(link, _)| link))
    {
        assert!(!link.streams.lock().unwrap().contains(&End::Open));
    }
}

/// After one more picture, which all but the stalled must have.
fn check(viewer: &mut Viewer, next: Name) {
    // Else a slow decoder would hold back the messages of the same Link.
    let unread: usize = viewer.link.unread.lock().unwrap().values().sum();
    let blocked = viewer.link.gate.0.lock().unwrap().0;
    assert!(blocked || unread == 0, "{unread} bytes wait for a decoder");
    let streams = viewer.link.streams.lock().unwrap();
    let open: BTreeSet<_> = (0..streams.len())
        .filter(|&i| streams[i] == End::Open)
        .collect();
    assert!(
        open.len() <= STREAMS,
        "{} streams wait for one viewer",
        open.len()
    );
    match &mut viewer.still {
        Some(missed) => {
            *missed += 1;
            // This group may come through when the gate opens.
            viewer.fresh &= next.1 != 0;
            // Older ones than the present group must be cut by now.
            if next.1 as usize + 1 >= LATE {
                assert!(open.len() <= 1, "an old group is still sent");
            }
        }
        None => {
            viewer.whole |= next.1 == 0;
            assert!(
                viewer.whole || !viewer.fresh,
                "a new viewer waits for a group"
            );
            assert!(
                viewer.slow || !streams.contains(&End::Cut),
                "cut without a reason"
            );
            drop(streams);
            if viewer.whole {
                viewer.fresh = false;
                let seen = viewer.eyes.seen.lock().unwrap().last().copied();
                assert_eq!(seen, Some(next), "a picture is missing");
                viewer.answered();
            }
        }
    }
}

/// What the tile says.
fn words(viewer: &mut Viewer) {
    let quiet = viewer.since.elapsed();
    // Unknown while pictures may or may not come through, and too close to
    // call at the deadline itself.
    let known = viewer.whole || viewer.fresh;
    if viewer.still.is_some() || !known || quiet.abs_diff(PATIENCE) < Duration::from_millis(20) {
        return;
    }
    if quiet > PATIENCE {
        viewer.state = Pictures::Stalled;
    }
    let told = viewer.states.lock().unwrap().last().copied();
    assert_eq!(told.unwrap_or(Pictures::Waiting), viewer.state);
}

#[test]
fn viewers_get_whole_groups_and_nobody_waits_for_a_slow_one() {
    Hegel::new(|tc| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(history(tc));
    })
    .settings(Settings::new().test_cases(150))
    .run();
}
