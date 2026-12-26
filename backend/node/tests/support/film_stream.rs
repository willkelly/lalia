//! The player's end of the real film service, ready for async byte reads.
use lalia_node::film::{FilmSource, serve};

#[cfg(windows)]
pub use tokio::io::DuplexStream as Stream;
#[cfg(unix)]
pub use tokio::net::UnixStream as Stream;

pub fn open(film: impl FilmSource) -> Stream {
    let (player, _) = serve(film).unwrap();
    #[cfg(unix)]
    let player = Stream::from_std(player).unwrap();
    player
}
