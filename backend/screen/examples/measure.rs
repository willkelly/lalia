//! What a share costs, with an invented moving screen of 1920x1080 and its
//! viewers in this process, without a network:
//!
//!     measure SECONDS any|software box|text|film [VIEWERS]
//!
//! It prints the time from a capture to the picture in the feed, the memory
//! every ten seconds, the processor time of the sharing and of the watching
//! threads, and what is left after the stop.
use std::collections::BTreeMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use lalia_proto::live::{Pictures, Quality};
use lalia_screen::{
    Capture, Codec, Desk, Drawn, Group, Header, Image, IoFuture, Lane, Refused, Said, Screen,
    Share, Source, Watch,
};
use tokio::io::{AsyncWrite, DuplexStream};
use tokio::sync::{mpsc, watch};
use tokio::time::{MissedTickBehavior, interval};

const SCREEN: Drawn = Drawn {
    width: 1920,
    height: 1080,
    per_second: 60,
};

/// The same for the same place, and otherwise without a pattern.
fn mixed(x: u32, y: u32, n: u32) -> u32 {
    let mut h =
        x.wrapping_mul(0x9e37_79b1) ^ y.wrapping_mul(0x85eb_ca77) ^ n.wrapping_mul(0xc2b2_ae3d);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h ^ (h >> 13)
}

/// A page of small letters that somebody scrolls.
fn text(n: u32) -> Vec<u8> {
    pixels(|x, y| {
        let y = y + n * 6;
        let (column, line) = (x / 9, y / 18);
        // A letter is 7 by 11 dots, and a sixth of the places are gaps.
        let (dot_x, dot_y) = (x % 9, y % 18);
        let ink = dot_x < 7
            && (3..14).contains(&dot_y)
            && !mixed(column, line, 1).is_multiple_of(6)
            && mixed(column * 8 + dot_x / 2, line * 8 + dot_y / 2, 2) % 5 < 2;
        if ink { [30, 30, 40] } else { [245, 245, 240] }
    })
}

/// Soft shapes that move at different speeds, with the grain of a camera.
fn film(n: u32) -> Vec<u8> {
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pixels(|x, y| {
        let (fx, fy, t) = (x as f32, y as f32, n as f32);
        let near = ((fx + t * 9.0) / 47.0).sin() * ((fy - t * 2.0) / 61.0).cos();
        let far = ((fx - t * 3.0) / 190.0).cos() + ((fy + fx + t * 4.0) / 230.0).sin();
        let fine = ((fx + t * 9.0) / 5.0).sin() * ((fy - t * 2.0) / 7.0).sin();
        let grain = (mixed(x, y, n) % 13) as f32 - 6.0;
        let light = 120.0 + near * 45.0 + far * 25.0 + fine * 10.0 + grain;
        [light, light * 0.8 + 20.0, 200.0 - light * 0.6].map(|c| c.clamp(0.0, 255.0) as u8)
    })
}

fn pixels(colour: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(SCREEN.width as usize * SCREEN.height as usize * 4);
    for y in 0..SCREEN.height {
        for x in 0..SCREEN.width {
            let [r, g, b] = colour(x, y);
            rgba.extend([r, g, b, 255]);
        }
    }
    rgba
}

/// Processor seconds of the living threads, by name.
fn threads() -> BTreeMap<String, f64> {
    let mut sums = BTreeMap::new();
    for task in std::fs::read_dir("/proc/self/task").unwrap() {
        let stat = std::fs::read_to_string(task.unwrap().path().join("stat"));
        let Ok(stat) = stat else { continue };
        let (name, rest) = stat.split_once('(').unwrap().1.rsplit_once(')').unwrap();
        let ticks = rest.split_whitespace().skip(11).take(2);
        let ticks: f64 = ticks.map(|f| f.parse::<f64>().unwrap()).sum();
        *sums.entry(name.to_owned()).or_default() += ticks / 100.0;
    }
    sums
}

struct Moving {
    started: Instant,
    pictures: Arc<Vec<Vec<u8>>>,
}

struct Running(Moving, tokio::time::Interval);

impl Source for Moving {
    fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
        Box::pin(async {
            let mut ticks = interval(Duration::from_secs(1) / SCREEN.per_second);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            Ok(Ok(Box::new(Running(*self, ticks)) as Box<dyn Capture>))
        })
    }
}

impl Capture for Running {
    fn size(&self) -> (u32, u32) {
        (SCREEN.width, SCREEN.height)
    }

    fn next(&mut self) -> IoFuture<'_, Option<Image>> {
        Box::pin(async {
            self.1.tick().await;
            let at = self.0.started.elapsed();
            let n = usize::try_from(at.as_millis() * 60 / 1000).unwrap() % self.0.pictures.len();
            Image::rgba(at, SCREEN.width, SCREEN.height, &self.0.pictures[n])
                .map(Some)
                .map_err(io::Error::other)
        })
    }
}

struct Wire(Arc<Watch>, Arc<Mutex<u64>>);
struct Sending(DuplexStream, Arc<Mutex<u64>>);

impl Lane for Wire {
    fn open(&self) -> IoFuture<'_, Box<dyn Group>> {
        Box::pin(async {
            let (ours, mut theirs) = tokio::io::duplex(1 << 20);
            let watch = self.0.clone();
            tokio::spawn(async move {
                if let Ok(header) = Header::read(&mut theirs).await {
                    watch.arrive(header.group, Box::new(theirs));
                }
            });
            Ok(Box::new(Sending(ours, self.1.clone())) as Box<dyn Group>)
        })
    }
}

impl AsyncWrite for Sending {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        *self.1.lock().unwrap() += buf.len() as u64;
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl Group for Sending {
    fn arrived(self: Pin<&mut Self>) -> IoFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// MB in memory, threads, open files, processor seconds.
fn costs() -> (u64, usize, usize, f64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let kb = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .unwrap();
    let kb: u64 = kb.trim().trim_end_matches(" kB").parse().unwrap();
    let count = |path| std::fs::read_dir(path).unwrap().count();
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<_> = stat
        .rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    let ticks: f64 = fields[11..13]
        .iter()
        .map(|f| f.parse::<f64>().unwrap())
        .sum();
    (
        kb / 1024,
        count("/proc/self/task"),
        count("/proc/self/fd"),
        ticks / 100.0,
    )
}

fn main() {
    let mut args = std::env::args().skip(1);
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(30);
    let codec = if args.next().as_deref() != Some("any") {
        Codec::Software
    } else {
        Codec::Any
    };
    let paint = match args.next().as_deref() {
        Some("text") => text,
        Some("film") => film,
        _ => |n| SCREEN.paint(n),
    };
    let viewers: u8 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_time()
        .build()
        .unwrap();
    let pictures = Arc::new((0..120).map(paint).collect::<Vec<_>>());
    println!("before: {:?} (MB, threads, files, processor s)", costs());
    let started = Instant::now();
    let source = move || {
        let pictures = pictures.clone();
        Box::new(Moving { started, pictures }) as Box<dyn Source>
    };
    let screen: Arc<dyn Screen> = Arc::new(Desk::new(runtime.handle().clone(), codec, source));
    runtime.block_on(async {
        let screen = screen.clone();
        let runtime = tokio::runtime::Handle::current();
        let (say, mut said) = mpsc::unbounded_channel();
        let share = Share::<u8>::start(&screen, &runtime, 1, 1, move |s| {
            say.send(s).ok();
        });
        let picked = said.recv().await;
        assert!(matches!(picked, Some(Said::Picked { .. })), "{picked:?}");
        let bytes = Arc::new(Mutex::new(0));
        let late = Arc::new(Mutex::new(Vec::new()));
        let (stopped, stop) = watch::channel(false);
        let mut lanes = BTreeMap::<u8, Arc<dyn Lane>>::new();
        let mut textures = Vec::new();
        for viewer in 0..viewers {
            let watch = Watch::start(&screen, &runtime, move |state| {
                if state != Pictures::Playing {
                    println!("viewer {viewer}: {state:?}");
                }
            });
            let feed = watch.feed();
            let (wake, mut fresh) = watch::channel(());
            feed.listen(Some(Box::new(move || {
                wake.send_replace(());
            })));
            let (late, mut stop) = (late.clone(), stop.clone());
            textures.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = stop.changed() => return,
                        _ = fresh.changed() => {}
                    }
                    if let Some(shown) = feed.take() {
                        late.lock().unwrap().push(started.elapsed() - shown.at);
                    }
                }
            }));
            lanes.insert(viewer, Arc::new(Wire(Arc::new(watch), bytes.clone())));
        }
        share.settle(Some(Quality::Normal), lanes);
        let mut tens = interval(Duration::from_secs(10));
        for _ in 0..=seconds / 10 {
            tens.tick().await;
            println!("{:3.0} s: {:?}", started.elapsed().as_secs_f64(), costs());
        }
        println!("processor seconds in {seconds} s: {:?}", threads());
        let mut late = std::mem::take(&mut *late.lock().unwrap());
        late.sort();
        let at = |part: usize| late[(late.len() - 1) * part / 100];
        println!(
            "{} pictures a second for each viewer; from capture to feed {:?} median, {:?} 95 %, {:?} worst; {:.1} Mbit/s each",
            late.len() as u64 / u64::from(viewers) / seconds.max(1),
            at(50),
            at(95),
            at(100),
            *bytes.lock().unwrap() as f64 * 8.0 / 1e6 / f64::from(viewers) / seconds as f64,
        );
        stopped.send_replace(true);
        drop(share);
        for texture in textures {
            texture.await.unwrap();
        }
        // The threads of the encoder and the decoders end by themselves.
        let stopped = Instant::now();
        while costs().1 > 3 && stopped.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        println!("stopped after {:?}: {:?}", stopped.elapsed(), costs());
    });
    drop((screen, runtime));
    println!("after: {:?}", costs());
}
