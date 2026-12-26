//! The one-way streams of one Link, beside sync. Everything here runs on the
//! network threads, so nothing may take the node's lock.
use std::sync::Arc;

use lalia_proto::link::{Failure, Handle};
use lalia_proto::note::Kind;
use n0_future::{FuturesUnordered, StreamExt};
use tokio::io::AsyncReadExt;

use super::files::Files;
use crate::link_io::Socket;
use crate::voice::Lines;

/// Hand each stream of the peer to the owner of its kind until the Link
/// ends. A stream of notes lasts as long as the Link, so its end is the end
/// of both. An older app opens none and stays linked.
///
/// Nothing here gets a task of its own: a node that stops waits for this job
/// only, and nothing may hold the connection after that.
pub(super) async fn run(
    (files, voice): (Arc<Files>, Lines),
    link: Handle,
    run: u64,
    socket: Arc<dyn Socket>,
) -> Failure {
    let Ok(live) = socket.open_one_way(Kind::Live).await else {
        return Failure::Transport;
    };
    let Ok(has) = socket.open_one_way(Kind::Files).await else {
        return Failure::Transport;
    };
    let (mut live, mut has) = (Some(live), Some(has));
    let mut arriving = FuturesUnordered::new();
    let mut notes = FuturesUnordered::new();
    let mut file_notes = FuturesUnordered::new();
    let mut pictures = FuturesUnordered::new();
    loop {
        tokio::select! {
            stream = socket.accept_one_way() => {
                let Ok(mut recv) = stream else {
                    return Failure::Transport;
                };
                // A slow first byte must not hold back other streams.
                arriving.push(async move { (recv.read_u8().await.ok(), recv) });
            }
            Some((code, recv)) = arriving.next() => {
                match code.and_then(Kind::from_code) {
                    Some(Kind::Live) => {
                        let Some(send) = live.take() else {
                            return Failure::Protocol;
                        };
                        notes.push(voice.run(link, run, socket.clone(), send, recv));
                    }
                    Some(Kind::Pictures) => {
                        pictures.push(voice.pictures(link, recv));
                    }
                    Some(Kind::Files) => {
                        let Some(send) = has.take() else {
                            return Failure::Protocol;
                        };
                        file_notes.push(files.notes(link.peer, send, recv));
                    }
                    // Later kinds are unknown. The peer is told to stop, and
                    // the Link stays.
                    None => drop(recv),
                }
            }
            Some(()) = pictures.next() => {}
            Some(end) = notes.next() => return end,
            Some(end) = file_notes.next() => return end,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::sync::Mutex;

    use lalia_proto::ids::NetworkId;
    use lalia_proto::link::Keeper;
    use lalia_proto::trust::Trust;
    use lalia_screen::Reader;
    use n0_future::Stream;
    use tokio::io::{AsyncWriteExt, Sink, duplex};
    use tokio::sync::Notify;

    use super::*;
    use crate::DeviceId;
    use crate::link_io::{IoFuture, OneWay, Route, Streams};

    /// A peer that has opened its stream of notes.
    struct Peer {
        notes: Mutex<Option<Reader>>,
        /// Voice looks at the route first.
        running: Arc<Notify>,
        /// A stream of pictures waits for its peer.
        opening: Arc<Notify>,
    }

    impl OneWay for Sink {
        fn arrived(&mut self) -> IoFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }

        fn cut(&mut self) {}
    }

    impl Socket for Peer {
        fn remote(&self) -> DeviceId {
            DeviceId::from_bytes([2; 32])
        }

        fn routes(&self) -> Pin<Box<dyn Stream<Item = Route> + Send + '_>> {
            self.running.notify_one();
            Box::pin(n0_future::stream::pending())
        }

        fn network_stream(&self, _: bool) -> IoFuture<'_, Streams> {
            Box::pin(std::future::pending())
        }

        fn open_one_way(&self, kind: Kind) -> IoFuture<'_, Box<dyn OneWay>> {
            if kind == Kind::Pictures {
                self.opening.notify_one();
                return Box::pin(std::future::pending());
            }
            Box::pin(async { Ok(Box::new(tokio::io::sink()) as Box<dyn OneWay>) })
        }

        fn accept_one_way(&self) -> IoFuture<'_, Reader> {
            match self.notes.lock().unwrap().take() {
                Some(notes) => Box::pin(async { Ok(notes) }),
                None => Box::pin(std::future::pending()),
            }
        }

        fn close(&self) {}
    }

    /// `Node::shutdown` waits for the job of a Link and for nothing behind it.
    #[tokio::test]
    async fn nobody_holds_the_connection_after_the_job() {
        let (voice, _queue) = Lines::unread();
        ends(voice, std::future::pending(), false).await;
        let (voice, share) = Lines::sharing();
        ends(voice, share, true).await;
    }

    /// Drop the job of a Link while `share` waits for a stream of pictures, or
    /// does nothing.
    async fn ends(voice: Lines, share: impl Future<Output = ()>, pictures: bool) {
        let (mut far, near) = duplex(16);
        far.write_u8(Kind::Live.code()).await.unwrap();
        let (running, opening) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let socket: Arc<dyn Socket> = Arc::new(Peer {
            notes: Mutex::new(Some(Box::new(near))),
            running: running.clone(),
            opening: opening.clone(),
        });
        let held = Arc::downgrade(&socket);
        let (peer, network) = (socket.remote(), NetworkId::from_bytes([8; 32]));
        let trust = Trust::new(network, peer, peer);
        let files = Arc::new(Files::new(None, peer, Arc::new(trust)));
        let mut keeper = Keeper::new(peer, network, [0; 16]);
        let link = keeper.admit(socket.remote(), 0).unwrap();
        let mut job = Box::pin(super::run((files, voice), link, 1, socket));
        let mut share = Box::pin(share);
        let started = async {
            running.notified().await;
            if pictures {
                opening.notified().await;
            }
        };
        tokio::select! {
            end = &mut job => panic!("the Link ended: {end:?}"),
            () = &mut share => panic!("a stream opened"),
            () = started => {}
        }
        drop(job);
        assert_eq!(held.strong_count(), 0);
        if pictures {
            share.await;
        }
    }
}
