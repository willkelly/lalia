//! What one Link carries for live sessions: a stream of notes each way, and
//! voice in datagrams. It runs on the network threads.
use std::collections::{BTreeMap, BTreeSet};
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
use crate::link_io::{Route, SEND_WINDOW, Socket};
use crate::sync::profile::Relays;
use crate::tasks;

/// About 2.5 s of one voice. The driver is always faster, so a full queue
/// only means that the whole computer stood still.
const PACKETS: usize = 128;

pub(super) type Packet = (Handle, Vec<u8>);

pub(super) enum FromLink {
    /// With `Keeper::run`.
    Up(Handle, u64, Line),
    Path(Handle, Route),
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
    path: Path,
    window: u64,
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

fn path(route: Route, relays: Option<&Relays>) -> Path {
    match route {
        Route::Unknown => Path::Unknown,
        Route::Direct => Path::Direct,
        Route::Relay(url) if relays.is_some_and(|r| r.operators.contains(&url)) => Path::OwnRelay,
        Route::Relay(_) => Path::PublicRelay,
    }
}

impl Line {
    pub fn select(&mut self, route: Route, relays: Option<&Relays>) -> Path {
        self.path = path(route, relays);
        self.path
    }
}

/// All Links on one relay share a TCP connection, including voice to
/// people who do not watch. Both relays share our upload. Limit stream
/// bytes awaiting acknowledgements before handing a viewer to the encoder.
pub(super) fn windows(
    links: &mut BTreeMap<Handle, Line>,
    before: &BTreeSet<Handle>,
    pictures: &BTreeSet<Handle>,
) {
    let relayed = pictures
        .iter()
        .filter_map(|link| links.get(link))
        .filter(|line| line.path == Path::OwnRelay)
        .count() as u64;
    for link in before.union(pictures) {
        let Some(line) = links.get_mut(link) else {
            continue;
        };
        let window = if line.path == Path::OwnRelay && pictures.contains(link) {
            // One full Light stream over a 120 ms round trip. With several
            // copies we must leave room for voice even on a slow upload.
            if relayed == 1 {
                48 * 1024
            } else {
                32 * 1024 / relayed
            }
        } else {
            SEND_WINDOW
        };
        if line.window != window
            && let Some(socket) = line.socket.upgrade()
        {
            socket.set_send_window(window);
            line.window = window;
        }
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
            path: Path::Unknown,
            window: SEND_WINDOW,
        };
        self.send(FromLink::Up(link, run, line));
        let _down = Down(self, link);
        let paths = async {
            let mut routes = socket.routes();
            let mut route = Some(socket.route());
            while let Some(now) = route {
                self.send(FromLink::Path(link, now));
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

    #[test]
    fn viewers_on_either_relay_share_one_upload() {
        use crate::link_io::{IoFuture, Streams};
        use crate::voice::common::seed_dev;
        use lalia_proto::ids::{DeviceId, NetworkId};
        use lalia_proto::link::Keeper;
        use std::sync::atomic::{AtomicU64, Ordering};

        struct Peer(DeviceId, AtomicU64);
        impl Socket for Peer {
            fn remote(&self) -> DeviceId {
                self.0
            }
            fn network_stream(&self, _: bool) -> IoFuture<'_, Streams> {
                unreachable!()
            }
            fn set_send_window(&self, bytes: u64) {
                self.1.store(bytes, Ordering::Relaxed);
            }
            fn close(&self) {}
        }

        let mut keeper = Keeper::new(seed_dev(1), NetworkId::from_bytes([7; 32]), [0; 16]);
        let peers = [2, 3, 4].map(|id| Arc::new(Peer(seed_dev(id), AtomicU64::new(SEND_WINDOW))));
        let mut links = BTreeMap::new();
        let [a, b, c] = peers.each_ref().map(|peer| {
            let socket: Arc<dyn Socket> = peer.clone();
            let link = keeper.admit(peer.remote(), 0).unwrap();
            links.insert(
                link,
                Line {
                    socket: Arc::downgrade(&socket),
                    told: watch::channel(None).0,
                    asks: mpsc::unbounded_channel().0,
                    pictures: mpsc::unbounded_channel().0,
                    path: Path::OwnRelay,
                    window: SEND_WINDOW,
                },
            );
            link
        });
        let mut before = BTreeSet::new();
        let mut check = |viewer, path, pictures, expected| {
            links.get_mut(&viewer).unwrap().path = path;
            windows(&mut links, &before, &pictures);
            assert_eq!(
                peers.each_ref().map(|p| p.1.load(Ordering::Relaxed)),
                expected
            );
            before = pictures;
        };
        let one = 48 * 1024;
        let half = 16 * 1024;
        let all = BTreeSet::from([a, b, c]);
        check(c, Path::OwnRelay, all.clone(), [32 * 1024 / 3; 3]);
        check(c, Path::Direct, all.clone(), [half, half, SEND_WINDOW]);
        check(
            b,
            Path::Direct,
            all.clone(),
            [one, SEND_WINDOW, SEND_WINDOW],
        );
        check(c, Path::OwnRelay, all, [half, SEND_WINDOW, half]);
        check(
            c,
            Path::OwnRelay,
            BTreeSet::from([a]),
            [one, SEND_WINDOW, SEND_WINDOW],
        );
        check(a, Path::OwnRelay, BTreeSet::new(), [SEND_WINDOW; 3]);
    }

    #[test]
    fn only_the_two_configured_addresses_are_ours() {
        let relay = |port: u16| format!("https://relay.invalid:{port}/").parse().unwrap();
        let relays = Relays::new([relay(1), relay(2)], vec![relay(3)]);
        for port in [1, 2] {
            let route = Route::Relay(relay(port));
            assert_eq!(path(route.clone(), None), Path::PublicRelay);
            assert_eq!(path(route, Some(&relays)), Path::OwnRelay);
        }
        for port in [3, 4] {
            assert_eq!(
                path(Route::Relay(relay(port)), Some(&relays)),
                Path::PublicRelay
            );
        }
        assert_eq!(path(Route::Unknown, Some(&relays)), Path::Unknown);
        assert_eq!(path(Route::Direct, Some(&relays)), Path::Direct);
    }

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
