//! A player can need another piece while the file driver waits for the table.
use super::*;
use crate::sync::{input_tests, relays::tests::peers};
use lalia_proto::files::FolderFile;
use lalia_proto::ids::{AUDIENCE_TAG_CHANNEL, AudienceId};
use n0_future::future::poll_once;

async fn order(node: &Node, expected: &[BlobHash]) {
    let mut changed = node.watch_files();
    loop {
        changed.borrow_and_update();
        if node.waiting_films() == expected {
            return;
        }
        changed.changed().await.unwrap();
    }
}

/// A subtitle file can name exactly the bytes a player has open. Only
/// players can move the file forward or put it among recently closed films.
#[tokio::test]
async fn separate_subtitles_preserve_the_turn_and_close_order_of_films() {
    use crate::sync::files::Fault;
    use lalia_proto::files::Turn;
    use std::cmp::Reverse;

    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
        .await
        .unwrap();
    node.files_ready().await.unwrap();
    node.files_rest().await.unwrap();
    let held = node.hold_file_driver().await;
    let mut channel = [1; 32];
    channel[0] = AUDIENCE_TAG_CHANNEL;
    let chat = AudienceId::from_bytes(channel);
    let hash = |n| BlobHash::from_bytes([n; 32]);
    let key = move |n| lalia_core::folder_film(chat, &[1; 48], hash(n));
    let named = move |n| FolderFile {
        path: format!("{n}.srt"),
        size: 1024,
        hash: Some(hash(n)),
        date_ms: None,
    };
    let files = &node.files;
    // A path from my own folder has no watch to close, even if I give
    // up the click before the task can look at the disk.
    let closed = files.films.closed.subscribe();
    let own = lalia_core::unread_film(chat, &[1; 48], "a.mp4");
    let play = node.prepare_film(&own, 1);
    assert!(files.open_films().is_empty());
    drop(play);
    assert!(!closed.has_changed().unwrap());
    let older = files.open_film(&key(1));
    let later = files.open_film(&key(2));
    let same = files.open_subtitles(&key(1));
    let only = files.open_subtitles(&key(3));
    let rows = node
        .input(move |s| {
            for n in 1..=3 {
                s.store.name_folder_film(&key(n), &named(n))?;
                assert_eq!(s.store.watch_file(&key(n))?, Asked::Done);
            }
            s.store.files()
        })
        .await
        .unwrap();
    let space = files
        .measure(&node, &rows, None)
        .await
        .map_err(Fault::error)
        .unwrap();
    let turns = || {
        files
            .that_fit(&rows, &space)
            .into_iter()
            .map(|(id, _, turn)| (id.hash, turn))
            .collect::<Vec<_>>()
    };
    let waiting = files.wait_for(&key(1), 7, hash(1), 0);
    assert_eq!(
        turns(),
        [
            (hash(1), Turn::Waiting(Reverse(7))),
            (hash(3), Turn::First),
            (hash(2), Turn::Watched),
        ]
    );
    drop(waiting);
    assert_eq!(turns()[0], (hash(3), Turn::First));
    drop(older);
    assert!(turns().contains(&(hash(1), Turn::First)));
    drop((later, only));
    // The second film has already closed, but its watch is still in the
    // table. Another use can arrive before the file driver wakes.
    let between = files.open_subtitles(&key(2));
    files
        .stop_watching(&node)
        .await
        .map_err(Fault::error)
        .unwrap();
    drop(between);
    files
        .stop_watching(&node)
        .await
        .map_err(Fault::error)
        .unwrap();
    assert_eq!(
        node.file_table()
            .unwrap()
            .into_iter()
            .map(|r| r.key)
            .collect::<Vec<_>>(),
        [key(1)]
    );
    let recent = || {
        locked(&files.view)
            .collection
            .closed
            .iter()
            .map(|c| c.hash)
            .collect::<Vec<_>>()
    };
    assert_eq!(recent(), [hash(2)]);
    drop(same);
    files
        .stop_watching(&node)
        .await
        .map_err(Fault::error)
        .unwrap();
    assert!(node.file_table().unwrap().is_empty());
    assert_eq!(recent(), [hash(1), hash(2)]);
    // A subsequent subtitle request neither promotes nor forgets the film.
    let again = files.open_subtitles(&key(1));
    node.input(move |s| {
        s.store.name_folder_film(&key(1), &named(1))?;
        assert_eq!(s.store.watch_file(&key(1))?, Asked::Done);
        Ok(())
    })
    .await
    .unwrap();
    drop(again);
    files
        .stop_watching(&node)
        .await
        .map_err(Fault::error)
        .unwrap();
    assert!(node.file_table().unwrap().is_empty());
    assert_eq!(recent(), [hash(1), hash(2)]);
    drop(held);
    node.shutdown().await.unwrap();
}

#[tokio::test]
async fn waiting_for_pieces_never_rereads_the_table() {
    const ROWS: u32 = 20_000;
    const READS: u64 = 12;
    let dir = tempfile::tempdir().unwrap();
    let node = input_tests::open(&dir.path().join("store.db")).await;
    node.apply_roster(peers::roster(1, &[(1, true)], &[1]))
        .await
        .unwrap();
    node.files_ready().await.unwrap();
    let mut channel = [1; 32];
    channel[0] = AUDIENCE_TAG_CHANNEL;
    let chat = AudienceId::from_bytes(channel);
    let hash = |n: u32| {
        let mut bytes = [0; 32];
        bytes[..4].copy_from_slice(&n.to_be_bytes());
        BlobHash::from_bytes(bytes)
    };
    let key = move |n| lalia_core::folder_film(chat, &[1; 48], hash(n));
    let name = move |n| FolderFile {
        path: format!("{n}.mp4"),
        size: 1024,
        hash: Some(hash(n)),
        date_ms: None,
    };
    let files = &node.files;
    let play = |n| {
        node.film(
            files.open_film(&key(n)).film,
            n,
            hash(n),
            1024,
            ChunkRanges::empty(),
        )
    };
    let mut older = play(1);
    let mut newer = play(2);
    let mut changes = node.watch_files();
    let gate = files.probe.table_gate.lock().await;
    node.input(move |s| {
        for n in 1..=ROWS {
            s.store.name_folder_film(&key(n), &name(n))?;
        }
        Ok(())
    })
    .await
    .unwrap();
    drop(gate);
    let rows = |n: u32| locked(&files.view).rows.len() == usize::try_from(n).unwrap();
    while !rows(ROWS) {
        changes.changed().await.unwrap();
    }
    // The driver can have seen an early revision before the writer finished.
    let revision = node
        .input(|s| Ok(*s.store.watch_files().borrow()))
        .await
        .unwrap();
    while locked(&files.view).revision != revision {
        changes.changed().await.unwrap();
    }
    let mut reads = files.probe.table_reads.subscribe();
    let before = *reads.borrow_and_update();
    let start = std::time::Instant::now();
    for at in 0..READS {
        let mut read = Box::pin(older.read(at, 1));
        assert!(poll_once(&mut read).await.is_none());
        order(&node, &[hash(1)]).await;
        drop(read);
        order(&node, &[]).await;
    }
    eprintln!(
        "{ROWS} rows, {READS} waits and releases: {:?}",
        start.elapsed()
    );
    assert_eq!(*reads.borrow(), before);

    // A real change does read the table. Hold it there while both players
    // ask for bytes. The refresh must publish the same latest order.
    let gate = files.probe.table_gate.lock().await;
    node.input(move |s| s.store.name_folder_film(&key(ROWS + 1), &name(ROWS + 1)))
        .await
        .unwrap();
    reads.changed().await.unwrap();
    let mut b = Box::pin(newer.read(30, 1));
    let mut a = Box::pin(older.read(40, 1));
    assert!(poll_once(&mut b).await.is_none());
    assert!(poll_once(&mut a).await.is_none());
    order(&node, &[hash(2), hash(1)]).await;
    drop(gate);
    while !rows(ROWS + 1) {
        changes.changed().await.unwrap();
    }
    assert_eq!(node.waiting_films(), [hash(2), hash(1)]);
    assert_eq!(*reads.borrow(), before + 1);

    files.stop("table refused");
    drop(b);
    order(&node, &[hash(1)]).await;
    let mut b = Box::pin(newer.read(50, 1));
    assert!(poll_once(&mut b).await.is_none());
    order(&node, &[hash(2), hash(1)]).await;
    assert_eq!(*reads.borrow(), before + 1);
    files.go_on();
    node.files_rest().await.unwrap();
    assert!(*reads.borrow() > before + 1);
    assert_eq!(node.waiting_films(), [hash(2), hash(1)]);
    drop((a, b));
    order(&node, &[]).await;
    node.shutdown().await.unwrap();
}
