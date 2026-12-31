use super::*;
use crate::film::{Films, wait_line};
use lalia_node::film::{FilmSource, Loaded, MAX_READ};
use lalia_node::{AudienceId, FeatureLabel, FileKey};
use std::sync::mpsc;
use tokio::io::{AsyncWriteExt, duplex};
use tokio::runtime::Runtime;
use tokio::sync::watch;

struct Source(watch::Sender<Loaded>);

impl FilmSource for Source {
    fn size(&self) -> u64 {
        1 << 40
    }

    fn loaded(&self) -> watch::Receiver<Loaded> {
        self.0.subscribe()
    }

    async fn read(&mut self, offset: u64, len: u32) -> std::io::Result<impl AsRef<[u8]> + Send> {
        if offset < 3 {
            std::future::pending().await
        }
        Ok(vec![offset.to_le_bytes()[4]; len as usize])
    }
}

#[test]
fn replacement_seeks_drain_whole_answers_and_keep_the_film() {
    assert_eq!(wait_line(99, true), None);
    let line = |ms, ended| wait_line(ms, ended).unwrap();
    assert_eq!(line(100, true), "film: waited_ms=100 ended=1");
    assert_eq!(line(427, false), "film: waited_ms=427 ended=0");
    let run = Runtime::new().unwrap();
    let _inside = run.enter();
    let films = Films::default();
    let key = FileKey {
        chat: AudienceId::from_bytes([1; 32]),
        feature: FeatureLabel::Chat,
        item: vec![1],
        part: 0,
    };
    let source = || Source(watch::channel(Loaded::all()).0);
    // A close can win even when the last read needed to open the film
    // has already answered, before the endpoint is published.
    let cancelled = films.prepare(|_| key.clone()).unwrap();
    let (asked, pending) = films.claim(cancelled).unwrap();
    assert!(films.claim(cancelled).is_err());
    films.release(cancelled);
    assert!(!pending.ready(asked, source()).unwrap());
    assert!(films.take(cancelled).is_none());
    assert!(films.loaded(cancelled).is_none());
    let id = films.prepare(|_| key.clone()).unwrap();
    let (asked, pending) = films.claim(id).unwrap();
    assert!(pending.ready(asked, source()).unwrap());
    let (loaded, size) = films.loaded(id).unwrap();
    assert_eq!(loaded.borrow().ahead(size), 0..(1 << 40));
    let read = films.read(id).unwrap();
    assert_eq!(read.key, key);
    assert!(films.read(id).is_none());
    let endpoint = films.take(id).unwrap();
    assert!(films.take(id).is_none());
    // On Unix, connect the same callbacks to the real socket server.
    #[cfg(all(unix, not(all(target_os = "macos", feature = "mac-films"))))]
    let endpoint = {
        let mut socket = tokio::net::UnixStream::from_std(endpoint).unwrap();
        let (client, mut peer) = duplex(64 * 1024);
        let relay = run.spawn(async move {
            tokio::io::copy_bidirectional(&mut peer, &mut socket)
                .await
                .unwrap();
        });
        Endpoint::new(client, relay.abort_handle())
    };
    let raw = RawFilmStream::new(Some(endpoint));
    assert!(!raw.state.is_null());
    assert!(RawFilmStream::new(None).state.is_null());
    let mut bytes = vec![0; MAX_READ as usize];
    // SAFETY: the player owns state up to release and each output fits.
    unsafe {
        let replacement = 7_u64 << 32;
        for (offset, expected) in [(1, 0), (2, 0), (42 << 32, 42), (replacement, 7)] {
            assert!((raw.request)(raw.state, offset, MAX_READ));
            if offset != replacement {
                // Two cancellations and a third one too late.
                assert!((raw.request)(raw.state, 0, 0));
            }
            assert!((raw.receive_exact)(raw.state, bytes.as_mut_ptr(), MAX_READ));
            assert!(bytes.iter().all(|&byte| byte == expected));
        }
        assert!((raw.request)(raw.state, u64::MAX, 1));
        assert!(!(raw.receive_exact)(raw.state, bytes.as_mut_ptr(), 1));
        assert!(!(raw.request)(raw.state, 3, 1));
        (raw.release)(raw.state);
    }
    run.block_on(read.task).unwrap();
    assert!(loaded.has_changed().is_err());
    films.forget(id);
    assert!(films.loaded(id).is_none());
}

#[test]
fn a_flush_or_close_can_reach_a_blocked_receiver_before_release() {
    let run = Runtime::new().unwrap();
    let _inside = run.enter();
    for close in [false, true] {
        let (client, mut peer) = duplex(12);
        let (sent, receiving) = mpsc::channel();
        let answer = run.spawn(async move {
            assert_eq!(peer.read_u64_le().await.unwrap(), 123);
            assert_eq!(peer.read_u32_le().await.unwrap(), 16);
            // These cannot all fit until the receiver is inside read_exact.
            peer.write_all(&[0; 13]).await.unwrap();
            sent.send(()).unwrap();
            assert_eq!(peer.read_u64_le().await.unwrap(), 0);
            assert_eq!(peer.read_u32_le().await.unwrap(), 0);
            peer.write_all(&[0; 3]).await.unwrap();
        });
        let endpoint = Endpoint::new(client, answer.abort_handle());
        let raw = RawFilmStream::new(Some(endpoint));
        // SAFETY: the scoped thread finishes before the player releases state.
        unsafe {
            assert!((raw.request)(raw.state, 123, 16));
            let endpoint = &*raw.state.cast::<Endpoint>();
            std::thread::scope(|scope| {
                let read = scope.spawn(|| endpoint.receive_exact(&mut [1; 16]));
                receiving.recv().unwrap();
                if close {
                    (raw.interrupt)(raw.state);
                } else {
                    assert!((raw.request)(raw.state, 0, 0));
                }
                assert_eq!(read.join().unwrap(), !close);
            });
            let ended = run.block_on(answer);
            if close {
                assert!(ended.unwrap_err().is_cancelled());
            } else {
                ended.unwrap();
            }
            (raw.release)(raw.state);
        }
    }
}

#[test]
fn failed_submissions_end_service_even_under_backpressure() {
    let run = Runtime::new().unwrap();
    let _inside = run.enter();
    for capacity in [11, 12] {
        let (client, mut peer) = duplex(capacity);
        // No room for the full command, or no room even for its first byte.
        run.block_on(peer.write_all(&[42; 11])).unwrap();
        let answer = run.spawn(async move { peer.write_all(&[42; 16]).await.unwrap() });
        let endpoint = Endpoint::new(client, answer.abort_handle());
        assert_eq!(endpoint.request(1, 1), capacity == 12);
        assert!(!endpoint.request(0, 0));
        assert!(run.block_on(answer).unwrap_err().is_cancelled());
        assert!(!endpoint.receive_exact(&mut [0]));
    }
}

#[test]
fn dropping_an_untaken_endpoint_aborts_a_waiting_answer() {
    let run = Runtime::new().unwrap();
    let _inside = run.enter();
    let (client, _peer) = duplex(12);
    let answer = run.spawn(std::future::pending::<()>());
    drop(Endpoint::new(client, answer.abort_handle()));
    assert!(run.block_on(answer).unwrap_err().is_cancelled());
}
