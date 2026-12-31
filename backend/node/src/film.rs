//! Gives a film to the player in the app, which asks for one piece after
//! another. The player gets a stream and never a path or an address.
use std::future::Future;
use std::io;
#[cfg(unix)]
use std::os::unix::net::UnixStream as Socket;

use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
use lalia_proto::ids::BlobHash;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub mod matroska;
pub mod subtitles;
pub use crate::sync::files::FilmIndex;

/// The most that the player asks for at once.
pub const MAX_READ: u32 = 1024 * 1024;

/// What of a film is here, and where its player reads.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub(crate) here: ChunkRanges,
    /// The last read ended here, or waits for what comes next.
    pub(crate) at: u64,
    pub waits: bool,
}

impl Loaded {
    pub fn all() -> Self {
        Self {
            here: ChunkRanges::all(),
            at: 0,
            waits: false,
        }
    }

    /// From where to where the player can read on without waiting.
    pub fn ahead(&self, size: u64) -> std::ops::Range<u64> {
        let missing = ChunkRanges::bytes(self.at..size) - &self.here;
        let to = missing.boundaries().first();
        self.at..to.map_or(size, |to| to.to_bytes().clamp(self.at, size))
    }
}

/// A film whose size is known.
pub trait FilmSource: Send + 'static {
    fn size(&self) -> u64;

    /// The bytes that opened at this part of the message. An own file
    /// played by path has no hash yet.
    fn content(&self) -> Option<(BlobHash, u64)> {
        None
    }

    fn loaded(&self) -> watch::Receiver<Loaded>;

    /// Report each wait for missing bytes and whether they arrived.
    fn on_wait(&mut self, _report: fn(std::time::Duration, bool)) {}

    /// For subtitle lookups while this player is open.
    fn index(&self) -> Option<FilmIndex> {
        None
    }

    /// Exactly these bytes, once they are here. It can be dropped while it waits. They lie inside the film, and `len` is 1 to
    /// [`MAX_READ`]. After an error the player can read nothing more.
    fn read(
        &mut self,
        offset: u64,
        len: u32,
    ) -> impl Future<Output = io::Result<impl AsRef<[u8]> + Send>> + Send;
}

/// The player's end, and the task that answers it. The task ends, and drops
/// `source`, once that end is closed, or after an error. Call this inside the
/// runtime.
#[cfg(unix)]
pub fn serve(source: impl FilmSource) -> io::Result<(Socket, JoinHandle<()>)> {
    let (near, far) = UnixStream::pair()?;
    Ok((far.into_std()?, launch(near, source)))
}

/// The same questions and answers in memory, with no listening socket.
#[cfg(windows)]
pub fn serve(source: impl FilmSource) -> io::Result<(tokio::io::DuplexStream, JoinHandle<()>)> {
    Ok(in_memory(source))
}

/// In-memory endpoint for the macOS player. Other Unix clients keep `serve`.
#[cfg(target_os = "macos")]
pub fn serve_in_memory(source: impl FilmSource) -> (tokio::io::DuplexStream, JoinHandle<()>) {
    in_memory(source)
}

#[cfg(any(windows, target_os = "macos", test))]
fn in_memory(source: impl FilmSource) -> (tokio::io::DuplexStream, JoinHandle<()>) {
    // One buffer in each direction. A large answer can wait for the
    // player to drain it without holding up a 12-byte cancellation.
    let (near, far) = tokio::io::duplex(64 * 1024);
    (far, launch(near, source))
}

fn launch(
    near: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    source: impl FilmSource,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(e) = answer(near, source).await {
            tracing::warn!("a film can no longer be read: {e}");
        }
    })
}

/// What the player has asked and nobody has looked at yet.
#[derive(Default)]
struct Questions(Vec<u8>);

/// It wants the answer that it waits for no more, because it goes elsewhere.
const GIVE_UP: (u64, u32) = (0, 0);

impl Questions {
    /// The next one, which stays. None if the player has closed. Nothing is
    /// lost if this is dropped.
    async fn next(
        &mut self,
        player: &mut (impl AsyncRead + Unpin),
    ) -> io::Result<Option<(u64, u32)>> {
        loop {
            if let Some((offset, rest)) = self.0.split_first_chunk()
                && let Some(len) = rest.first_chunk()
            {
                return Ok(Some((
                    u64::from_le_bytes(*offset),
                    u32::from_le_bytes(*len),
                )));
            }
            if !self.more(player).await? {
                return Ok(None);
            }
        }
    }

    /// False if the player has closed.
    async fn more(&mut self, player: &mut (impl AsyncRead + Unpin)) -> io::Result<bool> {
        match player.read_buf(&mut self.0).await {
            Err(e) if is_closed(&e) => Ok(false),
            read => Ok(read? > 0),
        }
    }

    fn taken(&mut self) {
        self.0.drain(..12);
    }

    /// Ends when nobody waits for the answer any more. True: the player has
    /// closed. Whatever else it asks has to wait for that answer.
    async fn given_up(&mut self, player: &mut (impl AsyncRead + Unpin)) -> io::Result<bool> {
        match self.next(player).await? {
            None => Ok(true),
            Some(GIVE_UP) => {
                self.taken();
                Ok(false)
            }
            Some(_) => {
                while self.more(player).await? {}
                Ok(true)
            }
        }
    }
}

async fn answer(
    mut player: impl AsyncRead + AsyncWrite + Unpin,
    mut source: impl FilmSource,
) -> io::Result<()> {
    let mut asked = Questions::default();
    while let Some(question) = asked.next(&mut player).await? {
        asked.taken();
        // The answer was on its way already.
        if question == GIVE_UP {
            continue;
        }
        let (offset, len) = question;
        let end = offset.checked_add(len.into());
        if len == 0 || len > MAX_READ || end.is_none_or(|end| end > source.size()) {
            return Err(io::Error::other("the player asked for what is not there"));
        }
        let written = tokio::select! {
            biased;
            piece = source.read(offset, len) => player.write_all(piece?.as_ref()).await,
            closed = asked.given_up(&mut player) => match closed? {
                true => return Ok(()),
                false => player.write_all(&vec![0; len as usize]).await,
            },
        };
        match written {
            Err(e) if is_closed(&e) => return Ok(()),
            written => written?,
        }
    }
    Ok(())
}

fn is_closed(e: &io::Error) -> bool {
    use io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
    [BrokenPipe, ConnectionReset, UnexpectedEof].contains(&e.kind())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{Hegel, Settings, TestCase, generators as gs};
    use std::io::{Read, Seek, Write};
    use tokio::sync::oneshot;

    /// A file of this computer. The app plays only what was posted.
    struct DiskFilm {
        file: std::fs::File,
        size: u64,
    }

    impl DiskFilm {
        fn open(path: &std::path::Path) -> io::Result<Self> {
            let file = std::fs::File::open(path)?;
            let size = file.metadata()?.len();
            Ok(Self { file, size })
        }
    }

    impl FilmSource for DiskFilm {
        fn size(&self) -> u64 {
            self.size
        }

        fn loaded(&self) -> watch::Receiver<Loaded> {
            watch::channel(Loaded::all()).1
        }

        async fn read(&mut self, offset: u64, len: u32) -> io::Result<impl AsRef<[u8]> + Send> {
            let mut piece = vec![0; len as usize];
            self.file.seek(io::SeekFrom::Start(offset))?;
            self.file.read_exact(&mut piece)?;
            Ok(piece)
        }
    }

    /// Some reads of this film wait for ever, it fails from its `left`th other
    /// one on, and it says when it goes.
    struct Failing(DiskFilm, Vec<bool>, u32, Option<oneshot::Sender<()>>);

    impl FilmSource for Failing {
        fn size(&self) -> u64 {
            self.0.size()
        }

        fn loaded(&self) -> watch::Receiver<Loaded> {
            self.0.loaded()
        }

        async fn read(&mut self, offset: u64, len: u32) -> io::Result<impl AsRef<[u8]> + Send> {
            if self.1.pop() == Some(true) {
                std::future::pending().await
            }
            self.2 = self.2.checked_sub(1).ok_or(io::ErrorKind::NotFound)?;
            self.0.read(offset, len).await
        }
    }

    impl Drop for Failing {
        fn drop(&mut self) {
            if let Some(gone) = self.3.take() {
                gone.send(()).ok();
            }
        }
    }

    async fn history(
        player: impl AsyncRead + AsyncWrite + Unpin,
        questions: &[(u64, u32)],
        expected: &[u8],
        gone: oneshot::Receiver<()>,
    ) {
        let (mut read, mut write) = tokio::io::split(player);
        let (all, ()) = tokio::join!(
            async {
                let mut all = Vec::new();
                // Reset instead of ended, if questions were left over.
                read.read_to_end(&mut all).await.ok();
                all
            },
            async {
                for (offset, len) in questions {
                    let mut question = offset.to_le_bytes().to_vec();
                    question.extend(len.to_le_bytes());
                    if write.write_all(&question).await.is_err() {
                        break;
                    }
                }
                write.shutdown().await.ok();
            }
        );
        assert_eq!(all.len(), expected.len());
        assert!(all == expected, "other bytes than those asked for");
        gone.await.expect("the source is let go");
    }

    // The header can arrive in pieces. Cancel two pending reads, then
    // cancel a ready one too late. Every answer must be drained exactly.
    async fn replace(mut player: impl AsyncRead + AsyncWrite + Unpin, task: JoinHandle<()>) {
        for offset in [1, 2, 3_u64] {
            player.write_u64_le(offset).await.unwrap();
            player.write_u32_le(MAX_READ).await.unwrap();
            player.write_all(&[0; 12]).await.unwrap();
            let mut answer = vec![0; MAX_READ as usize];
            player.read_exact(&mut answer).await.unwrap();
            let expected = if offset == 3 { 42 } else { 0 };
            assert!(answer.iter().all(|&b| b == expected), "read at {offset}");
        }
        // Leave the server writing an answer larger than the memory stream.
        player.write_u64_le(0).await.unwrap();
        player.write_u32_le(MAX_READ).await.unwrap();
        assert_eq!(player.read_u8().await.unwrap(), 42);
        drop(player);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_replacement_uses_the_same_stream_until_close() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&vec![42; MAX_READ as usize + 3]).unwrap();
        let source = || {
            Failing(
                DiskFilm::open(file.path()).unwrap(),
                vec![true, true],
                2,
                None,
            )
        };
        #[cfg(unix)]
        {
            let (socket, task) = serve(source()).unwrap();
            replace(UnixStream::from_std(socket).unwrap(), task).await;
        }
        let (player, task) = in_memory(source());
        replace(player, task).await;
    }

    /// Any reads, in any order and also several before the first answer, get
    /// exactly their bytes. The first impossible or failed one ends all. One
    /// that waits gets as many zeros once it is given up, and the next ones are
    /// answered. Nobody gives it up: it ends with the player.
    #[test]
    fn a_player_reads_what_it_asks_for_or_nothing() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let film = |tc: &TestCase| -> Vec<u8> {
            let size = tc.draw(gs::integers::<usize>().min_value(1).max_value(3 << 20));
            (0..size).map(|i| (i * 31 + i / 251) as u8).collect()
        };
        Hegel::new(|tc| {
            let bytes = film(&tc);
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(&bytes).unwrap();
            let size = bytes.len() as u64;
            let good = tc.draw(gs::integers::<u32>().max_value(12));
            let asked = tc.draw(gs::integers::<usize>().max_value(8));
            let questions: Vec<(u64, u32)> = (0..asked)
                .map(|_| {
                    if tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
                        return GIVE_UP;
                    }
                    if tc.draw(gs::integers::<u8>().max_value(9)) == 0 {
                        let far = tc.draw(gs::integers::<u64>());
                        return (far, tc.draw(gs::integers::<u32>()));
                    }
                    let offset = tc.draw(gs::integers::<u64>().max_value(size - 1));
                    let most = (size - offset).min(MAX_READ.into()) as u32;
                    let len = gs::integers::<u32>().min_value(1).max_value(most);
                    (offset, tc.draw(len))
                })
                .collect();
            let possible = |&(offset, len): &(u64, u32)| {
                (1..=MAX_READ).contains(&len)
                    && offset
                        .checked_add(len.into())
                        .is_some_and(|end| end <= size)
            };
            let waits: Vec<bool> = (0..asked).map(|_| tc.draw(gs::booleans())).collect();
            let mut expected: Vec<u8> = Vec::new();
            let (mut left, mut wait) = (good, waits.iter());
            for (i, &(offset, len)) in questions.iter().enumerate() {
                if (offset, len) == GIVE_UP {
                    continue;
                }
                if !possible(&(offset, len)) {
                    break;
                }
                let end = expected.len() + len as usize;
                if *wait.next().unwrap() {
                    // Only the very next word of the player can end the wait.
                    if questions.get(i + 1) != Some(&GIVE_UP) {
                        break;
                    }
                    expected.resize(end, 0);
                    continue;
                }
                let Some(others) = left.checked_sub(1) else {
                    break;
                };
                left = others;
                expected.extend_from_slice(&bytes[offset as usize..][..len as usize]);
            }
            let source = || {
                let (gone_tx, gone) = oneshot::channel();
                let film = Failing(
                    DiskFilm::open(file.path()).unwrap(),
                    waits.iter().rev().copied().collect(),
                    good,
                    Some(gone_tx),
                );
                (film, gone)
            };
            runtime.block_on(async {
                #[cfg(unix)]
                {
                    let (film, gone) = source();
                    let (socket, _) = serve(film).unwrap();
                    let player = UnixStream::from_std(socket).unwrap();
                    history(player, &questions, &expected, gone).await;
                }
                let (film, gone) = source();
                let (player, _) = in_memory(film);
                history(player, &questions, &expected, gone).await;
            });
        })
        .settings(Settings::new().test_cases(200))
        .run();
    }
}
