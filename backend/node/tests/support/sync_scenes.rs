//! Crossings that the free draws of the store history almost never reach.
//! One runs at the end of a history, on the state it left, the other on a
//! store of its own.
use super::*;

/// Rows that the store history has to reach.
pub(super) const OWNED: [[&str; 5]; 7] = [
    [
        "S",
        "credit",
        "unconfirmed",
        "repairedBeyondCut",
        "unconfirmed",
    ],
    [
        "S",
        "credit",
        "unconfirmed",
        "withdrawnAgain",
        "unconfirmed",
    ],
    ["S", "credit", "unconfirmed", "listedAgain", "unconfirmed"],
    ["N", "arrival", "refusedAtCap", "offeredAgain", "stored"],
    ["S", "view", "preparing", "olderThanDiffers", "preparing"],
    ["S", "view", "preparing", "newerThanDiffers", "preparing"],
    ["S", "arrival", "held", "shownByLogin", "held"],
];

fn peer(a: AudienceId, turn: i64) -> Session {
    Session {
        peer: seed_dev(3),
        counter: u64::try_from(turn).unwrap(),
        ..session(a)
    }
}

impl History {
    /// While a proof runs, an own post in it is damaged and comes back from
    /// a peer. It can lose its number again, and be listed or not, before
    /// the page of the proof runs. A second post is there to be confirmed.
    pub(super) fn returned_under_proof(
        &mut self,
        tc: &TestCase,
        mut store: CoreStore,
        trace: &mut Trace,
        turn: i64,
    ) -> CoreStore {
        let local = seed_dev(1);
        let m = &self.model;
        let chats: Vec<_> = rooms()
            .into_iter()
            .filter(|&a| !m.roles.blind && m.writes(a, local) && m.writes(a, seed_dev(3)))
            .collect();
        if chats.is_empty() {
            return store;
        }
        let a = chats[pick(tc, &chats)];
        store = self.drain(tc, store, trace, |due| *due == Due::Proof(a));
        let before: BTreeSet<_> = self.model.saved.keys().copied().collect();
        for n in 0..2 {
            let post = Step::Command(Request {
                a,
                stamp: 1234,
                action: format!("crossing-{n}"),
                changed: false,
            });
            store = self.turn(store, post, Finish::Commit, trace);
        }
        let new = |id: &&EntryHash| !before.contains(id);
        let mine: Vec<_> = self.model.saved.keys().filter(new).copied().collect();
        assert_eq!(mine.len(), 2);
        let id = mine[pick(tc, &mine)];
        let post = self.model.saved[&id].post.clone();
        let s = peer(a, turn);
        let cut = self.model.high[&a];
        let listing = Due::Inclusion(a, local);
        for step in [
            Step::Complete(s, cut, None),
            Step::Damage(id),
            Step::Batch(s, vec![post], turn),
        ] {
            store = self.turn(store, step, Finish::Commit, trace);
        }
        if tc.draw(gs::booleans()) {
            let lose = Step::Lose(a, vec![(id, false)], tc.draw(gs::booleans()));
            store = self.turn(store, lose, Finish::Commit, trace);
            if self.seen.jobs.contains_key(&listing) && tc.draw(gs::booleans()) {
                store = self.turn(store, Step::Page(listing), Finish::Commit, trace);
            }
        }
        self.turn(store, Step::Page(Due::Proof(a)), Finish::Commit, trace)
    }
}

/// A device writes more versions of one event than may wait for a seal, and
/// is removed. A third person can seal them. This device has them all
/// already. Another one can get the removal first, and the seal last. It has
/// its own store: a departure is final, and most histories end with one.
pub(super) fn many_versions(tc: &TestCase, trace: &mut Trace) {
    let dir = tempfile::tempdir().unwrap();
    let core = CoreConfig::persistent(dir.path().join("versions.sqlite"), builtin_features());
    let (mut h, mut store) = History::start(core, Limits::default());
    let (a, turn) = (dm(), 3);
    let steps = [
        Step::Dm(Operation::Introduce(group::first_witness(turn))),
        Step::Dm(Operation::Keys),
    ];
    for step in steps {
        store = h.turn(store, step, Finish::Commit, trace);
        store = h.drain(tc, store, trace, group::concerns);
    }
    for d in [1, 2, 3, 4].map(seed_dev) {
        assert!(h.model.writes(a, d));
    }
    let count = tc.draw(gs::integers::<u64>().min_value(9).max_value(16));
    let mut posts: Vec<_> = (1..=count)
        .map(|n| h.fresh(a, 2, 0, n, turn, false))
        .collect();
    posts.sort_by_key(|p| std::cmp::Reverse(p.rank));
    let pairs: Vec<_> = posts.iter().map(|p| (p.input.event_id, p.id())).collect();
    let mut revoked = Roles {
        revoked: true,
        ..h.model.roles
    };
    if tc.draw(gs::booleans()) {
        // This device is only a login by then, and cannot seal them itself.
        revoked.founder = First::Other;
    }
    let removal = Step::Authority {
        roster: true,
        keys: false,
        roles: revoked,
    };
    for step in [Step::Batch(peer(a, turn), posts, turn), removal] {
        store = h.turn(store, step, Finish::Commit, trace);
    }
    if tc.draw(gs::booleans()) {
        let seal = seal(a, 4, pairs, turn);
        let step = Step::Controls(peer(a, turn + 1), vec![seal]);
        store = h.turn(store, step, Finish::Commit, trace);
    }
    store = h.drain(tc, store, trace, |_| true);
    group::other_arrival_order(&h, tc, &store, trace);
}
