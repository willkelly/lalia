//! Who waits for a file that is not read yet, and which one is read next
//! (`doc/design/folders.md` 5.6).
use lalia_core::{waiting_hash, wish_hash};
use lalia_proto::files::FileId;
use lalia_proto::ids::MemberId;

use super::*;

/// The last list is at least so old when the next one goes out, also if
/// somebody looks at the screen.
const LIST_MIN_MS: i64 = 60_000;
/// No list goes out before so much time was read.
const LIST_FIRST_MS: i64 = 30_000;

/// For whom a file is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Whom {
    /// The person here, for the click with this place.
    Me(usize),
    /// `looks`: they sit before the screen.
    Other {
        who: MemberId,
        looks: bool,
    },
    Nobody,
}

/// How the wait for a file ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waited {
    Ready(BlobHash),
    /// Only this computer can tell that reading its own file failed.
    Unreadable,
    /// The folder or its newest list has no such file any more.
    Gone,
    Cancelled,
}

/// One click that waits, as long as this lives.
struct Waiting<'a> {
    node: &'a Node,
    wish: Arc<(ShareKey, String)>,
}

impl<'a> Waiting<'a> {
    fn begin(node: &'a Node, wish: (ShareKey, String)) -> Self {
        // A new click after Cancel can have the very same path.
        let wish = Arc::new(wish);
        node.folders.view().waits.push(wish.clone());
        node.waits_changed();
        Self { node, wish }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let is_out = {
            let mut view = self.node.folders.view();
            let at = view.waits.iter().position(|w| Arc::ptr_eq(w, &self.wish));
            at.map(|at| view.waits.remove(at)).is_some()
        };
        if is_out {
            self.node.waits_changed();
        }
    }
}

/// Everybody who waits for a file of one folder now.
pub(super) struct Waits {
    share: Vec<u8>,
    /// In the order of the clicks.
    mine: Vec<String>,
    /// The people, by what their devices ask for. The number says how many
    /// files were read for others when the last one was read for them.
    others: BTreeMap<BlobHash, BTreeSet<(u64, MemberId)>>,
}

impl Waits {
    /// The first in this order is read first.
    fn turn(&self, path: &str) -> (u8, u64, bool, Whom) {
        if let Some(at) = self.mine.iter().rposition(|mine| mine == path) {
            return (0, (self.mine.len() - at) as u64, false, Whom::Me(at));
        }
        if self.others.is_empty() {
            return (2, 0, false, Whom::Nobody);
        }
        let asked = |hash, looks: bool| {
            let first = self.others.get(&hash)?.first()?;
            Some((
                1,
                first.0,
                !looks,
                Whom::Other {
                    who: first.1,
                    looks,
                },
            ))
        };
        let looks = asked(waiting_hash(&self.share, path), true);
        let gets = asked(wish_hash(&self.share, path), false);
        // Somebody else may wait for the same file, whose turn is earlier.
        let first = looks
            .into_iter()
            .chain(gets)
            .min_by_key(|turn| (turn.1, turn.2));
        first.unwrap_or((2, 0, false, Whom::Nobody))
    }

    pub(super) fn whom(&self, path: &str) -> Whom {
        self.turn(path).3
    }

    /// A Get can win the turn for a file another person wants to play.
    pub(super) fn wants_to_play(&self, path: &str) -> bool {
        self.others.contains_key(&waiting_hash(&self.share, path))
    }

    /// Of these files, which stand in the order in which they are read if nobody
    /// waits. None if there are none.
    pub(super) fn first<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> Option<(usize, Whom)> {
        let turns = paths.into_iter().enumerate().map(|(at, path)| {
            let (whose, turn, later, whom) = self.turn(path);
            ((whose, turn, later, at), whom)
        });
        let ((.., at), whom) = turns.min_by_key(|(turn, _)| *turn)?;
        Some((at, whom))
    }

    /// Whether the reading of a file is dropped for one of these.
    pub(super) fn drops<'a>(
        &self,
        running: &str,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> bool {
        let first = self.first(paths).map(|(_, whom)| whom);
        match (self.whom(running), first) {
            (Whom::Me(now), Some(Whom::Me(next))) => now < next,
            (Whom::Other { .. } | Whom::Nobody, Some(Whom::Me(_)))
            | (Whom::Nobody, Some(Whom::Other { .. })) => true,
            _ => false,
        }
    }
}

impl Own {
    /// How long a new list has to wait yet. `age` is that of the last one.
    pub(super) fn list_waits(&self, now: u64, age: i64) -> i64 {
        let reads = self
            .began
            .map(|began| now.saturating_sub(began).cast_signed());
        let (each, first) = match reads {
            _ if self.hurry => (LIST_MIN_MS, 0),
            // The time of reading doubles from one list to the next.
            Some(reads) => (
                (reads - age).clamp(LIST_MIN_MS, LIST_EACH_MS),
                LIST_FIRST_MS - reads,
            ),
            None => (LIST_EACH_MS, 0),
        };
        // The time of a list can be ahead of the clock of this computer.
        (each - age).min(each).max(first)
    }

    /// Whether one of its files that somebody waits for could be read now, if
    /// another folder did not have this disk.
    fn stands_before(&self, disk: &str) -> bool {
        matches!(&self.queued, Some((on, true)) if on == disk)
    }

    /// When a list goes out in the middle of the reading.
    pub(super) fn list_due(&self) -> Option<u64> {
        self.list_at.filter(|_| self.hurry || self.began.is_some())
    }
}

impl Node {
    /// The person waits at the screen for this file, since a click on Play or
    /// "Watch together". Ends with its hash.
    pub async fn wait_for_file(self: &Arc<Self>, key: ShareKey, path: String) -> Result<Waited> {
        let (mut files, mut waits) = (self.watch_files(), self.folders.waits.subscribe());
        let click = Waiting::begin(self, (key, path));
        loop {
            files.borrow_and_update();
            waits.borrow_and_update();
            if let Some(end) = self.waited(&click.wish) {
                return Ok(end);
            }
            tokio::select! {
                changed = files.changed() => changed?,
                changed = waits.changed() => changed?,
            }
        }
    }

    fn waited(&self, wish: &Arc<(ShareKey, String)>) -> Option<Waited> {
        let view = self.folders.view();
        if !view.waits.iter().any(|w| Arc::ptr_eq(w, wish)) {
            return Some(Waited::Cancelled);
        }
        let (key, path) = wish.as_ref();
        let Some(share) = view.known.as_ref()?.get(key) else {
            return Some(Waited::Gone);
        };
        match share.files.binary_search_by(|f| f.file.path.cmp(path)) {
            Ok(at) => share.files[at].file.hash.map(Waited::Ready).or_else(|| {
                let own = view.own.get(key)?;
                own.unreadable.contains(path).then_some(Waited::Unreadable)
            }),
            Err(_) => (share.list == ListState::Here).then_some(Waited::Gone),
        }
    }

    /// Every wait for this file ends.
    pub fn cancel_wait(self: &Arc<Self>, key: ShareKey, path: String) {
        let wish = (key, path);
        self.folders.view().waits.retain(|w| **w != wish);
        self.waits_changed();
    }

    fn waits_changed(&self) {
        self.folders.waits.send_modify(|n| *n = n.wrapping_add(1));
        // Those of others are asked for when the lists are read.
        self.files.view_changed();
    }

    /// Get a file as soon as its owner has read it, or no more.
    pub async fn get_when_ready(&self, key: ShareKey, path: String, on: bool) -> Result<()> {
        let (chat, share) = key;
        self.save_input(move |s| s.store.wish_folder_file(chat, &share, &path, on))
            .await?;
        self.files.view_changed();
        Ok(())
    }

    /// Whether this reading has to give way to another file. If not, when that is
    /// to be asked again, besides a new wish.
    pub(super) fn gives_way(
        &self,
        key: &ShareKey,
        disk: &str,
        file: &SharedFile,
        left: &[SharedFile],
        waits: &Waits,
        has_turn: bool,
    ) -> (bool, Option<u64>) {
        let now = self.driver.clock.now();
        let view = self.folders.view();
        let Some(own) = view.own.get(key) else {
            return (false, None);
        };
        if !has_turn {
            return (false, own.list_due());
        }
        let (due, next) = own.asked_by(now);
        let paths = left.iter().map(|file| &file.path).chain(due);
        let mut others = view.own.iter().filter(|(other, _)| *other != key);
        let drops = waits.drops(&file.path, paths)
            || waits.whom(&file.path) == Whom::Nobody
                && others.any(|(_, own)| own.stands_before(disk));
        let next = next.into_iter().chain(own.list_due()).min();
        (drops, next)
    }

    /// This folder waits for its turn on this disk, or has it.
    pub(super) fn set_queued(&self, key: &ShareKey, queued: Option<(String, bool)>) {
        if let Some(own) = self.folders.view().own.get_mut(key) {
            own.queued = queued;
        }
        self.folders.waits.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// What is got as soon as its owner has read it, and what the person waits
    /// for at the screen.
    pub fn files_asked_for(&self) -> [BTreeSet<(ShareKey, String)>; 2] {
        let view = self.folders.view();
        let waits = view.waits.iter().map(|w| (**w).clone()).collect();
        [view.gets.clone(), waits]
    }

    pub(super) fn who_waits(&self, key: &ShareKey) -> Waits {
        let (mine, turns) = {
            let view = self.folders.view();
            let mine = view.waits.iter().filter(|w| &w.0 == key);
            let mine = mine.map(|w| w.1.clone()).collect();
            let turns = view.own.get(key).map(|own| own.turns.clone());
            (mine, turns.unwrap_or_default())
        };
        let mut others: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for (who, file) in self.files.missed(key.0) {
            let turn = turns.get(&who).copied().unwrap_or_default();
            others.entry(file).or_default().insert((turn, who));
        }
        Waits {
            share: key.1.clone(),
            mine,
            others,
        }
    }

    /// What this device asks others to read, and what it gets of that, because
    /// they have.
    pub(super) async fn follow_wishes(self: &Arc<Self>) -> Result<()> {
        let gets = self.list_input(|s| s.store.folder_wishes()).await?;
        let (mut wished, mut ready, mut over) = (BTreeSet::new(), Vec::new(), Vec::new());
        {
            let view = self.folders.view();
            let Some(known) = &view.known else {
                return Ok(());
            };
            let looks = view.waits.iter().map(|wish| (wish.as_ref(), true));
            for (wish, looks) in looks.chain(gets.iter().map(|wish| (wish, false))) {
                let (key, path) = wish;
                let Some(share) = known.get(key).filter(|k| k.state.device != self.local) else {
                    continue;
                };
                let listed = share.files.binary_search_by(|f| f.file.path.cmp(path));
                match listed.ok().map(|at| &share.files[at].file) {
                    Some(file) if file.hash.is_some() => {
                        if !looks {
                            ready.push(Pick {
                                key: key.clone(),
                                path: path.clone(),
                                size: file.size,
                                hash: None,
                            });
                            over.push(wish.clone());
                        }
                    }
                    Some(_) => {
                        let hash = if looks { waiting_hash } else { wish_hash };
                        let hash = hash(&key.1, path);
                        let file = FileId { chat: key.0, hash };
                        wished.insert((share.state.device, file));
                    }
                    None if share.list == ListState::Here && !looks => over.push(wish.clone()),
                    None => {}
                }
            }
        }
        self.files.set_wished(wished);
        if !ready.is_empty() {
            self.get_folder_files(ready).await?;
        }
        let mut gets: BTreeSet<_> = gets.into_iter().collect();
        if !over.is_empty() {
            for wish in &over {
                gets.remove(wish);
            }
            self.list_input(move |s| {
                for ((chat, share), path) in &over {
                    s.store.wish_folder_file(*chat, share, path, false)?;
                }
                Ok(())
            })
            .await?;
        }
        let changed = {
            let mut view = self.folders.view();
            let changed = view.gets != gets;
            view.gets = gets;
            changed
        };
        if changed {
            self.files.view_changed();
        }
        Ok(())
    }

    /// Others can come into the room of an own film only if a list names it.
    pub async fn tell_film(&self, film: &lalia_core::FileKey) -> Result<()> {
        let Some((share, hash)) = lalia_core::film_of(film) else {
            return Ok(());
        };
        let key = (film.chat, share.to_vec());
        let is_untold = {
            let view = self.folders.view();
            let known = view.known.as_ref().and_then(|known| known.get(&key));
            known.is_some_and(|known| {
                known.state.device == self.local
                    && !known.told.iter().any(|f| f.file.hash == Some(hash))
            })
        };
        if is_untold {
            self.send_list(&key, true).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i64 = 1000;
    const MINUTE: i64 = 60 * SECOND;
    const DAY: i64 = 24 * 60 * MINUTE;
    const SHARE: &[u8] = b"share";

    /// How long a list waits when so much time was read and the last one is so
    /// old.
    fn waits(reads: Option<i64>, age: i64, hurry: bool) -> i64 {
        let now = 10 * DAY.unsigned_abs();
        let began = reads.map(|reads| now - reads.unsigned_abs());
        let own = Own {
            began,
            hurry,
            ..Own::default()
        };
        own.list_waits(now, age).max(0)
    }

    #[test]
    fn lists_come_after_twice_the_time() {
        for (reads, age, rest) in [
            (10 * SECOND, DAY, 20 * SECOND),
            (30 * SECOND, DAY, 0),
            (70 * SECOND, 40 * SECOND, 20 * SECOND),
            (3 * MINUTE, MINUTE, MINUTE),
            (4 * MINUTE, 2 * MINUTE, 0),
            (DAY, 59 * MINUTE, MINUTE),
            // The clock was set back since.
            (DAY, -DAY, 60 * MINUTE),
        ] {
            assert_eq!(waits(Some(reads), age, false), rest, "{reads} {age}");
        }
        // Nobody has clicked, the system has told of a change.
        assert_eq!(waits(None, 2 * MINUTE, false), 58 * MINUTE);
        for reads in [None, Some(5 * SECOND), Some(DAY)] {
            assert_eq!(waits(reads, 20 * SECOND, true), 40 * SECOND);
            assert_eq!(waits(reads, 2 * MINUTE, true), 0);
        }
    }

    fn who(n: u8) -> MemberId {
        MemberId::from_bytes([n; 32])
    }

    fn people<const N: usize>(mine: &[&str], others: [(u64, u8, bool, &str); N]) -> Waits {
        let mut all: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for (turn, n, looks, path) in others {
            let hash = if looks { waiting_hash } else { wish_hash };
            all.entry(hash(SHARE, path))
                .or_default()
                .insert((turn, who(n)));
        }
        Waits {
            share: SHARE.to_vec(),
            mine: mine.iter().map(|path| (*path).to_owned()).collect(),
            others: all,
        }
    }

    #[test]
    fn who_waits_comes_first() {
        // As they are read if nobody waits.
        let paths = ["a", "b", "c", "d"].map(str::to_owned);
        let first = |waits: &Waits| {
            let (at, whom) = waits.first(&paths).unwrap();
            (paths[at].as_str().to_owned(), whom)
        };
        let is = |waits: &Waits, path: &str, whom| {
            assert_eq!(first(waits), (path.to_owned(), whom));
        };
        let other = |n, looks| Whom::Other { who: who(n), looks };
        is(&people(&[], []), "a", Whom::Nobody);
        is(&people(&[], [(0, 1, true, "gone")]), "a", Whom::Nobody);
        // The last click, and before all others.
        let mine = people(&["d", "c"], [(0, 1, true, "b")]);
        is(&mine, "c", Whom::Me(1));
        // Of one person first what they look for, then the first in the order.
        let one = [(0, 1, false, "b"), (0, 1, false, "c"), (0, 1, true, "d")];
        is(&people(&[], one), "d", other(1, true));
        is(&people(&[], [one[1], one[0]]), "b", other(1, false));
        // The person whose turn was longest ago, also if another one looks.
        let two = people(&[], [(4, 1, true, "a"), (3, 2, false, "d")]);
        is(&two, "d", other(2, false));
        // Both wait for the same one.
        let same = people(&[], [(4, 1, true, "a"), (3, 2, false, "a")]);
        is(&same, "a", other(2, false));
        assert!(same.wants_to_play("a"));
        assert!(!same.wants_to_play("b"));
        assert!(people(&[], one).first(&[]).is_none());
    }

    #[test]
    fn what_gives_way() {
        let left = ["mine", "newer", "theirs", "other"].map(str::to_owned);
        let theirs = (0, 1, false, "theirs");
        let drops = |mine: &[&str], running: &str| {
            let left = left.iter().filter(|path| *path != running);
            people(mine, [theirs, (0, 2, true, "wished")]).drops(running, left)
        };
        // The owner's click drops all but itself, a wish only what nobody
        // waits for.
        assert!(drops(&["mine"], "other") && drops(&["mine"], "wished"));
        assert!(drops(&["mine", "newer"], "mine"));
        assert!(!drops(&["mine", "newer"], "newer"));
        assert!(!drops(&["mine"], "mine"));
        assert!(drops(&[], "other"));
        assert!(!drops(&[], "wished") && !drops(&[], "theirs"));
        assert!(!people(&[], []).drops("other", &left));
        assert!(!drops(&["wished"], "wished"));
    }
}
