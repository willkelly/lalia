//! Transport shared by the app and the standalone call forwarder. There
//! are no codecs here. Only the two apps have keys for the contents.
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::BytesMut;
use iroh::endpoint::{Connection, SendStream};
use lalia_proto::live::forward::{Media, control_length};
use lalia_screen::{Group, IoFuture, Lane, MAX_PICTURE};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

pub async fn control(recv: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut prefix = [0; 4];
    recv.read_exact(&mut prefix).await?;
    let len = control_length(prefix).map_err(io::Error::other)?;
    let mut raw = vec![0; len];
    recv.read_exact(&mut raw).await?;
    Ok(raw)
}

pub async fn header(recv: &mut (impl AsyncRead + Unpin)) -> io::Result<Media> {
    let mut raw = [0; Media::LEN];
    recv.read_exact(&mut raw).await?;
    let (header, _) = Media::split(&raw).ok_or(io::ErrorKind::InvalidData)?;
    if header.group == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(header)
}

/// One opaque picture, including its four-byte length for copying.
pub async fn picture(recv: &mut (impl AsyncRead + Unpin)) -> io::Result<BytesMut> {
    let mut prefix = [0; 4];
    recv.read_exact(&mut prefix).await?;
    let len =
        usize::try_from(u32::from_be_bytes(prefix)).map_err(|_| io::ErrorKind::InvalidData)?;
    // The direct framing inside the seal adds length and capture time.
    if !(Media::OVERHEAD + 13..=Media::OVERHEAD + 12 + MAX_PICTURE).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut packet = BytesMut::zeroed(4 + len);
    packet[..4].copy_from_slice(&prefix);
    recv.read_exact(&mut packet[4..]).await?;
    Ok(packet)
}

/// A separate QUIC stream per group; abandoning it must reset even the
/// bytes QUIC has accepted but the other end has not received.
pub struct Channel(pub Connection);

impl Lane for Channel {
    fn open(&self) -> IoFuture<'_, Box<dyn Group>> {
        Box::pin(async {
            let stream = self.0.open_uni().await.map_err(io::Error::other)?;
            let group: Box<dyn Group> = Box::new(Sending {
                stream,
                arrived: false,
            });
            Ok(group)
        })
    }
}

struct Sending {
    stream: SendStream,
    arrived: bool,
}

impl Drop for Sending {
    fn drop(&mut self) {
        if !self.arrived {
            self.stream.reset(0u32.into()).ok();
        }
    }
}

impl Group for Sending {
    fn arrived(mut self: Pin<&mut Self>) -> IoFuture<'_, ()> {
        Box::pin(async move {
            self.stream.stopped().await.map_err(io::Error::other)?;
            self.arrived = true;
            Ok(())
        })
    }
}
impl AsyncWrite for Sending {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.stream), cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
