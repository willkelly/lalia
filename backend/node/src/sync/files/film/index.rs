//! A second reader with no watch on the file, loading aim or waiting turn.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use lalia_core::FileKey;
use lalia_proto::ids::BlobHash;
use tokio::sync::watch;

use super::{FilmSource, Node, Own, Playing, may_read};
use crate::film::MAX_READ;
use crate::film::matroska::{self, Available, Line, Lookup, Track};

enum Source {
    Posted(Weak<Node>, FileKey, BlobHash),
    Own(Weak<Own>),
}

/// Reads the index of one open film, only where the bytes are already here.
pub struct FilmIndex {
    open: watch::Receiver<()>,
    source: Source,
    size: u64,
    too_large: AtomicBool,
}

impl FilmIndex {
    pub(super) fn new(film: &Playing) -> Self {
        let (source, open) = match film {
            Playing::Own(own, open) => (Source::Own(Arc::downgrade(own)), open),
            Playing::Posted(post) => (
                Source::Posted(post.node.clone(), post.film.key.clone(), post.hash),
                &post.open,
            ),
        };
        Self {
            open: open.subscribe(),
            source,
            size: film.size(),
            too_large: AtomicBool::new(false),
        }
    }

    async fn while_open<T>(&self, read: impl Future<Output = Option<T>>) -> Option<T> {
        let mut open = self.open.clone();
        tokio::select! {
            biased;
            _ = open.changed() => None,
            answer = read => {
                open.has_changed().ok()?;
                answer
            }
        }
    }

    /// The marks and format to match to a Matroska stream ID.
    pub async fn tracks(&self) -> Option<Vec<Track>> {
        self.while_open(matroska::head(self))
            .await
            .map(|head| head.tracks)
    }

    /// Active text or picture replay at a jump, then packets through the
    /// displayed picture when the subtitles are delayed.
    pub async fn lines_before(
        &self,
        track: u64,
        place_ns: u64,
        through_ns: u64,
    ) -> Option<Vec<Line>> {
        if self.too_large.load(Ordering::Relaxed) {
            return None;
        }
        let read = async {
            let head = matroska::head(self).await?;
            head.lines_before(self, track, place_ns, through_ns).await
        };
        match self.while_open(read).await? {
            Lookup::TooLarge => {
                if !self.too_large.swap(true, Ordering::Relaxed) {
                    tracing::warn!("the subtitle index is too large or extends beyond the film");
                }
                None
            }
            Lookup::Lines(lines) => Some(lines),
        }
    }
}

impl Available for FilmIndex {
    fn size(&self) -> u64 {
        self.size
    }

    async fn read_at(&self, offset: u64, len: u32) -> Option<bytes::Bytes> {
        self.open.has_changed().ok()?;
        let end = offset.checked_add(u64::from(len))?;
        if len == 0 || len > MAX_READ || end > self.size {
            return None;
        }
        let bytes = match &self.source {
            Source::Own(own) => own.upgrade()?.piece(offset, len).await.ok()?,
            Source::Posted(node, key, hash) => {
                let node = node.upgrade()?;
                let range = offset..end;
                if !may_read(&node, key, *hash, self.size).await.ok()? {
                    return None;
                }
                let files = &node.files;
                if !files.lies_there(*hash) && !files.has_part(*hash, &range).await.ok()? {
                    return None;
                }
                files.bytes(*hash, self.size, range).await.ok()??
            }
        };
        (bytes.len() == len as usize).then_some(bytes)
    }
}
