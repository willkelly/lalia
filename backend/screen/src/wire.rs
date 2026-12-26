//! One group of pictures on a one-way stream. It stands behind the byte for
//! the kind of the stream: a header, then pictures until the stream ends. The
//! first one is a keyframe. Every number is big endian.
use std::io;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::Picture;

/// A keyframe at our settings has less than a quarter of it. A reader holds
/// no more than this for a picture that a peer announces.
pub const MAX_PICTURE: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Of the join that the sender told.
    pub number: u64,
    /// Of the offer that the reader watches.
    pub stream: u64,
    /// Grows with every group of a stream.
    pub group: u64,
}

impl Header {
    pub fn encode(self) -> Bytes {
        let mut raw = BytesMut::with_capacity(24);
        raw.put_u64(self.number);
        raw.put_u64(self.stream);
        raw.put_u64(self.group);
        raw.freeze()
    }

    pub async fn read(recv: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        Ok(Self {
            number: recv.read_u64().await?,
            stream: recv.read_u64().await?,
            group: recv.read_u64().await?,
        })
    }
}

/// None: it cannot be sent.
pub(crate) fn encode(picture: &Picture) -> Option<Bytes> {
    let len = picture.data.len();
    if len == 0 || len > MAX_PICTURE {
        return None;
    }
    let mut raw = BytesMut::with_capacity(12 + len);
    raw.put_u32(u32::try_from(len).ok()?);
    raw.put_u64(u64::try_from(picture.at.as_micros()).ok()?);
    raw.put_slice(&picture.data);
    Some(raw.freeze())
}

pub(crate) async fn read(
    recv: &mut (impl AsyncRead + Unpin),
    starts_group: bool,
) -> io::Result<Picture> {
    let len = usize::try_from(recv.read_u32().await?).unwrap_or(usize::MAX);
    if len == 0 || len > MAX_PICTURE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let at = Duration::from_micros(recv.read_u64().await?);
    let mut data = vec![0; len];
    recv.read_exact(&mut data).await?;
    Ok(Picture {
        at,
        starts_group,
        data: data.into(),
    })
}
