//! Gives a film to the player in the app, which asks for one piece after
//! another. The player gets a socket and never a path or an address.
use std::future::Future;
use std::io;
use std::os::unix::net::UnixStream as Socket;

use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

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

    fn loaded(&self) -> watch::Receiver<Loaded>;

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
pub fn serve(source: impl FilmSource) -> io::Result<(Socket, JoinHandle<()>)> {
    let (near, far) = UnixStream::pair()?;
    let answers = tokio::spawn(async move {
        if let Err(e) = answer(near, source).await {
            tracing::warn!("a film can no longer be read: {e}");
        }
    });
    Ok((far.into_std()?, answers))
}

/// What the player has asked and nobody has looked at yet.
#[derive(Default)]
struct Questions(Vec<u8>);

/// It wants the answer that it waits for no more, because it goes elsewhere.
const GIVE_UP: (u64, u32) = (0, 0);

impl Questions {
    /// The next one, which stays. None if the player has closed. Nothing is
    /// lost if this is dropped.
    async fn next(&mut self, player: &mut UnixStream) -> io::Result<Option<(u64, u32)>> {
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
    async fn more(&mut self, player: &mut UnixStream) -> io::Result<bool> {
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
    async fn given_up(&mut self, player: &mut UnixStream) -> io::Result<bool> {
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

async fn answer(mut player: UnixStream, mut source: impl FilmSource) -> io::Result<()> {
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
    use std::io::Write;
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
            std::os::unix::fs::FileExt::read_exact_at(&self.file, &mut piece, offset)?;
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
            let (gone_tx, gone) = oneshot::channel();
            runtime.block_on(async {
                let source = DiskFilm::open(file.path()).unwrap();
                let (far, _) = serve(Failing(
                    source,
                    waits.iter().rev().copied().collect(),
                    good,
                    Some(gone_tx),
                ))
                .unwrap();
                let (mut read, mut write) = UnixStream::from_std(far).unwrap().into_split();
                let (all, ()) = tokio::join!(
                    async {
                        let mut all = Vec::new();
                        // Reset instead of ended, if questions were left over.
                        read.read_to_end(&mut all).await.ok();
                        all
                    },
                    async {
                        for (offset, len) in &questions {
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
            });
        })
        .settings(Settings::new().test_cases(200))
        .run();
    }
}
