//! The one-way streams of one Link, beside sync. Everything here runs on the
//! network threads, so nothing may take the node's lock.
use lalia_proto::link::Failure;
use lalia_proto::note::Kind;
use tokio::io::AsyncReadExt;
use tokio::task::JoinSet;

use super::files::Files;
use super::*;
use crate::link_io::Socket;

/// Hand each stream of the peer to the owner of its kind until the Link
/// ends. A stream of notes lasts as long as the Link, so its end is the end
/// of both. An older app opens none and stays linked.
pub(super) async fn run(files: Arc<Files>, peer: DeviceId, socket: Arc<dyn Socket>) -> Failure {
    let Ok(send) = socket.open_one_way(Kind::Files).await else {
        return Failure::Transport;
    };
    let mut send = Some(send);
    let mut arriving = JoinSet::new();
    let mut notes = JoinSet::new();
    loop {
        tokio::select! {
            stream = socket.accept_one_way() => {
                let Ok(mut recv) = stream else {
                    return Failure::Transport;
                };
                // A slow first byte must not hold back other streams.
                arriving.spawn(async move { (recv.read_u8().await.ok(), recv) });
            }
            Some(Ok((code, recv))) = arriving.join_next() => {
                match code.and_then(Kind::from_code) {
                    Some(Kind::Files) => {
                        let Some(send) = send.take() else {
                            return Failure::Protocol;
                        };
                        let files = files.clone();
                        notes.spawn(async move { files.notes(peer, send, recv).await });
                    }
                    // Voice is not there yet, and later kinds are unknown.
                    Some(Kind::Live) | None => drop(recv),
                }
            }
            Some(end) = notes.join_next() => return end.unwrap_or(Failure::Transport),
        }
    }
}
