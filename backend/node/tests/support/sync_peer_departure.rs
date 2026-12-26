//! Put an older store back around a departure from a group.
//!
//! The main history lets a person leave only at its very end. Its checks
//! expect both ends of a Link to compare whole rooms, but the sessions of
//! someone who left carry only the departure.
use super::*;
use lalia_node::ItemRowView;
use lalia_proto::sync::Set;
use order::Star;
use restore::{Files, reopen};

/// Persons 1, 2 and 3 are in the group. Device 4 also belongs to one of them.
const SEEDS: [u8; 4] = [1, 2, 3, 4];
const LEAVES: [usize; 3] = [1, 2, 3];

#[derive(Clone, Copy, Debug)]
enum Op {
    Post(usize),
    Leave,
    /// Connect or disconnect everybody.
    Link,
    Apart,
    /// Only the hub hears what the leaver has. The others learn it later.
    HubOnly,
}

#[derive(Debug)]
struct Plan {
    leaver: usize,
    /// The first device of the person who also owns device 4.
    owner: usize,
    restored: usize,
    earlier: Vec<Op>,
    forgotten: Vec<Op>,
    offline: Vec<Op>,
}

struct Group {
    star: Star,
    leaver: usize,
    owner: usize,
    up: bool,
    events: u64,
    // Every post and its text, independent of any store.
    posts: BTreeMap<(DeviceId, EventId), String>,
    /// Posts that each device has held, except those of the leaver.
    seen: BTreeMap<usize, BTreeSet<(DeviceId, EventId)>>,
    left: Option<EntryHash>,
}

impl Group {
    async fn new(dir: &std::path::Path, leaver: usize, owner: usize) -> Self {
        let kind = Approved(SEEDS[owner], SEEDS[owner]);
        let star = Star::new(dir, Head::new().with(4, kind), &SEEDS, Room::Group).await;
        for p in &star.peers {
            p.node.create_dm(Room::Group.body()).await.unwrap();
        }
        Self {
            star,
            leaver,
            owner,
            up: false,
            events: 0,
            posts: BTreeMap::new(),
            seen: BTreeMap::new(),
            left: None,
        }
    }

    fn node(&self, i: usize) -> &Arc<Node> {
        &self.star.peers[i].node
    }

    /// The devices of the person who leaves, who may have a second one.
    fn leaves(&self, i: usize) -> bool {
        i == self.leaver || (i == 3 && self.owner == self.leaver)
    }

    /// Whether this store knows that its own person has left.
    fn gone(&self, i: usize) -> bool {
        let held = self.ids(i, Some(Set::Membership));
        self.leaves(i) && self.left.is_some_and(|hash| held.contains(&hash))
    }

    /// Everybody may write until their departure is in their store. It can
    /// arrive over a Link while this looks.
    fn writes(&self, i: usize) -> bool {
        let before = self.gone(i);
        let trust = self.node(i).trust().unwrap();
        let writes = trust.rights(id(SEEDS[i]), Room::Group.a()).writes;
        if writes {
            assert!(!before, "device {} writes after it left", SEEDS[i]);
        } else {
            assert!(self.gone(i), "device {} may not write", SEEDS[i]);
        }
        writes
    }

    fn ids(&self, i: usize, set: Option<Set>) -> BTreeSet<EntryHash> {
        let a = Room::Group.a();
        let (_, _, rows) = self.node(i).inclusion_page(a, 0, 1000).unwrap();
        rows.iter()
            .filter(|row| set.is_none_or(|s| s == row.set))
            .map(|row| row.key.id())
            .collect()
    }

    /// Every entry that this device holds, admitted or not.
    fn entries(&self, i: usize) -> impl Iterator<Item = lalia_core::sync::Record> {
        let ids = self.ids(i, Some(Set::Entries)).into_iter();
        ids.map(move |hash| self.node(i).record(Room::Group.a(), hash).unwrap().unwrap())
    }

    async fn run(&mut self, op: Op, t: &mut Trace) {
        match op {
            Op::Post(i) => self.post(i).await,
            Op::Leave => self.leave(t).await,
            Op::Apart if !self.up => {}
            Op::Apart => self.apart().await,
            Op::Link if self.up => self.apart().await,
            Op::Link => self.together().await,
            Op::HubOnly if self.up => {}
            Op::HubOnly => {
                self.star.connect(self.leaver).await;
                self.settle(&[self.leaver]).await;
                self.star.disconnect(self.leaver).await;
            }
        }
    }

    fn look(&mut self) {
        let staying: Vec<_> = (0..SEEDS.len()).filter(|&i| !self.leaves(i)).collect();
        for i in staying {
            let held: BTreeSet<_> = self
                .entries(i)
                .map(|row| (row.signer, row.event.unwrap()))
                .collect();
            let seen = self.seen.entry(i).or_default();
            assert!(seen.is_subset(&held), "device {} lost a post", i + 1);
            *seen = held;
        }
    }

    async fn post(&mut self, i: usize) {
        if !self.writes(i) {
            return;
        }
        self.events += 1;
        let event = seed_event(self.events);
        let text = format!("device {} post {}", SEEDS[i], self.events);
        let node = self.node(i);
        let request = CommandRequest {
            chat: Room::Group.a(),
            action_id: hex::encode(event.as_bytes()),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: Some(event),
            command: chat_command::post_body(text.clone(), None, node.now_ms()),
        };
        let answer = node.command::<ChatFeature>(request).await.unwrap();
        match answer {
            CommandOutcome::Done { replayed, .. } => assert!(!replayed),
            // The other device of this person has left, and this one has
            // just heard of it over the Link.
            CommandOutcome::Refused(CommandRefusal::NoAccess) => {
                assert!(self.leaves(i) && self.up && !self.writes(i));
                return;
            }
            CommandOutcome::Refused(why) => panic!("{why}"),
        }
        self.posts.insert((id(SEEDS[i]), event), text);
    }

    async fn leave(&mut self, t: &mut Trace) {
        if !self.writes(self.leaver) {
            return;
        }
        let request = lalia_core::sync::Leave {
            operation: "leave".into(),
            action_id: self.events.to_string(),
            fingerprint: [0; 32],
        };
        let receipt = self.node(self.leaver).leave(Room::Group.a(), request).await;
        let id = receipt.unwrap().id;
        if let Some(first) = self.left {
            // A device that forgot its departure signs the same one again.
            assert_eq!(id, first);
            t.observed("N", "left", "open", "leaveAfterRestore", "closed");
        }
        self.left = Some(id);
        assert!(!self.writes(self.leaver));
    }

    async fn together(&mut self) {
        for leaf in LEAVES {
            self.star.connect(leaf).await;
        }
        self.up = true;
        self.settle(&LEAVES).await;
    }

    async fn apart(&mut self) {
        self.settle(&LEAVES).await;
        for leaf in LEAVES {
            self.star.disconnect(leaf).await;
        }
        self.up = false;
    }

    /// Both ends of a Link have compared everything they may share.
    fn equal(&self, leaf: usize) -> bool {
        let a = Room::Group.a();
        let scopes = [(0, leaf), (leaf, 0)].map(|(i, j)| {
            let [p, other] = [i, j].map(|i| &self.star.peers[i]);
            let trust = p.node.trust().unwrap();
            p.settled(other, a)
                .then(|| trust.session(id(other.seed), a))
        });
        let set = match scopes {
            [Some(x), Some(y)] if x == y => match x {
                SyncScope::None => panic!("a room without a session"),
                SyncScope::Controls => Some(Set::Membership),
                SyncScope::Full => None,
            },
            _ => return false,
        };
        self.ids(0, set) == self.ids(leaf, set)
    }

    /// Entries that one end of a Link has and the other does not.
    fn missing(&self, leaves: &[usize]) -> String {
        let mut out = String::new();
        for &leaf in leaves {
            for (i, j) in [(0, leaf), (leaf, 0)] {
                let [has, held] = [i, j].map(|i| self.ids(i, Some(Set::Entries)));
                for &hash in has.difference(&held) {
                    let row = self.node(i).record(Room::Group.a(), hash);
                    let row = row.unwrap().unwrap();
                    let post = self.posts.get(&(row.signer, row.event.unwrap()));
                    out += &format!("device {} lacks {post:?}\n", SEEDS[j]);
                }
            }
        }
        out
    }

    async fn settle(&mut self, leaves: &[usize]) {
        let mut progress = Moves::new(self.star.peers.iter().map(|p| &p.node));
        loop {
            progress.seen();
            let mut ran = false;
            for p in &self.star.peers {
                ran |= p.node.step_due(None).await.unwrap();
                assert!(p.node.stalled_work().is_empty());
            }
            if ran {
                continue;
            }
            let clean = leaves.iter().chain(&[0]).all(|&i| {
                let streams = self.node(i).live_streams();
                streams.values().all(|&(_, dirty)| !dirty)
            });
            // The commit that made both ends equal can also queue work, after
            // the steps above. Its progress ends the wait below.
            let idle = |p: &Peer| p.node.jobs(0).unwrap().is_empty();
            if clean
                && leaves.iter().all(|&leaf| self.equal(leaf))
                && self.star.peers.iter().all(idle)
            {
                break;
            }
            let missing = || self.missing(leaves);
            worker::waits_or("the end of a departure", missing, progress.changed()).await;
        }
        self.look();
    }

    async fn reopen(&mut self, i: usize, disk: impl FnOnce(&std::path::Path, &mut wire::Places)) {
        assert!(!self.up);
        let old = self.star.peers.remove(i);
        let (new, _) = reopen(old, false, disk).await;
        self.star.peers.insert(i, new);
    }

    /// What only the replaced file held is gone. Nobody can expect it.
    async fn put_back(&mut self, i: usize, copy: Files) {
        self.reopen(i, |_, places| copy.put_back(places)).await;
        let mut posts = BTreeSet::new();
        let mut lefts = BTreeSet::new();
        for j in 0..SEEDS.len() {
            posts.extend(self.entries(j).map(|row| (row.signer, row.event.unwrap())));
            lefts.extend(self.ids(j, Some(Set::Membership)));
        }
        self.seen.remove(&i);
        self.look();
        self.posts.retain(|entry, _| posts.contains(entry));
        self.left = self.left.filter(|hash| lefts.contains(hash));
    }

    fn check(&self) {
        let person = seed_member(SEEDS[self.leaver]);
        let leaver = id(SEEDS[self.leaver]);
        let left = self.left;
        for i in 0..SEEDS.len() {
            let trust = self.node(i).trust().unwrap();
            assert_eq!(
                trust.membership_winner(Room::Group.a(), leaver, Some(person)),
                left
            );
            assert_eq!(self.writes(i), !self.leaves(i) || left.is_none());
            assert!(self.node(i).jobs(0).unwrap().is_empty());
        }
        // The leaver's last sessions carry no more posts, not even one that
        // only the leaver still had. A departure takes nothing away from
        // those who stay, whenever a post reaches them.
        let expected: BTreeMap<_, _> = self
            .posts
            .iter()
            .filter(|(post, _)| left.is_none() || self.seen.values().any(|s| s.contains(post)))
            .map(|(&(d, e), text)| ([d.as_bytes().as_slice(), e.as_bytes()].concat(), text))
            .collect();
        for i in (0..SEEDS.len()).filter(|&i| !self.leaves(i) || left.is_none()) {
            for row in self.entries(i) {
                assert_eq!(
                    row.status,
                    Status::Admitted,
                    "device {} holds {:?} back",
                    SEEDS[i],
                    row.event
                );
            }
            let page = self
                .node(i)
                .window::<ChatFeature>(Room::Group.a(), None, 50);
            let page = page.unwrap();
            assert!(matches!(page.status, ChatStatus::Ready { .. }) && !page.has_more);
            let shown: BTreeMap<_, _> = page
                .rows
                .iter()
                .map(|row| match row {
                    WindowRow::Item {
                        item_key,
                        view:
                            ItemRowView {
                                text: Some(text), ..
                            },
                        ..
                    } => (item_key.clone(), text),
                    row @ (WindowRow::Item { .. } | WindowRow::NotShown { .. }) => {
                        panic!("unexpected row {row:?}")
                    }
                })
                .collect();
            assert_eq!(shown, expected, "messages of device {}", SEEDS[i]);
            assert_eq!(self.node(i).unconfirmed(Room::Group.a()).unwrap(), 0);
        }
    }
}

async fn history(dir: &std::path::Path, plan: Plan, t: &mut Trace) {
    let mut group = Group::new(dir, plan.leaver, plan.owner).await;
    group.together().await;
    for op in plan.earlier {
        group.run(op, t).await;
    }
    let up = group.up;
    if up {
        group.apart().await;
    }
    let mut copy = None;
    group
        .reopen(plan.restored, |path, places| {
            copy = Some(Files::read(path, places))
        })
        .await;
    if up {
        group.together().await;
    }
    for op in plan.forgotten {
        group.run(op, t).await;
    }
    if group.up {
        group.apart().await;
    }
    group.put_back(plan.restored, copy.unwrap()).await;
    for op in plan.offline {
        group.run(op, t).await;
    }
    // Only a second contact confirms the posts that the first one returned.
    group.together().await;
    group.apart().await;
    group.together().await;
    group.check();
    group.star.shutdown().await;
}

fn draw(tc: &hegel::TestCase) -> Plan {
    let coin = || usize::from(tc.draw(gs::booleans()));
    let leaver = 1 + coin();
    let owner = [0, leaver][coin()];
    // The leaver is the device whose old copy matters most.
    let restored = match tc.draw(gs::integers::<usize>().max_value(5)) {
        i @ 0..=3 => i,
        _ => leaver,
    };
    let ops = |max: usize, link: bool| {
        let n = tc.draw(gs::integers::<usize>().max_value(max));
        (0..n)
            .map(|_| match tc.draw(gs::integers::<u8>().max_value(7)) {
                0..=2 => Op::Post(tc.draw(gs::integers::<usize>().max_value(3))),
                3 | 4 => Op::Post(restored),
                5 => Op::HubOnly,
                _ if link => Op::Link,
                _ => Op::Leave,
            })
            .collect::<Vec<_>>()
    };
    let mut plan = Plan {
        leaver,
        owner,
        restored,
        earlier: ops(4, true),
        forgotten: ops(6, true),
        offline: ops(5, false),
    };
    if coin() == 1 {
        // The last device gets this post after it may no longer be written.
        let ops = if coin() == 1 {
            &mut plan.forgotten
        } else {
            &mut plan.offline
        };
        let at = tc.draw(gs::integers::<usize>().max_value(ops.len()));
        let late = [
            Op::Apart,
            Op::Post(leaver),
            Op::HubOnly,
            Op::Leave,
            Op::HubOnly,
        ];
        ops.splice(at..at, late);
    }
    // Leave once while the copy waits, and mostly once more on the old copy.
    if coin() == 1 {
        let at = tc.draw(gs::integers::<usize>().max_value(plan.forgotten.len()));
        plan.forgotten.insert(at, Op::Leave);
        if coin() == 1 {
            plan.offline.push(Op::Leave);
        }
    }
    plan
}

#[test]
fn restored_store_and_departure() {
    evidence::histories("peer-departure", 100, |tc, t| {
        let plan = draw(&tc);
        eprintln!("peer-departure {plan:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(history(dir.path(), plan, t));
    });
}
