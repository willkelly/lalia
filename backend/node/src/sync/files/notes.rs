//! One stream of notes in each direction, as long as the Link lives.
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use lalia_proto::files::{LinkId, Note};
use lalia_proto::note;

use super::*;
use lalia_proto::link::Failure;

/// The Link takes part while this lives.
struct Linked<'a>(&'a Files, LinkId);

impl Drop for Linked<'_> {
    fn drop(&mut self) {
        let Self(files, link) = self;
        let mut exchange = files.exchange();
        exchange.link_down(*link);
        let gone = !exchange.is_linked(link.peer);
        drop(exchange);
        if gone {
            files.close_connections(link.peer);
        }
        files.exchange_changed();
    }
}

impl Files {
    /// Carry the notes of this Link until it ends. A stream that ends or
    /// cannot be read ends the Link too: it starts again with new questions.
    pub(in crate::sync) async fn notes(
        &self,
        peer: DeviceId,
        mut send: impl AsyncWrite + Unpin,
        mut recv: impl AsyncRead + Unpin,
    ) -> Failure {
        let link = self.exchange().link_up(peer);
        let _linked = Linked(self, link);
        self.exchange_changed();
        let writer = async {
            let mut wake = self.wake.subscribe();
            loop {
                wake.borrow_and_update();
                while let Some(note) = {
                    let mut exchange = self.exchange();
                    exchange.outgoing(link)
                } {
                    let Ok(raw) = note::frame(note.encode()) else {
                        return Failure::Transport;
                    };
                    if send.write_all(&raw).await.is_err() {
                        return Failure::Transport;
                    }
                }
                if wake.changed().await.is_err() {
                    return Failure::Inactive;
                }
            }
        };
        let reader = async {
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
                match Note::decode(&body) {
                    Ok(Some(note)) => {
                        if !self.exchange().note(link, note) {
                            return Failure::Protocol;
                        }
                        self.exchange_changed();
                    }
                    Ok(None) => {}
                    Err(_) => return Failure::Protocol,
                }
            }
        };
        tokio::select! {
            end = writer => end,
            end = reader => end,
        }
    }
}
