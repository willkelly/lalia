//! Films that a person opens while the history goes on. A player can lose
//! its file while a later click waits for another copy.
#[path = "film_stream.rs"]
mod film_stream;

use super::features::Pick;
use super::files::{NO_ROOM, key};
use super::worker::{waits, waits_or};
use super::*;
use lalia_core::{Bytes, FileKey, FileRow, PathState};
use lalia_node::film::{FilmSource, Loaded};
use lalia_proto::chat::AttachmentRef;
use lalia_proto::ids::BlobHash;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;

struct Player {
    socket: film_stream::Stream,
    loaded: watch::Receiver<Loaded>,
    content: Content,
    /// The person moved the original while this player was open.
    moved: bool,
}

type Answer = Result<Option<Player>, String>;
/// It holds the node, so it must end with the film.
type Task<T> = AbortOnDropHandle<T>;
type Content = (BlobHash, u64);

/// One click on Play.
struct Film {
    seed: u8,
    key: FileKey,
    /// What this click asked for, even if an edit reuses the part.
    content: Content,
    /// Until the core has answered.
    waits: Option<Task<Answer>>,
    player: Option<Player>,
    /// Ends when the player hears that the film is gone, with an error if its
    /// device closed before.
    gone: Option<Task<anyhow::Result<()>>>,
    /// How often this device had lost the chat at the click. If it lost it
    /// again, the film may have been gone for a while.
    lost: usize,
    /// How often the disk of this device had refused a commit at the click.
    refused: usize,
    cancelled: bool,
    /// Keep the name until the first read. A pending Play has proved nothing.
    first_read: Option<String>,
}

impl Film {
    /// Then it may have ended, though it can be read now.
    fn touched(&self, p: &Peer) -> bool {
        self.cancelled || self.lost != lost(p, &self.key)
    }
}

fn lost(p: &Peer, key: &FileKey) -> usize {
    p.chats_lost.get(&key.chat).copied().unwrap_or_default()
}

const OPENED: &str = "film opened";
const CANCELLED: &str = "film cancelled";
const DENIED: &str = "film without room";
const BARRED: &str = "film barred";
const DELETED: &str = "film deleted";
const WAITS: &str = "film waits";
/// A read failed while it played.
const UNREAD: &str = "film unread";
/// The bytes are not here any more.
const LOST: &str = "film lost";
/// It opened before all of it was here, and the player waits.
const LOADS: &str = "film loads";
/// The disk took no row, and the person clicked again.
const REFUSED: &str = "film refused";
/// It played when its device closed.
const CLOSED: &str = "film closed with its device";
/// The others need more than one draw.
pub(super) const CASES: [&str; 7] = [OPENED, CANCELLED, BARRED, DELETED, WAITS, UNREAD, CLOSED];

#[derive(Default)]
pub struct Films {
    open: Vec<Film>,
    clicks: u32,
    /// The attachments chosen in this session, before the node answers.
    played: BTreeMap<u8, BTreeMap<FileKey, Content>>,
}

impl Films {
    /// Count the click before the task can run.
    fn click(&mut self, p: &Peer, key: &FileKey) -> Task<Answer> {
        self.clicks += 1;
        let play = p.node.prepare_film(key, self.clicks);
        spawn(open(play))
    }

    pub(super) fn moved(&mut self, seed: u8, content: Content) {
        for film in &mut self.open {
            if film.seed == seed
                && film.content == content
                && let Some(player) = &mut film.player
            {
                player.moved = true;
            }
        }
    }

    /// The app closes, and every player with it. An ended task lets go of the
    /// node only at its next turn, so this waits for it.
    pub async fn close(&mut self, seed: u8) {
        self.played.remove(&seed);
        for film in self.open.extract_if(.., |film| film.seed == seed) {
            if let Some(task) = film.waits {
                task.abort();
                task.await.ok();
            }
            if let Some(task) = film.gone {
                task.abort();
                task.await.ok();
            }
        }
    }

    /// Of the open films of a device, those that it still plays. One whose
    /// chat was lost for a while may have ended then.
    pub async fn playing(&self, p: &Peer) -> Vec<(FileKey, Content)> {
        let mut playing = Vec::new();
        for film in self.open.iter().filter(|film| film.seed == p.seed) {
            let opened = film.gone.is_some() && !film.touched(p);
            if opened
                && p.node
                    .may_play_file(&film.key, Some(film.player.as_ref().unwrap().content))
                    .await
                    .unwrap()
            {
                playing.push((film.key.clone(), film.content));
            }
        }
        playing
    }

    /// The device has closed, and nobody stops the tasks: each of them has to
    /// hear it and to let go of the node. The person is told so of a film that
    /// played until then, unless its rights went first. One that does not hear
    /// it is found by the watch.
    pub async fn end(&mut self, p: &Peer, playing: &[(FileKey, Content)], seen: &Seen) {
        self.played.remove(&p.seed);
        for film in self.open.extract_if(.., |film| film.seed == p.seed) {
            if let Some(task) = film.waits {
                let answer = waits("a click on Play at a closed device", task).await;
                drop(answer.unwrap());
            }
            if let Some(task) = film.gone {
                let end = waits("a film of a closed device", task).await.unwrap();
                if playing.contains(&(film.key.clone(), film.content)) {
                    match end {
                        Err(_) => seen.count(CLOSED),
                        Ok(()) => assert!(
                            film_row(&p.node, &film.key, film.content)
                                .is_none_or(|r| r.bytes == Bytes::Barred),
                            "a closed device says that its film is gone"
                        ),
                    }
                }
            }
        }
    }

    pub(super) fn players_in(&self, p: &Peer, chat: AudienceId) -> usize {
        self.open
            .iter()
            .filter(|f| f.seed == p.seed && f.key.chat == chat && f.gone.is_some() && !f.touched(p))
            .count()
    }

    pub fn is_open(&self, seed: u8, row: &FileRow) -> bool {
        self.open.iter().any(|film| {
            film.seed == seed
                && film.key == row.key
                && film.content == (row.file.hash, row.file.size)
                && !film.cancelled
        })
    }

    /// The person stopped this download before it was here.
    pub fn cancelled(&mut self, seed: u8, key: &FileKey) {
        for film in &mut self.open {
            film.cancelled |= film.seed == seed && film.key == *key;
        }
    }
}

/// All of it in two pieces, as a player asks. None if it is refused. False: it
/// had to wait, and gave that up.
async fn read(player: &mut Player, len: usize) -> Option<(Vec<u8>, bool)> {
    let (player, loaded) = (&mut player.socket, &mut player.loaded);
    let (mut all, mut whole) = (Vec::new(), true);
    for piece in [0..len / 2, len / 2..len] {
        if piece.is_empty() {
            continue;
        }
        let count = u32::try_from(piece.len()).unwrap();
        let mut question = u64::try_from(piece.start).unwrap().to_le_bytes().to_vec();
        question.extend(count.to_le_bytes());
        player.write_all(&question).await.ok()?;
        // Readiness alone can be left over from the previous reply. Start
        // reading so a blocked second read can still be given up.
        let mut bytes = vec![0; piece.len()];
        let answer = async {
            tokio::select! {
                waits = loaded.wait_for(|loaded| loaded.waits) => waits.ok().map(|_| 0),
                read = player.read(&mut bytes) => read.ok().filter(|n| *n > 0),
            }
        };
        let got = waits("a read", answer).await?;
        if got == 0 {
            whole = false;
            player.write_all(&[0; 12]).await.ok()?;
        }
        player.read_exact(&mut bytes[got..]).await.ok()?;
        all.extend(bytes);
    }
    Some((all, whole))
}

async fn open(play: lalia_node::sync::files::FilmClick) -> Answer {
    let film = play.when_here().await.map_err(|e| e.to_string())?;
    Ok(film.map(|film| {
        let loaded = film.loaded();
        let content = film.content().unwrap();
        Player {
            socket: film_stream::open(film),
            loaded,
            content,
            moved: false,
        }
    }))
}

fn spawn<T: Send + 'static>(run: impl Future<Output = T> + Send + 'static) -> Task<T> {
    Task::new(tokio::spawn(run))
}

/// The disk refused a commit since the click, and the person was told so. Then
/// they click again, as `act` does. It ends: each click costs another of the
/// failures that were drawn, and films play only while that number is small.
fn by_disk(p: &Peer, refused: usize, answer: &Answer) -> bool {
    let Err(reason) = answer else { return false };
    if reason == NO_ROOM {
        return false;
    }
    assert!(p.failures() > refused, "no fault explains: {reason}");
    // What SQLite says of a refused commit. Every other reason is wrong here.
    assert!(reason.starts_with("constraint failed"), "{reason}");
    true
}

/// The answer to a click, or None while somebody else has to give the file.
/// After a failed read the device looks again by its own timer.
async fn ended(
    p: &Peer,
    key: &FileKey,
    content: Content,
    film: &mut Task<Answer>,
) -> Option<Answer> {
    let mut changed = p.node.watch_files();
    loop {
        changed.borrow_and_update();
        let row = film_row(&p.node, key, content);
        let wanted = row.as_ref().is_some_and(|r| r.bytes == Bytes::Wanted);
        if wanted && !film.is_finished() {
            return None;
        }
        if let Some(due) = p.node.files_due() {
            p.route.reach(due);
        }
        let step = async {
            tokio::select! {
                answer = &mut *film => Some(answer.unwrap()),
                next = changed.changed() => { next.unwrap(); None }
            }
        };
        let step = waits_or("a click on Play", || state(p, key), step).await;
        if step.is_some() {
            return step;
        }
    }
}

/// A rename keeps the film. A replacement at the same part does not.
fn is_named(
    named: &BTreeMap<features::Key, Vec<AttachmentRef>>,
    key: &FileKey,
    content: Content,
) -> bool {
    let item = features::Key(key.chat, key.feature, key.item.clone());
    named
        .get(&item)
        .and_then(|files| files.get(key.part as usize))
        .is_some_and(|file| (file.blob_hash, file.size) == content)
}

/// HEGEL_SEED=111614017049 LALIA_BATCH=1. A bridge edit replaced part zero
/// while the first Play was waiting for bytes.
#[test]
fn play_follows_the_content_at_the_clicked_part() {
    use lalia_proto::sync_gate::FeatureLabel;

    let item = features::Key(Bridged.a(), FeatureLabel::Chat, vec![1]);
    let part = key(&item, 0);
    let mut first_file = features::attachment("note.txt");
    let first = (first_file.blob_hash, first_file.size);
    first_file.name = "renamed.txt".into();
    let named = BTreeMap::from([(item.clone(), vec![first_file.clone()])]);
    assert!(is_named(&named, &part, first));
    assert!(!is_named(&named, &part, (first.0, first.1 + 1)));

    let replacement = features::attachment("film.txt");
    let next = (replacement.blob_hash, replacement.size);
    assert_eq!(first.1, next.1);
    let named = BTreeMap::from([(item, vec![replacement, first_file])]);
    assert!(!is_named(&named, &part, first));
    assert!(is_named(&named, &part, next));

    for name in ["note.txt", "film.txt"] {
        evidence::fixed(|| worker::run(replaced(name)));
    }
}

async fn replaced(name: &str) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
    let mut totals = Seen::default();
    h.bridge = true;
    h.features.keeps = Pick(0);
    h.connect().await;
    h.add_peer(0, 3_600_000).await;
    let event = h.next_event();
    let id = (Bridged.a(), h.peers[2].message(event));
    let post = features::with_file(features::post(id, "A".into()), "note.txt");
    let send = h.send(
        2,
        Bridged,
        Some(event),
        Ask::Again(&post, false),
        &mut totals,
    );
    let (_, sent, _) = send.await.unwrap();
    let part = key(sent.fact.item.as_ref().unwrap(), 0);
    h.drain(0).await;
    h.want_file(0, part.clone(), None).await;
    h.files_done().await;
    let mut players = Vec::new();
    for i in [0, 2] {
        let node = &h.peers[i].node;
        let film = node.film_when_here(&part, 1).await.unwrap().unwrap();
        let content = film.content().unwrap();
        assert_eq!(content, (sent.files[0].blob_hash, sent.files[0].size));
        assert!(node.may_play_file(&part, Some(content)).await.unwrap());
        assert!(
            !node
                .may_play_file(&part, Some((content.0, content.1 + 1)))
                .await
                .unwrap()
        );
        players.push(film);
    }
    h.peers[2].set_clock(3_600_100);
    let event = h.next_event();
    let edit = bridge::replace_file(sent.fact, h.peers[2].message(event), name);
    let send = h.send(
        2,
        Bridged,
        Some(event),
        Ask::Again(&edit, false),
        &mut totals,
    );
    send.await.unwrap();
    h.drain(0).await;
    for (i, player) in [0, 2].into_iter().zip(players) {
        let node = &h.peers[i].node;
        assert_eq!(
            node.posted_name(&part).await.unwrap().as_deref(),
            Some(name)
        );
        assert!(node.may_play(&part).await.unwrap());
        let allowed = node.may_play_file(&part, player.content()).await.unwrap();
        assert_eq!(
            allowed,
            name == "note.txt",
            "open then edit to {name} at {i}"
        );
        if allowed {
            continue;
        }
        let row = row(node, &part);
        if i == 0 {
            assert!(row.is_none(), "{row:?}");
        } else {
            let file = row.unwrap().file;
            assert_eq!(file.size, player.size());
            assert_ne!(file.hash, player.content().unwrap().0);
        }
        waits("the replaced film", node.film_gone(&part, player.content()))
            .await
            .unwrap();
        drop(player);
    }
    let bridge = &h.peers[2].node;
    let fresh = bridge.film_when_here(&part, 2).await.unwrap().unwrap();
    let file = features::attachment(name);
    assert_eq!(
        fresh.content(),
        Some((file.blob_hash, file.size)),
        "edit to {name} then open"
    );
    assert!(bridge.may_play_file(&part, fresh.content()).await.unwrap());
    drop(fresh);
    h.disconnect(&mut Trace::default()).await;
    for p in &h.peers {
        live::close(p).await;
    }
}

/// For a failure: what this device says of a file.
fn state(p: &Peer, key: &FileKey) -> String {
    let shown = p.node.files(&[key.chat]).into_iter();
    let shown: Vec<_> = shown.filter(|(row, _)| row.key == *key).collect();
    let (table, due) = (row(&p.node, key), p.node.files_due());
    format!(
        "device {} shows {shown:?}, table {table:?}, due {due:?}",
        p.seed
    )
}

fn row(node: &Node, key: &FileKey) -> Option<FileRow> {
    let mut rows = node.file_table().unwrap().into_iter();
    rows.find(|row| row.key == *key)
}

fn film_row(node: &Node, key: &FileKey, content: Content) -> Option<FileRow> {
    row(node, key).filter(|r| (r.file.hash, r.file.size) == content)
}

/// The bridge replaces the attachment at the very same part. While the
/// old hash is named, its partial is the only thing outside the table.
#[test]
fn a_closed_play_ends_when_the_bridge_replaces_its_attachment() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut totals = Seen::default();
            h.bridge = true;
            h.features.keeps = Pick(0);
            h.connect().await;
            h.add_peer(0, 3_600_000).await;
            let event = h.next_event();
            let id = (Bridged.a(), h.peers[2].message(event));
            let post = features::with_file(features::post(id, "A".into()), "unfinished.mkv");
            let ask = Ask::Again(&post, false);
            let send = h.send(2, Bridged, Some(event), ask, &mut totals);
            let (_, sent, _) = send.await.unwrap();
            let key = key(sent.fact.item.as_ref().unwrap(), 0);
            let hash = sent.files[0].blob_hash;
            h.drain(0).await;
            let node = h.peers[0].node.clone();
            node.let_come(Some(0));
            h.play_film(0, Pick(1)).await;
            let mut film = h.features.films.open.pop().unwrap();
            assert_eq!(film.key, key);
            let opening = film.waits.take().unwrap();
            node.let_come(Some(3));
            let player = waits("the first pieces", opening).await.unwrap();
            node.let_come(Some(0));
            drop(player.unwrap().unwrap());
            h.files_rest().await;
            assert!(row(&node, &key).is_none());
            assert!(node.stored_files().await.unwrap().unwrap().contains(&hash));
            assert!(h.played_files(0).contains(&hash));
            h.settle_device(0).await;

            h.peers[2].set_clock(3_600_100);
            let event = h.next_event();
            let edit = bridge::replace_file(sent.fact, h.peers[2].message(event), "note.txt");
            let ask = Ask::Again(&edit, false);
            let send = h.send(2, Bridged, Some(event), ask, &mut totals);
            send.await.unwrap();
            h.drain(0).await;
            let name = node.posted_name(&key).await.unwrap();
            assert_eq!(name.as_deref(), Some("note.txt"));
            assert!(!h.played_files(0).contains(&hash));
            h.settle_device(0).await;
            assert!(!node.stored_files().await.unwrap().unwrap().contains(&hash));
            drop(node);
            h.disconnect(&mut Trace::default()).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// HEGEL_SEED=858632004785 LALIA_BATCH=5. A Play of somebody else's
/// message was satisfied by an original on this disk. The player is gone
/// before anybody finds out that the original has moved.
#[test]
fn a_finished_play_does_not_fetch_a_moved_original() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            h.features.keeps = Pick(1 << h.peers[0].seed);
            h.connect().await;
            for (i, room) in [(0, Bridged), (1, Channel)] {
                let event = h.next_event();
                let id = (room.a(), h.peers[i].message(event));
                let post = features::post(id, "a file".to_owned());
                let post = features::with_file(post, "note.txt");
                let ask = features::Ask::Again(&post, false);
                let mut totals = Seen::default();
                let sent = h.send(i, room, Some(event), ask, &mut totals);
                assert!(sent.await.is_some());
            }
            h.drain(0).await;
            let mut trace = Trace::default();
            h.disconnect(&mut trace).await;
            let holder = h.peers[1].node.file_table().unwrap();
            let [other] = &holder[..] else {
                panic!("{holder:?}")
            };
            let target = &other.key;
            assert!(other.stored && other.bytes == Bytes::Here);
            let named = h.features.shown_files(&h.peers[0]);
            let keys: Vec<_> = named.keys().map(|item| key(item, 0)).collect();
            let pick = match &keys[..] {
                [a, _] if a == target => Pick(1),
                [_, b] if b == target => Pick(4),
                _ => panic!("{keys:?}"),
            };
            assert!(row(&h.peers[0].node, target).is_none());
            h.play_film(0, pick).await;
            assert!(h.features.films.open[0].player.is_some());
            let played = row(&h.peers[0].node, target).unwrap();
            assert_eq!(played.bytes, Bytes::Local);
            assert!(!played.stored);
            h.features.films.close(h.peers[0].seed).await;
            h.files_rest().await;
            h.restart(0, &mut trace).await;
            h.files_rest().await;
            let node = &h.peers[0].node;
            assert!(h.features.films.open.is_empty());
            assert!(node.files_in_store().await.unwrap().is_empty());
            assert_eq!(row(node, target).unwrap().bytes, Bytes::Local);
            h.own_file(0, Pick(1));
            let node = &h.peers[0].node;
            node.look_at_files().await.unwrap();
            h.files_rest().await;
            assert!(row(node, target).is_none());
            assert!(node.files_in_store().await.unwrap().is_empty());

            h.connect().await;
            h.drain(0).await;
            h.files_rest().await;
            let node = &h.peers[0].node;
            let copied = node.files_in_store().await.unwrap();
            assert!(copied.is_empty(), "closed Play copied {copied:?}");
            assert!(row(node, target).is_none());
            // A fresh click, in contrast, asks the holder for the bytes.
            h.play_film(0, pick).await;
            h.drain(0).await;
            h.files_rest().await;
            let played = row(&h.peers[0].node, target).unwrap();
            assert_eq!(played.bytes, Bytes::Here);
            assert!(played.stored);
            h.look_at_films(0).await;
            assert!(h.features.films.open[0].player.is_some());
            h.features.films.close(h.peers[0].seed).await;
            h.disconnect(&mut trace).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// HEGEL_SEED=145 LALIA_BATCH=3 history 6. Two players use the same
/// original through another message. Both must stop on loss of the
/// right, but that does not mean that the film went away.
#[test]
fn losing_access_closes_a_local_player() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let mut totals = Seen::default();
            h.features.keeps = Pick(1 << h.peers[1].seed);
            h.connect().await;
            for (i, room) in [(0, Channel), (1, Bridged)] {
                if i == 1 {
                    h.drain(0).await;
                    h.disconnect(&mut Trace::default()).await;
                }
                let event = h.next_event();
                let id = (room.a(), h.peers[i].message(event));
                let post = features::with_file(features::post(id, "film".into()), "note.txt");
                let ask = Ask::Again(&post, false);
                let send = h.send(i, room, Some(event), ask, &mut totals);
                send.await.unwrap();
            }
            let key = h.peers[0].node.file_table().unwrap()[0].key.clone();
            let node = h.peers[1].node.clone();
            assert!(row(&node, &key).is_none());
            for _ in 0..2 {
                h.play_film(1, Pick(1)).await;
            }
            assert_eq!(h.features.films.open.len(), 2);
            for film in &h.features.films.open {
                assert_eq!(film.key, key);
                assert!(film.player.is_some());
            }
            let local = row(&node, &key).unwrap();
            assert_eq!(local.bytes, Bytes::Local);
            assert!(!local.stored);
            h.remove_writer(1, Bridged, &mut totals).await;
            h.look_at_films(1).await;
            assert!(h.features.films.open.is_empty());
            h.files_rest().await;
            let barred = row(&node, &key).expect("closing the players lost the row");
            assert_eq!(barred.bytes, Bytes::Barred);
            let content = (local.file.hash, local.file.size);
            assert!(!node.may_play_file(&key, Some(content)).await.unwrap());
            assert_eq!(barred.lies, Some(PathState::There));
            assert!(node.files_in_store().await.unwrap().is_empty());
            drop(node);
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// HEGEL_SEED=232483061613 LALIA_BATCH=10. The original goes away
/// between two players. Only the first one can stop because of that.
#[test]
fn play_again_after_the_original_moves() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            h.features.keeps = Pick(1 << h.peers[0].seed);
            h.connect().await;
            h.post_file(0, Channel, &mut Seen::default()).await;
            h.drain(0).await;
            h.play_film(0, Pick(1)).await;
            let node = h.peers[0].node.clone();
            let seed = h.peers[0].seed;
            let key = h.features.films.open[0].key.clone();
            let file = || row(&node, &key).unwrap();
            assert_eq!(file().lies, Some(PathState::There));
            assert!(h.features.films.open[0].player.is_some());
            h.own_file(0, Pick(0));
            node.look_at_files().await.unwrap();
            h.want_file(0, key.clone(), None).await;
            node.files_loaded().await.unwrap();
            assert_eq!(file().lies, Some(PathState::Changed));
            assert_eq!(file().bytes, Bytes::Wanted);
            h.look_at_films(0).await;
            // An old player that can still give the right bytes may go on.
            h.features.films.close(seed).await;

            h.play_film(0, Pick(1)).await;
            assert!(h.features.films.open[0].waits.is_some());
            h.own_file(0, Pick(0));
            node.look_at_files().await.unwrap();
            assert_eq!(file().lies, Some(PathState::There));
            h.look_at_films(0).await;
            assert!(h.features.films.open[0].player.is_some());
            h.features.films.close(seed).await;
            h.disconnect(&mut Trace::default()).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// HEGEL_SEED=1024385907996 LALIA_BATCH=10. The same film is named
/// twice. Only the first read finds out that the original was replaced.
#[test]
fn play_again_after_the_first_wrong_piece() {
    evidence::fixed(|| {
        worker::run(async {
            let dir = tempfile::tempdir().unwrap();
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            h.features.keeps = Pick(1 << h.peers[0].seed);
            h.connect().await;
            for i in 0..2 {
                h.post_file(i, Channel, &mut Seen::default()).await;
            }
            h.drain(0).await;
            h.disconnect(&mut Trace::default()).await;
            let node = h.peers[0].node.clone();
            let key = h.peers[1].node.file_table().unwrap()[0].key.clone();
            let named = h.features.shown_files(&h.peers[0]);
            let keys: Vec<_> = named.keys().map(|item| files::key(item, 0)).collect();
            let pick = match &keys[..] {
                [a, _] if a == &key => Pick(1),
                [_, b] if b == &key => Pick(4),
                _ => panic!("{keys:?}"),
            };
            h.want_file(0, key.clone(), None).await;
            let file = || row(&node, &key).unwrap();
            assert!(!file().stored);
            assert_eq!(file().lies, Some(PathState::There));
            h.own_file(0, Pick(2));
            h.play_film(0, pick).await;
            assert!(h.features.films.open.is_empty());
            assert_eq!(file().bytes, Bytes::Wanted);
            assert_eq!(file().lies, Some(PathState::Changed));
            assert!(!file().stored);

            // Make the second click ask anew. Even after it has registered
            // the request, it must get no socket before Cancel answers it.
            h.cancel_file(0, key.clone()).await;
            assert_eq!(file().bytes, Bytes::Gone);
            h.play_film(0, pick).await;
            h.files_rest().await;
            assert_eq!(file().bytes, Bytes::Wanted);
            let mut second = h.features.films.open.pop().unwrap();
            assert_eq!(second.key, key);
            let pending = second.waits.take().expect("the second Play must wait");
            assert!(!pending.is_finished(), "the second Play got a socket");
            h.cancel_file(0, key.clone()).await;
            let answer = waits("Cancel after a wrong piece", pending).await.unwrap();
            assert!(answer.unwrap().is_none(), "the second Play got a socket");

            // HEGEL_SEED=823065380226 LALIA_BATCH=3 history 5. Closing
            // forgets failed proofs, not the replacement on disk. After
            // another look even the new player must reject its first piece.
            drop(node);
            h.restart(0, &mut Trace::default()).await;
            let node = h.peers[0].node.clone();
            let file = || row(&node, &key).unwrap();
            h.want_file(0, key.clone(), None).await;
            node.look_at_files().await.unwrap();
            h.files_rest().await;
            assert_eq!(file().lies, Some(PathState::There));
            assert!(!file().stored);
            h.play_film(0, pick).await;
            assert!(h.features.films.open.is_empty());
            assert_eq!(file().bytes, Bytes::Wanted);
            assert_eq!(file().lies, Some(PathState::Changed));

            h.own_file(0, Pick(0));
            node.look_at_files().await.unwrap();
            assert_eq!(file().lies, Some(PathState::There));
            h.play_film(0, pick).await;
            assert!(h.features.films.open[0].player.is_some());
            h.features.films.close(h.peers[0].seed).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}

/// Films that are open, or still wanted, when their device loses its rights.
/// All other clicks on Play come after that part of the history.
pub(super) fn draw(changes: &mut Vec<Change>, tc: &hegel::TestCase) {
    let removal = changes.iter().enumerate().find_map(|(at, change)| {
        let Change::RemoveWriter(i, _) = change else {
            return None;
        };
        Some((at, *i))
    });
    let Some((at, i)) = removal else {
        return;
    };
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
        changes.insert(at, Change::Play(i, Pick(tc.draw(gs::integers()))));
    }
}

impl History {
    /// An unnamed partial needs a Play of this very attachment and a
    /// surviving right to it, independent of the file table and cache.
    pub(super) fn played_files(&self, i: usize) -> BTreeSet<BlobHash> {
        let p = &self.peers[i];
        let Some(played) = self.features.films.played.get(&p.seed) else {
            return BTreeSet::new();
        };
        let named = self.features.shown_files(p);
        played
            .iter()
            .filter_map(|(key, &content)| {
                let reads = p.model.head.active(p.seed) && self.may_read(i, key.chat);
                (reads && is_named(&named, key, content)).then_some(content.0)
            })
            .collect()
    }

    /// Play, and sometimes Cancel before the screen shows the download.
    pub(super) async fn play_film(&mut self, i: usize, mut pick: Pick) {
        if i >= self.peers.len() {
            first::note(format_args!("skipped: no peer {i}"));
            return;
        }
        let mut named = self.features.shown_files(&self.peers[i]);
        named.retain(|item, _| self.may_read(i, item.0));
        let all: Vec<_> = named
            .iter()
            .flat_map(|(item, files)| {
                let names = files.iter().enumerate();
                names.map(|(part, file)| (key(item, part), file.clone()))
            })
            .collect();
        let cancel = pick.next(3) == 0;
        let Some((key, file)) = pick.of(&all) else {
            first::note(format_args!("skipped: no film"));
            return;
        };
        first::target(i, format_args!("play {key:?} cancel={cancel}"));
        let p = &self.peers[i];
        let node = p.node.clone();
        let mut changed = node.watch_files();
        let mut refused = p.failures();
        let content = (file.blob_hash, file.size);
        self.features
            .films
            .played
            .entry(p.seed)
            .or_default()
            .insert(key.clone(), content);
        let mut film = self.features.films.click(p, &key);
        // The click has done its work once the table has the row.
        loop {
            // Keep a wake that arrives between the read and the wait.
            changed.borrow_and_update();
            if film_row(&node, &key, content).is_some() {
                break;
            }
            if film.is_finished() {
                let answer = film.await.unwrap();
                if by_disk(p, refused, &answer) {
                    self.features.seen.count(REFUSED);
                    refused = p.failures();
                    film = self.features.films.click(p, &key);
                    continue;
                }
                film = spawn(async move { answer });
                break;
            }
            tokio::select! {
                next = waits("a click on Play", changed.changed()) => next.unwrap(),
                answer = &mut film => film = spawn(async move { answer.unwrap() }),
            }
        }
        if film_row(&node, &key, content).is_some() {
            let hash = file.blob_hash;
            self.features.ways.get_mut().had(node.device_id(), hash);
            self.features.files.entry(p.seed).or_default().play(&key);
        }
        self.features.films.open.push(Film {
            seed: p.seed,
            key: key.clone(),
            content,
            waits: Some(film),
            player: None,
            gone: None,
            lost: lost(p, &key),
            refused,
            cancelled: false,
            first_read: Some(file.name),
        });
        if cancel {
            self.cancel_file(i, key).await;
        }
        self.look_at_films(i).await;
    }

    /// What every player of this device has, against the table. A change counts
    /// from its commit, so this never waits for the driver to hear of it.
    pub(super) async fn look_at_films(&mut self, i: usize) {
        let p = &self.peers[i];
        let seen = &self.features.seen;
        for mut film in std::mem::take(&mut self.features.films.open) {
            if film.seed != p.seed {
                self.features.films.open.push(film);
                continue;
            }
            let touched = film.touched(p);
            let original = || film_row(&p.node, &film.key, film.content);
            let named = || is_named(&self.features.shown_files(p), &film.key, film.content);
            if let Some(waits) = &mut film.waits {
                let Some(answer) = ended(p, &film.key, film.content, waits).await else {
                    seen.count(WAITS);
                    self.features.films.open.push(film);
                    continue;
                };
                film.waits = None;
                if by_disk(p, film.refused, &answer) {
                    film.refused = p.failures();
                    film.waits = Some(self.features.films.click(p, &film.key));
                    seen.count(REFUSED);
                    self.features.films.open.push(film);
                    continue;
                }
                match answer {
                    Ok(Some(player)) => {
                        seen.count(OPENED);
                        let content = player.content;
                        film.player = Some(player);
                        let (node, key) = (p.node.clone(), film.key.clone());
                        let gone = async move { node.film_gone(&key, Some(content)).await };
                        film.gone = Some(spawn(gone));
                    }
                    Ok(None) => {
                        let lost = match original() {
                            Some(row) => row.bytes == Bytes::Barred,
                            None => !named(),
                        };
                        assert!(lost || touched, "gave up: {}", state(p, &film.key));
                        seen.many(CANCELLED, usize::from(film.cancelled));
                        continue;
                    }
                    Err(reason) => {
                        assert_eq!(reason, NO_ROOM);
                        seen.count(DENIED);
                        continue;
                    }
                }
            }
            // The devices go on meanwhile, so the row can change during a read.
            let loads =
                |row: &Option<FileRow>| row.as_ref().is_some_and(|r| r.bytes == Bytes::Wanted);
            let plays = |row: &Option<FileRow>| {
                loads(row) || row.as_ref().is_some_and(|r| r.bytes.may_be_read())
            };
            // Seed 145, batch 7, history 16: a read error closes the socket
            // and can release the last watch. Keep it through both checks,
            // or the driver may rightly drop an unfinished download first.
            let watch = p.node.hold_open_film(&film.key);
            let before = original();
            let mut rooms = ROOMS.into_iter();
            let reads = rooms.any(|r| r.a() == film.key.chat && p.model.reads(r, p.seed));
            assert!(reads || !plays(&before), "plays a lost chat: {before:?}");
            let len = usize::try_from(film.content.1).unwrap();
            let swapped = film.first_read.take().is_some_and(|name| {
                self.features
                    .ways
                    .borrow_mut()
                    .first_read_after_swap(p, film.content.0, &name)
            });
            let player = film.player.as_mut().unwrap();
            let bytes = read(player, len).await;
            let row = original();
            if let Some((bytes, whole)) = &bytes {
                // An empty film has no piece that could be refused.
                let refused = len != 0 && !plays(&before) && !plays(&row);
                assert!(!refused, "still plays: {before:?} {row:?}");
                if *whole {
                    let ways = self.features.ways.borrow();
                    assert_eq!(bytes, ways.content_of(film.content.0), "{row:?}");
                } else {
                    assert!(loads(&before), "waits for what is here: {before:?}");
                    seen.count(LOADS);
                }
            }
            let here =
                |row: &Option<FileRow>| row.as_ref().is_some_and(|r| r.bytes != Bytes::Barred);
            if here(&before) && here(&row) {
                let gone = film.gone.as_ref().unwrap();
                assert!(
                    touched || !gone.is_finished(),
                    "gone: {}",
                    state(p, &film.key)
                );
            }
            drop(watch);
            if plays(&before) && plays(&row) {
                if bytes.is_some() {
                    self.features.films.open.push(film);
                    continue;
                }
                // A new Play or Save can want the bytes again without
                // making the old player's original readable.
                let displaced = |r: &FileRow| {
                    r.bytes == Bytes::Wanted && r.lies == Some(PathState::Changed) && !r.stored
                };
                let found = swapped
                    && before
                        .as_ref()
                        .is_some_and(|r| r.lies == Some(PathState::There) && !r.stored)
                    && row.as_ref().is_some_and(displaced);
                if found || (player.moved && before.iter().chain(&row).any(displaced)) {
                    seen.count(LOST);
                    continue;
                }
                let fails = self.features.ways.borrow().unread.contains(&p.seed);
                assert!(fails, "stopped, touched {touched}: {}", state(p, &film.key));
                // The person tries again, and the device can read it then.
                film.player = None;
                film.refused = p.failures();
                film.waits = Some(self.features.films.click(p, &film.key));
                film.gone = None;
                film.lost = lost(p, &film.key);
                seen.count(UNREAD);
                self.features.films.open.push(film);
                continue;
            }
            if here(&row) {
                // The device lost the bytes, and the player hears it.
                seen.count(LOST);
                continue;
            }
            let gone = film.gone.take().unwrap();
            waits("a film that is gone", gone).await.unwrap().unwrap();
            match row {
                Some(_) => seen.count(BARRED),
                None => {
                    // Room is never made with the file of an open film.
                    assert!(!named(), "lost its row: {}", state(p, &film.key));
                    seen.count(DELETED);
                }
            }
        }
    }
}
