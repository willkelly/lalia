//! Draw operations from the world of inputs and the model's due work.
//! One turn is one externally observable transaction, even with many ids.
use super::*;
use commands::Request;
use hegel::{TestCase, generators as gs};
use lalia_core::observe::old::{rebuild, there_and_back};
use lalia_core::sync::{Charge, Leave, Opened, Position, Proof, Receipt};
use lalia_proto::ids::{DeviceId, EventId, MemberId};
use lalia_proto::roster::{AudienceKind, DeviceKind, Role};
use lalia_proto::seal::{HistorySealBody, sign_history_seal};
use lalia_proto::sender_keys::{
    PersistedKeyBook, PersistedSenderKey, SymmetricKey, open_key_wrap, seal_key_wrap,
};
use std::collections::{BTreeMap, BTreeSet};

#[path = "sync_caps.rs"]
mod caps;
#[path = "sync_cells.rs"]
mod cells;
#[path = "sync_contests.rs"]
mod contests;
#[path = "sync_edges.rs"]
mod edges;
#[path = "sync_dm.rs"]
mod group;
use group::{Operation, audiences, dm};
#[path = "sync_model.rs"]
mod model;
#[path = "sync_observe.rs"]
mod observation;
#[path = "sync_share_oracle.rs"]
mod oracle;
#[path = "sync_pages.rs"]
mod pages;
#[path = "sync_payload.rs"]
mod payload;
#[path = "sync_store_share.rs"]
mod sharing;
use sharing::own_home;
#[path = "sync_scenes.rs"]
mod scenes;
pub(super) use sharing::{FixedShares, home, scopes};
#[path = "sync_sources.rs"]
mod sources;
use model::{Control, ControlFact, Due, First, Model, Roles, Sealer};
use observation::{Observed, observe};

fn rooms() -> [AudienceId; 2] {
    [seed_aud(1), seed_aud(2)]
}

fn head(version: u64, roles: Roles) -> SignedEnvelope {
    head_with_owner(version, roles, 2)
}

fn head_with_owner(version: u64, roles: Roles, owner: u8) -> SignedEnvelope {
    roster_builder(version, roles, owner).sign()
}

#[test]
fn roster_only_dms_neither_schedule_work_nor_close_links() {
    use lalia_proto::chat::derive_personal_replica_id;
    use lalia_proto::dm::derive_direct_dm_id;
    use lalia_proto::link::{Frame, Keeper};
    use lalia_proto::roster::{RosterEvent, RosterState, step_mut};

    let local = seed_dev(1);
    let peer = seed_dev(2);
    let personal = derive_personal_replica_id(network(), seed_member(1));
    let direct = derive_direct_dm_id(network(), seed_member(1), seed_member(2));
    let base = |version| {
        roster_builder(version, Roles::default(), 2).audience(
            personal,
            AudienceKind::Personal,
            &[1],
        )
    };
    let extra = base(1)
        .audience(direct, AudienceKind::Dm, &[1, 2])
        .group_dm([47; 32], &[1, 2, 4], &[1, 2, 4])
        .sign();
    let mut legacy = RosterState::new(network(), seed_dev(250));
    step_mut(&mut legacy, RosterEvent::IncomingRoster(extra.clone()));
    for a in [direct, dm()] {
        assert!(legacy.can_read(local, a) && legacy.can_read(peer, a));
    }

    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("scope.sqlite"), builtin_features());
    let mut store = open(core.clone());
    let mut keeper = Keeper::new(local, network(), [1; 16]);
    let mut link = None;
    let mut expected_rights = None;
    let mut enumerated = Vec::new();
    let mut closed = Vec::new();
    let [a, b] = rooms();
    let real = BTreeSet::from([a, b, personal, home(2), home(4)]);
    let mut shares = None;
    for (version, env) in [(1, extra), (2, base(2).sign())] {
        let hash = *blake3::hash(env.payload.as_ref()).as_bytes();
        let result = store.commit_tx_plan(&trust(&store, env)).unwrap();
        if version == 1 {
            assert!(result.sync.work);
            shares = Some(FixedShares::new(&store, &[a, b], &[1, 2, 4], None));
        }
        for restored in [false, true] {
            if restored {
                drop(store);
                store = open(core.clone());
            }
            shares.as_ref().unwrap().check(&store);
            let db = store.sync().unwrap();
            let state = db.trust();
            let roster = state.roster();
            assert_eq!(roster.version(), version);
            assert_eq!(roster.body_hash(), Some(hash));
            assert_eq!(state.dm_ids().next(), None);
            enumerated.push(roster.audience_ids().into_iter().collect::<BTreeSet<_>>());
            let rights = [a, b, personal, direct, dm()]
                .map(|room| [local, peer].map(|d| (state.rights(d, room), state.session(d, room))));
            if let Some(expected) = &expected_rights {
                assert_eq!(expected, &rights);
            } else {
                expected_rights = Some(rights);
            }
            for job in db.jobs(0).unwrap() {
                if let Some(room) = job.position.audience {
                    assert!(real.contains(&room), "job for a roster-only DM: {job:?}");
                }
            }
            closed.extend(keeper.configure(roster, |_| true));
            if link.is_none() {
                let h = keeper.incoming(peer).unwrap();
                keeper.quic_up(h, 0).unwrap();
                let hello = Frame::Hello {
                    network: network(),
                    start: [2; 16],
                    version,
                    body_hash: hash,
                    capabilities: None,
                };
                assert!(keeper.connected(h, &hello, 0).unwrap().is_empty());
                assert!(keeper.agreed(h));
                link = Some(h);
            }
        }
    }
    assert!(
        closed.is_empty() && enumerated.iter().all(|ids| ids == &real),
        "roster-only DM affected Trust audiences or Link: {enumerated:?} {closed:?}"
    );
    assert!(
        keeper
            .snapshot(peer, 0)
            .unwrap()
            .links
            .contains_key(&link.unwrap())
    );
    shares.unwrap().finish(&mut store);
}

fn roster_builder(version: u64, roles: Roles, owner: u8) -> TestRosterBuilder {
    let [a, b] = rooms();
    let mut builder = TestRosterBuilder::new(network(), 250)
        .version(version)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, owner, !roles.revoked)
        .device(3, 1, true)
        .member(4, Role::Admin, true)
        .device(4, 4, roles.sealer != Sealer::Inactive)
        // The model does not know it: it must not stop or get any key.
        .broken_device(8, 4)
        .audience(
            a,
            AudienceKind::Channel,
            if roles.closed { &[2, 4] } else { &[1, 2, 4] },
        )
        .audience(
            b,
            AudienceKind::Channel,
            if roles.granted { &[1, 2, 4] } else { &[1, 4] },
        );
    for person in &mut builder.members {
        if person.member_id == seed_member(1) {
            person.first = match roles.founder {
                First::Local => vec![seed_dev(1)],
                First::Both => vec![seed_dev(1), seed_dev(3)],
                First::Other => vec![seed_dev(3)],
                First::Neither => Vec::new(),
            };
        }
        if person.member_id == seed_member(4) && roles.sealer == Sealer::Login {
            person.first.clear();
        }
    }
    if roles.sealer == Sealer::Unlisted {
        builder.devices.retain(|d| d.device_id != seed_dev(4));
    }
    if roles.unlisted {
        builder.devices.retain(|d| d.device_id != seed_dev(2));
    }
    if roles.blind {
        builder
            .devices
            .iter_mut()
            .find(|d| d.device_id == seed_dev(1))
            .unwrap()
            .kind = DeviceKind::BlindPeer;
    }
    builder
}

fn other_first(tc: &TestCase, now: First) -> First {
    let mut others = vec![First::Local, First::Both, First::Other, First::Neither];
    others.retain(|&f| f != now);
    others[pick(tc, &others)]
}

/// Take the third person's device out of those that may seal.
fn lost_sealer(tc: &TestCase) -> Sealer {
    let lost = [Sealer::Login, Sealer::Inactive, Sealer::Unlisted];
    lost[pick(tc, &lost)]
}

fn seal(a: AudienceId, signer: u8, pairs: Vec<(EventId, EntryHash)>, received: i64) -> Control {
    let env = sign_history_seal(
        &seed_sk(signer),
        &HistorySealBody {
            network_id: network(),
            audience_id: a,
            revoked_device: seed_dev(2),
            chunk_index: Some(0),
            sealed_entries: pairs.clone(),
        },
    )
    .unwrap();
    Control {
        a,
        env,
        received,
        fact: ControlFact::Seal(pairs),
        inclusion: None,
        damaged: false,
        charge: 0,
    }
}

fn open_at(core: &CoreConfig, limits: Limits) -> CoreStore {
    let mut s = CoreStore::open(core.clone(), Config { limits, ..config() }).unwrap();
    s.set_local_author(Some(AuthorId::Member(seed_member(1))));
    s
}

enum Step {
    Dm(Operation),
    Rebuild(AudienceId),
    Batch(Session, Vec<Post>, i64),
    Controls(Session, Vec<Control>),
    Denied(Session, Post),
    /// Device 2 goes on with a new key here, which comes with a later book.
    Rotate(AudienceId),
    Damage(EntryHash),
    StaleDamage(EntryHash),
    /// Records that lost their sequence, or with the flag also themselves.
    /// Their keys stay. The last flag runs the job of the first report
    /// before the second key is read.
    Lose(AudienceId, Vec<(EntryHash, bool)>, bool),
    Authority {
        roster: bool,
        keys: bool,
        roles: Roles,
    },
    Stale,
    Restage,
    Command(Request),
    Credit(Session, Vec<EntryHash>),
    Complete(Session, i64, Option<i64>),
    Restart(AudienceId, DeviceId),
    Page(Due),
    StalePage(Due, Position),
    Reopen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Finish {
    Commit,
    Rollback,
    InvalidTail,
    Empty,
    Oversize,
    DuplicateId,
}

struct Pending {
    plan: TxPlan,
    head: u64,
    book: PersistedKeyBook,
    rejected: bool,
}

struct History {
    core: CoreConfig,
    writers: bulk::Writers,
    prior: bulk::Writers,
    all: PersistedKeyBook,
    model: Model,
    attempted: BTreeMap<EntryHash, AudienceId>,
    staged: Option<Pending>,
    leave_plan: Option<TxPlan>,
    // Original session and ids eligible for an Ack before the departure.
    before_leave: Option<(Session, Vec<EntryHash>)>,
    stale_leave: Option<TxPlan>,
    retired: BTreeMap<Due, Position>,
    seen: Observed,
    edges: edges::Edges,
    sources: sources::Crossings,
}

fn pick<T>(tc: &TestCase, items: &[T]) -> usize {
    tc.draw(gs::integers::<usize>().max_value(items.len() - 1))
}

fn key_plan(s: &CoreStore, book: PersistedKeyBook) -> TxPlan {
    TxPlan {
        key_base: Some(s.sync().unwrap().key_base()),
        key_book: Some(book),
        ..Default::default()
    }
}

impl History {
    fn race(&self, tc: &TestCase, turn: i64) -> Option<Step> {
        let m = &self.model;
        match tc.draw(gs::integers::<u8>().max_value(9)) {
            0..=3 => self.membership_race(tc, turn),
            4..=6 => self.relay_race(tc, turn),
            7 | 8 => Some(match &self.staged {
                Some(p) if p.rejected => Step::Restage,
                Some(p) if p.head != self.seen.head || p.book != self.seen.book => Step::Stale,
                _ => Step::Authority {
                    roster: false,
                    keys: true,
                    roles: m.roles,
                },
            }),
            _ => {
                let a = rooms()[0];
                let d = seed_dev(2);
                if !m.writes(a, seed_dev(1)) || !m.writes(a, d) || !self.seen.ready.contains(&a) {
                    return None;
                }
                let counter = u64::try_from(turn).unwrap();
                let p = self.fresh(a, 2, 1000 + counter, m.next(a, d), turn, false);
                if m.installed(&p) {
                    return Some(Step::Rotate(a));
                }
                if m.saved
                    .values()
                    .any(|r| r.slot().0 == a && r.post.unavailable && r.status == Status::Key)
                {
                    return Some(Step::Authority {
                        roster: false,
                        keys: true,
                        roles: m.roles,
                    });
                }
                let s = Session {
                    counter,
                    ..session(a)
                };
                Some(Step::Batch(s, vec![self.operation(tc, p, false)], turn))
            }
        }
    }

    fn start(core: CoreConfig, limits: Limits) -> (Self, CoreStore) {
        let mut store = open_at(&core, limits);
        let (mut writers, _, mut setup) = bulk::prepare(&rooms(), 2);
        let (mut prior, _, _) = bulk::prepare_named(&rooms(), 1, "prior");
        let mut all = setup.key_book.take().unwrap();
        let mut book = all.clone();
        all.keys.extend(group::seed_keys(&mut writers, "current"));
        drop(group::seed_keys(&mut prior, "prior"));
        book.keys.retain(|k| k.sender_device == seed_dev(1));
        // The store writes every list, also an empty one.
        book.refused_approvals = Some(Vec::new());
        let roster = head(1, Roles::default());
        let model = Model::new(
            book.clone(),
            limits,
            *blake3::hash(&roster.payload).as_bytes(),
        );
        setup.key_base = Some(store.sync().unwrap().key_base());
        setup.key_book = Some(book);
        setup.sync = trust(&store, roster).sync;
        let effects = store.commit_tx_plan(&setup).unwrap();
        assert!(effects.sync.authority.is_some());
        let attempted = BTreeMap::new();
        let seen = observe(&store, &model, &attempted, &all);
        assert!(effects.sync.work);
        assert_eq!(
            seen.shares.keys().copied().collect::<BTreeSet<_>>(),
            rooms().into_iter().chain([1, 2, 4].map(home)).collect()
        );
        (
            Self {
                core,
                writers,
                prior,
                all,
                model,
                attempted,
                staged: None,
                leave_plan: None,
                before_leave: None,
                stale_leave: None,
                retired: BTreeMap::new(),
                seen,
                edges: edges::Edges::default(),
                sources: sources::Crossings::default(),
            },
            store,
        )
    }

    fn fresh(
        &self,
        a: AudienceId,
        author: u8,
        event: u64,
        seq: u64,
        stamp: i64,
        old: bool,
    ) -> Post {
        let writers = if old { &self.prior } else { &self.writers };
        let remote = Post::new(writers, a, event, seq, stamp);
        if author == 2 {
            return remote;
        }
        Post::signed(
            writers,
            AcceptedInput {
                device: seed_dev(1),
                author: AuthorId::Member(seed_member(1)),
                ..remote.input
            },
            seq,
        )
    }

    fn batch(&self, tc: &TestCase, s: Session, turn: i64) -> Step {
        let a = s.audience;
        let mut pool: Vec<_> = self
            .model
            .saved
            .values()
            .filter(|r| r.slot().0 == a)
            .collect();
        let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
        let mut posts = Vec::new();
        for _ in 0..n {
            if !pool.is_empty() && tc.draw(gs::booleans()) {
                let repairs: Vec<_> = pool
                    .iter()
                    .enumerate()
                    .filter_map(|(i, r)| {
                        let d = r.slot().1;
                        (r.damaged
                            && self
                                .model
                                .winners
                                .get(&r.slot())
                                .is_some_and(|w| w.0 == r.post.id())
                            && (!self.model.member(d) || !self.model.installed(&r.post)))
                        .then_some(i)
                    })
                    .collect();
                let i = if !repairs.is_empty() && tc.draw(gs::booleans()) {
                    repairs[pick(tc, &repairs)]
                } else {
                    pick(tc, &pool)
                };
                posts.push(pool.swap_remove(i).post.clone());
            } else {
                let author = if self.model.roles.unlisted {
                    1
                } else {
                    tc.draw(gs::integers::<u8>().min_value(1).max_value(2))
                };
                let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(10));
                let event = tc.draw(gs::integers::<u64>().max_value(3));
                let stamp = tc.draw(
                    gs::integers::<i64>()
                        .min_value(-7_200_000)
                        .max_value(7_200_000),
                );
                let prior = author == 1 && tc.draw(gs::booleans());
                let post = self.fresh(a, author, event, seq, stamp, prior);
                posts.push(self.operation(tc, post, prior));
            }
        }
        posts.sort_by_key(|p| std::cmp::Reverse(p.rank));
        Step::Batch(s, posts, 10_000 + turn)
    }

    fn draw(&self, tc: &TestCase, turn: i64) -> Step {
        let m = &self.model;
        let a = if !m.roles.closed && tc.draw(gs::booleans()) {
            rooms()[0]
        } else {
            rooms()[1]
        };
        let mut s = Session {
            peer: seed_dev(3),
            counter: u64::try_from(turn).unwrap(),
            ..session(a)
        };
        if m.writes(a, seed_dev(2)) && tc.draw(gs::booleans()) {
            s.peer = seed_dev(2);
        }
        let mut ids: Vec<_> = m
            .saved
            .iter()
            .filter(|(_, r)| r.slot().0 == a && r.inclusion.is_some())
            .map(|(&id, _)| id)
            .collect();
        let controls: Vec<_> = m
            .controls
            .iter()
            .filter(|(_, c)| c.a == a && m.listed(c.env.signer))
            .map(|(&id, _)| id)
            .collect();
        match tc.draw(gs::integers::<u8>().max_value(43)) {
            42 | 43 => self.draw_lost(tc),
            36 | 37 => {
                let chats: Vec<_> = audiences()
                    .into_iter()
                    .filter(|&chat| {
                        m.writes(chat, seed_dev(1)) && m.winners.keys().any(|k| k.0 == chat)
                    })
                    .collect();
                if chats.is_empty() {
                    return self.batch(tc, s, turn);
                }
                Step::Rebuild(chats[pick(tc, &chats)])
            }
            38..=41 => self.repair_step(tc, s, turn),
            28..=35 => self.draw_dm(tc, turn),
            0 => Step::Reopen,
            1..=3 if !self.seen.jobs.is_empty() => {
                let due: Vec<_> = self.seen.jobs.keys().copied().collect();
                Step::Page(due[pick(tc, &due)])
            }
            4 | 5 if !ids.is_empty() => Step::Damage(ids[pick(tc, &ids)]),
            6 | 7 if !ids.is_empty() => {
                let n = tc.draw(
                    gs::integers::<usize>()
                        .min_value(1)
                        .max_value(ids.len().min(256)),
                );
                let mut batch = Vec::with_capacity(n);
                for _ in 0..n {
                    let i = pick(tc, &ids);
                    batch.push(ids.swap_remove(i));
                }
                Step::Credit(s, batch)
            }
            8 | 9 => {
                let cut = if tc.draw(gs::booleans()) {
                    m.high[&a]
                } else {
                    tc.draw(gs::integers::<i64>().min_value(0).max_value(m.high[&a]))
                };
                let clean = match tc.draw(gs::integers::<u8>().max_value(2)) {
                    0 => None,
                    1 => Some(self.seen.generation),
                    _ => Some(
                        tc.draw(
                            gs::integers::<i64>()
                                .min_value(0)
                                .max_value(self.seen.generation.saturating_sub(1).max(0)),
                        ),
                    ),
                };
                Step::Complete(s, cut, clean)
            }
            10..=12 if !m.roles.blind => {
                let action = format!("sync-{}", tc.draw(gs::integers::<u8>().max_value(2)));
                let chat = if m.receipts.contains_key(&(rooms()[0], action.clone()))
                    && tc.draw(gs::booleans())
                {
                    rooms()[0]
                } else {
                    a
                };
                let changed =
                    m.receipts.contains_key(&(chat, action.clone())) && tc.draw(gs::booleans());
                Step::Command(Request {
                    a: chat,
                    stamp: 1234,
                    action,
                    changed,
                })
            }
            13 if self.staged.is_some() => {
                if self.staged.as_ref().unwrap().rejected {
                    Step::Restage
                } else {
                    Step::Stale
                }
            }
            14..=16 => {
                let roster = tc.draw(gs::booleans());
                let mut roles = m.roles;
                if roster {
                    match tc.draw(gs::integers::<u8>().max_value(8)) {
                        0 => roles.closed = !roles.closed,
                        1 | 2 => roles.granted = !roles.granted,
                        3 => roles.blind = !roles.blind,
                        4 | 5 => roles.unlisted = !roles.unlisted,
                        6 => roles.revoked = !roles.revoked,
                        7 => roles.founder = other_first(tc, roles.founder),
                        _ => {
                            roles = Roles {
                                closed: tc.draw(gs::booleans()),
                                granted: tc.draw(gs::booleans()),
                                blind: tc.draw(gs::booleans()),
                                unlisted: tc.draw(gs::booleans()),
                                ..m.roles
                            }
                        }
                    }
                }
                let keys = !roster || (!roles.blind && tc.draw(gs::booleans()));
                Step::Authority {
                    roster,
                    keys,
                    roles,
                }
            }
            17 if m.waiting.values().any(|&v| v) => {
                let (&(a, _, peer), _) = m.waiting.iter().find(|(_, v)| **v).unwrap();
                Step::Restart(a, peer)
            }
            18 | 19 if !m.roles.unlisted => Step::Controls(s, vec![self.draw_wrap(tc, a, 2, turn)]),
            20 => {
                let pairs: Vec<_> = m
                    .saved
                    .iter()
                    .filter(|(_, r)| r.slot().0 == a && r.slot().1 == seed_dev(2))
                    .map(|(&id, r)| (r.slot().2, id))
                    .collect();
                if pairs.is_empty() {
                    return self.batch(tc, s, turn);
                }
                let signer = if m.listed(seed_dev(4)) && tc.draw(gs::booleans()) {
                    4
                } else {
                    3
                };
                let pair = pairs[pick(tc, &pairs)];
                Step::Controls(s, vec![seal(a, signer, vec![pair], turn)])
            }
            21 if !controls.is_empty() => {
                let id = controls[pick(tc, &controls)];
                let c = &m.controls[&id];
                if !c.damaged && tc.draw(gs::booleans()) {
                    Step::Damage(id)
                } else {
                    Step::Controls(
                        s,
                        vec![Control {
                            received: turn,
                            ..c.clone()
                        }],
                    )
                }
            }
            22 => Step::Rotate(a),
            23 if !ids.is_empty() => Step::StaleDamage(ids[pick(tc, &ids)]),
            24 if !self.retired.is_empty() => {
                let choices: Vec<_> = self.retired.iter().collect();
                let (&key, position) = choices[pick(tc, &choices)];
                Step::StalePage(key, position.clone())
            }
            _ => self.batch(tc, s, turn),
        }
    }

    fn draw_lost(&self, tc: &TestCase) -> Step {
        let m = &self.model;
        let chats = audiences().into_iter().collect::<Vec<_>>();
        let a = chats[pick(tc, &chats)];
        let entries = m.saved.iter().filter(|(_, r)| r.slot().0 == a);
        let entries = entries.map(|(&id, r)| (id, r.inclusion, false));
        let controls = m.controls.iter().filter(|(_, c)| c.a == a);
        let controls = controls.map(|(&id, c)| {
            let wrap = matches!(c.fact, ControlFact::Wrap(..));
            (id, c.inclusion, wrap)
        });
        let mut listed: Vec<_> = entries
            .chain(controls)
            .filter(|(_, inclusion, _)| inclusion.is_some())
            .collect();
        let mut lost = Vec::new();
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(4)) {
            if listed.is_empty() {
                break;
            }
            let (id, _, wrap) = listed.swap_remove(pick(tc, &listed));
            lost.push((id, wrap && tc.draw(gs::booleans())));
        }
        if lost.is_empty() {
            return Step::Reopen;
        }
        Step::Lose(a, lost, tc.draw(gs::booleans()))
    }

    fn lose(
        &self,
        mut store: CoreStore,
        next: &mut Model,
        a: AudienceId,
        lost: &[(EntryHash, bool)],
        mut early: bool,
    ) -> CoreStore {
        drop(store);
        for &(id, gone) in lost {
            let audience_id = a;
            if gone {
                corrupt(
                    &self.core,
                    DiskCorruption::LoseSyncRecord { audience_id, id },
                );
                // Its charge stays until all signers here are counted again.
                for d in (1..=4).map(seed_dev) {
                    let charge = next.charge(a, d);
                    if charge.records > 0 {
                        next.frozen.insert((a, d), charge);
                    }
                }
                next.controls.remove(&id).unwrap();
                next.rows.remove(&id);
                next.uncovered.insert(a);
            } else {
                corrupt(
                    &self.core,
                    DiskCorruption::LoseSyncSequence { audience_id, id },
                );
                if let Some(r) = next.saved.get_mut(&id) {
                    r.inclusion = None;
                } else {
                    next.controls.get_mut(&id).unwrap().inclusion = None;
                }
            }
        }
        store = open_at(&self.core, next.limits);
        for set in [Set::Membership, Set::Keys, Set::Entries] {
            let whole = lalia_proto::sync::Range::whole(set);
            while let Err(error) = { store.sync().unwrap().keys(a, whole, None, K) } {
                let report = error.downcast::<Damaged>().unwrap();
                let Target::Key(_, key) = report.target else {
                    panic!("unexpected report {report:?}")
                };
                assert!(lost.iter().any(|(id, _)| *id == key.id()));
                let result = store
                    .commit_tx_plan(&action(Action::Damage(report)))
                    .unwrap();
                assert!(result.applied);
                assert_eq!(result.sync.damaged, BTreeSet::from([a]));
                let row = store.sync().unwrap().record(a, key.id()).unwrap();
                let Some(row) = row.filter(|_| std::mem::take(&mut early)) else {
                    continue;
                };
                let due = Due::Inclusion(a, row.signer);
                let db = store.sync().unwrap();
                let job = db.job(
                    lalia_core::sync::JobKind::Inclusion,
                    Some(a),
                    Some(row.signer),
                );
                let page = Action::Page {
                    position: job.unwrap().unwrap().position,
                    opened: vec![],
                    seal: None,
                };
                store.commit_tx_plan(&action(page)).unwrap();
                next.page(due, &[], None);
            }
        }
        store
    }

    fn repair_step(&self, tc: &TestCase, mut s: Session, turn: i64) -> Step {
        let m = &self.model;
        let winners: Vec<_> = m
            .winners
            .values()
            .filter_map(|&(id, _, _)| {
                let r = &m.saved[&id];
                let a = r.slot().0;
                ((r.damaged || r.inclusion.is_some())
                    && m.writes(a, seed_dev(3))
                    && (m.writes(a, seed_dev(1)) || m.roles.blind))
                    .then_some(r)
            })
            .collect();
        if winners.is_empty() {
            return self.batch(tc, s, turn);
        }
        let priority = winners
            .iter()
            .map(|r| (r.damaged, !m.member(r.slot().1), !m.installed(&r.post)))
            .max()
            .unwrap();
        let choices: Vec<_> = winners
            .into_iter()
            .filter(|r| (r.damaged, !m.member(r.slot().1), !m.installed(&r.post)) == priority)
            .collect();
        let r = choices[pick(tc, &choices)];
        let (a, d, _) = r.slot();
        if !r.damaged {
            return Step::Damage(r.post.id());
        }
        if m.member(d) && tc.draw(gs::booleans()) {
            let mut roles = m.roles;
            if d == seed_dev(1) {
                roles.blind = true;
            } else {
                roles.unlisted = true;
            }
            return Step::Authority {
                roster: true,
                keys: false,
                roles,
            };
        }
        s.audience = a;
        s.peer = seed_dev(3);
        Step::Batch(s, vec![r.post.clone()], 10_000 + turn)
    }

    fn plan(
        &mut self,
        store: &CoreStore,
        step: &Step,
        next: &mut Model,
        outcomes: &mut Vec<Outcome>,
        offered_wraps: &mut Vec<EntryHash>,
    ) -> TxPlan {
        match step {
            Step::Dm(op) => self.dm_plan(store, op, next, outcomes),
            Step::Batch(s, posts, received) => {
                let mut records = vec![];
                for p in posts {
                    self.attempted.insert(p.id(), s.audience);
                    let plain = p.open_with(&next.book);
                    records.push(Incoming {
                        envelope: p.envelope.clone(),
                        plaintext: Some(plain),
                    });
                    outcomes.push(next.store(p, Some(*s), *received));
                }
                action(Action::Record {
                    audience: s.audience,
                    records,
                    origin: Some(*s),
                })
            }
            Step::Controls(s, controls) => {
                let mut records = vec![];
                let mut ids = BTreeSet::new();
                for c in controls {
                    assert_eq!((c.a, c.received), (s.audience, controls[0].received));
                    assert!(ids.insert(record_id(&c.env)));
                    self.attempted.insert(record_id(&c.env), s.audience);
                    records.push(Incoming {
                        envelope: c.env.clone(),
                        plaintext: None,
                    });
                    outcomes.push(next.control(c.clone(), Some(*s)));
                }
                action(Action::Record {
                    audience: s.audience,
                    records,
                    origin: Some(*s),
                })
            }
            Step::StaleDamage(id) => {
                let p = &next.saved[id].post;
                let mut raw_hash = *blake3::hash(p.envelope.as_bytes()).as_bytes();
                raw_hash[0] ^= 1;
                action(Action::Damage(Damaged {
                    audience: p.input.chat,
                    target: Target::Record(*id),
                    raw_hash,
                }))
            }
            Step::Damage(id) => {
                if let Some(r) = next.saved.get_mut(id) {
                    assert!(r.inclusion.take().is_some());
                    r.damaged = true;
                    r.post.damage()
                } else {
                    let a = next.controls[id].a;
                    if next.covering(a).any(|(c, _)| record_id(&c.env) == *id) {
                        next.uncovered.insert(a);
                    }
                    let c = next.controls.get_mut(id).unwrap();
                    c.inclusion = None;
                    c.damaged = true;
                    action(Action::Damage(Damaged {
                        audience: c.a,
                        target: Target::Record(*id),
                        raw_hash: *blake3::hash(c.env.as_bytes()).as_bytes(),
                    }))
                }
            }
            Step::Credit(s, ids) => {
                for id in ids {
                    let r = next.saved.get_mut(id).unwrap();
                    assert_eq!(r.slot().0, s.audience);
                    if r.slot().1 == seed_dev(1)
                        && self.model.writes(s.audience, s.peer)
                        && (self.model.roles.blind || self.model.writes(s.audience, seed_dev(1)))
                    {
                        r.delivered = true;
                    }
                }
                action(Action::Credit {
                    session: *s,
                    ids: ids.clone(),
                })
            }
            Step::Complete(s, cut, clean) => {
                next.complete(*s, *cut);
                if let Some(through) = clean {
                    next.waiting.retain(|key, _| {
                        let w = self.seen.waiting[key];
                        key.0 != s.audience
                            || key.2 != s.peer
                            || w.observed > *through
                            || w.restart.is_some_and(|n| n > *through)
                    });
                }
                action(Action::Complete {
                    session: *s,
                    clean_through: *clean,
                    full_cut: Some(*cut),
                })
            }
            Step::Restart(a, peer) => {
                for (&(chat, _, p), w) in &mut next.waiting {
                    if (chat, p) == (*a, *peer) {
                        *w = false;
                    }
                }
                action(Action::Restarted {
                    audience: *a,
                    peer: *peer,
                    through: self.seen.generation,
                })
            }
            Step::Page(due) => {
                let position = self.seen.jobs[due].position.clone();
                let work = store.sync().unwrap().work(&position).unwrap();
                let mut plan = TxPlan::default();
                if let Due::Wraps(a, d) = *due {
                    let mut book = next.book.clone();
                    for env in &work.wraps {
                        let id = record_id(env);
                        let c = &next.controls[&id];
                        assert_eq!(c.a, a);
                        assert!(next.usable_wrap(c));
                        offered_wraps.push(id);
                        assert_eq!(env.as_bytes(), c.env.as_bytes());
                        let ControlFact::Wrap(k, recipient) = &c.fact else {
                            unreachable!()
                        };
                        assert_eq!(k.sender_device, d);
                        if *recipient == seed_dev(1) {
                            let (_, opened) =
                                open_key_wrap(&seed_enc(1), seed_dev(1), env).unwrap();
                            assert_eq!(opened.key_id(), k.key_id);
                            if !book.keys.contains(k) {
                                book.keys.push(k.clone());
                            }
                        }
                    }
                    if book != next.book {
                        next.book = book.clone();
                        plan = key_plan(store, book);
                    }
                } else {
                    assert!(work.wraps.is_empty());
                }
                let signed = if let Due::Seals(a, d) = *due {
                    let pairs = next.seal_page(a, d, &position.cursor);
                    assert_eq!(work.seal, pairs);
                    if pairs.is_empty() {
                        None
                    } else {
                        let c = seal(a, 1, pairs, 789);
                        self.attempted.insert(record_id(&c.env), a);
                        assert_eq!(next.control(c.clone(), None), Outcome::Stored);
                        Some(c.env)
                    }
                } else {
                    assert!(work.seal.is_empty());
                    None
                };
                let opened = work
                    .open
                    .iter()
                    .map(|(id, env)| {
                        let p = &next.saved[id].post;
                        assert_eq!(next.status(p), Status::Admitted);
                        assert_ne!(next.saved[id].status, Status::Admitted);
                        assert!(!next.saved[id].damaged);
                        assert_eq!(env.as_bytes(), p.envelope.as_bytes());
                        Opened {
                            id: *id,
                            raw_hash: *blake3::hash(p.envelope.as_bytes()).as_bytes(),
                            plaintext: p.open_with(&next.book),
                        }
                    })
                    .collect();
                plan.sync = Some(Action::Page {
                    position,
                    opened,
                    seal: signed,
                });
                plan
            }
            Step::Authority {
                roster,
                keys,
                roles,
            } => {
                let mut book = self.with_group_keys(next);
                // The keys of the sibling come with a later book than those
                // of the other person.
                if !next
                    .book
                    .keys
                    .iter()
                    .any(|k| k.sender_device == seed_dev(2))
                {
                    book.keys.retain(|k| k.sender_device != seed_dev(3));
                }
                book.keys.retain(|k| {
                    (!roles.blind && (!roles.closed || k.audience_id != rooms()[0]))
                        || next.book.keys.contains(k)
                });
                let n = next.head + 1;
                let mut plan = if *keys {
                    key_plan(store, book)
                } else {
                    TxPlan::default()
                };
                let change = roster.then(|| {
                    let env = head(n, *roles);
                    let hash = *blake3::hash(&env.payload).as_bytes();
                    plan.sync = trust(store, env).sync;
                    (n, hash, *roles)
                });
                next.authority(change, plan.key_book.clone());
                plan
            }
            Step::Restage => {
                let n = next.head + 2;
                let roles = Roles {
                    closed: false,
                    blind: false,
                    ..next.roles
                };
                let env = head(n, roles);
                let hash = *blake3::hash(&env.payload).as_bytes();
                let mut plan = key_plan(store, self.with_group_keys(next));
                plan.sync = trust(store, env).sync;
                next.authority(Some((n, hash, roles)), plan.key_book.clone());
                plan
            }
            Step::Command(_)
            | Step::Reopen
            | Step::Lose(..)
            | Step::Rebuild(_)
            | Step::Rotate(_)
            | Step::Denied(..)
            | Step::Stale
            | Step::StalePage(..) => unreachable!(),
        }
    }

    fn rotate(&mut self, store: &mut CoreStore, a: AudienceId) {
        let d = seed_dev(2);
        let mut fewer = self.model.book.clone();
        fewer
            .keys
            .retain(|k| k.audience_id != a || k.sender_device != d);
        if fewer != self.model.book {
            let refused = store.commit_tx_plan(&key_plan(store, fewer)).unwrap_err();
            assert!(
                refused.to_string().contains("key book lost a key"),
                "{refused:?}"
            );
        }
        // A group gets its keys from its wraps alone.
        if a.is_group_dm_id() {
            return;
        }
        let bytes =
            *blake3::hash(&u64::try_from(self.all.keys.len()).unwrap().to_be_bytes()).as_bytes();
        let mut key = PersistedSenderKey {
            audience_id: a,
            sender_device: d,
            key_id: SymmetricKey::from_bytes(bytes).key_id(),
            key_bytes: bytes.into(),
            is_outbound: true,
        };
        let writer = self.writers.get_mut(&d).unwrap();
        writer.keys.restore_persisted_keys(vec![key.clone()]);
        key.is_outbound = false;
        self.all.keys.push(key);
    }

    fn with_group_keys(&self, m: &Model) -> PersistedKeyBook {
        let mut book = m.book.clone();
        book.keys.clone_from(&self.all.keys);
        book.keys.retain(|k| !k.audience_id.is_group_dm_id());
        for key in &mut book.keys {
            if key.sender_device == seed_dev(1) {
                key.is_outbound = m.book.keys.iter().any(|k| {
                    k.audience_id == key.audience_id
                        && k.key_id == key.key_id
                        && k.sender_device == key.sender_device
                        && k.is_outbound
                });
            }
        }
        book.keys.extend(
            m.book
                .keys
                .iter()
                .filter(|k| k.audience_id.is_group_dm_id())
                .cloned(),
        );
        book
    }

    fn turn(
        &mut self,
        mut store: CoreStore,
        step: Step,
        finish: Finish,
        trace: &mut Trace,
    ) -> CoreStore {
        let mut next = self.model.clone();
        if let Step::Dm(Operation::Leave(c)) = &step
            && finish == Finish::Commit
        {
            let peer = seed_dev(3);
            assert!(self.seen.writers.contains(&(dm(), peer)));
            let session = Session {
                peer,
                counter: u64::try_from(c.received).unwrap(),
                ..session(dm())
            };
            let pending = self
                .seen
                .rows
                .iter()
                .filter_map(|(&id, r)| {
                    (r.audience == dm()
                        && r.slot.is_some()
                        && r.signer == seed_dev(1)
                        && !r.delivered
                        && r.sequence.is_some())
                    .then_some(id)
                })
                .collect();
            self.before_leave = Some((session, pending));
        }
        next.assigned.clear();
        let mut outcomes = vec![];
        let mut stale = None;
        let mut wake = BTreeSet::new();
        let mut scheduling = None;
        let mut invalid = None;
        let staged_work = (finish == Finish::Commit)
            .then(|| self.before_crossing(&store, &step))
            .flatten();
        let rollback = finish == Finish::Rollback;
        if rollback {
            store.set_fault(StoreFault::FailNextCommit("history rollback".into()));
        }
        let mut unchanged = finish != Finish::Commit;
        let tokens = audiences().map(|a| store.chat_token(a));
        match &step {
            Step::Rebuild(a) => self.rebuild(&mut store, *a, trace),
            Step::Dm(Operation::WrongBody) => {
                group::wrong_body(&store);
                unchanged = true;
            }
            Step::Dm(Operation::StaleLeave) => {
                let stale = self.stale_leave.take().unwrap();
                assert!(matches!(
                    store.commit_tx_plan(&stale),
                    Err(CommitError::Stale)
                ));
                unchanged = true;
            }
            Step::Dm(Operation::Replay { changed, stale }) => {
                self.replay_leave(&mut store, *changed, *stale);
                self.refuse_after_leave(&mut store);
                unchanged = true;
            }
            Step::Reopen => {
                drop(store);
                store = open_at(&self.core, next.limits);
                self.before_leave = None;
                self.staged = None;
                self.retired.clear();
                unchanged = true;
            }
            Step::Lose(a, lost, early) => {
                store = self.lose(store, &mut next, *a, lost, *early);
                self.before_leave = None;
                self.staged = None;
                self.retired.clear();
            }
            Step::StalePage(key, position) => {
                assert_ne!(self.seen.jobs.get(key).map(|j| &j.position), Some(position));
                let error = store.sync().unwrap().work(position).unwrap_err();
                assert!(matches!(
                    error.downcast_ref::<CommitError>(),
                    Some(CommitError::Stale)
                ));
                let result = store
                    .commit_tx_plan(&action(Action::Page {
                        position: position.clone(),
                        opened: vec![],
                        seal: None,
                    }))
                    .unwrap();
                assert!(result.visible_changed_chats.is_empty());
                let e = result.sync;
                assert!(
                    e.outcomes.is_empty()
                        && e.authority.is_none()
                        && !e.work
                        && e.included.is_empty()
                        && e.ready.is_empty()
                        && e.damaged.is_empty()
                        && e.restart.is_empty()
                        && e.leave_receipt.is_none()
                );
                self.retired.remove(key);
                unchanged = true;
            }
            Step::Rotate(a) => {
                self.rotate(&mut store, *a);
                unchanged = true;
            }
            Step::Denied(s, post) => {
                self.attempted.insert(post.id(), s.audience);
                let mut plan = post.receive(self.model.installed(post));
                let Some(Action::Record { origin, .. }) = &mut plan.sync else {
                    unreachable!()
                };
                *origin = Some(*s);
                let result = store.commit_tx_plan(&plan);
                assert!(
                    matches!(&result, Err(CommitError::Storage(e)) if e.to_string().contains("record permission")),
                    "{result:?}"
                );
                unchanged = true;
            }
            Step::Stale => {
                let old = self.staged.as_mut().unwrap();
                stale = Some((old.head != self.seen.head, old.book != self.seen.book));
                assert!(matches!(
                    store.commit_tx_plan(&old.plan),
                    Err(CommitError::Stale)
                ));
                old.rejected = true;
                unchanged = true;
            }
            Step::Command(req) => {
                let key = (req.a, req.action.clone());
                let prior = next.receipts.get(&key).copied();
                let seq = next.next(req.a, seed_dev(1));
                let rotation = prior.is_none().then(|| next.rotate(req)).flatten();
                let local = seed_dev(1);
                let mut previous = None;
                let staged = rotation.as_ref().map(|(key, wraps)| {
                    let writer = self.writers.get_mut(&local).unwrap();
                    previous = Some(writer.keys.clone());
                    writer.keys.restore_persisted_keys(vec![key.clone()]);
                    for c in wraps {
                        self.attempted.insert(record_id(&c.env), req.a);
                        assert_eq!(next.control(c.clone(), None), Outcome::Stored);
                    }
                    (
                        next.book.clone(),
                        wraps.iter().map(|c| c.env.clone()).collect(),
                    )
                });
                if let Some(post) = req.submit(
                    &mut store,
                    &self.writers,
                    staged,
                    prior,
                    seq,
                    next.nr + 1,
                    rollback,
                ) {
                    if let Some((fresh, _)) = rotation {
                        self.all.keys.push(fresh);
                    }
                    self.attempted.insert(post.id(), req.a);
                    let nr = next.nr + 1;
                    assert_eq!(next.store(&post, None, req.stamp), Outcome::Stored);
                    assert_eq!(nr, next.nr);
                    next.receipts.insert(key, (post.input.event_id, nr));
                } else {
                    if let Some(keys) = previous {
                        self.writers.get_mut(&local).unwrap().keys = keys;
                    }
                    unchanged = true;
                }
            }
            _ => {
                if matches!(step, Step::Authority { .. }) && !rollback {
                    let mut plan = key_plan(&store, self.with_group_keys(&next));
                    plan.sync = trust(
                        &store,
                        head(
                            next.head + 2,
                            Roles {
                                closed: false,
                                blind: false,
                                ..next.roles
                            },
                        ),
                    )
                    .sync;
                    self.staged = Some(Pending {
                        plan,
                        head: self.seen.head,
                        book: self.seen.book.clone(),
                        rejected: false,
                    });
                }
                let mut offered_wraps = vec![];
                let mut plan =
                    self.plan(&store, &step, &mut next, &mut outcomes, &mut offered_wraps);
                let lost_reader = model::DEVICES
                    .map(seed_dev)
                    .into_iter()
                    .any(|d| self.model.writes(dm(), d) && !next.writes(dm(), d));
                if lost_reader
                    && next
                        .book
                        .keys
                        .iter()
                        .any(|k| k.audience_id == dm() && k.is_outbound)
                {
                    for k in &mut next.book.keys {
                        if k.audience_id == dm() {
                            k.is_outbound = false;
                        }
                    }
                    plan.key_base = Some(store.sync().unwrap().key_base());
                    plan.key_book = Some(next.book.clone());
                }
                next.sharing_policy(&self.model);
                if finish == Finish::Commit
                    && self.model.leave.is_none()
                    && self.model.writes(dm(), seed_dev(1))
                    && (plan.key_book.is_some()
                        || matches!(
                            step,
                            Step::Authority { roster: true, .. }
                                | Step::Restage
                                | Step::Dm(Operation::LoseBody | Operation::LoseSlot(_))
                        )
                        || matches!(&step,Step::Dm(Operation::Introduce(c)|Operation::Left(c)) if self.model.changes_slot(c)))
                {
                    self.stale_leave = Some(group::pending_leave(&store, &self.model));
                }
                if let Some(Action::Credit { ids, .. }) = &mut plan.sync {
                    match finish {
                        Finish::DuplicateId => ids.push(ids[0]),
                        Finish::Empty => assert!(ids.is_empty()),
                        Finish::Oversize => assert_eq!(ids.len(), 257),
                        Finish::InvalidTail => unreachable!(),
                        Finish::Commit | Finish::Rollback => {}
                    }
                }
                if let Some(Action::Record {
                    records, audience, ..
                }) = &mut plan.sync
                {
                    match finish {
                        Finish::InvalidTail => {
                            let other = if *audience == rooms()[0] {
                                rooms()[1]
                            } else {
                                rooms()[0]
                            };
                            let tail = Post::new(&self.writers, other, 999, 99, 0);
                            assert!(
                                store
                                    .sync()
                                    .unwrap()
                                    .record(*audience, tail.id())
                                    .unwrap()
                                    .is_none()
                            );
                            invalid = Some((*audience, tail.id()));
                            self.attempted.insert(tail.id(), other);
                            records.push(Incoming {
                                plaintext: Some(tail.open_with(&next.book)),
                                envelope: tail.envelope,
                            });
                        }
                        Finish::DuplicateId => {
                            records.push(Incoming {
                                envelope: records[0].envelope.clone(),
                                plaintext: records[0].plaintext.clone(),
                            });
                        }
                        Finish::Empty => assert!(records.is_empty()),
                        Finish::Oversize => assert_eq!(records.len(), 257),
                        Finish::Commit | Finish::Rollback => {}
                    }
                }
                let result = store.commit_tx_plan(&plan);
                match finish {
                    Finish::Rollback => {
                        let error = result.unwrap_err();
                        assert!(
                            matches!(&error,CommitError::Storage(e) if e.to_string().contains("history rollback")),
                            "{error:?}"
                        );
                    }
                    Finish::Commit => {
                        let result = result.unwrap();
                        if let Some(Action::Page {
                            position, opened, ..
                        }) = &plan.sync
                        {
                            let Step::Page(due) = &step else {
                                unreachable!()
                            };
                            let successor = store
                                .sync()
                                .unwrap()
                                .job(position.kind, position.audience, position.signer)
                                .unwrap();
                            let through = successor
                                .as_ref()
                                .filter(|j| j.position.generation == position.generation)
                                .map(|j| j.position.cursor.as_slice());
                            if let Some(end) = through {
                                assert!(end > position.cursor.as_slice(), "page did not advance");
                            }
                            if let Due::Wraps(a, d) = *due {
                                let expected:Vec<_>=self.model.controls.iter().filter(|(id,c)|c.a==a &&
                                    matches!(&c.fact,ControlFact::Wrap(k,_) if k.sender_device==d) &&
                                    id.as_bytes().as_slice()>position.cursor.as_slice() &&
                                    through.is_none_or(|end|id.as_bytes().as_slice()<=end) &&
                                    self.model.usable_wrap(c)).map(|(&id,_)|id).collect();
                                assert_eq!(offered_wraps, expected);
                            }
                            let expected = next.page(*due, &position.cursor, through);
                            assert_eq!(opened.iter().map(|p| p.id).collect::<Vec<_>>(), expected);
                        }
                        assert_eq!(result.sync.outcomes, outcomes);
                        assert_eq!(result.assigned_nrs, next.assigned);
                        match &step {
                            Step::Dm(op) => {
                                assert_eq!(
                                    result.sync.authority,
                                    group::expected_change(op, &self.model, &next)
                                );
                                if matches!(op, Operation::StaleSlot(_))
                                    || matches!(op,Operation::Introduce(c)|Operation::Left(c) if !self.model.changes_slot(c))
                                {
                                    unchanged = true;
                                    assert!(!result.sync.work && result.sync.restart.is_empty());
                                }
                            }
                            Step::Authority { roster: true, .. } | Step::Restage => {
                                let Some(lalia_proto::trust::Change::Roster {
                                    dropped, added, ..
                                }) = &result.sync.authority
                                else {
                                    panic!("missing roster effects")
                                };
                                let devices = [seed_dev(2), seed_dev(4)];
                                assert_eq!(
                                    *dropped,
                                    devices
                                        .into_iter()
                                        .filter(|&d| self.model.listed(d) && !next.listed(d))
                                        .collect()
                                );
                                assert_eq!(
                                    *added,
                                    devices
                                        .into_iter()
                                        .filter(|&d| !self.model.listed(d) && next.listed(d))
                                        .collect()
                                );
                            }
                            _ => assert!(result.sync.authority.is_none()),
                        }
                        if matches!(step, Step::Dm(Operation::Leave(_))) {
                            assert_eq!(result.sync.leave_receipt, next.leave);
                            self.leave_plan = Some(plan);
                        } else {
                            assert!(result.sync.leave_receipt.is_none());
                        }
                        let included = audiences()
                            .into_iter()
                            .filter(|a| next.high[a] > self.model.high[a])
                            .collect::<BTreeSet<_>>();
                        assert_eq!(result.sync.included, included);
                        let damaged = if let Step::Damage(id) = &step {
                            BTreeSet::from([self.attempted[id]])
                        } else if matches!(
                            step,
                            Step::Dm(Operation::LoseBody | Operation::LoseSlot(_))
                        ) {
                            BTreeSet::from([dm()])
                        } else {
                            BTreeSet::new()
                        };
                        assert_eq!(result.sync.damaged, damaged);
                        scheduling = Some((result.sync.work, result.sync.restart));
                        let ready: BTreeSet<_> = audiences()
                            .into_iter()
                            .filter(|a| {
                                !self.seen.ready.contains(a)
                                    && store.sync().unwrap().ready(*a).unwrap()
                            })
                            .collect();
                        assert_eq!(result.sync.ready, ready);
                        if matches!(step, Step::Restage) {
                            self.staged = None;
                        }
                        wake = result.visible_changed_chats;
                    }
                    Finish::InvalidTail => {
                        assert!(
                            matches!(&result, Err(CommitError::Record(lalia_proto::wire::WireError::Decode(reason)))
                            if reason.contains("WrongAudience")),
                            "{result:?}"
                        );
                        let (a, id) = invalid.unwrap();
                        assert!(store.sync().unwrap().record(a, id).unwrap().is_none());
                    }
                    _ => assert!(matches!(result, Err(CommitError::Record(_))), "{result:?}"),
                }
            }
        }
        let committed = if unchanged { &self.model } else { &next };
        let mut after = observe(&store, committed, &self.attempted, &self.all);
        let share_work = sharing::transition(
            &self.model,
            committed,
            self.seen.generation,
            &self.seen.shares,
            &after.shares,
        );
        if !unchanged {
            self.model = next;
        }
        if let Some((work, restart)) = scheduling {
            // Updating only a pending proof does not publish another page.
            assert_eq!(
                work,
                share_work
                    || after.jobs.iter().any(|(key, job)| self
                        .seen
                        .jobs
                        .get(key)
                        .is_none_or(|old| old.position != job.position))
            );
            let restarted: BTreeSet<_> = after
                .waiting
                .iter()
                .filter_map(|(key, w)| {
                    (w.restart.is_some()
                        && w.restart != self.seen.waiting.get(key).and_then(|old| old.restart))
                    .then_some(key.0)
                })
                .collect();
            assert_eq!(restart, restarted);
        }
        if matches!(step, Step::Reopen) {
            // What a rebuild reports is kept in memory.
            self.seen.snapshot.store_damage.clear();
        }
        if unchanged || matches!(step, Step::StaleDamage(_)) {
            assert_eq!(self.seen, after);
            if !matches!(step, Step::Reopen) {
                assert_eq!(tokens, audiences().map(|a| store.chat_token(a)));
                assert!(wake.is_empty());
            }
        }
        if finish == Finish::Commit
            && matches!(step, Step::Authority { .. } | Step::Restage | Step::Dm(_))
        {
            assert_eq!(
                wake,
                self.seen
                    .allowed
                    .symmetric_difference(&after.allowed)
                    .copied()
                    .collect()
            );
        }
        if !matches!(
            step,
            Step::Command(_) | Step::Reopen | Step::Lose(..) | Step::Rebuild(_)
        ) {
            for (a, old) in audiences().into_iter().zip(tokens) {
                assert_eq!(store.chat_token(a), old + u64::from(wake.contains(&a)));
            }
        }
        if matches!(step, Step::Credit(..) | Step::Page(Due::Proof(_))) {
            let mut expected = BTreeSet::new();
            for (&id, &delivered) in &after.visible {
                if delivered && !self.seen.visible[&id] {
                    expected.insert(self.model.saved[&id].slot().0);
                }
            }
            assert_eq!(wake, expected);
        }
        if finish != Finish::Commit && matches!(step, Step::Batch(..) | Step::Credit(..)) {
            drop(store);
            store = open_at(&self.core, self.model.limits);
            self.before_leave = None;
            self.staged = None;
            self.retired.clear();
            after.snapshot.store_damage.clear();
            assert_eq!(
                after,
                observe(&store, &self.model, &self.attempted, &self.all)
            );
        }
        for (&key, old) in &self.seen.jobs {
            if after
                .jobs
                .get(&key)
                .is_none_or(|now| now.position != old.position)
            {
                self.retired.insert(key, old.position.clone());
            }
        }
        if let Some((a, id)) = invalid {
            assert!(store.sync().unwrap().record(a, id).unwrap().is_none());
            assert!(!after.rows.contains_key(&id));
            trace.same("candidate", "absent", "invalidAtCommit");
        }
        if let Some(page) = staged_work {
            self.check_crossing(&mut store, &after, page, trace);
        }
        cells::record(trace, &self.seen, &after, &step, finish, stale, &outcomes);
        if finish == Finish::Commit {
            self.sources
                .record(trace, &self.seen, &after, &step, &outcomes, &self.model);
            caps::record(trace, &self.seen, &after, &step, self.model.limits);
            self.edges
                .record(trace, &self.seen, &after, &step, &outcomes, &wake);
            edges::primary(trace, &self.seen, &after, &step);
            if matches!(step, Step::Reopen) {
                edges::seek(trace, &store, &after);
            }
        }
        self.seen = after;
        store
    }
}

impl History {
    fn with_access(&self) -> BTreeSet<AudienceId> {
        rusqlite::Connection::open(self.core.path.as_ref().unwrap())
            .unwrap()
            .prepare("SELECT chat FROM chat_access")
            .unwrap()
            .query_map([], |r| r.get(0).map(AudienceId::from_bytes))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// The older form does not say from when a message counts, and nobody can
    /// read it in a damaged one. A chat that the device may not read gets its
    /// view only when it may again, and the model expects it at once.
    fn converts(&self) -> bool {
        let unread = |r: &model::Saved| r.damaged && r.post.notice().is_none();
        let mut chats = self.with_access();
        chats.extend(self.model.winners.keys().map(|slot| slot.0));
        !self.model.saved.values().any(unread) && chats.is_subset(&self.seen.allowed)
    }

    /// The store comes back out of its older form, and everything goes on.
    fn convert(&mut self, mut store: CoreStore) -> CoreStore {
        let path = self.core.path.clone().unwrap();
        // An empty chat that the device may no longer read loses its view.
        let access = self.with_access();
        for &a in &access {
            if store.chat_run_state(a).unwrap().is_some() {
                store.rebuild_view(a, store.view_version()).unwrap();
            }
        }
        rebuild(&mut store).unwrap();
        drop(store);
        store = open_at(&self.core, self.model.limits);
        let mut before = observe(&store, &self.model, &self.attempted, &self.all);
        for job in before.jobs.values_mut() {
            use lalia_core::sync::JobKind::{Inclusion, Recount, Seals};
            // An id says nothing to the jobs that now go on after a number.
            if matches!(job.position.kind, Inclusion | Recount | Seals) {
                job.position.cursor.clear();
                job.partial = Charge::default();
            }
        }
        there_and_back(store, &path, config()).unwrap();
        let lost = |chat: &[u8]| !access.iter().any(|a| a.as_bytes() == chat);
        before.snapshot.chats.retain(|c| !lost(&c.chat));
        self.model.viewed = access;
        self.model.converted();
        // The first open queues one inspection of the old originals for
        // erasures. Its pages share one generation. A plain reopen below
        // must leave that counter and every surviving job unchanged.
        before.generation += 1;
        store = open_at(&self.core, self.model.limits);
        let inspected = store.sync().unwrap().generation().unwrap();
        assert_eq!(inspected, before.generation);
        rebuild(&mut store).unwrap();
        drop(store);
        // What a rebuild reports is kept in memory.
        store = open_at(&self.core, self.model.limits);
        let mut after = observe(&store, &self.model, &self.attempted, &self.all);
        // The snapshot goes by the short numbers of the names, and those are new.
        for seen in [&mut after, &mut before] {
            let s = &mut seen.snapshot;
            s.entries.sort_by_key(|e| (e.chat.clone(), e.nr));
            s.items
                .sort_by_key(|i| (i.chat.clone(), i.feature, i.item.clone()));
            // An ordinary message has none, and the others count from one.
            s.items.iter_mut().for_each(|i| i.row = i.row.min(0));
        }
        // The views of chats without a message are new.
        let had: BTreeSet<_> = self.model.winners.keys().map(|slot| slot.0).collect();
        let chats = after.snapshot.chats.iter();
        let new = chats.filter(|c| !had.iter().any(|a| c.chat == a.as_bytes()));
        let new: Vec<_> = new
            .filter(|c| !before.snapshot.chats.contains(c))
            .cloned()
            .collect();
        before.snapshot.chats.extend(new);
        before.snapshot.chats.sort_by(|a, b| a.chat.cmp(&b.chat));
        assert_eq!(after, before, "converted");
        self.seen = observe(&store, &self.model, &self.attempted, &self.all);
        self.before_leave = None;
        self.staged = None;
        self.retired.clear();
        store
    }

    // Each page must remove an obligation, promote a pending proof or
    // advance a cursor. Bound the drain by input size, not elapsed time.
    fn drain(
        &mut self,
        tc: &TestCase,
        mut store: CoreStore,
        trace: &mut Trace,
        wanted: impl Fn(&Due) -> bool,
    ) -> CoreStore {
        let rows = self.model.saved.len() + self.model.controls.len() + audiences().len() + 2;
        let mut budget = rows * (self.seen.jobs.len() + 1);
        loop {
            let jobs: Vec<_> = self.seen.jobs.keys().copied().filter(&wanted).collect();
            if jobs.is_empty() {
                return store;
            }
            budget = budget.checked_sub(1).expect("work did not settle");
            let page = Step::Page(jobs[pick(tc, &jobs)]);
            store = self.turn(store, page, Finish::Commit, trace);
        }
    }
}

fn schedule(tc: TestCase, trace: &mut Trace) {
    let dir = tempfile::tempdir().unwrap();
    let mut core = CoreConfig::persistent(dir.path().join("history.sqlite"), builtin_features());
    // Some take many turns to prepare a chat, and show a part of it meanwhile.
    if tc.draw(gs::integers::<u8>().max_value(7)) == 0 {
        core.chunk_size = 2;
    }
    let limits = Limits {
        records: tc.draw(gs::integers::<u64>().min_value(1).max_value(5)),
        bytes: 64 * 1024 * 1024,
        per_event: 8,
    };
    let (mut h, mut store) = History::start(core, limits);
    let turns = tc.draw(gs::integers::<i64>().min_value(24).max_value(48));
    let group_focus = tc.draw(gs::booleans());
    let contest = contests::Focus::draw(&tc);
    let focus = group::focus(&tc);
    for index in 1..=2 * turns {
        let turn = 3 * index;
        let sealed = matches!(focus, Some(group::Focus::Sealed));
        if sealed && tc.draw(gs::integers::<u8>().max_value(11)) == 0 {
            store = h.drain(&tc, store, trace, group::concerns);
            group::other_arrival_order(&h, &tc, &store, trace);
        }
        if tc.draw(gs::integers::<u8>().max_value(3)) == 0
            && let Some(extra) = h.race(&tc, turn - 2)
        {
            let finish = if matches!(extra, Step::Dm(Operation::Introduce(_)))
                && !h.model.body
                && tc.draw(gs::booleans())
            {
                Finish::Rollback
            } else {
                Finish::Commit
            };
            store = h.turn(store, extra, finish, trace);
        }
        if tc.draw(gs::integers::<u8>().max_value(39)) == 0 && h.converts() {
            tc.event("converted");
            store = h.convert(store);
        }
        if index % 2 == 1 && tc.draw(gs::booleans()) {
            let extra = contest.input(&h, &tc, turn - 1);
            store = h.turn(store, extra, Finish::Commit, trace);
        }
        let step = if index % 2 == 0 && !(sealed && tc.draw(gs::booleans())) {
            h.draw_sources(&tc, turn)
        } else if let Some(step) = focus.and_then(|f| f.draw(&h, &tc, turn)) {
            step
        } else if group_focus && tc.draw(gs::integers::<u8>().max_value(3)) == 0 {
            h.draw_dm(&tc, turn)
        } else {
            h.draw(&tc, turn)
        };
        let finish = match &step {
            Step::Reopen
            | Step::Lose(..)
            | Step::Rebuild(_)
            | Step::Rotate(_)
            | Step::Denied(..)
            | Step::Dm(
                Operation::Replay { .. }
                | Operation::WrongBody
                | Operation::StaleLeave
                | Operation::StaleSlot(_),
            )
            | Step::Stale
            | Step::Restage
            | Step::StaleDamage(_)
            | Step::StalePage(..) => Finish::Commit,
            // An unchanged register returns before the commit fault.
            Step::Dm(Operation::Introduce(c) | Operation::Left(c)) if !h.model.changes_slot(c) => {
                Finish::Commit
            }
            Step::Command(req) if h.model.receipts.contains_key(&(req.a, req.action.clone())) => {
                Finish::Commit
            }
            _ => match tc.draw(gs::integers::<u8>().max_value(11)) {
                0 | 1 => Finish::Rollback,
                2 if matches!(step, Step::Batch(..)) => Finish::InvalidTail,
                3 if matches!(step, Step::Batch(..) | Step::Credit(..)) => Finish::DuplicateId,
                _ => Finish::Commit,
            },
        };
        // Once all of its work has run, a departure has still changed no
        // record: finish what was due already, and what it made due.
        if finish != Finish::Commit || !group::departure(&h, &step) || tc.draw(gs::booleans()) {
            store = h.turn(store, step, finish, trace);
            continue;
        }
        store = h.drain(&tc, store, trace, group::concerns);
        group::other_arrival_order(&h, &tc, &store, trace);
        let before = observe(&store, &h.model, &h.attempted, &h.all);
        store = h.turn(store, step, finish, trace);
        store = h.drain(&tc, store, trace, group::concerns);
        cells::spares_records(&before, &h.seen);
    }
    let turn = 3 * (2 * turns + 1);
    if tc.draw(gs::booleans()) {
        store = h.returned_under_proof(&tc, store, trace, turn);
    }
    let mut store = h.drain(&tc, store, trace, |_| true);
    for a in audiences() {
        if h.model.writes(a, seed_dev(1)) && h.model.winners.keys().any(|slot| slot.0 == a) {
            store = h.turn(store, Step::Rebuild(a), Finish::Commit, trace);
        }
    }
    let store = h.turn(store, Step::Reopen, Finish::Commit, trace);
    group::other_arrival_order(&h, &tc, &store, trace);
    if focus.is_some() && tc.draw(gs::booleans()) {
        group::change_owner(&mut h, store, trace);
    } else {
        h.finish_sharing(store);
    }
    if tc.draw(gs::booleans()) {
        payload::old_reader(&tc, trace);
    }
    if tc.draw(gs::booleans()) {
        scenes::many_versions(&tc, trace);
    }
}

#[test]
fn interleaved_store_history() {
    // An ordinary invocation always runs the full history count. The
    // parallel runner must supply sixteen separately seeded logs to the ledger.
    const SEEDS: [&str; 16] = [
        "145", "274", "87", "1093", "1094", "1095", "1096", "1097", "1098", "1099", "1100", "1101",
        "1102", "1103", "1104", "1105",
    ];
    match std::env::var("LALIA_STORE_SHARD") {
        Err(std::env::VarError::NotPresent) => {
            evidence::owning("store", 100, &scenes::OWNED, schedule)
        }
        Ok(seed) if SEEDS.contains(&seed.as_str()) => {
            assert_eq!(std::env::var("HEGEL_SEED").unwrap(), seed);
            evidence::histories(&format!("store-{seed}"), 25, schedule);
        }
        other => panic!("unknown store history shard: {other:?}"),
    }
}

#[test]
fn distinct_record_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("bounds.sqlite"), builtin_features());
    let (mut h, mut store) = History::start(core, Limits::default());
    let a = rooms()[0];
    let mut posts: Vec<_> = (1..=257)
        .map(|n| Post::new(&h.writers, a, n, n, -1))
        .collect();
    posts.sort_by_key(|p| std::cmp::Reverse(p.rank));
    let mut trace = Trace::default();
    for (len, finish) in [
        (0, Finish::Empty),
        (257, Finish::Oversize),
        (256, Finish::Commit),
    ] {
        store = h.turn(
            store,
            Step::Batch(session(a), posts[..len].to_vec(), 8),
            finish,
            &mut trace,
        );
    }
    // A real set of unconfirmed own originals makes a mistaken prefix
    // commit visible even on a length error or a duplicate at the end.
    let mut own: Vec<_> = (1..=257).map(|n| h.fresh(a, 1, n, n, -1, false)).collect();
    // A replay starts from the same key book and produces the same bytes.
    // A fresh copy with identical fields must still have its own record id.
    let (mut replay, _, mut setup) = bulk::prepare(&rooms(), 2);
    setup
        .key_book
        .as_mut()
        .unwrap()
        .keys
        .extend(group::seed_keys(&mut replay, "current"));
    assert_eq!(setup.key_book.as_ref(), Some(&h.all));
    let first = Post::signed(&replay, own[0].input.clone(), 1);
    assert_eq!(first.envelope.as_bytes(), own[0].envelope.as_bytes());
    assert!(h.model.installed(&first));
    assert!(!h.model.installed(&h.fresh(a, 1, 1, 1, -1, true)));
    let copy = Post::signed(&replay, first.input.clone(), 1);
    assert_ne!(first.id(), copy.id());

    // At the same position in another draw, change only the plaintext.
    let mut changed = own[2].input.clone();
    changed.payload.clone_from(&own[1].input.payload);
    let alternate = Post::signed(&replay, changed, own[2].sequence);
    let original: EncryptedEntryBody = decode(&own[2].envelope.payload).unwrap();
    let alternate: EncryptedEntryBody = decode(&alternate.envelope.payload).unwrap();
    assert_eq!(alternate.key_id, original.key_id);
    assert_ne!(alternate.nonce, original.nonce);

    own.sort_by_key(|p| std::cmp::Reverse(p.rank));
    let ids: Vec<_> = own.iter().map(Post::id).collect();
    for chunk in own.chunks(256) {
        store = h.turn(
            store,
            Step::Batch(session(a), chunk.to_vec(), 9),
            Finish::Commit,
            &mut trace,
        );
    }
    for (len, finish) in [
        (0, Finish::Empty),
        (257, Finish::Oversize),
        (255, Finish::DuplicateId),
        (256, Finish::Rollback),
        (256, Finish::Commit),
    ] {
        store = h.turn(
            store,
            Step::Credit(session(a), ids[..len].to_vec()),
            finish,
            &mut trace,
        );
    }
    assert_eq!(store.sync().unwrap().unconfirmed(a).unwrap(), 1);
    // Qualifying passes finish out of start order. Keep all Acks
    // off the second audience, and inspect the exact credited prefix after
    // each page. Only the proof worker writes after the third pass.
    let b = rooms()[1];
    let empty = h.seen.high[&b];
    assert_eq!(empty, 0);
    let mut ids = Vec::new();
    let mut passes = Vec::new();
    for cut in [50, 80, 100] {
        let mut posts: Vec<_> = (u64::try_from(ids.len()).unwrap() + 1..=cut)
            .map(|n| h.fresh(b, 1, n, n, 1, false))
            .collect();
        posts.sort_by_key(|p| std::cmp::Reverse(p.rank));
        ids.extend(posts.iter().map(Post::id));
        let peer = Session {
            peer: seed_dev(3),
            counter: cut,
            ..session(b)
        };
        store = h.turn(
            store,
            Step::Batch(peer, posts, 10),
            Finish::Commit,
            &mut trace,
        );
        assert_eq!(h.seen.high[&b], i64::try_from(cut).unwrap());
        passes.push((peer, h.seen.high[&b]));
    }
    let due = Due::Proof(b);
    for i in [0, 2, 1] {
        let (peer, cut) = passes[i];
        store = h.turn(
            store,
            Step::Complete(peer, cut, None),
            Finish::Commit,
            &mut trace,
        );
        let job = &h.seen.jobs[&due];
        assert_eq!(job.proof.map(|p| (p.session, p.cut)), Some(passes[0]));
        assert_eq!(
            job.next.map(|p| (p.session, p.cut)),
            (i != 0).then_some(passes[2])
        );
        assert_eq!(store.sync().unwrap().unconfirmed(b).unwrap(), 100);
        if i == 0 {
            let earlier = Session { counter: 1, ..peer };
            let active = job.clone();
            store = h.turn(
                store,
                Step::Complete(earlier, empty, None),
                Finish::Commit,
                &mut trace,
            );
            assert_eq!(h.seen.jobs[&due], active);
        }
    }
    for n in [50, 100] {
        store = h.turn(store, Step::Page(due), Finish::Commit, &mut trace);
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(h.seen.rows[id].delivered, i < n);
        }
        assert_eq!(
            store.sync().unwrap().unconfirmed(b).unwrap(),
            u64::try_from(100 - n).unwrap()
        );
        assert_eq!(store.sync().unwrap().unconfirmed(a).unwrap(), 1);
        if n == 50 {
            let job = &h.seen.jobs[&due];
            assert_eq!(job.proof.map(|p| (p.session, p.cut)), Some(passes[2]));
            assert!(job.next.is_none());
        } else {
            assert!(!h.seen.jobs.contains_key(&due));
        }
    }
    let store = h.turn(store, Step::Reopen, Finish::Commit, &mut trace);
    h.finish_sharing(store);
    trace.emit("bounds");
}
