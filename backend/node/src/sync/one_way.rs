//! The one-way streams of one Link, beside sync. Everything here runs on the
//! network threads, so nothing may take the node's lock.
use std::sync::Arc;

use lalia_proto::link::Failure;
use lalia_proto::note::Kind;
use tokio::io::AsyncReadExt;
use tokio::task::JoinSet;

use crate::link_io::Socket;

/// Hand each stream of the peer to the owner of its kind until the Link
/// ends. An older app opens none and stays linked.
pub(super) async fn run(socket: Arc<dyn Socket>) -> Failure {
    let mut arriving = JoinSet::new();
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
                    // Neither has an owner yet, and later kinds are unknown.
                    // The peer is told to stop, and the Link stays.
                    Some(Kind::Live | Kind::Files) | None => drop(recv),
                }
            }
        }
    }
}
