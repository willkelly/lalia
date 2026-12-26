//! Where I hear each person (doc/design/live-sessions.md, section 3.8).
//! In whole degrees, from -90 on the left to 90 on the right.
use std::collections::{BTreeMap, BTreeSet};

use lalia_proto::ids::MemberId;

pub(super) const EDGE: i8 = 90;
/// Without a choice of mine people sit between this and its opposite.
const SIDE: i8 = 36;

#[derive(Default)]
pub(super) struct Places {
    /// As I chose them.
    own: BTreeMap<MemberId, i8>,
    /// Everyone who has been in this call, in the order of arrival. Who comes
    /// back sits where they sat.
    arrived: Vec<MemberId>,
    /// Those of them for whom I chose nothing.
    automatic: BTreeMap<MemberId, i8>,
}

impl Places {
    pub fn new(own: BTreeMap<MemberId, i8>) -> Self {
        Self {
            own,
            ..Self::default()
        }
    }

    pub fn own(&self) -> &BTreeMap<MemberId, i8> {
        &self.own
    }

    /// Of everyone who has been in this call, and whether I chose it.
    pub fn of(&self, member: MemberId) -> (i8, bool) {
        match self.own.get(&member) {
            Some(&place) => (place, true),
            None => (self.automatic.get(&member).copied().unwrap_or(0), false),
        }
    }

    /// None is the way back to an automatic place. Nobody else moves.
    pub fn choose(&mut self, member: MemberId, place: Option<i8>) {
        match place {
            Some(place) => {
                self.own.insert(member, place.clamp(-EDGE, EDGE));
                self.automatic.remove(&member);
            }
            None => {
                self.own.remove(&member);
            }
        }
    }

    pub fn reset(&mut self) {
        self.own.clear();
    }

    /// Another call begins, or none.
    pub fn clear(&mut self) {
        self.arrived.clear();
        self.automatic.clear();
    }

    /// Give a place to everyone who has none.
    pub fn seat(&mut self, here: BTreeSet<MemberId>) {
        let new = here.into_iter().filter(|m| !self.arrived.contains(m));
        let new: Vec<_> = new.collect();
        self.arrived.extend(new);
        for &member in &self.arrived {
            if !self.own.contains_key(&member) && !self.automatic.contains_key(&member) {
                let taken = self.arrived.iter().filter(|&&m| m != member);
                let taken: Vec<_> = taken
                    .filter_map(|m| self.own.get(m).or_else(|| self.automatic.get(m)))
                    .copied()
                    .collect();
                self.automatic.insert(member, free(&taken));
            }
        }
    }
}

/// The middle, then the sides, then the middle of the widest gap.
fn free(taken: &[i8]) -> i8 {
    let room = |place: &i8| {
        let gaps = taken.iter().map(|t| place.abs_diff(*t));
        gaps.min().unwrap_or(u8::MAX)
    };
    let first = [0, -SIDE, SIDE].into_iter();
    let first = first.clone().find(|p| room(p) >= SIDE.unsigned_abs() / 2);
    // Of equal ones the last wins, so look from the right.
    first.unwrap_or_else(|| (-SIDE..=SIDE).rev().max_by_key(room).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    /// What a person may count on, whatever happens in a call.
    #[hegel::test(test_cases = 256)]
    fn only_my_choice_moves_anybody(tc: TestCase) {
        let member = |n: u8| MemberId::from_bytes([n; 32]);
        let who = || member(tc.draw(gs::integers::<u8>().max_value(11)));
        let mut places = Places::default();
        let mut known: BTreeMap<MemberId, (i8, bool)> = BTreeMap::new();
        let mut own = BTreeMap::new();
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(40)) {
            let mut may_move = BTreeSet::new();
            match tc.draw(gs::integers::<u8>().max_value(9)) {
                0..=5 => {
                    let some = tc.draw(gs::integers::<u8>().max_value(4));
                    let here: BTreeSet<_> = (0..some).map(|_| who()).collect();
                    places.seat(here.clone());
                    for m in here {
                        known.entry(m).or_insert_with(|| places.of(m));
                    }
                }
                6 => {
                    let m = who();
                    let place = tc.draw(gs::integers::<i8>());
                    places.choose(m, Some(place));
                    own.insert(m, place.clamp(-90, 90));
                    may_move.insert(m);
                }
                7 => {
                    let m = who();
                    places.choose(m, None);
                    // A choice that was none changes nothing.
                    if own.remove(&m).is_some() {
                        may_move.insert(m);
                    }
                }
                8 => {
                    places.reset();
                    may_move.extend(std::mem::take(&mut own).into_keys());
                }
                _ => {
                    places.clear();
                    known.clear();
                }
            }
            places.seat(BTreeSet::new());
            assert_eq!(places.own(), &own);
            for (&m, place) in &mut known {
                let now = places.of(m);
                assert_eq!(now.1, own.contains_key(&m));
                assert!(now.1 || now.0.abs() <= 36);
                if may_move.contains(&m) {
                    *place = now;
                }
                assert_eq!(now, *place, "somebody else moved");
            }
        }
        // With room for everyone nobody sits on another.
        places.reset();
        places.clear();
        let n = tc.draw(gs::integers::<u8>().min_value(1).max_value(17));
        places.seat((0..n).map(member).collect());
        let mut all: Vec<_> = (0..n).map(|m| places.of(member(m)).0).collect();
        assert_eq!(all[0], 0);
        all.sort_unstable();
        assert!(all.windows(2).all(|w| w[1] - w[0] >= 4), "{all:?}");
    }
}
