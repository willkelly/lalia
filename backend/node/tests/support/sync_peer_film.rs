//! Films that a person opens while the history goes on. A film can be read
//! exactly as long as its row can, or as its bytes come, and whoever waits for
//! one hears the end.
#[path = "film_stream.rs"]
mod film_stream;

use super::features::Pick;
use super::files::{NO_ROOM, content_of, key};
use super::worker::{waits, waits_or};
use super::*;
use lalia_core::{Bytes, FileKey, FileRow};
use lalia_node::film::{FilmSource, Loaded};
use lalia_proto::ids::BlobHash;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;

/// The stream, and what the core says of the loading.
struct Player(film_stream::Stream, watch::Receiver<Loaded>);

type Answer = Result<Option<Player>, String>;
/// It holds the node, so it must end with the film.
type Task<T> = AbortOnDropHandle<T>;

/// One click on Play.
struct Film {
    seed: u8,
    key: FileKey,
    file: BlobHash,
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
}

impl Films {
    /// The app closes, and every player with it. An ended task lets go of the
    /// node only at its next turn, so this waits for it.
    pub async fn close(&mut self, seed: u8) {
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
    pub async fn playing(&self, p: &Peer) -> Vec<FileKey> {
        let mut playing = Vec::new();
        for film in self.open.iter().filter(|film| film.seed == p.seed) {
            let opened = film.gone.is_some() && !film.touched(p);
            if opened && p.node.may_play(&film.key).await.unwrap() {
                playing.push(film.key.clone());
            }
        }
        playing
    }

    /// The device has closed, and nobody stops the tasks: each of them has to
    /// hear it and to let go of the node. The person is told so of a film that
    /// played until then, unless its rights went first. One that does not hear
    /// it is found by the watch.
    pub async fn end(&mut self, p: &Peer, playing: &[FileKey], seen: &Seen) {
        for film in self.open.extract_if(.., |film| film.seed == p.seed) {
            if let Some(task) = film.waits {
                let answer = waits("a click on Play at a closed device", task).await;
                drop(answer.unwrap());
            }
            if let Some(task) = film.gone {
                let end = waits("a film of a closed device", task).await.unwrap();
                if playing.contains(&film.key) {
                    match end {
                        Err(_) => seen.count(CLOSED),
                        Ok(()) => assert!(
                            row(&p.node, &film.key).is_none_or(|r| r.bytes == Bytes::Barred),
                            "a closed device says that its film is gone"
                        ),
                    }
                }
            }
        }
    }

    pub fn is_open(&self, seed: u8, key: &FileKey, hash: BlobHash) -> bool {
        self.open.iter().any(|film| {
            film.seed == seed && film.key == *key && film.file == hash && !film.cancelled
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
    let Player(player, loaded) = player;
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

async fn open(node: &Arc<Node>, key: &FileKey) -> Answer {
    let film = node.film_when_here(key).await.map_err(|e| e.to_string())?;
    Ok(film.map(|film| {
        let loaded = film.loaded();
        Player(film_stream::open(film), loaded)
    }))
}

/// One click on Play, in a task: the history goes on meanwhile.
fn click(p: &Peer, key: &FileKey) -> Task<Answer> {
    let (node, key) = (p.node.clone(), key.clone());
    spawn(async move { open(&node, &key).await })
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
async fn ended(p: &Peer, key: &FileKey, film: &mut Task<Answer>) -> Option<Answer> {
    let mut changed = p.node.watch_files();
    loop {
        changed.borrow_and_update();
        let row = row(&p.node, key);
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

/// Whether an item of this device names the file.
fn is_named(kit: &super::features::Kit, p: &Peer, file: &FileKey) -> bool {
    let named = kit.shown_files(p);
    let mut keys = named
        .iter()
        .flat_map(|(item, files)| (0..files.len()).map(move |part| key(item, part)));
    keys.any(|key| key == *file)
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
        let mut film = click(p, &key);
        // The click has done its work once the table has the row.
        while row(&node, &key).is_none() {
            changed.borrow_and_update();
            if film.is_finished() {
                let answer = film.await.unwrap();
                if by_disk(p, refused, &answer) {
                    self.features.seen.count(REFUSED);
                    refused = p.failures();
                    film = click(p, &key);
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
        if row(&node, &key).is_some() {
            let hash = file.blob_hash;
            self.features.ways.get_mut().had(node.device_id(), hash);
            self.features.files.entry(p.seed).or_default().play(&key);
        }
        self.features.films.open.push(Film {
            seed: p.seed,
            key: key.clone(),
            file: file.blob_hash,
            waits: Some(film),
            player: None,
            gone: None,
            lost: lost(p, &key),
            refused,
            cancelled: false,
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
            if let Some(waits) = &mut film.waits {
                let Some(answer) = ended(p, &film.key, waits).await else {
                    seen.count(WAITS);
                    self.features.films.open.push(film);
                    continue;
                };
                film.waits = None;
                if by_disk(p, film.refused, &answer) {
                    film.refused = p.failures();
                    film.waits = Some(click(p, &film.key));
                    seen.count(REFUSED);
                    self.features.films.open.push(film);
                    continue;
                }
                match answer {
                    Ok(Some(player)) => {
                        seen.count(OPENED);
                        film.player = Some(player);
                        let (node, key) = (p.node.clone(), film.key.clone());
                        let gone = async move { node.film_gone(&key).await };
                        film.gone = Some(spawn(gone));
                    }
                    Ok(None) => {
                        let row = row(&p.node, &film.key);
                        let lost = match row {
                            Some(row) => row.bytes == Bytes::Barred,
                            None => !is_named(&self.features, p, &film.key),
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
            let before = row(&p.node, &film.key);
            let mut rooms = ROOMS.into_iter();
            let reads = rooms.any(|r| r.a() == film.key.chat && p.model.reads(r, p.seed));
            assert!(reads || !plays(&before), "plays a lost chat: {before:?}");
            let all = content_of(film.file);
            let bytes = read(film.player.as_mut().unwrap(), all.len()).await;
            let row = row(&p.node, &film.key);
            if let Some((bytes, whole)) = &bytes {
                // An empty film has no piece that could be refused.
                let refused = !all.is_empty() && !plays(&before) && !plays(&row);
                assert!(!refused, "still plays: {before:?} {row:?}");
                if *whole {
                    assert_eq!(*bytes, all, "{row:?}");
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
            if plays(&before) && plays(&row) {
                if bytes.is_some() {
                    self.features.films.open.push(film);
                    continue;
                }
                let fails = self.features.ways.borrow().unread.contains(&p.seed);
                assert!(fails, "stopped, touched {touched}: {}", state(p, &film.key));
                // The person tries again, and the device can read it then.
                film.player = None;
                film.refused = p.failures();
                film.waits = Some(click(p, &film.key));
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
                    let named = is_named(&self.features, p, &film.key);
                    assert!(!named, "lost its row: {}", state(p, &film.key));
                    seen.count(DELETED);
                }
            }
        }
    }
}
