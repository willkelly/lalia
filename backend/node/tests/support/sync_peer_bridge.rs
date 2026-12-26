//! In some histories the third device is a bridge instead of the second
//! device of person 1. It belongs to nobody, reads and writes one room, and
//! mirrors messages from outside there. The drawn steps stay what they are;
//! only the rooms and devices that a bridge has no part in are replaced.
use super::*;
use restore::Step;

/// The device that joins a history as its third.
pub(super) const THIRD: [u8; 2] = [3, profile::BRIDGE];

pub(super) fn third(d: DeviceId) -> bool {
    THIRD.map(id).contains(&d)
}

/// The private chats that two devices tell each other about. A bridge is in
/// none, and never learns that there is one.
pub(super) fn private(a: DeviceId, b: DeviceId) -> Vec<AudienceId> {
    if [a, b].contains(&id(profile::BRIDGE)) {
        return Vec::new();
    }
    let mut chats = PRIVATE.map(|r| r.a()).to_vec();
    chats.sort();
    chats
}

/// A long history got a bridge.
pub(super) const JOINED: &str = "a bridge joined";
/// What a bridge met in the short histories.
pub(super) const RESTARTED: &str = "a bridge restarted";
pub(super) const CUT: &str = "a bridge lost its Link";
pub(super) const OLDER: &str = "a bridge got an older copy back";
pub(super) const DAMAGED: &str = "a record of a bridge was damaged";

/// What the short histories must reach together.
pub(super) fn required() -> Vec<String> {
    let met = [RESTARTED, CUT, OLDER, DAMAGED, voice::BRIDGE_REFUSED].map(str::to_owned);
    let mut cells = features::from_outside();
    cells.extend(met);
    cells.extend(gone::CELLS.map(str::to_owned));
    cells
}

/// Whether this history gets a bridge. These two blocks need a member as the
/// third device, so their histories keep it.
pub(super) fn draw(changes: &[Change], limits: bool, tc: &hegel::TestCase) -> bool {
    let joins = changes.iter().any(|c| matches!(c, Change::AddPeer(..)));
    let removed = changes
        .iter()
        .any(|c| matches!(c, Change::RemoveWriter(2, _)));
    joins && !limits && !removed && tc.draw(gs::booleans())
}

/// Give the third device only steps that a bridge can do.
pub(super) fn fit(changes: &mut [Change]) {
    for change in changes {
        *change = match *change {
            Change::Post(2, _) | Change::Private(2, _) => Change::Post(2, Bridged),
            Change::Confirm(2, ..) => Change::Work(2),
            Change::Credit(act) => Change::Credit(act.within(Bridged)),
            Change::Overtake(plan) => Change::Overtake(plan.within(Bridged)),
            Change::Closing(plan) => Change::Closing(plan.within(Bridged)),
            Change::Outage(plan) => Change::Outage(plan.with_bridge()),
            Change::Voice(i, act) => {
                let (i, act) = voice::beside_a_bridge((i, act));
                Change::Voice(i, act)
            }
            other @ (Change::WrapCut(..)
            | Change::SkippedTail(_)
            | Change::AddPeer(..)
            | Change::Roster(..)
            | Change::RemoveWriter(..)
            | Change::RestoreWriter(_)
            | Change::AwaitKey(..)
            | Change::Resume(..)
            | Change::RefreshRoster
            | Change::DamageWrap(..)
            | Change::RepairWrap(..)
            | Change::Private(..)
            | Change::Text(..)
            | Change::Confirm(..)
            | Change::Post(..)
            | Change::Clock(..)
            | Change::Interrupt(..)
            | Change::Link
            | Change::Restart(_)
            | Change::Work(_)
            | Change::Drain
            | Change::Fail(_)
            | Change::Full(_)
            | Change::Idle
            | Change::Restore(_)
            | Change::Only(_)
            | Change::Tie(_)
            | Change::Later(_)
            | Change::File(..)
            | Change::Play(..)
            | Change::TakeFiles(..)
            | Change::FileFault(..)
            | Change::UnreadFile(_)
            | Change::FileLimit(..)
            | Change::FreeRoom(..)
            | Change::OwnFile(..)
            | Change::LoseFiles(_)) => other,
        };
    }
}

pub(super) fn fit_quiet(changes: &mut [quiet::Change]) {
    for change in changes {
        *change = match *change {
            quiet::Change::Inclusion(i, _, late) => quiet::Change::Inclusion(i, Bridged, late),
            quiet::Change::Damage(2, _, part, pick) => {
                quiet::Change::Damage(2, Bridged, part, pick)
            }
            quiet::Change::Shown(2, _, pick, fails) => {
                quiet::Change::Shown(2, Bridged, pick, fails)
            }
            quiet::Change::Outdated(2, _, by) => quiet::Change::Outdated(2, Bridged, by),
            quiet::Change::Leave(2) => quiet::Change::Leave(1),
            other @ (quiet::Change::Damage(..)
            | quiet::Change::Shown(..)
            | quiet::Change::Faulty(..)
            | quiet::Change::Outdated(..)
            | quiet::Change::Leave(_)) => other,
        };
    }
}

/// The batches of the histories below, after those of the main history.
pub(super) const BATCHES: std::ops::Range<u64> = 15..19;

/// A short history that has a bridge for certain. Everybody writes messages in
/// its room: it brings old and new ones in any order, some in pages, edits and
/// deletes them, and members write meanwhile. Stores are damaged and go back to older copies.
/// One that goes back to an empty copy reads all of it as a newcomer does.
pub(super) fn on_purpose(tc: &hegel::TestCase, t: &mut Trace, totals: &mut Seen) {
    let up_to = |max| tc.draw(gs::integers::<usize>().max_value(max));
    let coin = || tc.draw(gs::booleans());
    let side = || usize::from(coin());
    let mut changes = Vec::new();
    let newcomer = coin();
    if newcomer {
        changes.push(Change::Restore(Step::Copy(1)));
    }
    // Something of the members to answer.
    changes.extend((0..1 + up_to(2)).map(|_| Change::Post(side(), Bridged)));
    let now = 3_000_000 + i64::try_from(up_to(1_200_000)).unwrap();
    changes.push(Change::AddPeer(side(), now));
    let from = changes.len();
    for _ in 0..10 + up_to(6) {
        changes.push(match up_to(11) {
            0..=4 => Change::Post(2, Bridged),
            5 | 6 => Change::Post(side(), Bridged),
            7 => Change::Link,
            8 => Change::Restart(up_to(2)),
            9 => Change::Work(up_to(2)),
            10 => Change::Restore(Step::Page(2, Bridged, up_to(63))),
            _ => {
                let position = up_to(lalia_proto::link::MAX_SENT_FRAME_BYTES);
                Change::Interrupt(side(), Bridged, position)
            }
        });
    }
    if newcomer {
        let at = from + up_to(changes.len() - from);
        changes.insert(at, Change::Restore(Step::PutBack(1)));
    }
    let writers = 0..=2;
    restore::draw(&mut changes, from, 3, writers, Change::Restore, tc);
    changes.push(Change::Restore(Step::Repeat(2, up_to(9))));
    // One of these is removed later. By then all must hold an entry of each.
    changes.extend([0, 1].map(|i| Change::Post(i, Bridged)));
    for change in &mut changes {
        if let Change::Restore(Step::Post(_, r) | Step::Edit(_, r) | Step::InPage(_, r, _)) = change
        {
            *r = Bridged;
        }
    }
    let mut after = quiet::draw(3, tc);
    fit_quiet(&mut after);
    for change in &mut after {
        use quiet::Part;
        if let quiet::Change::Damage(_, r, Part::Entry | Part::Wrap | Part::Sequence, _)
        | quiet::Change::Shown(_, r, _, _) = change
        {
            *r = Bridged;
        }
    }
    let part = [quiet::Part::Entry, quiet::Part::Wrap][side()];
    let damage = quiet::Change::Damage(2, Bridged, part, up_to(999));
    after.insert(up_to(after.len()), damage);
    // It tries before or after a member, who is alone there all the same.
    let mut call = vec![(side(), voice::Act::Join((Bridged, None)))];
    let at = side();
    call.insert(at, (2, voice::Act::Join((Bridged, None))));
    let (first, early, plan) = (side(), coin(), live::draw(tc));
    let gone = gone::draw(tc);
    eprintln!("peer-bridge first={first} early={early} {changes:?} {after:?}");
    eprintln!("peer-live {plan:?}");
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut history = History::new(dir.path(), [3_600_000; 2], early).await;
        history.bridge = true;
        history.after = after;
        history.call = call;
        history.gone = gone;
        history.features.only = Some(lalia_proto::sync_gate::FeatureLabel::Chat);
        history.features.draw(tc);
        history.run(&changes, &plan, first, t, totals).await;
        totals.add(&history.features.seen);
    });
}

impl History {
    pub(super) fn index(&self, seed: u8) -> usize {
        self.peers.iter().position(|p| p.seed == seed).unwrap()
    }
    /// Count what happens to this device if it is a bridge.
    pub(super) fn count_bridge(&self, i: usize, cell: &str, totals: &mut Seen) {
        let bridge = self.peers.get(i).is_some_and(|p| p.seed == profile::BRIDGE);
        totals.many(cell, usize::from(bridge));
    }
    /// This device, or the hub if it is a bridge.
    pub(super) fn member(&self, i: usize) -> usize {
        if self.peers[i].seed == profile::BRIDGE {
            0
        } else {
            i
        }
    }
}

/// A bridge has no private chats. So it has none to learn again either after a
/// member had to go on without its store (HEGEL_SEED=145, LALIA_BATCH=2). Its
/// new Link does no work for it, so a damaged wrap stays unnoticed until then
/// (HEGEL_SEED=1093, LALIA_BATCH=17).
#[test]
fn a_store_given_up_beside_a_bridge() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            h.bridge = true;
            h.connect().await;
            h.add_peer(0, 3_600_000).await;
            h.post(0, Bridged, &mut totals).await;
            h.drain(0).await;
            let lose = Step::Lose(1, broken::Damage::Book);
            h.restore(lose, &mut t, &mut totals).await;
            assert_eq!(totals.of(restore::LOST), 1);
            h.drain(0).await;
            let wrap = quiet::Part::Wrap;
            let damaged = h.damage(2, Bridged, wrap, 0, &mut t, &mut totals).await;
            assert!(damaged.is_some());
            h.disconnect(&mut t).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
}
