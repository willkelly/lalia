//! Sharing in a program of its own, `lalia-share`. Only that program links
//! libpipewire, so the app starts on a computer that has none or an old one.
//! It also means that a stop leaves nothing behind: the desktop closes the
//! capture when the program is gone, whatever state it was in.
//!
//! The program is a [`Screen`] behind two pipes. The app writes the demand,
//! and the program answers with what it captured, already encoded. Its last
//! words on stderr are the reason when it ends by itself.
use std::io;
use std::path::PathBuf;
use std::pin::pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use lalia_proto::live::Quality;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, Command};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

use crate::{Captured, Decoded, Demand, Feed, MAX_PICTURE, Picture, Screen};

/// Pictures between the encoder and the pipe.
const WAITING: usize = 4;

#[cfg(windows)]
pub(super) const PICKER_OWNER: &str = "LALIA_PICKER_OWNER";

const NO_PROGRAM: &str = "this copy of Lalia came without lalia-share, which sharing needs";

const NO_PIPEWIRE: &str =
    "sharing needs PipeWire 0.3.48 or newer, and this computer has none or an older one";

/// The app's side.
pub struct Program {
    runtime: Handle,
    path: PathBuf,
    args: Vec<String>,
}

impl Program {
    /// The runtime needs timers and io. A path that is not absolute finds
    /// nothing: the system would look for it in PATH, and what captures the
    /// screen comes only from the place that the app names.
    pub fn new(runtime: Handle, path: PathBuf, args: Vec<String>) -> Self {
        Self {
            runtime,
            path,
            args,
        }
    }
}

impl Screen for Program {
    fn share(&self, demand: watch::Receiver<Demand>, out: mpsc::Sender<Captured>) {
        let mut command = Command::new(&self.path);
        command.args(&self.args);
        #[cfg(windows)]
        {
            // Always replace an inherited value, even when focus has left us.
            let owner = moq_video::picker_owner()
                .map(|(pid, window)| format!("{pid}:{window}"))
                .unwrap_or_default();
            command.env(PICKER_OWNER, owner);
        }
        let known = self.path.is_absolute();
        self.runtime.spawn(async move {
            if !known {
                out.send(Captured::Failed(NO_PROGRAM.into())).await.ok();
            } else if let Err(error) = share(command, demand, &out).await {
                out.send(Captured::Failed(error.to_string())).await.ok();
            }
        });
    }

    fn show(&self, pictures: mpsc::Receiver<Picture>, feed: Arc<Feed>, out: mpsc::Sender<Decoded>) {
        crate::desk::watch(pictures, feed, out);
    }
}

/// Ok: the end was told, or nobody wants it any more.
async fn share(
    mut command: Command,
    mut demand: watch::Receiver<Demand>,
    out: &mpsc::Sender<Captured>,
) -> io::Result<()> {
    let mut program = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::other(NO_PROGRAM)
            } else {
                error
            }
        })?;
    let (Some(mut input), Some(output), Some(errors)) = (
        program.stdin.take(),
        program.stdout.take(),
        program.stderr.take(),
    ) else {
        return Err(io::Error::other("no pipes"));
    };
    let ask = async {
        loop {
            let wanted = *demand.borrow_and_update();
            if write_demand(&mut input, wanted).await.is_err() {
                // It is gone. Its other pipes say why.
                std::future::pending::<()>().await;
            }
            if demand.changed().await.is_err() {
                return;
            }
        }
    };
    let hear = async {
        let mut output = BufReader::new(output);
        while let Ok(captured) = read_captured(&mut output).await {
            let last = matches!(
                captured,
                Captured::Cancelled | Captured::Ended | Captured::Failed(_)
            );
            if out.send(captured).await.is_err() || last {
                return true;
            }
        }
        false
    };
    let mut words = pin!(last_words(errors));
    let mut said = None;
    let mut work = pin!(async {
        tokio::select! {
            () = ask => true,
            told = hear => told,
        }
    });
    // What it says is read all the time, else it would wait for us.
    let done = loop {
        tokio::select! {
            done = &mut work => break done,
            last = &mut words, if said.is_none() => said = Some(last),
        }
    };
    program.start_kill()?;
    let status = program.wait().await?;
    if done {
        // The last picker result can arrive just before Cancel on stdout.
        #[cfg(windows)]
        if said.is_none() {
            drop(words.await);
        }
        return Ok(());
    }
    tracing::warn!(%status, "lalia-share ended by itself");
    let said = match said {
        Some(said) => said,
        None => words.await,
    };
    Err(io::Error::other(reason(&said)))
}

#[cfg(any(windows, test))]
fn picker_result(line: &str) -> Option<(u32, u64, bool)> {
    let mut fields = line.strip_prefix("picker ")?.split(' ');
    let hr = fields.next()?.parse().ok()?;
    let ms = fields.next()?.parse().ok()?;
    let item = match fields.next()? {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    fields.next().is_none().then_some((hr, ms, item))
}

async fn last_words(errors: ChildStderr) -> String {
    let mut lines = BufReader::new(errors).lines();
    let mut last = String::new();
    while let Ok(Some(line)) = lines.next_line().await {
        #[cfg(windows)]
        if let Some((picker_hr, picker_ms, picker_item)) = picker_result(&line) {
            tracing::warn!(picker_hr, picker_ms, picker_item, "Windows picker");
            continue;
        }
        tracing::info!(line, "lalia-share");
        last = line;
    }
    last
}

/// The loader names the library that is missing, or the function that an old
/// one does not have.
fn reason(said: &str) -> &str {
    if said.contains("libpipewire") || said.contains("undefined symbol: pw_") {
        NO_PIPEWIRE
    } else if said.is_empty() {
        "the program that captures what you share ended"
    } else {
        said
    }
}

/// The program's side. Returns when the share ended or the app is gone.
pub async fn serve(
    screen: &dyn Screen,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let (wanted, demand) = watch::channel(read_demand(&mut input).await?);
    let (out, mut captured) = mpsc::channel(WAITING);
    screen.share(demand, out);
    let hear = async {
        while let Ok(demand) = read_demand(&mut input).await {
            wanted.send_replace(demand);
        }
        // The app is gone, which stops the share.
        drop(wanted);
        std::future::pending().await
    };
    let tell = async {
        while let Some(captured) = captured.recv().await {
            write_captured(&mut output, captured).await?;
        }
        Ok(())
    };
    tokio::select! {
        told = tell => told,
        never = hear => never,
    }
}

async fn write_demand(to: &mut (impl AsyncWrite + Unpin), demand: Demand) -> io::Result<()> {
    let mut raw = [0; 9];
    raw[0] = match demand.quality {
        None => 0,
        Some(Quality::Light) => 1,
        Some(Quality::Normal) => 2,
    };
    raw[1..].copy_from_slice(&demand.groups.to_be_bytes());
    to.write_all(&raw).await
}

async fn read_demand(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Demand> {
    let quality = match from.read_u8().await? {
        0 => None,
        1 => Some(Quality::Light),
        2 => Some(Quality::Normal),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    let groups = from.read_u64().await?;
    Ok(Demand { quality, groups })
}

/// A byte for the kind, two numbers, and the length of what follows.
async fn write_captured(to: &mut (impl AsyncWrite + Unpin), captured: Captured) -> io::Result<()> {
    let (kind, number, data) = match captured {
        Captured::Opened { width, height } => {
            (0, u64::from(width) << 32 | u64::from(height), Bytes::new())
        }
        Captured::Cancelled => (1, 0, Bytes::new()),
        Captured::Failed(reason) => (2, 0, reason.into()),
        Captured::Ended => (5, 0, Bytes::new()),
        // No process has the number 0.
        Captured::Window { process } => (6, process.unwrap_or(0).into(), Bytes::new()),
        Captured::Picture(picture) => {
            let at = u64::try_from(picture.at.as_micros()).map_err(io::Error::other)?;
            (3 + u8::from(picture.starts_group), at, picture.data)
        }
    };
    to.write_u8(kind).await?;
    to.write_u64(number).await?;
    to.write_u64(data.len() as u64).await?;
    to.write_all(&data).await?;
    to.flush().await
}

async fn read_captured(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Captured> {
    let kind = from.read_u8().await?;
    let number = from.read_u64().await?;
    let len = from.read_u64().await?;
    // The program is ours, but a library in it may print something.
    if len > MAX_PICTURE as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = Vec::new();
    from.take(len).read_to_end(&mut data).await?;
    if data.len() as u64 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let half = |n: u64| u32::try_from(n & u64::from(u32::MAX)).map_err(io::Error::other);
    Ok(match kind {
        0 => Captured::Opened {
            width: half(number >> 32)?,
            height: half(number)?,
        },
        1 => Captured::Cancelled,
        2 => Captured::Failed(String::from_utf8_lossy(&data).into_owned()),
        3 | 4 => Captured::Picture(Picture {
            at: Duration::from_micros(number),
            starts_group: kind == 4,
            data: data.into(),
        }),
        5 => Captured::Ended,
        6 => Captured::Window {
            process: Some(half(number)?).filter(|&process| process > 0),
        },
        _ => return Err(io::ErrorKind::InvalidData.into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, Codec, Desk, IoFuture, Refused, Source};
    use tokio::sync::oneshot;

    #[test]
    fn picker_reports_only_the_result_time_and_presence_of_an_item() {
        assert_eq!(picker_result("picker 0 12547 0"), Some((0, 12547, false)));
        assert_eq!(picker_result("picker 0 24172 1"), Some((0, 24172, true)));
        assert_eq!(
            picker_result("picker 2147942487 0 0"),
            Some((0x80070057, 0, false))
        );
        for line in ["picker 0 1", "picker 0 0 2", "picker 0 1 1 title", "a name"] {
            assert_eq!(picker_result(line), None);
        }
    }

    struct Picker {
        asked: mpsc::UnboundedSender<oneshot::Sender<Refused>>,
    }

    impl Source for Picker {
        fn open(self: Box<Self>) -> IoFuture<'static, Result<Box<dyn Capture>, Refused>> {
            Box::pin(async move {
                let (answer, wait) = oneshot::channel();
                self.asked.send(answer).unwrap();
                Ok(Err(wait.await.map_err(io::Error::other)?))
            })
        }
    }

    #[tokio::test]
    async fn closing_the_picker_or_the_app_before_a_choice() {
        for stop in [false, true] {
            let (asked, mut questions) = mpsc::unbounded_channel();
            let desk = Desk::new(Handle::current(), Codec::Software, move || {
                Box::new(Picker {
                    asked: asked.clone(),
                }) as Box<dyn Source>
            });
            let (mut app, helper) = tokio::io::duplex(WAITING);
            let (input, output) = tokio::io::split(helper);
            let running = tokio::spawn(async move { serve(&desk, input, output).await });
            write_demand(&mut app, Demand::default()).await.unwrap();
            let mut answer = questions.recv().await.unwrap();
            if stop {
                app.shutdown().await.unwrap();
                answer.closed().await;
            } else {
                assert!(answer.send(Refused::Cancelled).is_ok());
                assert_eq!(read_captured(&mut app).await.unwrap(), Captured::Cancelled);
            }
            assert_eq!(app.read(&mut [0]).await.unwrap(), 0);
            running.await.unwrap().unwrap();
            assert!(questions.recv().await.is_none());
        }
    }
}
