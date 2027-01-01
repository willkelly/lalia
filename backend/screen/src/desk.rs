//! The real [`Screen`]: a thread for each share and for each stream that I
//! watch. Where the pictures come from is a [`Source`].
use std::sync::Arc;
use std::time::Duration;

use lalia_proto::live::Quality;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

use crate::{Captured, Codec, Decoded, Decoder, Demand, Encoder, Feed, Image, Picture, Screen};
use crate::{IoFuture, PickedSound, Setting};

pub enum Refused {
    /// The person closed the picker.
    Cancelled,
    /// What they picked is gone, or they stopped it at the desktop.
    Ended,
    Failed(String),
}

/// Something to share. `open` asks the person, so it may take for ever.
/// Dropping the future closes the question.
pub trait Source: Send + 'static {
    fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>>;

    /// Prepare a handle for the caller, leaving the opening on the worker.
    fn opening(self: Box<Self>) -> (Opening, Option<PickedSound>) {
        (Box::pin(async move { self.open().await }), None)
    }
}

pub(crate) type Opening = IoFuture<'static, Result<Box<dyn Capture>, Refused>>;

/// Dropping it closes the capture.
pub trait Capture: Send {
    /// What the desktop says before the first picture. That one may have
    /// another size, and may be long in coming: a window can be hidden.
    fn size(&self) -> (u32, u32);

    /// The next picture, at least four times a second while there is something
    /// to see. A picture that was not fetched in time is replaced by the next
    /// one. Its size may change. None: the window was closed, or the desktop
    /// stopped it. An error is the end too.
    fn next(&mut self) -> IoFuture<'_, Option<Image>>;

    /// Which process has the window that was picked. The answer may never
    /// come, and then or without one the share goes on. None: it is no window.
    fn window(&self) -> Option<IoFuture<'static, Option<u32>>> {
        None
    }
}

/// `source` makes one for each click on "Share a screen or window".
pub struct Desk<F> {
    runtime: Handle,
    codec: Codec,
    source: F,
}

impl<F: Fn() -> Box<dyn Source> + Send + Sync> Desk<F> {
    /// The runtime drives timers and the talk with the desktop. It must live
    /// longer than every share, since a closed session says goodbye there.
    pub fn new(runtime: Handle, codec: Codec, source: F) -> Self {
        Self {
            runtime,
            codec,
            source,
        }
    }
}

fn thread(name: &str, job: impl FnOnce() + Send + 'static) {
    let started = std::thread::Builder::new().name(name.into()).spawn(job);
    if let Err(error) = started {
        // Its channels are closed now, which the other side reports.
        tracing::warn!(%error, name, "no thread");
    }
}

impl<F: Fn() -> Box<dyn Source> + Send + Sync> Screen for Desk<F> {
    fn share(&self, demand: watch::Receiver<Demand>, out: mpsc::Sender<Captured>) {
        drop(self.share_with_sound(demand, out));
    }

    fn share_with_sound(
        &self,
        demand: watch::Receiver<Demand>,
        out: mpsc::Sender<Captured>,
    ) -> Option<PickedSound> {
        let (opening, sound) = (self.source)().opening();
        let codec = self.codec;
        let runtime = self.runtime.clone();
        thread("lalia-share", move || {
            let end = runtime.block_on(share(opening, codec, demand, &out));
            if let Err(end) = end {
                let end = match end {
                    Refused::Cancelled => Captured::Cancelled,
                    Refused::Ended => Captured::Ended,
                    Refused::Failed(reason) => Captured::Failed(reason),
                };
                out.blocking_send(end).ok();
            }
        });
        sound
    }

    fn show(&self, pictures: mpsc::Receiver<Picture>, feed: Arc<Feed>, out: mpsc::Sender<Decoded>) {
        watch(pictures, feed, out);
    }
}

pub(crate) fn watch(
    pictures: mpsc::Receiver<Picture>,
    feed: Arc<Feed>,
    out: mpsc::Sender<Decoded>,
) {
    thread("lalia-watch", move || show(pictures, &feed, &out));
}

fn failed(error: impl std::fmt::Display) -> Refused {
    Refused::Failed(error.to_string())
}

/// So long a new size has to last before the stream takes it, by the times of
/// the pictures and not by a timer. So it needs a second picture of that size:
/// the one that every [`Capture`] repeats when nothing changes on the screen.
const STILL: Duration = Duration::from_millis(200);

/// Lets through what a setting can encode in a second.
struct Pace(Duration);

impl Pace {
    fn takes(&mut self, at: Duration, per_second: u32) -> bool {
        let step = Duration::from_secs(1) / per_second;
        // Captures come a little early and late.
        if at + step / 4 < self.0 {
            return false;
        }
        self.0 = self.0.max(at.saturating_sub(step)) + step;
        true
    }
}

/// The size that the viewers get. False: nobody wants it any more.
async fn tell(out: &mpsc::Sender<Captured>, (width, height): (u32, u32)) -> bool {
    let Setting { width, height, .. } = Setting::NORMAL.fit(width, height);
    out.send(Captured::Opened { width, height }).await.is_ok()
}

/// Ok: nobody wants it any more.
async fn share(
    mut opening: Opening,
    wanted_codec: Codec,
    mut demand: watch::Receiver<Demand>,
    out: &mpsc::Sender<Captured>,
) -> Result<(), Refused> {
    let mut capture = loop {
        tokio::select! {
            // Stop wins over a simultaneous answer from the picker.
            biased;
            changed = demand.changed() => if changed.is_err() {
                return Ok(());
            },
            opened = &mut opening => break opened.map_err(failed)??,
        }
    };
    // The person sees at once that they share, also if nothing is drawn yet.
    let mut told = capture.size();
    if !tell(out, told).await {
        return Ok(());
    }
    let mut window = capture.window();
    let mut codec = wanted_codec;
    // The shape of the stream, and one that may replace it.
    let mut present = None;
    let mut new = None;
    let mut encoder: Option<(Quality, Encoder, Setting)> = None;
    let mut limited = false;
    let mut groups = 0;
    let mut pace = Pace(Duration::ZERO);
    loop {
        let image = tokio::select! {
            biased;
            changed = demand.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                continue;
            }
            Some(process) = async { Some(window.as_mut()?.await) } => {
                window = None;
                let process = process.unwrap_or_default();
                if out.send(Captured::Window { process }).await.is_err() {
                    return Ok(());
                }
                continue;
            }
            image = capture.next() => image.map_err(failed)?.ok_or(Refused::Ended)?,
        };
        let (shape, at) = (image.shape(), image.at().map_err(failed)?);
        if present == Some(shape) {
            new = None;
        } else {
            // While somebody pulls at an edge, every picture has another size.
            let since = match new {
                Some((of, since)) if of == shape => since,
                _ => at,
            };
            new = Some((shape, since));
            if present.is_some() && at.saturating_sub(since) < STILL {
                continue;
            }
            present = Some(shape);
            encoder = None;
            // A window may have been too small for the hardware.
            codec = image.codec(wanted_codec);
            if told != image.size() {
                told = image.size();
                if !tell(out, told).await {
                    return Ok(());
                }
            }
        }
        let wanted = *demand.borrow();
        let Some(quality) = wanted.quality else {
            continue;
        };
        if encoder.as_ref().is_none_or(|(of, _, _)| *of != quality) {
            let (new, setting) = Encoder::best(quality, codec, &image).map_err(failed)?;
            tracing::info!(encoder = new.name(), ?setting, "sharing");
            let by_relay = quality == Quality::Light && !new.software();
            if limited != by_relay {
                limited = by_relay;
                if out.send(Captured::RelayLimited(limited)).await.is_err() {
                    return Ok(());
                }
            }
            encoder = Some((quality, new, setting));
        }
        let Some((_, encoding, setting)) = &mut encoder else {
            continue;
        };
        if !pace.takes(at, setting.per_second) {
            continue;
        }
        if groups != wanted.groups {
            groups = wanted.groups;
            encoding.start_group().map_err(failed)?;
        }
        let pictures = match encoding.encode(&image) {
            Ok(pictures) => pictures,
            Err(error) if codec == Codec::Any => {
                // The processor can always do it, if slower.
                tracing::warn!(%error, "the hardware encoder failed");
                codec = Codec::Software;
                encoder = None;
                continue;
            }
            Err(error) => return Err(failed(error)),
        };
        for picture in pictures {
            if out.send(Captured::Picture(picture)).await.is_err() {
                return Ok(());
            }
        }
    }
}

fn show(mut pictures: mpsc::Receiver<Picture>, feed: &Feed, out: &mpsc::Sender<Decoded>) {
    let mut decoder: Option<Decoder> = None;
    while let Some(picture) = pictures.blocking_recv() {
        // After a refusal only a whole picture can go on.
        let shown = if decoder.is_some() || picture.starts_group {
            decode(&mut decoder, &picture, feed)
        } else {
            Err(None)
        };
        let answers = match shown {
            Ok(count) => vec![Decoded::Shown; count],
            Err(error) => {
                if let Some(error) = error {
                    tracing::warn!(%error, "a picture was not decoded");
                }
                decoder = None;
                vec![Decoded::Refused]
            }
        };
        for answer in answers {
            if out.blocking_send(answer).is_err() {
                return;
            }
        }
    }
}

fn decode(
    decoder: &mut Option<Decoder>,
    picture: &Picture,
    feed: &Feed,
) -> Result<usize, Option<crate::Error>> {
    let decoder = match decoder {
        Some(decoder) => decoder,
        // The processor decodes our settings in a few milliseconds, and the
        // picture has to end in its memory anyway.
        none => none.insert(Decoder::new(Codec::Software).map_err(Some)?),
    };
    if cfg!(target_os = "linux") {
        return decoder.decode_into(picture, feed).map_err(Some);
    }
    // Keep conversion on the decoder thread for the RGBA runners.
    let shown = decoder.decode(picture).map_err(Some)?;
    let count = shown.len();
    shown.into_iter().for_each(|shown| feed.put(shown));
    Ok(count)
}
