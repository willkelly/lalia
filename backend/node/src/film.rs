//! Gives a film to the player in the app, which asks for one piece after
//! another. The player gets a socket and never a path or an address.
use std::future::Future;
use std::io;
use std::os::unix::net::UnixStream as Socket;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

/// The most that the player asks for at once.
pub const MAX_READ: u32 = 1024 * 1024;

/// A film whose size is known.
pub trait FilmSource: Send + 'static {
    fn size(&self) -> u64;

    /// Exactly these bytes. They lie inside the film, and `len` is 1 to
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

async fn answer(mut player: UnixStream, mut source: impl FilmSource) -> io::Result<()> {
    loop {
        let mut question = [0; 12];
        match player.read_exact(&mut question).await {
            // Closed, also if it asked for something that it no longer wants.
            Err(e) if is_closed(&e) => return Ok(()),
            read => read?,
        };
        let (offset, len) = question.split_at(8);
        let offset = u64::from_le_bytes(offset.try_into().map_err(io::Error::other)?);
        let len = u32::from_le_bytes(len.try_into().map_err(io::Error::other)?);
        let end = offset.checked_add(len.into());
        if len == 0 || len > MAX_READ || end.is_none_or(|end| end > source.size()) {
            return Err(io::Error::other("the player asked for what is not there"));
        }
        let piece = source.read(offset, len).await?;
        match player.write_all(piece.as_ref()).await {
            Err(e) if is_closed(&e) => return Ok(()),
            written => written?,
        }
    }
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

        async fn read(&mut self, offset: u64, len: u32) -> io::Result<impl AsRef<[u8]> + Send> {
            let mut piece = vec![0; len as usize];
            std::os::unix::fs::FileExt::read_exact_at(&self.file, &mut piece, offset)?;
            Ok(piece)
        }
    }

    /// A film that fails from its `left`th read on, and says when it goes.
    struct Failing(DiskFilm, u32, Option<oneshot::Sender<()>>);

    impl FilmSource for Failing {
        fn size(&self) -> u64 {
            self.0.size()
        }

        async fn read(&mut self, offset: u64, len: u32) -> io::Result<impl AsRef<[u8]> + Send> {
            self.1 = self.1.checked_sub(1).ok_or(io::ErrorKind::NotFound)?;
            self.0.read(offset, len).await
        }
    }

    impl Drop for Failing {
        fn drop(&mut self) {
            if let Some(gone) = self.2.take() {
                gone.send(()).ok();
            }
        }
    }

    /// Any reads, in any order and also several before the first answer, get
    /// exactly their bytes. The first impossible or failed one ends all.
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
            let answered = questions.iter().take_while(|q| possible(q)).count();
            let answered = answered.min(good as usize);
            let (gone_tx, gone) = oneshot::channel();
            runtime.block_on(async {
                let source = DiskFilm::open(file.path()).unwrap();
                let (far, _) = serve(Failing(source, good, Some(gone_tx))).unwrap();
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
                let expected: Vec<u8> = questions[..answered]
                    .iter()
                    .flat_map(|&(offset, len)| &bytes[offset as usize..][..len as usize])
                    .copied()
                    .collect();
                assert_eq!(all.len(), expected.len());
                assert!(all == expected, "other bytes than those asked for");
                gone.await.expect("the source is let go");
            });
        })
        .settings(Settings::new().test_cases(200))
        .run();
    }
}
