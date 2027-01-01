//! A film plays while it is still being loaded (`doc/design/watch-together.md`
//! 4.1), over real nodes. One or two devices have it, and the test decides how
//! many pieces of it come. The peer history drains transfers between steps;
//! here a second player can come and go while the first read is blocked.
#[path = "support/film_stream.rs"]
mod film_stream;
#[allow(dead_code, reason = "used by other tests")]
#[path = "support/gated_node.rs"]
mod gated_node;
#[path = "../../test_common.rs"]
mod test_common;
#[allow(dead_code, reason = "used by other tests")]
#[path = "support/worker.rs"]
mod worker;

use gated_node::{Device, Loss, network};
use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_core::Bytes;
use lalia_node::film::{FilmSource, Loaded};
use lalia_node::sync::files::FileState;
use lalia_node::{
    Asked, AttachmentRef, AudienceId, ChatCommand, ChatFeature, CommandOutcome, CommandRequest,
    FeatureLabel, FileKey, FileRow, SignedEnvelope,
};
use lalia_proto::ids::BlobHash;
use lalia_proto::link::State;
use lalia_proto::roster::{AudienceKind, Role};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;
use test_common::{TestRosterBuilder, seed_aud};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

const PIECE: u64 = 16 << 10;
/// So far behind the place of the fetch a read only waits.
const NEAR: u64 = 64;
/// A request has more to say than its pieces: that it begins and that it ends.
const SLACK: u64 = 24;
/// Only a broken build takes this long.
const LIMIT: Duration = Duration::from_secs(20);

/// Large enough that a jump leaves a part behind that is not here.
static FILM: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut film = vec![0; 5 * (1 << 20) + 123];
    blake3::Hasher::new().finalize_xof().fill(&mut film);
    film
});

fn size() -> u64 {
    FILM.len() as u64
}

fn chats() -> [AudienceId; 2] {
    [1, 2].map(seed_aud)
}

fn roster(version: u64, watches: bool) -> SignedEnvelope {
    let mut roster = TestRosterBuilder::new(network(), 250).version(version);
    for seed in 1..=3 {
        roster = roster
            .member(seed, Role::Member, true)
            .device(seed, seed, true);
    }
    let members: &[u8] = if watches { &[1, 2, 3] } else { &[1, 2] };
    roster
        .audience(seed_aud(1), AudienceKind::Channel, members)
        .audience(seed_aud(2), AudienceKind::Channel, &[1, 2, 3])
        .sign()
}

#[derive(Clone, Copy, Debug)]
enum Op {
    /// A click on Play in one of the two chats. It ends the film before it.
    Open(usize),
    /// Another player reads the start during a seek, then closes.
    Together(u64),
    /// Backwards seeks. Each answer needs a fresh range request.
    Backwards(u64),
    /// The giver disappears during a read.
    HandOver(u64),
    /// Only the first chat has given anything.
    OtherChat,
    /// The player reads so many bytes at a place, and gets them.
    Read(u64, u32),
    /// It stops waiting for them.
    GiveUp(u64, u32),
    /// So many jumps, each one before the last has ended.
    Restless(u64),
    /// A fresh film and 65 interrupted reads, all beyond the first pieces.
    Interrupted,
    Close,
    /// The film is closed and opened again.
    Reopen,
    Download(usize),
    Cancel(usize),
    Restart,
    /// One of those that have the film.
    GiverRestarts(usize),
    /// So many pieces come, and nobody reads.
    Come(u64),
}

fn draw(tc: &TestCase, both: bool) -> (usize, Vec<Op>) {
    let below = |n: u64| tc.draw(gs::integers::<u64>().max_value(n - 1));
    let read = || {
        let at = below(size());
        let len = [1, 1000, 1 << 16, 1 << 20][below(4) as usize].min(size() - at);
        (at, u32::try_from(len).unwrap())
    };
    let chat = || usize::from(below(4) == 0);
    let first = chat();
    let mut ops = vec![Op::Open(first)];
    match below(6) {
        0 => ops.push(Op::Backwards(65 + below(12))),
        1 => ops.push(Op::OtherChat),
        2 | 3 if both => ops.push(Op::HandOver((2 << 20) + below(1 << 20))),
        2..=4 => ops.push(Op::Together((3 << 20) + below(1 << 20))),
        _ => ops.push(Op::Restless(65 + below(12))),
    }
    let active = if matches!(ops[1], Op::OtherChat) {
        1 - first
    } else {
        first
    };
    match below(5) {
        0 => ops.push(Op::Cancel(active)),
        1 => ops.push(Op::Reopen),
        2 => ops.push(Op::Restart),
        3 => ops.extend([Op::Download(active), Op::Close, Op::Restart]),
        _ => {}
    }
    ops.extend((0..below(10)).map(|_| match below(24) {
        0..=2 => Op::Open(chat()),
        3..=8 => {
            let (at, len) = read();
            Op::Read(at, len)
        }
        9..=11 => {
            let (at, len) = read();
            Op::GiveUp(at, len)
        }
        12 => Op::Restless(60 + below(20)),
        13 | 14 => Op::Close,
        15 | 16 => Op::Reopen,
        17 => Op::Download(chat()),
        18 => Op::Cancel(chat()),
        19 | 20 => Op::Restart,
        21 => Op::GiverRestarts(below(2) as usize),
        _ => Op::Come(below(40)),
    }));
    (first, ops)
}

struct Film {
    chat: usize,
    player: film_stream::Stream,
    loaded: watch::Receiver<Loaded>,
}

struct World {
    givers: [Device; 2],
    away: Option<usize>,
    watcher: Device,
    film: Option<Film>,
    /// Asked for with Download in these chats.
    wanted: BTreeSet<usize>,
    /// Only the sender has all of it, and says so.
    alone: bool,
    /// So many pieces were allowed while the file was wanted in a chat. None:
    /// all of them.
    allowed: [Option<u64>; 2],
    /// So many bytes counted at the last look.
    counted: [u64; 2],
    seen: BTreeMap<&'static str, u32>,
}

type News = [watch::Receiver<u64>; 3];

async fn pass(from: &mut Device, to: &Device) {
    if let State::Waiting { due_ms } = from.contact(to) {
        from.advance(due_ms.max(from.now()));
    }
    if let Some(dial) = from.asked(to.id) {
        dial.go(to, Loss::None).await;
    }
}

fn key(device: &Device, chat: usize) -> Option<FileKey> {
    let rows = device.node.file_table().unwrap().into_iter();
    let mut keys = rows.map(|row| row.key);
    keys.find(|key| key.chat == chats()[chat] && !key.item.is_empty())
}

impl World {
    /// The other one has it too if `both`.
    async fn new(dir: &Path, both: bool, first: usize) -> Self {
        Self::with_addresses(dir, both, first, [std::net::Ipv4Addr::LOCALHOST; 3]).await
    }

    async fn with_addresses(
        dir: &Path,
        both: bool,
        first: usize,
        ips: [std::net::Ipv4Addr; 3],
    ) -> Self {
        let mut devices = Vec::new();
        for seed in 1..=3 {
            let dir = dir.join(seed.to_string());
            std::fs::create_dir(&dir).unwrap();
            let device = Device::open_at(seed, &dir, ips[usize::from(seed - 1)]).await;
            device.apply(&roster(1, true)).await;
            devices.push(device);
        }
        let [a, b, watcher] = <[Device; 3]>::try_from(devices).ok().unwrap();
        let path = dir.join("film.mkv");
        std::fs::write(&path, &*FILM).unwrap();
        // Only a file shared from its place can say "Only on this computer".
        a.node.set_files_stay(true);
        for chat in chats() {
            let number = a.node.next_draft_file().await.unwrap();
            let added =
                a.node
                    .add_draft_file(number, chat, FeatureLabel::Chat, path.clone(), false);
            let (file, _) = added.await.unwrap().unwrap();
            let command = ChatCommand::Post {
                label: Default::default(),
                text: String::new(),
                reply_to: None,
                requested_ms: None,
                attachments: Some(vec![AttachmentRef {
                    blob_hash: file.hash,
                    size: file.size,
                    name: file.name,
                    mime: None,
                    blind_ref: None,
                    width: None,
                    height: None,
                }]),
                link_preview: None,
                mentioned_member_ids: None,
                poll: None,
            };
            let request = CommandRequest {
                chat,
                action_id: "post".to_owned(),
                base_nr: None,
                base_fingerprint: None,
                explicit_event_id: None,
                command,
            };
            let done = a.node.command_with::<ChatFeature>(request, vec![number]);
            assert!(matches!(done.await.unwrap(), CommandOutcome::Done { .. }));
        }
        let mut world = Self {
            givers: [a, b],
            away: None,
            watcher,
            film: None,
            wanted: BTreeSet::new(),
            alone: false,
            allowed: [Some(0); 2],
            counted: [0; 2],
            seen: BTreeMap::new(),
        };
        world.meet();
        let named = |w: &Self| (0..2).all(|chat| key(&w.givers[0], chat).is_some());
        world.until("the sender has its rows", named).await;
        let keys = [first, 1 - first].map(|chat| world.film_key(chat));
        let node = world.givers[1].node.clone();
        for key in keys {
            let shown = |w: &Self| {
                let devices = [&w.givers[1], &w.watcher];
                devices.iter().all(|d| !d.shown(key.chat).is_empty())
            };
            world.until("the message comes", shown).await;
            if both {
                assert_eq!(node.want_file(key, None).await.unwrap(), Asked::Done);
                // The second copy may only be offered through the chat it
                // came through. Let it come through the one we will open.
                world
                    .until("the second giver can offer the film", |_| {
                        let rows = node.file_table().unwrap();
                        rows.iter()
                            .any(|row| row.key.chat == chats()[first] && row.bytes == Bytes::Here)
                    })
                    .await;
            }
        }
        let has = |w: &Self| {
            let rows = w.givers[1].node.file_table().unwrap();
            rows.len() == 2 * usize::from(both) && rows.iter().all(|row| row.bytes.may_be_read())
        };
        world.until("the other one has it too", has).await;
        world.alone = !both;
        world.watcher.node.let_come(Some(0));
        world
    }

    fn meet(&self) {
        let [a, b] = &self.givers;
        for (from, to) in [(b, a), (&self.watcher, a), (&self.watcher, b)] {
            from.knows(to);
        }
    }

    fn see(&mut self, what: &'static str) {
        *self.seen.entry(what).or_default() += 1;
    }

    /// What has changed since then is news.
    fn news(&self) -> News {
        let [a, b] = &self.givers;
        [&self.watcher, a, b].map(|device| device.node.watch_files())
    }

    /// The devices go on until one of them has something new.
    async fn step(&mut self, files: &mut News) {
        let [files, sender, other] = files;
        let [a, b] = &mut self.givers;
        let w = &mut self.watcher;
        pass(b, a).await;
        pass(a, b).await;
        if self.away != Some(0) {
            pass(w, a).await;
            pass(a, w).await;
        }
        if self.away != Some(1) {
            pass(w, b).await;
            pass(b, w).await;
        }
        tokio::select! {
            () = a.changed() => {}
            () = b.changed() => {}
            () = w.changed() => {}
            r = files.changed() => r.unwrap(),
            r = sender.changed() => r.unwrap(),
            r = other.changed() => r.unwrap(),
        }
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let mut news = self.news();
        let ends = tokio::time::timeout(LIMIT, async {
            while !done(self) {
                self.step(&mut news).await;
            }
        });
        let ended = ends.await.is_ok();
        assert!(ended, "never: {what}: {}", self.state());
    }

    /// The devices go on while this is on its way.
    async fn during<T>(&mut self, what: &str, future: impl Future<Output = T>) -> T {
        let mut news = self.news();
        let done = tokio::time::timeout(LIMIT, async {
            tokio::pin!(future);
            loop {
                tokio::select! {
                    done = &mut future => return done,
                    () = self.step(&mut news) => {}
                }
            }
        });
        let done = done.await;
        done.unwrap_or_else(|_| panic!("never: {what}: {}", self.state()))
    }

    fn state(&self) -> String {
        let files = |device: &Device| -> Vec<_> {
            let files = device.node.files(&chats()).into_iter();
            files.map(|(row, state)| (row.bytes, state)).collect()
        };
        let files = [&self.watcher, &self.givers[1]].map(files);
        let loaded = self.film.as_ref().map(|f| f.loaded.borrow().clone());
        format!("{files:?}, {loaded:?}, allowed {:?}", self.allowed)
    }

    fn row(&self, chat: usize) -> Option<FileRow> {
        let rows = self.watcher.node.file_table().unwrap().into_iter();
        let mut rows = rows.filter(|row| row.key.chat == chats()[chat]);
        rows.next()
    }

    fn is_wanted(&self, chat: usize) -> bool {
        self.row(chat).is_some_and(|row| row.bytes == Bytes::Wanted)
    }

    fn is_here(&self) -> bool {
        (0..2).any(|chat| self.row(chat).is_some_and(|row| row.bytes.may_be_read()))
    }

    /// This one is counted too: it is asked for next.
    fn let_come(&mut self, pieces: Option<u64>, next: Option<usize>) {
        for chat in 0..2 {
            if self.is_wanted(chat) || next == Some(chat) {
                let sum = self.allowed[chat].zip(pieces);
                self.allowed[chat] = sum.map(|(all, more)| all + more);
            }
        }
        self.watcher.node.let_come(pieces);
    }

    fn film_key(&self, chat: usize) -> FileKey {
        key(&self.givers[0], chat).unwrap()
    }

    async fn open(&mut self, chat: usize, pieces: u64) {
        self.close().await;
        self.let_come(Some(pieces), Some(chat));
        let (node, key) = (self.watcher.node.clone(), self.film_key(chat));
        let film = self
            .during("a film opens", node.film_when_here(&key, 1))
            .await;
        let film = film.unwrap().unwrap();
        assert_eq!(film.size(), size());
        if self.is_wanted(chat) {
            self.see("opened before all of it was here");
        }
        let loaded = film.loaded();
        assert!(loaded.borrow().ahead(size()).end >= PIECE);
        assert!(!loaded.borrow().waits);
        self.film = Some(Film {
            chat,
            player: film_stream::open(film),
            loaded,
        });
    }

    async fn close(&mut self) {
        let Some(film) = self.film.take() else { return };
        self.watcher.node.let_come(Some(0));
        let chat = film.chat;
        drop(film);
        if !self.wanted.contains(&chat) {
            self.until("the wish ends with the film", |w| !w.is_wanted(chat))
                .await;
            let ended = self.row(chat).is_none();
            let key = self.film_key(chat);
            assert!(self.watcher.node.posted_name(&key).await.unwrap().is_some());
            assert!(
                self.watcher.node.may_play(&key).await.unwrap(),
                "closing a player did not delete its message"
            );
            self.see(if ended {
                "a wish that ended with its film"
            } else {
                "a film that was here at its end"
            });
        }
    }

    async fn ask(&mut self, at: u64, len: u32) {
        let mut question = at.to_le_bytes().to_vec();
        question.extend(len.to_le_bytes());
        let film = self.film.as_mut().unwrap();
        film.player.write_all(&question).await.unwrap();
    }

    async fn answer(&mut self, len: u32) -> Vec<u8> {
        let mut film = self.film.take().unwrap();
        let mut bytes = vec![0; len as usize];
        let read = film.player.read_exact(&mut bytes);
        let mut news = self.news();
        let read = tokio::time::timeout(LIMIT, async {
            tokio::pin!(read);
            loop {
                tokio::select! {
                    read = &mut read => return read,
                    () = self.step(&mut news) => {
                        for (_, state) in self.watcher.node.files(&chats()) {
                            assert_ne!(state, FileState::Mismatch, "blamed a good giver");
                        }
                    }
                }
            }
        });
        let read = read.await;
        self.film = Some(film);
        match read {
            Ok(read) => read.expect("a waiting player lost its read"),
            Err(_) => panic!("a read waits: {}", self.state()),
        };
        bytes
    }

    /// Wait for the read to set its aim before letting more pieces come.
    /// Some may be on the way already, so it can also answer at once.
    async fn begin_read(&mut self, at: u64, len: u32) -> Option<Vec<u8>> {
        self.let_come(Some(0), None);
        self.ask(at, len).await;
        let film = self.film.as_mut().unwrap();
        let mut loaded = film.loaded.clone();
        let mut answer = vec![0; len as usize];
        let first = tokio::time::timeout(LIMIT, async {
            tokio::select! {
                waits = loaded.wait_for(|loaded| loaded.waits) => { waits.unwrap(); 0 }
                read = film.player.read(&mut answer) => {
                    let got = read.unwrap();
                    assert_ne!(got, 0, "the player lost the film");
                    got
                }
            }
        });
        let got = first.await.expect("neither an answer nor a wait");
        if got == 0 {
            return None;
        }
        film.player.read_exact(&mut answer[got..]).await.unwrap();
        Some(answer)
    }

    /// The bytes come before others that the player does not need.
    async fn read(&mut self, at: u64, len: u32) {
        if self.film.is_none() {
            return;
        }
        let answer = if let Some(bytes) = self.begin_read(at, len).await {
            bytes
        } else {
            // Both could be on their way; then nobody says which goes first.
            let one = !(self.is_wanted(0) && self.is_wanted(1));
            let needed = u64::from(len).div_ceil(PIECE) + 1;
            self.let_come(one.then_some(NEAR + needed + SLACK), None);
            let bytes = self.answer(len).await;
            self.see("a read went on as its bytes came");
            bytes
        };
        assert!(answer == FILM[at as usize..][..len as usize], "wrong bytes");
        self.see("read");
        self.let_come(Some(0), None);
    }

    async fn give_up(&mut self, at: u64, len: u32) -> bool {
        let ready = self.begin_read(at, len).await;
        let waits = ready.is_none();
        let answer = match ready {
            Some(bytes) => bytes,
            None => {
                let film = self.film.as_mut().unwrap();
                film.player.write_all(&[0; 12]).await.unwrap();
                self.answer(len).await
            }
        };
        let right = &FILM[at as usize..][..len as usize];
        assert!(
            answer == right || waits && answer.iter().all(|&b| b == 0),
            "wrong bytes"
        );
        waits
    }

    async fn restart(&mut self) {
        self.watcher.node.let_come(Some(0));
        let before = [0, 1].map(|chat| self.is_wanted(chat) && !self.wanted.contains(&chat));
        // Keep the socket open through shutdown. Closing first could remove
        // the row before the new process ever saw it.
        self.watcher.restart().await;
        self.film = None;
        self.watcher.node.let_come(Some(0));
        self.meet();
        self.watcher.node.files_loaded().await.unwrap();
        for chat in 0..2 {
            if self.wanted.contains(&chat) {
                assert!(self.row(chat).is_some(), "lost the download on restart");
                self.see("a download survived a restart");
            } else {
                assert!(!self.is_wanted(chat), "kept a watch from the last run");
            }
        }
        for watched in before {
            if watched {
                self.see("a film that was open at the end");
            }
        }
        self.counted = [0; 2];
    }

    fn giving(&self) -> Option<(usize, u64)> {
        let rows = self.watcher.node.files(&chats());
        rows.into_iter().find_map(|(_, state)| {
            let FileState::Fetching { from, done, .. } = state else {
                return None;
            };
            Some((self.givers.iter().position(|d| d.id == from)?, done))
        })
    }

    async fn hand_over(&mut self, at: u64) {
        // A piece beyond a hole cannot be recovered from the table, which
        // only remembers the contiguous prefix.
        let far = 4 << 20;
        assert!(self.begin_read(far, 1 << 16).await.is_none());
        self.let_come(Some(8), None);
        let bytes = self.answer(1 << 16).await;
        assert!(bytes == FILM[far as usize..][..1 << 16], "wrong bytes");
        self.until("pieces came after a seek", |w| {
            w.giving().is_some_and(|g| g.1 > 3 * PIECE)
        })
        .await;
        assert!(self.begin_read(at, 1).await.is_none());
        let (first, _) = self.giving().unwrap();
        let done = self.watcher.node.files_counted().await.unwrap()[0].1;
        assert!(done > 3 * PIECE, "no piece counted beyond the hole");
        self.away = Some(first);
        self.givers[first].restart().await;
        self.meet();
        self.until("the other giver took over", |w| {
            w.giving().is_some_and(|g| g.0 != first)
        })
        .await;
        // The store can already have buffered bytes from the old request.
        // Observe the new request before allowing its first piece through.
        let giver = self.givers[1 - first].id;
        let mut requests = self.watcher.node.file_requests();
        let next = requests.wait_for(|r| r.is_some_and(|(peer, ..)| peer == giver));
        let request = *self.during("the new giver was asked", next).await.unwrap();
        let hash = BlobHash::from_bytes(*blake3::hash(&FILM).as_bytes());
        assert_eq!(request, Some((giver, hash, at / PIECE * PIECE)), "aim lost");
        let kept = self.watcher.node.files_counted().await.unwrap();
        assert!(kept[0].1 >= done, "lost the first giver's pieces");
        self.let_come(Some(SLACK), None);
        assert_eq!(self.answer(1).await, FILM[at as usize..][..1]);
        self.away = None;
        self.see("another giver answered the waiting read");
    }

    async fn act(&mut self, op: Op) {
        match op {
            Op::Open(chat) => self.open(chat, 3).await,
            Op::HandOver(at) => self.hand_over(at).await,
            Op::OtherChat => {
                let other = 1 - self.film.as_ref().unwrap().chat;
                self.open(other, 0).await;
                self.ask(0, 1).await;
                assert_eq!(self.answer(1).await, FILM[..1]);
                let counted = self.watcher.node.files_counted().await.unwrap();
                assert_eq!(counted[0].1, 0, "credited the other chat");
                assert!(counted[0].2 > 0);
                self.see("read here without credit in another chat");
            }
            Op::Together(at) => {
                self.let_come(Some(0), None);
                self.ask(at, 1).await;
                let first = self.film.as_ref().unwrap();
                let chat = first.chat;
                let key = self.film_key(chat);
                let mut loaded = first.loaded.clone();
                self.during("the first player waits", loaded.wait_for(|l| l.waits))
                    .await
                    .unwrap();
                let node = self.watcher.node.clone();
                let open = node.film_when_here(&key, 2);
                let mut other = self
                    .during("another player opens", open)
                    .await
                    .unwrap()
                    .unwrap();
                let bytes = self.during("the start is here", other.read(0, 1)).await;
                assert_eq!(bytes.unwrap().as_ref(), &FILM[..1]);
                drop(other);
                self.let_come(Some(SLACK), None);
                assert_eq!(self.answer(1).await, FILM[at as usize..][..1]);
                assert!(self.is_wanted(chat));
                self.see("the first player kept its aim");
            }
            Op::Backwards(jumps) => {
                let dials = *self.watcher.file_connections.borrow();
                for n in 0..jumps {
                    let at = (5 << 20) - (n + 1) * PIECE;
                    assert!(self.begin_read(at, 1).await.is_none(), "already here");
                    self.let_come(Some(2), None);
                    assert_eq!(self.answer(1).await, FILM[at as usize..][..1]);
                }
                assert!(
                    *self.watcher.file_connections.borrow() > dials,
                    "more than 64 requests without a new connection"
                );
                self.see("more requests than one connection answers");
            }
            Op::Read(at, len) => self.read(at, len).await,
            Op::GiveUp(at, len) => {
                if self.film.is_some() && self.give_up(at, len).await {
                    self.see("given up");
                }
            }
            Op::Interrupted => {
                // Withhold the rest until every jump has actually waited.
                for n in 1..=65 {
                    let at = (5 << 20) - n * PIECE;
                    assert!(self.give_up(at, 1).await, "jump {n} did not wait");
                }
                self.see("more jumps than one connection answers");
                self.read(size() - 1, 1).await;
            }
            Op::Restless(jumps) => {
                if self.film.is_none() {
                    return;
                }
                let mut cut = 0;
                for n in 0..jumps {
                    // Each a little further, so that it is never here yet.
                    let at = n % 4 * (5 << 18) + n * PIECE;
                    cut += u32::from(self.give_up(at, 1).await);
                    self.let_come(Some(2), None);
                }
                if cut > 0 {
                    self.see("given up");
                }
                if cut > 60 {
                    self.see("more jumps than one connection answers");
                }
                self.read(size() - 1, 1).await;
            }
            Op::Close => self.close().await,
            Op::Reopen => {
                if let Some(chat) = self.film.as_ref().map(|film| film.chat) {
                    self.close().await;
                    // What had come is still here.
                    self.open(chat, 0).await;
                    self.ask(0, 1).await;
                    assert_eq!(self.answer(1).await, FILM[..1]);
                    self.see("opened again without a new piece");
                }
            }
            Op::Download(chat) => {
                let key = self.film_key(chat);
                let asked = self.watcher.node.want_file(key, None).await.unwrap();
                assert_eq!(asked, Asked::Done);
                self.wanted.insert(chat);
            }
            Op::Cancel(chat) => {
                let film = self.film.take_if(|film| film.chat == chat);
                let was_here = self.is_here();
                self.watcher
                    .node
                    .cancel_file(self.film_key(chat))
                    .await
                    .unwrap();
                self.wanted.remove(&chat);
                if let Some(mut film) = film {
                    let mut question = (size() - 1).to_le_bytes().to_vec();
                    question.extend(1_u32.to_le_bytes());
                    film.player.write_all(&question).await.unwrap();
                    let read = film.player.read_u8();
                    let read = self.during("a stopped film ends", read).await;
                    if was_here {
                        assert_eq!(read.unwrap(), FILM[FILM.len() - 1]);
                    } else if !self.is_here() {
                        read.unwrap_err();
                        self.see("a film without its download");
                    }
                }
            }
            Op::Restart => self.restart().await,
            Op::GiverRestarts(n) => {
                let giver = &mut self.givers[n];
                giver.restart().await;
                self.meet();
            }
            Op::Come(pieces) => {
                self.let_come(Some(pieces), None);
                self.watcher.node.files_loaded().await.unwrap();
            }
        }
    }

    /// What holds after every step.
    async fn check(&mut self) {
        self.watcher.node.files_loaded().await.unwrap();
        for chat in 0..2 {
            let row = self.row(chat);
            let open = self.film.as_ref().is_some_and(|film| film.chat == chat);
            if open || self.wanted.contains(&chat) {
                assert!(row.is_some(), "a wish is lost: {}", self.state());
            }
            let all = self.allowed[chat].map(|pieces| pieces * PIECE);
            if row.is_some_and(|row| row.bytes == Bytes::Here) {
                assert!(
                    all.is_none_or(|all| all >= size()),
                    "here without having come through this chat: {}",
                    self.state()
                );
            }
        }
        let counted = self.watcher.node.files_counted().await.unwrap();
        for (file, come, has) in counted {
            assert_eq!(
                file.hash,
                BlobHash::from_bytes(*blake3::hash(&FILM).as_bytes())
            );
            assert!(come <= has, "{come} bytes count, {has} are here");
            let chat = chats().iter().position(|c| *c == file.chat).unwrap();
            let all = self.allowed[chat].map(|pieces| pieces * PIECE);
            assert!(
                all.is_none_or(|all| come <= all),
                "{come} bytes count as come through chat {chat}: {}",
                self.state()
            );
            assert!(
                come >= self.counted[chat],
                "what had come is forgotten: {}",
                self.state()
            );
            self.counted[chat] = come;
        }
        for chat in 0..2 {
            if !self.is_wanted(chat) {
                self.counted[chat] = 0;
            }
        }
        for (row, state) in self.watcher.node.files(&chats()) {
            let blamed = matches!(state, FileState::Mismatch | FileState::StoreFault(_));
            assert!(!blamed, "{row:?}: {state:?}");
        }
        // Whoever asks for the last piece has all others.
        self.alone &= !self.is_here() && self.counted.iter().all(|&come| come + PIECE < size());
        if self.alone {
            for (row, state) in self.givers[0].node.files(&chats()) {
                assert_eq!(state, FileState::OnlyHere, "{row:?} was given in parts");
            }
        }
    }

    /// All that is still wanted comes, whatever came before.
    async fn end(&mut self) {
        self.let_come(None, None);
        self.until("all of it is here", |w| {
            (0..2).all(|chat| !w.is_wanted(chat))
        })
        .await;
        if self.is_here() {
            // The last bytes can arrive before the sender shows that it gave them.
            self.until("the sender says that it gave the film", |w| {
                let sender = &w.givers[0].node;
                let states = sender.files(&chats()).into_iter().map(|(_, state)| state);
                let alone = states.filter(|state| *state == FileState::OnlyHere).count();
                alone < 2
            })
            .await;
        }
        if self.film.is_some() {
            for at in [0, size() / 2, size() - 1] {
                self.ask(at, 1).await;
                assert_eq!(self.answer(1).await, FILM[at as usize..][..1]);
            }
        }
    }
}

const CAPTION: &[u8] = b"1\n00:00:02,000 --> 00:00:03,500\nThe bridge\n";

// Linux routes the whole of 127/8 through loopback. Give the two sources
// different addresses so they don't appear to share an outside line.
#[cfg(target_os = "linux")]
#[test]
fn two_givers_start_disjoint_ranges_before_either_delivers_a_piece() {
    shared_film(None);
}

#[cfg(target_os = "linux")]
enum Change {
    Lose(usize),
    Cancel,
    Revoke,
}

#[cfg(target_os = "linux")]
#[test]
fn cancelling_after_many_seeks_stops_both_givers() {
    shared_film(Some((18 << 20, Change::Cancel)));
}

#[cfg(target_os = "linux")]
#[test]
fn leaving_the_chat_stops_both_givers() {
    shared_film(Some((17 << 20, Change::Revoke)));
}

#[cfg(target_os = "linux")]
#[test]
fn a_seek_during_a_shared_download_survives_a_change_of_giver() {
    Hegel::new(|tc| {
        let offset = tc.draw(
            gs::integers::<u64>()
                .min_value(14 << 20)
                .max_value(19 << 20),
        );
        let lost = usize::from(tc.draw(gs::booleans()));
        shared_film(Some((offset, Change::Lose(lost))));
    })
    .settings(Settings::new().test_cases(6))
    .run();
}

#[cfg(target_os = "linux")]
fn shared_film(seek: Option<(u64, Change)>) {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let addresses = [1, 2, 3].map(|n| std::net::Ipv4Addr::new(127, 0, 0, n));
        let mut w = World::with_addresses(dir.path(), false, 0, addresses).await;
        let mut data = vec![0; (21 << 20) + 123];
        blake3::Hasher::new().finalize_xof().fill(&mut data);
        let row = post_file(&w.givers[0], dir.path(), "large.mkv", &data).await;
        w.until("both peers see the film", |w| {
            [&w.givers[1], &w.watcher]
                .iter()
                .all(|d| d.shown(row.key.chat).contains(&row.file.name))
        })
        .await;
        let taker = w.watcher.node.clone();
        let mut requests = taker.file_requests();
        let asked = taker.want_file(row.key.clone(), None).await.unwrap();
        assert_eq!(asked, Asked::Done);
        let first =
            requests.wait_for(|r| r.is_some_and(|(_, hash, at)| hash == row.file.hash && at == 0));
        let (giver, _, _) = w.during("the first range", first).await.unwrap().unwrap();
        assert_eq!(giver, w.givers[0].id);
        // Permits belong to the whole taker. Open while only the first
        // giver can spend them, so the prefix is certain to be here.
        let player = if let Some((offset, change)) = seek {
            taker.let_come(Some(3));
            let open = taker.film_when_here(&row.key, 1);
            let mut film = w
                .during("open the shared film", open)
                .await
                .unwrap()
                .unwrap();
            taker.let_come(Some(0));
            if matches!(change, Change::Cancel) {
                // Interrupt more requests than a connection can answer.
                // Each backwards jump needs a fresh request even within NEAR.
                for i in 1..=65 {
                    let at = (4 << 20) - i * PIECE;
                    w.during("a backwards jump", async {
                        tokio::select! {
                            _ = film.read(at, 1) => panic!("unexpected data at {at}"),
                            r = requests.wait_for(|r| r.is_some_and(|(_, _, pos)| pos == at)) => drop(r.unwrap()),
                        }
                    }).await;
                }
                assert!(*w.watcher.file_connections.borrow() > 1);
            }
            Some((film, offset, change))
        } else {
            None
        };
        // The second offer comes after a request for the whole gap.
        let other = w.givers[1].node.clone();
        let asked = other.want_file(row.key.clone(), None).await.unwrap();
        assert_eq!(asked, Asked::Done);
        w.until("a second whole copy", |_| {
            other
                .files(&chats())
                .iter()
                .any(|(r, s)| r.key == row.key && *s == FileState::Here)
        })
        .await;
        let later = requests
            .wait_for(|r| r.is_some_and(|(peer, hash, _)| hash == row.file.hash && peer != giver));
        let (helper, _, at) = w
            .during("a range from the new giver", later)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(at % PIECE, 0);
        let (first, done) = w.giving().unwrap();
        if player.is_none() {
            assert_eq!(done, 0);
            assert!(at > 0);
            assert_eq!(*w.watcher.file_connections.borrow(), 2);
        }
        assert_ne!(helper, w.givers[first].id);
        let mut pending = None;
        let lost = if let Some((mut film, offset, change)) = player {
            let mut read =
                Box::pin(async move { film.read(offset, 1).await.map(|bytes| bytes.as_ref()[0]) });
            let wanted = offset / PIECE * PIECE;
            w.during("a new request at the seek", async {
                tokio::select! {
                    _ = &mut read => panic!("unexpected data at {offset}"),
                    r = requests.wait_for(|r| r.is_some_and(|(_, _, pos)| pos == wanted)) => drop(r.unwrap()),
                }
            }).await;
            match change {
                Change::Lose(lost) => {
                    pending = Some((read, offset));
                    lost
                }
                Change::Cancel | Change::Revoke => {
                    if matches!(change, Change::Cancel) {
                        taker.cancel_file(row.key.clone()).await.unwrap();
                    } else {
                        w.watcher.apply(&roster(2, false)).await;
                    }
                    w.during("the read ends without its bytes", read)
                        .await
                        .unwrap_err();
                    w.during("both requests end without a permit", taker.files_rest())
                        .await
                        .unwrap();
                    assert!(!w.is_here());
                    for device in w.givers.iter().chain([&w.watcher]) {
                        worker::shutdown(&device.node, "device").await;
                    }
                    return;
                }
            }
        } else {
            first
        };
        // The first connection owns no special part of the remaining job.
        w.away = Some(lost);
        w.givers[lost].restart().await;
        let gone = taker.files_unlinked(w.givers[lost].id);
        w.during("the old Link has ended", gone).await.unwrap();
        w.until("only one giver remains", |w| {
            w.giving().is_some_and(|(n, _)| n != lost)
        })
        .await;
        taker.let_come(None);
        if let Some((read, offset)) = pending {
            let byte = w.during("read after losing a giver", read).await.unwrap();
            assert_eq!(byte, data[offset as usize]);
        }
        w.until("one giver fills every gap", |_| {
            taker
                .files(&chats())
                .iter()
                .any(|(r, s)| r.key == row.key && *s == FileState::Here)
        })
        .await;
        let mut film = taker.film_when_here(&row.key, 1).await.unwrap().unwrap();
        for (i, part) in data.chunks(1 << 20).enumerate() {
            let bytes = film
                .read((i as u64) << 20, u32::try_from(part.len()).unwrap())
                .await
                .unwrap();
            assert!(bytes.as_ref() == part);
        }
        drop(film);
        for device in w.givers.iter().chain([&w.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

async fn post_file(device: &Device, dir: &Path, name: &str, bytes: &[u8]) -> FileRow {
    let chat = chats()[0];
    let sender = &device.node;
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    let number = sender.next_draft_file().await.unwrap();
    let (file, _) = sender
        .add_draft_file(number, chat, FeatureLabel::Chat, path, false)
        .await
        .unwrap()
        .unwrap();
    let request = CommandRequest {
        chat,
        action_id: name.into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: ChatCommand::Post {
            label: Default::default(),
            text: name.into(),
            reply_to: None,
            requested_ms: None,
            attachments: Some(vec![AttachmentRef {
                blob_hash: file.hash,
                size: file.size,
                name: file.name,
                mime: None,
                blind_ref: None,
                width: None,
                height: None,
            }]),
            link_preview: None,
            mentioned_member_ids: None,
            poll: None,
        },
    };
    let sent = sender
        .command_with::<ChatFeature>(request, vec![number])
        .await
        .unwrap();
    assert!(matches!(sent, CommandOutcome::Done { .. }));
    sender
        .file_table()
        .unwrap()
        .into_iter()
        .find(|r| r.file.name == name && r.file.hash == file.hash)
        .unwrap()
}

async fn post_subtitles(world: &mut World, dir: &Path, bytes: &[u8]) -> FileRow {
    let row = post_file(&world.givers[0], dir, "film.en.srt", bytes).await;
    world
        .until("the subtitle message", |w| {
            w.watcher.shown(row.key.chat).contains(&row.file.name)
        })
        .await;
    row
}

#[test]
fn separate_subtitles_reach_a_hundred_messages_each_way() {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let sender = Device::open(1, dir.path()).await;
        sender.apply(&roster(1, true)).await;
        sender.node.set_files_stay(true);
        let chat = chats()[0];
        post_file(&sender, dir.path(), "film.de.srt", CAPTION).await;
        post_file(&sender, dir.path(), "film.en.srt", CAPTION).await;
        for n in 1..100 {
            sender.post(chat, &format!("Before {n}")).await;
        }
        let film = post_file(&sender, dir.path(), "film.mkv", b"film")
            .await
            .key;
        for n in 1..100 {
            sender.post(chat, &format!("After {n}")).await;
        }
        post_file(&sender, dir.path(), "film.fr.srt", CAPTION).await;
        post_file(&sender, dir.path(), "film.it.srt", CAPTION).await;
        let mut reading = Box::pin(sender.node.subtitle_files(&film));
        assert!(n0_future::future::poll_once(&mut reading).await.is_none());
        sender.post(chat, "One more").await;
        let choices = reading.await.unwrap();
        let names: Vec<_> = choices.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["film.en.srt", "film.fr.srt"]);
        worker::shutdown(&sender.node, "sender").await;
    });
}

#[test]
fn separate_subtitles_are_read_in_place_and_cannot_outlive_access() {
    use lalia_node::film::subtitles::{Format, Text, read_text};
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let film = world.film_key(0);
        let row = post_subtitles(&mut world, dir.path(), CAPTION).await;
        assert!(!row.stored && row.lies.is_some());
        // Neither file is on the first page any more.
        for n in 0..lalia_core::MAX_WINDOW_PAGE_SIZE {
            world.givers[0].post(film.chat, &format!("Later {n}")).await;
        }
        let sender = &world.givers[0].node;
        let choices = sender.subtitle_files(&film).await.unwrap();
        let [sub] = &choices[..] else {
            panic!("{choices:?}")
        };
        assert_eq!(sub.label, "en");
        let text = sender.read_subtitles(sub, |_| {}).await.unwrap().unwrap();
        assert_eq!(text, read_text(Format::Srt, CAPTION).unwrap());
        let Text::Lines(lines) = text else {
            panic!("SRT")
        };
        assert_eq!(lines[0].bytes, b"The bridge");
        let watcher = world.watcher.node.clone();
        let choices = watcher.subtitle_files(&film).await.unwrap();
        let [sub] = &choices[..] else {
            panic!("{choices:?}")
        };
        assert!(watcher.file_table().unwrap().is_empty());
        let mut reading = Box::pin(watcher.read_subtitles(sub, |_| {}));
        let mut requests = watcher.file_requests();
        world.during("the first subtitle request", async {
            tokio::select! {
                answer = &mut reading => panic!("no bytes yet: {answer:?}"),
                r = requests.wait_for(Option::is_some) => assert_eq!(r.unwrap().unwrap().1, row.file.hash),
            }
        }).await;
        world.watcher.apply(&roster(2, false)).await;
        watcher.let_come(None);
        assert_eq!(reading.await.unwrap(), None);
        assert_eq!(watcher.read_subtitles(sub, |_| {}).await.unwrap(), None);
        assert!(watcher.subtitle_files(&film).await.unwrap().is_empty());
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

#[test]
fn separate_subtitles_only_ask_for_dvd_pictures_after_the_index() {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let film = world.film_key(0);
        let index = b"size: 720x480\npalette: 000000,111111,222222,333333,444444,555555,666666,777777,888888,999999,aaaaaa,bbbbbb,cccccc,dddddd,eeeeee,ffffff\nid: en, index: 2\ntimestamp: 00:00:00:000, filepos: 0\n";
        let giver = &world.givers[0];
        let idx = post_file(giver, dir.path(), "film.en.idx", index).await;
        let data = [
            0, 0, 1, 0xbd, 0, 14, 0x80, 0, 0, 0x22, 0, 10, 0, 5, 1, 0, 0, 0, 5, 255,
        ];
        let sub = post_file(giver, dir.path(), "film.en.sub", &data).await;
        world
            .until("both halves of the DVD pair", |w| {
                let names = w.watcher.shown(film.chat);
                names.contains(&idx.file.name) && names.contains(&sub.file.name)
            })
            .await;
        let node = world.watcher.node.clone();
        let mut choices = node.subtitle_files(&film).await.unwrap();
        assert_eq!(choices.len(), 1);
        assert!(node.file_table().unwrap().is_empty());
        node.let_come(None);
        let pair = world
            .during(
                "only the index",
                node.subtitle_index(choices.remove(0), |_| {}),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pair.streams().collect::<Vec<_>>(), [(2, "en")]);
        let rows = node.file_table().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].file.hash, idx.file.hash);
        node.let_come(Some(0));
        let mut reading = Box::pin(node.subtitle_pictures(&pair, |_| {}));
        let mut requests = node.file_requests();
        world.during("the separate picture request", async {
            tokio::select! {
                _ = &mut reading => panic!("no pictures yet"),
                r = requests.wait_for(|v| v.as_ref().is_some_and(|(_,hash,_)| *hash == sub.file.hash)) => drop(r.unwrap()),
            }
        }).await;
        assert!(node.waiting_films().is_empty());
        world.watcher.apply(&roster(2, false)).await;
        node.let_come(None);
        assert!(reading.await.unwrap().is_none());
        assert!(
            node.subtitle_pictures(&pair, |_| {})
                .await
                .unwrap()
                .is_none()
        );
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

#[test]
fn dropping_separate_subtitles_releases_their_unfinished_bytes() {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let film = world.film_key(0);
        let row = post_subtitles(&mut world, dir.path(), &vec![b' '; 256 * 1024]).await;
        let node = world.watcher.node.clone();
        let choices = node.subtitle_files(&film).await.unwrap();
        let [sub] = &choices[..] else {
            panic!("{choices:?}")
        };
        let mut reading = Box::pin(node.read_subtitles(sub, |_| {}));
        node.let_come(Some(3));
        tokio::select! {
            answer = &mut reading => panic!("only a part: {answer:?}"),
            () = world.until("a subtitle piece", |w| w.giving().is_some_and(|(_, done)| done >= PIECE)) => {}
        }
        let hash = row.file.hash;
        assert!(node.stored_files().await.unwrap().unwrap().contains(&hash));
        drop(reading);
        world
            .until("the subtitle request ends", |w| !w.is_wanted(0))
            .await;
        node.files_rest().await.unwrap();
        assert!(node.file_table().unwrap().is_empty());
        assert!(!node.stored_files().await.unwrap().unwrap().contains(&hash));
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

#[test]
fn dropping_separate_subtitles_leaves_other_readers_and_get_alone() {
    use lalia_node::film::subtitles::{Format, read_text};
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let film = world.film_key(0);
        let row = post_subtitles(&mut world, dir.path(), CAPTION).await;
        let node = world.watcher.node.clone();
        let choices = node.subtitle_files(&film).await.unwrap();
        let [sub] = &choices[..] else {
            panic!("{choices:?}")
        };
        let start = || Box::pin(node.read_subtitles(sub, |_| {}));
        let mut first = start();
        let mut requests = node.file_requests();
        world.during("the first subtitle request", async {
            tokio::select! {
                answer = &mut first => panic!("no bytes yet: {answer:?}"),
                r = requests.wait_for(Option::is_some) => assert_eq!(r.unwrap().unwrap().1, row.file.hash),
            }
        }).await;
        assert!(node.waiting_films().is_empty());
        let (started, mut wait) = watch::channel(false);
        let mut other = Box::pin(node.read_subtitles(sub, |_| {
            started.send_replace(true);
        }));
        tokio::select! {
            answer = &mut other => panic!("no bytes yet: {answer:?}"),
            r = wait.changed() => r.unwrap(),
        }
        drop(first);
        node.files_loaded().await.unwrap();
        assert_eq!(node.file_table().unwrap()[0].bytes, Bytes::Wanted);
        assert_eq!(node.want_file(row.key, None).await.unwrap(), Asked::Done);
        drop(other);
        node.let_come(None);
        world
            .until("Get finishes after both close", |w| w.is_here())
            .await;
        let text = node.read_subtitles(sub, |_| {}).await.unwrap();
        assert_eq!(text, Some(read_text(Format::Srt, CAPTION).unwrap()));
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

#[test]
fn cancel_overtakes_a_play_but_not_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let node = world.watcher.node.clone();
        let key = world.film_key(0);
        let mut first = Box::pin(node.film_when_here(&key, 1));
        tokio::select! {
            _ = &mut first => panic!("opened without a single piece"),
            () = world.until("the first Play", |w| w.is_wanted(0)) => {}
        }

        // Both clicks precede Cancel. One task queues behind it and the
        // other has not even started when the writer has finished.
        let mut second = Box::pin(node.film_when_here(&key, 2));
        let late = node.film_when_here(&key, 3);
        let mut cancel = Box::pin(node.cancel_file(key.clone()));
        node.while_locked(|| {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(cancel.as_mut().poll(&mut cx).is_pending());
            assert!(second.as_mut().poll(&mut cx).is_pending());
        });
        cancel.await.unwrap();
        assert!(world.row(0).is_none());
        tokio::select! {
            answer = second => assert!(answer.unwrap().is_none()),
            () = world.until("another request", |w| w.is_wanted(0)) => panic!("Play undid Cancel"),
        }
        tokio::select! {
            answer = late => assert!(answer.unwrap().is_none()),
            () = world.until("a late request", |w| w.is_wanted(0)) => panic!("late Play undid Cancel"),
        }
        assert!(world.row(0).is_none());

        // The first player is still waiting. The new one may ask again,
        // but the first must not take its answer.
        let mut fresh = Box::pin(node.film_when_here(&key, 4));
        tokio::select! {
            _ = &mut fresh => panic!("opened without a single piece"),
            () = world.until("a new request", |w| w.is_wanted(0)) => {}
        }
        // The writer refuses this Cancel. The request and the player stay.
        node.set_store_fault(lalia_core::StoreFault::CommitHook {
            fail_at: Some(0),
            counter: Default::default(),
        });
        let refused = node.cancel_file(key).await.unwrap_err();
        node.set_store_fault(lalia_core::StoreFault::None);
        assert!(
            refused.to_string().starts_with("constraint failed"),
            "{refused}"
        );
        assert!(world.is_wanted(0));
        node.let_come(Some(3));
        let film = world.during("a fresh Play", fresh).await.unwrap().unwrap();
        assert!(film.loaded().borrow().ahead(size()).end >= PIECE);
        assert!(first.await.unwrap().is_none());
        drop(film);
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

#[test]
fn cancel_overtakes_a_subtitle_request_waiting_for_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let row = post_subtitles(&mut world, dir.path(), CAPTION).await;
        let node = world.watcher.node.clone();
        let choices = node.subtitle_files(&world.film_key(0)).await.unwrap();
        let [sub] = &choices[..] else {
            panic!("{choices:?}")
        };
        assert_eq!(
            node.want_file(row.key.clone(), None).await.unwrap(),
            Asked::Done
        );
        let mut cancel = Box::pin(node.cancel_file(row.key));
        let mut reading = Box::pin(node.read_subtitles(sub, |_| {}));
        let late = node.read_subtitles(sub, |_| {});
        // Both uses are known before the writer takes Cancel, then the read.
        node.while_locked(|| {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(cancel.as_mut().poll(&mut cx).is_pending());
            assert!(reading.as_mut().poll(&mut cx).is_pending());
        });
        cancel.await.unwrap();
        node.let_come(None);
        let answer = world
            .during("the cancelled subtitle request", reading)
            .await;
        assert!(answer.unwrap().is_none());
        assert!(world.during("the late read", late).await.unwrap().is_none());
        assert!(world.row(0).is_none());
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

/// A cancelled click in the other chat, before even the first piece,
/// must not keep a later play alive after its chat is lost.
#[test]
fn a_closed_film_needs_its_original_chat() {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let node = world.watcher.node.clone();
        let key = world.film_key(1);
        let mut requests = node.file_requests();
        let mut pending = Box::pin(node.film_when_here(&key, 1));
        let started = requests.wait_for(Option::is_some);
        tokio::select! {
            _ = &mut pending => panic!("opened without a single piece"),
            r = world.during("the first request", started) => drop(r.unwrap()),
        }
        node.cancel_file(key.clone()).await.unwrap();
        assert!(pending.await.unwrap().is_none());
        node.files_rest().await.unwrap();
        assert!(node.stored_files().await.unwrap().unwrap().is_empty());
        world.open(0, 3).await;
        world.close().await;
        node.files_rest().await.unwrap();
        let hash = BlobHash::from_bytes(*blake3::hash(&FILM).as_bytes());
        assert!(node.stored_files().await.unwrap().unwrap().contains(&hash));
        world.watcher.apply(&roster(2, false)).await;
        assert!(node.may_play(&key).await.unwrap());
        assert!(!node.stored_files().await.unwrap().unwrap().contains(&hash));
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

/// Both chats name the same film. The second can read the bytes but has
/// no proof of its own. The very last piece is only 123 bytes long.
#[test]
fn two_chats_share_the_charge_but_not_the_proof_of_a_closed_film() {
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut world = World::new(dir.path(), false, 0).await;
        let node = world.watcher.node.clone();
        let hash = BlobHash::from_bytes(*blake3::hash(&FILM).as_bytes());
        world.open(0, 3).await;
        world
            .until("a proved beginning", |w| {
                w.giving().is_some_and(|(_, done)| done >= PIECE)
            })
            .await;
        let mut requests = node.file_requests();
        let tail = size() - size() % PIECE;
        assert!(world.begin_read(size() - 1, 1).await.is_none());
        let seek = requests.wait_for(|r| r.is_some_and(|(_, h, at)| h == hash && at == tail));
        drop(world.during("the last piece", seek).await.unwrap());
        world.let_come(Some(1), None);
        assert_eq!(world.answer(1).await, FILM[FILM.len() - 1..]);
        world.close().await;
        node.files_rest().await.unwrap();
        assert!(node.stored_files().await.unwrap().unwrap().contains(&hash));

        world.open(1, 0).await;
        let prefix = world
            .film
            .as_ref()
            .unwrap()
            .loaded
            .borrow()
            .ahead(size())
            .end;
        assert!((PIECE..tail).contains(&prefix));
        let held = prefix + (size() - tail);
        assert_eq!(node.files_counted().await.unwrap()[0].1, 0);
        world.ask(size() - 1, 1).await;
        assert_eq!(world.answer(1).await, FILM[FILM.len() - 1..]);
        world.close().await;
        node.set_file_limit(Some(held)).await.unwrap();
        node.files_rest().await.unwrap();
        assert!(node.stored_files().await.unwrap().unwrap().contains(&hash));
        world.open(0, 0).await;
        assert!(node.files_counted().await.unwrap()[0].1 > 0);
        // A live use keeps the pieces even when they exceed the limit.
        node.set_file_limit(Some(held - 1)).await.unwrap();
        assert!(node.stored_files().await.unwrap().unwrap().contains(&hash));
        world.close().await;
        node.files_rest().await.unwrap();
        assert!(!node.stored_files().await.unwrap().unwrap().contains(&hash));

        // Raising the limit lets a fresh watch keep its pieces. It leaves
        // no download, and the next session has no reason to keep them.
        node.set_file_limit(None).await.unwrap();
        world.open(1, 3).await;
        world.close().await;
        node.files_rest().await.unwrap();
        assert!(node.stored_files().await.unwrap().unwrap().contains(&hash));
        drop(node);
        world.restart().await;
        let kept = world.watcher.node.stored_files().await.unwrap().unwrap();
        assert!(!kept.contains(&hash));
        for device in world.givers.iter().chain([&world.watcher]) {
            worker::shutdown(&device.node, "device").await;
        }
    });
}

#[test]
fn a_film_plays_while_it_loads() {
    let mut counts = BTreeMap::<&str, u32>::new();
    let mut play = |both, first, ops: Vec<Op>| {
        let dir = tempfile::Builder::new().prefix("lalia").tempdir().unwrap();
        worker::run(async {
            let mut world = World::new(dir.path(), both, first).await;
            for (n, op) in ops.into_iter().enumerate() {
                eprintln!("{op:?}");
                world.act(op).await;
                world.check().await;
                if n == 0 {
                    let chat = world.film.as_ref().unwrap().chat;
                    assert!(world.is_wanted(chat), "opened only after the whole file");
                    world.see(if both {
                        "opened with three pieces and two givers"
                    } else {
                        "opened with three pieces and one giver"
                    });
                }
            }
            world.end().await;
            for (what, n) in &world.seen {
                *counts.entry(what).or_default() += n;
            }
            world.film = None;
            for device in world.givers.iter().chain([&world.watcher]) {
                worker::shutdown(&device.node, "device").await;
            }
        });
    };
    play(false, 0, vec![Op::Open(0), Op::Close]);
    // Random jumps can all come after a close or find the bytes already here.
    play(false, 0, vec![Op::Open(0), Op::Interrupted]);
    // Change givers mid-read, then keep the download across a restart.
    play(
        true,
        0,
        vec![
            Op::Open(0),
            Op::HandOver(2 << 20),
            Op::Download(0),
            Op::Close,
            Op::Restart,
        ],
    );
    Hegel::new(|tc| {
        let both = tc.draw(gs::booleans());
        let (first, ops) = draw(&tc, both);
        play(both, first, ops);
    })
    .settings(Settings::new().test_cases(40))
    .run();
    eprintln!("films {counts:?}");
    for what in [
        "a film that was open at the end",
        "a download survived a restart",
        "a film without its download",
        "a wish that ended with its film",
        "given up",
        "more requests than one connection answers",
        "more jumps than one connection answers",
        "opened again without a new piece",
        "opened before all of it was here",
        "opened with three pieces and one giver",
        "opened with three pieces and two givers",
        "read",
        "a read went on as its bytes came",
        "the first player kept its aim",
        "another giver answered the waiting read",
        "read here without credit in another chat",
    ] {
        assert!(counts.contains_key(what), "never drawn: {what}");
    }
}
