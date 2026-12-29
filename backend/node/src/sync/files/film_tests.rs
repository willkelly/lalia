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
            files.open_film(&key(n)),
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
