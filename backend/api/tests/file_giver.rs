//! What a device does when the one that gives a file fails, and when its own
//! file store does (`doc/design/files.md` 3 to 5). The giver here is a bare
//! endpoint with the key of a member that has just closed Lalia, so it can
//! stop whenever it likes.
use iroh::endpoint::{Connection, ConnectionError, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, SecretKey, TransportAddr};
use iroh_blobs::provider::events::{
    ConnectMode, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode, ThrottleMode,
};
use iroh_blobs::store::mem::MemStore;
use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_node::link_io::ALPN;
use lalia_node::{Bytes, StoreFault};
use lalia_proto::files::{FileId, Note};
use lalia_proto::ids::BlobHash;
use lalia_proto::link::Frame;
use lalia_proto::note::{self, Kind};
use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::runtime::Runtime;

/// Only a broken build takes this long.
const LIMIT: Duration = Duration::from_secs(60);

async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    let done = tokio::time::timeout(LIMIT, work).await;
    done.unwrap_or_else(|_| panic!("waited in vain for {what}"))
}

struct Peer {
    endpoint: Endpoint,
    link: Connection,
    send: SendStream,
    recv: RecvStream,
    _network: (SendStream, RecvStream),
}

impl Peer {
    /// Link with the node of this session, in the place of a member.
    async fn start(key: SecretKey, session: u64) -> Self {
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key)
            .alpns(vec![ALPN.to_vec(), iroh_blobs::ALPN.to_vec()])
            .clear_ip_transports()
            .bind_addr((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .bind()
            .await
            .unwrap();
        let ports = endpoint.bound_sockets().into_iter().map(TransportAddr::Ip);
        let node = session_node(session).unwrap();
        node.add_address(EndpointAddr::from_parts(endpoint.id(), ports))
            .unwrap();
        let link = accept(&endpoint, ALPN).await;
        let (mut send, mut recv) = link.accept_bi().await.unwrap();
        // Ours says the same, but for the run of the process.
        let mut hello = vec![0; 4];
        recv.read_exact(&mut hello).await.unwrap();
        let len = u32::from_be_bytes(*hello.first_chunk().unwrap());
        hello.resize(4 + usize::try_from(len).unwrap(), 0);
        recv.read_exact(&mut hello[4..]).await.unwrap();
        let Frame::Hello {
            network,
            version,
            body_hash,
            ..
        } = Frame::decode(&hello).unwrap()
        else {
            panic!("no Hello first");
        };
        let hello = Frame::Hello {
            network,
            start: [2; 16],
            version,
            body_hash,
            capabilities: None,
        };
        send.write_all(&hello.encode().unwrap()).await.unwrap();
        let mut notes = link.open_uni().await.unwrap();
        notes.write_all(&[Kind::Files.code()]).await.unwrap();
        // It opens the streams of other kinds too.
        let files = async {
            loop {
                let mut stream = link.accept_uni().await.unwrap();
                if stream.read_u8().await.unwrap() == Kind::Files.code() {
                    break stream;
                }
            }
        };
        let theirs = in_time("a stream for the notes about files", files).await;
        Self {
            endpoint,
            link,
            send: notes,
            recv: theirs,
            _network: (send, recv),
        }
    }

    async fn say(&mut self, note: Note) {
        let raw = note::frame(note.encode()).unwrap();
        self.send.write_all(&raw).await.unwrap();
    }

    async fn hear(&mut self) -> Note {
        let mut prefix = [0; 4];
        let note = self.recv.read_exact(&mut prefix);
        in_time("a note", note).await.unwrap();
        let mut body = vec![0; note::body_length(prefix).unwrap()];
        self.recv.read_exact(&mut body).await.unwrap();
        Note::decode(&body).unwrap().unwrap()
    }

    async fn dialled(&self) -> Connection {
        accept(&self.endpoint, iroh_blobs::ALPN).await
    }

    /// Say yes, then hold the connection without answering even the size.
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    async fn hold(
        &mut self,
        hash: BlobHash,
        opening: impl Future<Output = Result<FilmOpenDto, ApiError>>,
    ) -> Connection {
        let hold = async {
            let Note::Want(file) = self.hear().await else {
                panic!("no request")
            };
            assert_eq!(file.hash, hash);
            self.say(Note::Answer(file, true)).await;
            self.dialled().await
        };
        tokio::select! {
            answer = opening => panic!("before the first byte: {answer:?}"),
            conn = hold => conn,
        }
    }
}

async fn accept(endpoint: &Endpoint, alpn: &[u8]) -> Connection {
    let conn = in_time("a connection", endpoint.accept()).await;
    let conn = conn.unwrap().await.unwrap();
    assert_eq!(conn.alpn(), alpn);
    conn
}

/// Answer one connection, and cut it after so many bytes of the file. Says
/// from which byte on the file was asked for.
async fn give(store: &MemStore, conn: Connection, limit: u64) -> u64 {
    let mask = EventMask {
        connected: ConnectMode::None,
        get: RequestMode::Intercept,
        get_many: RequestMode::Disabled,
        push: RequestMode::Disabled,
        observe: ObserveMode::Disabled,
        throttle: ThrottleMode::Intercept,
    };
    let (events, mut asked) = EventSender::channel(32, mask);
    let judge = async {
        let mut from = Vec::new();
        let mut given = 0;
        while let Some(message) = asked.recv().await {
            match message {
                ProviderMessage::GetRequestReceived(m) => {
                    let mut ranges = m.inner.request.ranges.iter_non_empty_infinite();
                    let (offset, ranges) = ranges.next().unwrap();
                    assert_eq!(offset, 0);
                    from.push(ranges.boundaries()[0]);
                    m.tx.send(Ok(())).await.ok();
                }
                ProviderMessage::Throttle(m) => {
                    // The first request is for the last piece, for the size.
                    if from.len() == 2 {
                        given += m.inner.size;
                    }
                    if given > limit {
                        conn.close(0u32.into(), b"cut");
                        break;
                    }
                    m.tx.send(Ok(())).await.ok();
                }
                ProviderMessage::ClientConnected(_)
                | ProviderMessage::ClientConnectedNotify(_)
                | ProviderMessage::ConnectionClosed(_)
                | ProviderMessage::GetRequestReceivedNotify(_)
                | ProviderMessage::GetManyRequestReceived(_)
                | ProviderMessage::GetManyRequestReceivedNotify(_)
                | ProviderMessage::PushRequestReceived(_)
                | ProviderMessage::PushRequestReceivedNotify(_)
                | ProviderMessage::ObserveRequestReceived(_)
                | ProviderMessage::ObserveRequestReceivedNotify(_) => {}
            }
        }
        from[1].to_bytes()
    };
    let serve = iroh_blobs::provider::handle_connection(conn.clone(), (**store).clone(), events);
    tokio::join!(serve, judge).1
}

fn window(chat: &str) -> Vec<WindowRequestDto> {
    vec![WindowRequestDto {
        chat_id_hex: chat.to_owned(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    }]
}

/// After the start there is no row until the store was asked about it.
fn first_is(files: &[FileDto], state: FileStateDto) -> bool {
    files.first().is_some_and(|file| file.state == state)
}

/// The next frame in which this holds for the files.
async fn files(session: u64, from: &mut u64, done: impl Fn(&[FileDto]) -> bool) {
    let mut last = None;
    let found = tokio::time::timeout(LIMIT, async {
        loop {
            let frame = next_frame(session, *from).await.unwrap().unwrap();
            *from = frame.number;
            if frame.files.as_deref().is_some_and(&done) {
                return;
            }
            last = frame.files.or(last.take());
        }
    });
    let found = found.await;
    assert!(found.is_ok(), "the files stay like this: {last:?}");
}

/// Give the post to the other device before replacing the sender with a
/// peer that can hold a transfer before the first byte.
fn post(
    run: &Runtime,
    dir: &Path,
    other: Option<Vec<u8>>,
) -> (Peer, u64, FileKeyDto, BlobHash, u64) {
    let sub = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let chat = founder.default_chat_id_hex;
    let request = prepare_join(sub("b"), "two".into(), None, export_join(a).unwrap()).unwrap();
    let join = admit_member_device(a, request).unwrap();
    let b = open_joined_session(sub("b"), join, true)
        .unwrap()
        .session_id;
    connect_sessions(a, b).unwrap();
    std::fs::write(sub("file.bin"), vec![7; 1 << 20]).unwrap();
    let file = choose_file(a, chat.clone(), sub("file.bin"), false)
        .unwrap()
        .unwrap();
    let hash = BlobHash::from_bytes(
        *file
            .file
            .hash_hex
            .parse::<iroh_blobs::Hash>()
            .unwrap()
            .as_bytes(),
    );
    let mut files = vec![file];
    if let Some(bytes) = other {
        std::fs::write(sub("other.bin"), bytes).unwrap();
        files.push(
            choose_file(a, chat.clone(), sub("other.bin"), false)
                .unwrap()
                .unwrap(),
        );
    }
    let sent = do_send_post(
        a,
        chat.clone(),
        "x".into(),
        String::new(),
        String::new(),
        None,
        looked(a, files).unwrap(),
    );
    let key = FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: sent.unwrap().item.unwrap(),
        part: 0,
    };
    show_windows(b, 1, window(&chat), vec![]).unwrap();
    let mut seen = 0;
    run.block_on(async {
        loop {
            let frame = next_frame(b, seen).await.unwrap().unwrap();
            seen = frame.number;
            let mut rows = frame.windows.iter().filter_map(|w| w.rows.as_ref());
            if rows.any(|rows| !rows.is_empty()) {
                break;
            }
        }
    });
    let as_member = session_node(a).unwrap().endpoint().secret_key().clone();
    close_session(a).unwrap();

    (run.block_on(Peer::start(as_member, b)), b, key, hash, seen)
}

#[test]
#[cfg(any(unix, all(windows, feature = "windows-films")))]
fn closing_before_the_first_byte_frees_the_giver_for_the_next_film() {
    let dir = tempfile::tempdir().unwrap();
    let run = Runtime::new().unwrap();
    let bytes = vec![9; 1 << 18];
    let (mut peer, b, first, hash, _) = post(&run, dir.path(), Some(bytes.clone()));
    let second = FileKeyDto {
        part: 1,
        ..first.clone()
    };
    run.block_on(async {
        let store = MemStore::new();
        store.blobs().add_bytes(bytes.clone()).await.unwrap();
        let a = do_prepare_film(b, first).unwrap();
        let mut opening = std::pin::pin!(do_film(b, a));
        let held = peer.hold(hash, &mut opening).await;
        drop_film(b, a);
        let next = do_prepare_film(b, second).unwrap();
        let serve = async {
            let mut stopped = false;
            let mut wanted = false;
            while !stopped || !wanted {
                match peer.hear().await {
                    Note::Enough(file) if file.hash == hash => stopped = true,
                    Note::Want(file) if file.hash != hash => {
                        peer.say(Note::Answer(file, true)).await;
                        wanted = true;
                    }
                    note
                    @ (Note::Want(_) | Note::Answer(..) | Note::Enough(_) | Note::Disk(..)) => {
                        panic!("unexpected note {note:?}")
                    }
                }
            }
            assert!(matches!(
                held.closed().await,
                ConnectionError::ApplicationClosed(_)
            ));
            let conn = peer.dialled().await;
            assert_eq!(give(&store, conn, u64::MAX).await, 0);
        };
        let (old, ready, ()) = in_time("the next film without answering the first", async {
            tokio::join!(opening, do_film(b, next), serve)
        })
        .await;
        assert_eq!(
            old.unwrap(),
            FilmOpenDto {
                outcome: FilmOutcomeDto::Dropped,
                film: None
            }
        );
        assert_eq!(
            ready.unwrap(),
            FilmOpenDto {
                outcome: FilmOutcomeDto::Ready,
                film: Some(FilmDto {
                    id: next,
                    size: bytes.len() as u64
                })
            }
        );
        drop_film(b, next);
        assert!(!do_film_gone(b, next).await.unwrap());
    });
    close_session(b).unwrap();
}

#[test]
#[cfg(any(unix, all(windows, feature = "windows-films")))]
fn closing_one_opening_keeps_another_watch_or_a_download() {
    for download in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let run = Runtime::new().unwrap();
        let (mut peer, b, key, hash, mut seen) = post(&run, dir.path(), None);
        let node = session_node(b).unwrap();
        run.block_on(async {
            let id = do_prepare_film(b, key.clone()).unwrap();
            let mut opening = std::pin::pin!(do_film(b, id));
            let held = peer.hold(hash, &mut opening).await;
            let row = node.file_table().unwrap().pop().unwrap();
            let other = if download {
                assert!(do_want_file(b, key.clone(), None).await.unwrap());
                None
            } else {
                Some(node.hold_open_film(&row.key))
            };
            drop_film(b, id);
            let dropped = in_time("one player closing", opening).await.unwrap();
            assert_eq!(dropped.outcome, FilmOutcomeDto::Dropped);
            // The very same connection must carry the other person's bytes.
            let store = MemStore::new();
            store.blobs().add_bytes(vec![7; 1 << 20]).await.unwrap();
            let give = give(&store, held, u64::MAX);
            let received = files(b, &mut seen, |f| first_is(f, FileStateDto::Here));
            let (from, ()) = in_time("the original transfer", async {
                tokio::join!(give, received)
            })
            .await;
            assert_eq!(from, 0);
            drop(other);
        });
        drop(node);
        close_session(b).unwrap();
    }
}

#[test]
fn a_silent_giver_is_dialled_twice_and_cancel_ends_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let run = Runtime::new().unwrap();
    let (mut peer, b, key, hash, mut seen) = post(&run, dir.path(), None);
    assert!(wait(do_want_file(b, key.clone(), None)).unwrap());
    let held = run.block_on(async {
        let Note::Want(wanted) = peer.hear().await else {
            panic!("no question");
        };
        assert_eq!(wanted.hash, hash);
        peer.say(Note::Answer(wanted, true)).await;
        // The dial itself fails, then the connection without a byte. The Link
        // lives on.
        let dial = in_time("a dial", peer.endpoint.accept()).await;
        dial.unwrap().refuse();
        let conn = peer.dialled().await;
        conn.close(0u32.into(), b"cannot give it");
        // Left alone now, until this device says something new.
        peer.say(Note::Answer(wanted, true)).await;
        let held = peer.dialled().await;
        files(b, &mut seen, |f| first_is(f, FileStateDto::Fetching)).await;
        held
    });
    do_cancel_file(b, key.clone()).unwrap();
    run.block_on(async {
        let end = in_time("the end of the fetch", held.closed()).await;
        assert!(
            matches!(end, ConnectionError::ApplicationClosed(_)),
            "the fetch went on: {end}"
        );
        files(b, &mut seen, <[_]>::is_empty).await;
        let Note::Enough(FileId { hash: closed, .. }) = peer.hear().await else {
            panic!("the question stays open");
        };
        assert_eq!(closed, hash);
        assert!(peer.link.close_reason().is_none());
    });
    // Another click is another question.
    assert!(wait(do_want_file(b, key.clone(), None)).unwrap());
    let again = run.block_on(peer.hear());
    assert!(matches!(again, Note::Want(file) if file.hash == hash));
    #[cfg(any(unix, all(windows, feature = "windows-films")))]
    {
        let id = do_prepare_film(b, key).unwrap();
        let mut opening = std::pin::pin!(do_film(b, id));
        let first = std::future::poll_fn(|cx| std::task::Poll::Ready(opening.as_mut().poll(cx)));
        assert!(run.block_on(first).is_pending());
        close_session(b).unwrap();
        let closed = run
            .block_on(in_time("the session closing", opening))
            .unwrap();
        assert_eq!(closed.outcome, FilmOutcomeDto::Dropped);
    }
    #[cfg(not(any(unix, all(windows, feature = "windows-films"))))]
    close_session(b).unwrap();
}

#[test]
fn a_store_that_cannot_be_opened_says_so_and_is_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let chat = founder.default_chat_id_hex;
    let mut session = founder.session_id;
    std::fs::write(sub("sent.txt"), "one").unwrap();
    std::fs::write(sub("waiting.txt"), "two").unwrap();
    let sent = choose_file(session, chat.clone(), sub("sent.txt"), false)
        .unwrap()
        .unwrap();
    let send = |session, action: &str, file| {
        do_send_post(
            session,
            chat.clone(),
            action.into(),
            String::new(),
            String::new(),
            None,
            looked(session, vec![file]).unwrap(),
        )
    };
    let item = send(session, "x", sent).unwrap().item.unwrap();
    let waiting = choose_file(session, chat.clone(), sub("waiting.txt"), false)
        .unwrap()
        .unwrap();
    close_session(session).unwrap();

    // The files are gone, and something else is in their place.
    let store = dir.path().join("a/lalia.sqlite3-files");
    std::fs::remove_dir_all(&store).unwrap();
    std::fs::write(&store, "not a folder").unwrap();
    session = open_local_session(sub("a"), true).unwrap().session_id;
    show_windows(session, 1, window(&chat), vec![]).unwrap();
    let key = FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item,
        part: 0,
    };
    assert!(
        wait(do_want_file(
            session,
            key.clone(),
            Some(SaveToDto {
                folder: sub("Lalia"),
                is_own: true
            })
        ))
        .unwrap()
    );
    let run = Runtime::new().unwrap();
    let mut seen = 0;
    let of = |files: &[FileDto], state| files.iter().any(|f| f.key == key && f.state == state);
    run.block_on(files(session, &mut seen, |files| {
        let fault = files.iter().filter_map(|f| f.reason.as_deref());
        of(files, FileStateDto::StoreFault)
            && fault
                .into_iter()
                .any(|f| f.starts_with("Files cannot be opened on this device"))
    }));
    let refused = send(session, "y", waiting.clone()).unwrap_err();
    assert!(format!("{refused:?}").contains("cannot be opened"));
    // Whoever presses Play is told too, and does not wait for the timer.
    #[cfg(unix)]
    {
        let id = do_prepare_film(session, key.clone()).unwrap();
        let refused = run.block_on(do_film(session, id)).unwrap_err();
        assert!(format!("{refused:?}").contains("cannot be opened"));
    }

    // Nobody clicks. The next try finds that both files are lost, and there is
    // no other device.
    std::fs::remove_file(&store).unwrap();
    run.block_on(files(session, &mut seen, |files| {
        files.len() == 1 && of(files, FileStateDto::NobodyLeft)
    }));
    let refused = send(session, "z", waiting).unwrap();
    assert!(refused.item.is_none() && refused.refusal.is_some());
    close_session(session).unwrap();
}

/// A device that sent a file of 1 MiB and has closed Lalia since, and another
/// one of its owner. Then the message.
fn sent_and_closed(dir: &Path) -> (u64, FileKeyDto) {
    let sub = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let chat = founder.default_chat_id_hex;
    let request = prepare_join(sub("b"), "two".into(), None, export_join(a).unwrap()).unwrap();
    let join = admit_member_device(a, request).unwrap();
    let b = open_joined_session(sub("b"), join, true)
        .unwrap()
        .session_id;
    std::fs::write(sub("file.bin"), vec![7; 1 << 20]).unwrap();
    let file = choose_file(a, chat.clone(), sub("file.bin"), false)
        .unwrap()
        .unwrap();
    let sent = do_send_post(
        a,
        chat.clone(),
        "x".into(),
        String::new(),
        String::new(),
        None,
        looked(a, vec![file]).unwrap(),
    );
    let item = sent.unwrap().item.unwrap();
    // The store keeps a file open for a while after its use.
    close_session(a).unwrap();
    show_windows(b, 1, window(&chat), vec![]).unwrap();
    let key = FileKeyDto {
        chat_id_hex: chat,
        feature: FeatureDto::Chat,
        item,
        part: 0,
    };
    (b, key)
}

fn open_again(dir: &Path, key: &FileKeyDto) -> u64 {
    let a = dir.join("a").to_str().unwrap().to_owned();
    let a = open_local_session(a, true).unwrap().session_id;
    show_windows(a, 1, window(&key.chat_id_hex), vec![]).unwrap();
    a
}

fn delete_the_copy(dir: &Path) {
    let mut removed = 0;
    for entry in std::fs::read_dir(dir.join("a/lalia.sqlite3-files/data")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "data") {
            std::fs::remove_file(path).unwrap();
            removed += 1;
        }
    }
    assert_eq!(removed, 1);
}

/// The row can be made as soon as the message has come.
fn want(run: &Runtime, session: u64, key: &FileKeyDto, from: &mut u64) {
    while !wait(do_want_file(session, key.clone(), None)).unwrap() {
        *from = run
            .block_on(next_frame(session, *from))
            .unwrap()
            .unwrap()
            .number;
    }
}

/// Somebody deletes Lalia's copy while it runs. The message still names the
/// file, and whoever asks must hear "no" and not wait.
#[test]
fn a_giver_whose_copy_vanished_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (b, key) = sent_and_closed(dir.path());
    let a = open_again(dir.path(), &key);
    let run = Runtime::new().unwrap();
    let mut seen = 0;
    run.block_on(async {
        files(a, &mut seen, |f| f.len() == 1).await;
        session_node(a).unwrap().files_ready().await.unwrap();
    });
    delete_the_copy(dir.path());
    connect_sessions(a, b).unwrap();
    let mut from_b = 0;
    want(&run, b, &key, &mut from_b);
    run.block_on(async {
        // The chat has no other device, so nobody has it any more.
        files(b, &mut from_b, |f| first_is(f, FileStateDto::NobodyLeft)).await;
        // It asks for its own copy back.
        files(a, &mut seen, |f| first_is(f, FileStateDto::NobodyLeft)).await;
    });
    close_session(a).unwrap();
    close_session(b).unwrap();
}

/// The store still calls such a file complete, so a fetch would move no byte.
#[test]
fn a_vanished_copy_comes_back_from_another_device() {
    let dir = tempfile::tempdir().unwrap();
    let (b, key) = sent_and_closed(dir.path());
    let a = open_again(dir.path(), &key);
    connect_sessions(a, b).unwrap();
    let run = Runtime::new().unwrap();
    let mut seen = 0;
    want(&run, b, &key, &mut seen);
    run.block_on(files(b, &mut seen, |f| first_is(f, FileStateDto::Here)));
    close_session(a).unwrap();
    delete_the_copy(dir.path());
    let a = open_again(dir.path(), &key);
    let mut seen = 0;
    // It has noticed the loss before anybody can give the file.
    run.block_on(files(a, &mut seen, |f| {
        first_is(f, FileStateDto::NobodyOnline)
    }));
    connect_sessions(a, b).unwrap();
    run.block_on(files(a, &mut seen, |f| first_is(f, FileStateDto::Here)));
    // The bytes are really there again.
    let data = std::fs::read_dir(dir.path().join("a/lalia.sqlite3-files/data")).unwrap();
    let sizes = data.map(|entry| entry.unwrap().metadata().unwrap().len());
    assert!(sizes.into_iter().any(|size| size == 1 << 20));
    close_session(a).unwrap();
    close_session(b).unwrap();
}

/// A connection that breaks again and again still brings a large file, and
/// what came through one chat neither helps nor hinders in another.
#[test]
fn a_broken_fetch_goes_on_from_the_bytes_of_its_own_chat() {
    const MIB: u64 = 1 << 20;
    // The giver is asked after it has sent a piece.
    const PIECE: u64 = 16 << 10;
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let request = prepare_join(sub("b"), "two".into(), None, export_join(a).unwrap()).unwrap();
    let join = admit_member_device(a, request).unwrap();
    let joined = open_joined_session(sub("b"), join, true).unwrap();
    let b = joined.session_id;
    connect_sessions(a, b).unwrap();
    let dm = do_create_dm(a, vec![joined.member_id_hex])
        .unwrap()
        .dm_id_hex;
    let chats = [founder.default_chat_id_hex, dm];
    let size = 16 * MIB;
    let content: Vec<u8> = (0..size / 4)
        .flat_map(|n| u32::try_from(n).unwrap().to_le_bytes())
        .collect();
    std::fs::write(sub("file.bin"), &content).unwrap();
    let windows: Vec<_> = chats.iter().flat_map(|chat| window(chat)).collect();
    show_windows(b, 1, windows, vec![]).unwrap();
    let keys = chats.map(|chat| {
        let file = choose_file(a, chat.clone(), sub("file.bin"), false);
        let file = file.unwrap().unwrap();
        let id = format!("to {chat}");
        let sent = do_send_post(
            a,
            chat.clone(),
            id,
            String::new(),
            String::new(),
            None,
            looked(a, vec![file]).unwrap(),
        );
        FileKeyDto {
            chat_id_hex: chat,
            feature: FeatureDto::Chat,
            item: sent.unwrap().item.unwrap(),
            part: 0,
        }
    });
    let run = Runtime::new().unwrap();
    let mut seen = 0;
    let mut there = BTreeSet::new();
    while there.len() < 2 {
        let frame = run.block_on(next_frame(b, seen)).unwrap().unwrap();
        seen = frame.number;
        for window in frame.windows {
            if window.rows.is_some_and(|rows| !rows.is_empty()) {
                there.insert(window.chat_id_hex);
            }
        }
    }
    let as_member = session_node(a).unwrap().endpoint().secret_key().clone();
    close_session(a).unwrap();
    let mut peer = run.block_on(Peer::start(as_member, b));
    let store = run.block_on(async {
        let store = MemStore::new();
        store.blobs().add_bytes(content.clone()).await.unwrap();
        store
    });

    let [first, second] = keys;
    let mut from = Vec::new();
    assert!(wait(do_want_file(b, first.clone(), None)).unwrap());
    let Note::Want(mut wanted) = run.block_on(peer.hear()) else {
        panic!("no question");
    };
    // Each connection that brings something is followed by the next at once.
    for (key, next, cuts) in [
        (&first, &second, &[6 * MIB, 3 * MIB][..]),
        (&second, &first, &[4 * MIB, 2 * MIB]),
    ] {
        run.block_on(async {
            peer.say(Note::Answer(wanted, true)).await;
            for &cut in cuts {
                let conn = peer.dialled().await;
                from.push(give(&store, conn, cut).await);
            }
            let held = peer.dialled().await;
            // One of the two is always wanted, so the device keeps what came.
            tokio::task::block_in_place(|| {
                assert!(wait(do_want_file(b, next.clone(), None)).unwrap());
                do_cancel_file(b, key.clone()).unwrap();
            });
            held.closed().await;
            let mut asked = None;
            let mut ended = false;
            while asked.is_none() || !ended {
                match peer.hear().await {
                    Note::Want(file) if file != wanted => asked = Some(file),
                    Note::Enough(file) if file == wanted => ended = true,
                    note
                    @ (Note::Want(_) | Note::Answer(..) | Note::Enough(_) | Note::Disk(..)) => {
                        panic!("{note:?}")
                    }
                }
            }
            wanted = asked.unwrap();
        });
    }
    // The bytes come, but the note of it fails. Nobody gives them again.
    let node = session_node(b).unwrap();
    node.set_store_fault(StoreFault::FailNextFile("no room".into()));
    run.block_on(async {
        peer.say(Note::Answer(wanted, true)).await;
        let conn = peer.dialled().await;
        from.push(give(&store, conn, size).await);
        let failed = |f: &[FileDto]| {
            f.first()
                .is_some_and(|f| f.reason.as_deref() == Some("no room"))
        };
        files(b, &mut seen, failed).await;
        files(b, &mut seen, |f| first_is(f, FileStateDto::Here)).await;
    });
    let rows = node.file_table().unwrap();
    assert_eq!(rows[0].bytes, Bytes::Here, "it came through this chat");
    let [one, two, other, more, last] = from[..] else {
        panic!("{from:?}");
    };
    assert_eq!((one, other), (0, 0), "each chat begins by itself");
    assert!(0 < two && two <= 6 * MIB + PIECE, "{from:?}");
    assert!(0 < more && more <= 4 * MIB + PIECE, "{from:?}");
    assert!(two < last && last <= two + 3 * MIB + PIECE, "{from:?}");
    let stored = sub("b/copy");
    std::fs::create_dir(&stored).unwrap();
    wait(do_want_file(
        b,
        first,
        Some(SaveToDto {
            folder: stored.clone(),
            is_own: false,
        }),
    ))
    .unwrap();
    run.block_on(files(b, &mut seen, |f| first_is(f, FileStateDto::Saved)));
    let saved = std::path::Path::new(&stored).join("file.bin");
    assert!(std::fs::read(saved).unwrap() == content);
    // The person chose this place, and may share it.
    let there = std::fs::read_dir(&stored).unwrap();
    assert_eq!(there.count(), 1);
    close_session(b).unwrap();
}

/// Nothing from a private chat may lie in a folder that could be shared.
#[cfg(unix)]
#[test]
fn no_file_is_saved_where_the_mark_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let (session, chat) = (founder.session_id, founder.default_chat_id_hex);
    std::fs::write(sub("sent.txt"), "one").unwrap();
    let draft = choose_file(session, chat.clone(), sub("sent.txt"), false);
    let file = draft.unwrap().unwrap();
    let post = ("x".to_owned(), String::new());
    let sent = do_send_post(
        session,
        chat.clone(),
        post.0,
        post.1.clone(),
        post.1,
        None,
        looked(session, vec![file]).unwrap(),
    );
    show_windows(session, 1, window(&chat), vec![]).unwrap();
    let key = FileKeyDto {
        chat_id_hex: chat,
        feature: FeatureDto::Chat,
        item: sent.unwrap().item.unwrap(),
        part: 0,
    };
    // The real path is longer than the system takes, so the mark fails. Files
    // can be written, as the path through the links is short.
    let long = ["x".repeat(200), "y".repeat(200), "z".repeat(200)].join("/");
    let mut deep = dir.path().join("deep");
    for step in 0..8 {
        std::fs::create_dir_all(deep.join(&long)).unwrap();
        let link = dir.path().join(format!("link{step}"));
        std::os::unix::fs::symlink(deep.join(&long), &link).unwrap();
        deep = link;
    }
    let own = dir.path().join("Lalia");
    std::os::unix::fs::symlink(&deep, &own).unwrap();
    std::fs::write(own.join("by hand"), "x").unwrap();
    let to = SaveToDto {
        folder: sub("Lalia"),
        is_own: true,
    };
    assert!(wait(do_want_file(session, key.clone(), Some(to))).unwrap());
    let run = Runtime::new().unwrap();
    let mut seen = 0;
    let reason = std::cell::RefCell::new(None);
    run.block_on(files(session, &mut seen, |files| {
        let file = files.iter().find(|f| f.key == key);
        let said = file.and_then(|f| f.reason.clone());
        let ended = said.is_some() || file.is_some_and(|f| f.state == FileStateDto::Saved);
        reason.replace(said);
        ended
    }));
    let there = || {
        let names = std::fs::read_dir(&own).unwrap();
        let mut names: Vec<_> = names.map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    assert_eq!(there(), ["by hand"], "saved without a mark");
    let reason = reason.into_inner().unwrap();
    assert!(
        reason.contains("cannot mark its folder as private"),
        "{reason}"
    );
    // Nobody clicks again, and Lalia makes the folder.
    std::fs::remove_file(&own).unwrap();
    run.block_on(files(session, &mut seen, |files| {
        files
            .iter()
            .any(|f| f.key == key && f.state == FileStateDto::Saved)
    }));
    assert_eq!(there(), [".lalia-own", "sent.txt"]);
    close_session(session).unwrap();
}
