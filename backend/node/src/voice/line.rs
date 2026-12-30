//! What one Link carries for live sessions: a stream of notes each way, and
//! voice in datagrams. It runs on the network threads.
use std::sync::{Arc, Weak};

use anyhow::Context;
use lalia_proto::link::{Failure, Handle, Path};
use lalia_proto::live::{Ask, Message, Told};
use lalia_proto::note;
use lalia_screen::{Header, Reader};
use n0_future::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};

use super::observe::Input;
use super::screen::{self, Opening};
use crate::link_io::{Route, Socket};
use crate::tasks;

/// About 2.5 s of one voice. The driver is always faster, so a full queue
/// only means that the whole computer stood still.
const PACKETS: usize = 128;

pub(super) type Packet = (Handle, Vec<u8>);

pub(super) enum FromLink {
    /// With `Keeper::run`.
    Up(Handle, u64, Line),
    Path(Handle, Path),
    /// The next note is read when the last field is dropped.
    Note(Handle, Message, oneshot::Sender<()>),
    /// One group of pictures, from behind its header.
    Pictures(Handle, Header, Reader),
    Down(Handle),
    /// The endpoint closed by itself, and with it every Link.
    Offline,
}

/// The driver's end of a Link.
pub(super) struct Line {
    /// The job of the Link holds the connection, and lets go of it at its end.
    /// This line can still lie in the queue then.
    pub socket: Weak<dyn Socket>,
    /// Only the newest one is sent. None: the driver has not said one yet.
    pub told: watch::Sender<Option<Told>>,
    pub asks: mpsc::UnboundedSender<Ask>,
    pub pictures: mpsc::UnboundedSender<Opening>,
}

#[derive(Clone)]
pub(crate) struct Lines {
    pub(super) events: mpsc::UnboundedSender<Input<FromLink>>,
    packets: mpsc::Sender<Packet>,
}

struct Down<'a>(&'a Lines, Handle);

impl Drop for Down<'_> {
    fn drop(&mut self) {
        self.0.send(FromLink::Down(self.1));
    }
}

fn path(route: Route) -> Path {
    match route {
        Route::Unknown => Path::Unknown,
        // Voice goes over either. Whose relay it is matters for pictures,
        // which are still to come.
        Route::Relay => Path::PublicRelay,
        Route::Direct => Path::Direct,
    }
}

impl Lines {
    pub(super) fn new() -> (
        Self,
        mpsc::UnboundedReceiver<Input<FromLink>>,
        mpsc::Receiver<Packet>,
    ) {
        let (events, links) = mpsc::unbounded_channel();
        let (packets, voices) = mpsc::channel(PACKETS);
        (Self { events, packets }, links, voices)
    }

    fn send(&self, event: FromLink) {
        self.events.send(Input::Event(event)).ok();
    }

    pub(crate) fn offline(&self) {
        self.send(FromLink::Offline);
    }

    /// Runs once the peer has opened its stream of live notes, `recv` from
    /// behind the byte for its kind. The answer ends the Link.
    pub(crate) async fn run(
        &self,
        link: Handle,
        run: u64,
        socket: Arc<dyn Socket>,
        mut send: impl AsyncWrite + Unpin,
        recv: impl AsyncRead + Unpin,
    ) -> Failure {
        let (tell, told) = watch::channel(None);
        let (asks, questions) = mpsc::unbounded_channel();
        let (pictures, openings) = mpsc::unbounded_channel();
        let line = Line {
            socket: Arc::downgrade(&socket),
            told: tell,
            asks,
            pictures,
        };
        self.send(FromLink::Up(link, run, line));
        let _down = Down(self, link);
        let paths = async {
            let mut routes = socket.routes();
            let mut route = Some(socket.route());
            while let Some(now) = route {
                self.send(FromLink::Path(link, path(now)));
                route = routes.next().await;
            }
        };
        let voices = async {
            while let Ok(raw) = socket.read_datagram().await {
                // Late sound is useless, so a full queue loses it.
                self.packets.try_send((link, raw)).ok();
            }
        };
        let write = async {
            // The peer stopped it, or the connection is gone, which others
            // notice. Neither is a reason to end the Link here. Nor is the end
            // of voice in a node that closes: `send` stays open, because its
            // end would end the Link while the last records still go out.
            write(&mut send, told, questions).await.ok();
        };
        let open = screen::open_all(&*socket, openings);
        let read = self.read(link, recv);
        tokio::pin!(read);
        tokio::select! {
            end = &mut read => return end,
            _ = async { tokio::join!(paths, voices, write, open) } => {}
        }
        read.await
    }

    /// A group of pictures from the peer. The transport limits how many of
    /// them can be under way, and the driver drops what nobody watches.
    pub(crate) async fn pictures(&self, link: Handle, mut recv: Reader) {
        if let Ok(header) = Header::read(&mut recv).await {
            self.send(FromLink::Pictures(link, header, recv));
        }
    }

    async fn read(&self, link: Handle, mut recv: impl AsyncRead + Unpin) -> Failure {
        loop {
            let mut prefix = [0; 4];
            if recv.read_exact(&mut prefix).await.is_err() {
                return Failure::Transport;
            }
            let Ok(len) = note::body_length(prefix) else {
                return Failure::Protocol;
            };
            let mut body = vec![0; len];
            if recv.read_exact(&mut body).await.is_err() {
                return Failure::Transport;
            }
            let Ok(message) = Message::decode(&body) else {
                return Failure::Protocol;
            };
            let (seen, wait) = oneshot::channel();
            self.send(FromLink::Note(link, message, seen));
            // The Link may outlive the driver.
            tasks::answer(wait, self.events.closed()).await;
        }
    }
}

async fn write(
    mut send: impl AsyncWrite + Unpin,
    mut told: watch::Receiver<Option<Told>>,
    mut questions: mpsc::UnboundedReceiver<Ask>,
) -> anyhow::Result<()> {
    loop {
        let message = tokio::select! {
            changed = told.changed() => {
                changed?;
                let told = told.borrow_and_update().clone();
                Message::State(told.context("nothing to say")?)
            }
            Some(ask) = questions.recv() => Message::Ask(ask),
        };
        send.write_all(&message.encode()?).await?;
    }
}

#[cfg(test)]
mod tests {
    use lalia_screen::Lane;

    use super::*;

    impl Lines {
        /// While the driver ends, nobody reads the queue any more.
        pub(crate) fn unread() -> (Self, impl Sized) {
            let (lines, links, voices) = Self::new();
            (lines, (links, voices))
        }

        /// As the driver and a share do: open a stream of pictures over the
        /// first Link.
        pub(crate) fn sharing() -> (Self, impl Future<Output = ()>) {
            let (lines, mut links, voices) = Self::new();
            let share = async move {
                let Some(Input::Event(FromLink::Up(_, _, line))) = links.recv().await else {
                    panic!("a Link comes up first");
                };
                let opened = screen::Path(line.pictures.clone()).open().await;
                assert!(opened.is_err());
                drop((line, links, voices));
            };
            (lines, share)
        }
    }
}
