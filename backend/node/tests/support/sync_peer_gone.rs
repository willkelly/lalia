//! A founder removes the bridge for good while it still brings messages. Its
//! device stays in the roster and never becomes active again. What an admin's
//! device had is sealed and stays readable for all, also for a device that
//! joins later. Everything else of it is held, wherever it arrives.
use super::*;
use lalia_node::CommandRefusal;
use restore::Step;

/// The bridge is the third device, and the hub is the founder's.
const GONE: usize = 2;

/// What its last messages met.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// The hub had them before it heard of the removal.
    Brought,
    /// The other member hears first. The bridge still writes, and the hub,
    /// which knows nothing yet, takes that too.
    Late,
    /// The hub gives them to the other member and then loses them with an
    /// older copy of its store. Nobody who may seal them has them.
    Lost,
}
const WAYS: [Way; 3] = [Way::Brought, Way::Late, Way::Lost];

#[derive(Clone, Debug)]
pub(super) struct Plan {
    now: i64,
    way: Way,
    /// Messages that the hub gets, that nobody gets, and that are written
    /// after the removal was signed.
    posts: [usize; 3],
    /// The other member gets them from the hub before the removal.
    passed_on: bool,
    /// The bridge dials before the service tells it. The hub hangs up and says
    /// nothing, so the bridge goes on writing.
    dials: bool,
    /// The bridge starts again before it hears of it, and after that.
    restarts: [bool; 2],
    /// The other member is away until somebody new has joined.
    away: bool,
}

const SEALED: &str = "a removed bridge: what an admin had is there for all";
const COUNTS: &str = "a removed bridge: written after the removal and counts";
const HELD: &str = "a removed bridge: what only a member had is held elsewhere";
const UNSENT: &str = "a removed bridge: what nobody had stays with it";
const DIALLED: &str = "a removed bridge dialled and was refused";
const AWAY: &str = "a member was away while the bridge was removed";
pub(super) const CELLS: [&str; 6] = [SEALED, COUNTS, HELD, UNSENT, DIALLED, AWAY];

/// Every second history, so that each batch meets every way for certain.
pub(super) fn draw(tc: &hegel::TestCase) -> Option<Plan> {
    let number = evidence::history();
    let up_to = |max| tc.draw(gs::integers::<usize>().max_value(max));
    let coin = || tc.draw(gs::booleans());
    let plan = Plan {
        now: 3_600_000 + i64::try_from(up_to(1_200_000)).unwrap(),
        way: *WAYS.get(number / 2).unwrap_or(&WAYS[up_to(2)]),
        posts: [1 + up_to(2), up_to(2), 1 + up_to(1)],
        passed_on: coin(),
        // The first two histories of these have each one for certain.
        dials: number == 0 || coin(),
        restarts: [coin(), coin()],
        away: number == 0 || coin(),
    };
    number.is_multiple_of(2).then_some(plan)
}

pub(super) async fn run(h: &mut History, plan: &Plan, t: &mut Trace, totals: &mut Seen) {
    eprintln!("peer-gone {plan:?}");
    let d = h.peers[GONE].seed;
    assert_eq!(d, profile::BRIDGE);
    let head = |h: &History| h.head.next().revoke(d);
    let [brought, unsent, after] = plan.posts;
    h.disconnect(t).await;
    let old = h.of(GONE, Status::Admitted);
    if plan.way == Way::Lost {
        h.restore(Step::Copy(0), t, totals).await;
    }
    for _ in 0..brought {
        h.post(GONE, Bridged, totals).await;
    }
    h.meet_only(GONE, t).await;
    let last = h.of(GONE, Status::Admitted);
    assert!(last.len() > old.len());
    assert!(last.is_subset(&h.of(0, Status::Admitted)));
    if plan.passed_on || plan.way == Way::Lost {
        h.meet_only(1, t).await;
        assert!(last.is_subset(&h.of(1, Status::Admitted)));
    }
    if plan.way == Way::Lost {
        h.restore(Step::PutBack(0), t, totals).await;
        assert!(!last.is_subset(&h.of(0, Status::Admitted)));
    }
    for _ in 0..unsent {
        h.post(GONE, Bridged, totals).await;
    }
    if plan.restarts[0] {
        h.restart_away(GONE).await;
    }

    // The founder removes it. Who hears of that first?
    let keys = |h: &History, i: usize| [Bridged, Channel].map(|r| h.own_key(i, r));
    let removal = head(h);
    h.head = removal.clone();
    if plan.way == Way::Late {
        h.peers[1].hear(&removal).await;
        h.finish(&[1]).await;
        for _ in 0..after {
            h.post(GONE, Bridged, totals).await;
        }
        let late = h.of(GONE, Status::Admitted);
        assert!(!late.is_subset(&h.of(0, Status::Admitted)));
        // Neither of these two knows of it.
        h.meet_only(GONE, t).await;
        assert!(late.is_subset(&h.of(0, Status::Admitted)));
        totals.count(COUNTS);
    }
    let sealed = h.of(0, Status::Admitted);
    let kept = h.of(1, Status::Admitted);
    let before = keys(h, 0);
    h.peers[0].hear(&removal).await;
    h.finish(&[0]).await;
    if plan.dials {
        h.dials_in_vain(GONE).await;
        totals.count(DIALLED);
    }
    if plan.way != Way::Late {
        // It does not know yet, so it can write. Nobody takes it.
        for _ in 0..after {
            h.post(GONE, Bridged, totals).await;
        }
    }
    // Only the service tells a removed device.
    h.peers[GONE].hear(&removal).await;
    let own = h.of(GONE, Status::Admitted);
    h.stopped(plan.restarts[1]).await;
    totals.many(
        UNSENT,
        usize::from(own.difference(&sealed).any(|x| !kept.contains(x))),
    );

    // Each reader of its room gives up the own key there, and no other.
    h.post(0, Bridged, totals).await;
    h.post(0, Channel, totals).await;
    let now = keys(h, 0);
    assert_ne!(before[0], now[0], "the hub still writes for the bridge");
    if before[1].is_some() {
        assert_eq!(before[1], now[1], "another chat got a new key");
    }
    if !plan.away {
        h.meet_only(1, t).await;
    }

    // Somebody new joins, who has met none of this.
    let bridge = h.peers.remove(GONE);
    h.close(bridge).await;
    h.bridge = false;
    h.add_peer(0, plan.now).await;
    h.post(1, Bridged, totals).await;
    totals.many(AWAY, usize::from(plan.away));
    h.connect().await;
    h.hears_departures(2).await;
    h.settle_edges(&[1, 2], &[]).await;
    h.post(2, Bridged, totals).await;
    h.settle_edges(&[1, 2], &[]).await;
    totals.count("rosters");

    let everywhere: BTreeSet<_> = h.of(0, Status::Admitted);
    assert_eq!(everywhere, sealed, "the hub counts others than it had");
    let both: BTreeSet<_> = sealed.union(&kept).copied().collect();
    assert_eq!(
        h.of(1, Status::Admitted),
        both,
        "a member lost or gained some"
    );
    assert_eq!(
        h.of(2, Status::Admitted),
        sealed,
        "somebody new sees others"
    );
    for i in 0..h.peers.len() {
        let there: BTreeSet<_> = h.of(i, Status::HeldSeal);
        let here = h.of(i, Status::Admitted);
        let held: BTreeSet<_> = both.difference(&here).copied().collect();
        assert_eq!(there, held, "device {i} holds others");
        assert!(h.of(i, Status::Key).is_empty());
        h.reads_all(i, &here);
    }
    let lost = both.len() > sealed.len();
    assert!(lost || plan.way != Way::Lost);
    totals.many(HELD, usize::from(lost));
    totals.many(SEALED, usize::from(!sealed.is_empty()));
    for (&(r, _), o) in &h.originals {
        let Some(w) = o.wrap.filter(|w| w.to == d && r == Bridged) else {
            continue;
        };
        assert!(w.key != now[0].unwrap(), "the bridge got a new key");
    }
    h.disconnect(t).await;
    while let Some(p) = h.peers.pop() {
        h.close(p).await;
    }
}

impl History {
    /// The entries of the bridge that are here in this state.
    fn of(&self, i: usize, status: Status) -> BTreeSet<EntryHash> {
        let node = &self.peers[i].node;
        let entries = self.entries_of(profile::BRIDGE, Bridged);
        let here = entries.filter(|&(hash, _)| {
            let row = node.record(Bridged.a(), hash).unwrap();
            row.is_some_and(|row| row.status == status)
        });
        here.map(|(hash, _)| hash).collect()
    }

    /// The key that this device writes with.
    fn own_key(&self, i: usize, r: Room) -> Option<Key> {
        let mut keys = self.peers[i].model.keys.iter();
        keys.find_map(|(&(room, k), &out)| (room == r && out).then_some(k))
    }

    async fn restart_away(&mut self, i: usize) {
        self.peers[i].node.shutdown().await.unwrap();
        self.reopen(i, None).await;
        self.finish(&[i]).await;
    }

    /// The removed device dials with its old roster. It gets no Link and does
    /// not learn why.
    async fn dials_in_vain(&self, i: usize) {
        let (hub, p) = (&self.peers[0], &self.peers[i]);
        let old = p.node.trust().unwrap().roster().version();
        assert!(old < hub.model.head.version);
        let release = CancellationToken::new();
        release.cancel();
        let traffic = self.secondary_traffic.clone();
        let cut = p.route.connect(&p.node, &hub.node, traffic, release);
        cut.cancelled().await;
        tokio::join!(hub.closed(id(p.seed)), p.closed(id(1)));
        assert_eq!(p.node.trust().unwrap().roster().version(), old);
    }

    /// The bridge knows that it is out. It writes no more, has nothing left to
    /// do and waits for nothing, also after a start.
    async fn stopped(&mut self, restart: bool) {
        let own = self.of(GONE, Status::Admitted);
        for again in [false, true] {
            if again && !restart {
                break;
            }
            if again {
                self.restart_away(GONE).await;
            } else {
                self.finish(&[GONE]).await;
            }
            let (p, hub) = (&self.peers[GONE], &self.peers[0]);
            let trust = p.node.trust().unwrap();
            // So its program can say why it ends.
            assert!(trust.roster().is_known_device(id(p.seed)));
            assert!(!trust.roster().is_device_active(id(p.seed)));
            let state = p.node.chat_state(Bridged.a()).unwrap().0;
            assert_eq!(state, ChatStatus::Denied);
            let request = CommandRequest {
                chat: Bridged.a(),
                action_id: "removed".into(),
                explicit_event_id: Some(seed_event(u64::MAX)),
                base_nr: None,
                base_fingerprint: None,
                command: chat_command::native("denied".into(), None),
            };
            let before = p.node.inclusion_page(Bridged.a(), 0, 1).unwrap().0;
            assert!(matches!(
                p.node.command::<ChatFeature>(request).await.unwrap(),
                CommandOutcome::Refused(CommandRefusal::NoAccess)
            ));
            let after = p.node.inclusion_page(Bridged.a(), 0, 1).unwrap().0;
            assert_eq!(before, after);
            link::Route::rejected(&p.node, &hub.node).await;
            assert!(p.node.jobs(0).unwrap().is_empty());
            assert!(p.blockers().is_empty());
            assert_eq!(p.route.due(), None, "it waits for something");
            assert_eq!(own, self.of(GONE, Status::Admitted));
        }
    }

    /// The feature has what the core counts, and nothing more.
    fn reads_all(&self, i: usize, admitted: &BTreeSet<EntryHash>) {
        let node = &self.peers[i].node;
        let snap = node.observe_snapshot().unwrap();
        let shown: BTreeSet<_> = snap
            .accepted_ids(Bridged.a(), 1000)
            .unwrap()
            .into_iter()
            .filter(|&(by, _)| by == id(profile::BRIDGE))
            .collect();
        let events = admitted.iter().flat_map(|&hash| {
            let row = node.record(Bridged.a(), hash).unwrap().unwrap();
            self.features.messages(row.event.unwrap())
        });
        let events: BTreeSet<_> = events.map(|e| (id(profile::BRIDGE), e)).collect();
        assert_eq!(shown, events);
    }

    async fn close(&mut self, mut p: Peer) {
        self.features.films.close(p.seed).await;
        p.node.shutdown().await.unwrap();
        p.voice.closed().await;
        self.retired.push(p.let_go());
    }
}
