use super::*;
use crate::history::channel::Reaction;
use hegel::{TestCase, generators as gs};
use std::sync::LazyLock;

static PAIRED: LazyLock<Roster> = LazyLock::new(paired);
static BASE: LazyLock<Roster> = LazyLock::new(|| PAIRED.invite(&key(41), account(5)).unwrap());
const KEYS: [&str; 5] = ["🍎", "🍋", "🍐", "🍇", "🍓"];

fn reaction(room: &General, seed: u8, target: Id, id: &str, emoji: String, want: bool) -> Vec<u8> {
    room.compose_reaction(
        &BASE,
        &live(&BASE, seed),
        &key(40 + seed),
        &Envelope {
            text: "reaction".into(),
            ts: Some(if want { 20 } else { 10 }),
            ..message(GENERAL_CHAT, id)
        },
        Reaction {
            target,
            emoji,
            want,
        },
    )
    .unwrap()
}

// Genesis participates in every ID. Pick signed inputs on opposite sides
// of the midpoint, installing only the selected event on this branch.
fn select_id(
    room: &mut General,
    upper: bool,
    mut candidate: impl FnMut(&General, i64) -> Vec<u8>,
) -> (Id, Vec<u8>) {
    (1..=256)
        .find_map(|n| {
            let wire = candidate(room, n);
            let staged = room.stage(&BASE, &wire, 0).unwrap();
            let id = staged.id();
            if (id[0] >= 128) != upper {
                return None;
            }
            staged.install();
            Some((id, wire))
        })
        .unwrap()
}

// Sign the common prefix once. Each filler costs 16 KiB including the
// 128-byte charge, except the last, which leaves room for four UTF-8 keys.
static PREFIX: LazyLock<(Id, Vec<Vec<u8>>)> = LazyLock::new(|| {
    let mut room = General::open(&BASE).unwrap();
    let first = room
        .compose(
            &BASE,
            &live(&BASE, 1),
            &key(41),
            &message(GENERAL_CHAT, "first"),
        )
        .unwrap();
    room.stage(&BASE, &first, 0).unwrap().install();
    let (target, post) = select_id(&mut room, false, |room, ts| {
        room.compose(
            &BASE,
            &live(&BASE, 1),
            &key(41),
            &Envelope {
                ts: Some(ts),
                ..message(GENERAL_CHAT, "post")
            },
        )
        .unwrap()
    });
    let mut wires = vec![first, post];
    for i in 0..64 {
        let width = 16 * 1024 - 128 - if i == 63 { 4 * (128 + 4) } else { 0 };
        let emoji = format!("{i:0width$}");
        let wire = reaction(&room, 1, target, &format!("fill-{i}"), emoji, true);
        room.stage(&BASE, &wire, 0).unwrap().install();
        wires.push(wire);
    }
    (target, wires)
});

fn precharged() -> General {
    let mut room = General::open(&BASE).unwrap();
    for wire in &PREFIX.1 {
        room.stage(&BASE, wire, 0).unwrap().install();
    }
    room
}

// Device 3 initially observes nothing, then the founder's first post.
// Its second reaction has a real observation and sorts after the target
// by ID, but both are at depth two. Neither premature reaction can reserve
// a budget slot, and later votes must still follow this exact chain.
const PREMATURE: [&str; 2] = ["⏳", "⌛"];
static PREMATURE_WIRES: LazyLock<[Vec<u8>; 2]> = LazyLock::new(|| {
    let mut room = General::open(&BASE).unwrap();
    let first = room.stage(&BASE, &PREFIX.1[0], 0).unwrap();
    let observation = Array(vec![
        bytes(first.device()),
        Unsigned(first.sequence()),
        bytes(first.id()),
        Unsigned(1),
    ]);
    first.install();
    room.stage(&BASE, &PREFIX.1[1], 0).unwrap().install();
    let observations = [Array(vec![]), Array(vec![observation])];
    std::array::from_fn(|i| {
        let emoji = PREMATURE[i];
        let template = reaction(&room, 3, PREFIX.0, emoji, emoji.into(), true);
        let Array(mut parts) = signed::decode(&template).unwrap() else {
            panic!()
        };
        let Bytes(header) = parts[1].clone() else {
            panic!()
        };
        let (_, wire) = select_id(&mut room, true, |_, ts| {
            parts[1] = Bytes(resign(&header, 43, |fields| {
                fields[7] = observations[i].clone();
                fields[8] = fields[5].clone(); // Depths one and two match the writer sequences.
                fields[9] = Bytes(ts.to_be_bytes().to_vec());
            }));
            signed::encode(&Array(parts.clone())).unwrap()
        });
        wire
    })
});

#[test]
fn earlier_bid_beats_a_smaller_event_id_only_when_its_actor_is_known() {
    let target = PREFIX.0;
    let mut left = precharged();
    let mut right = precharged();
    for &emoji in &KEYS[..3] {
        let wire = reaction(&left, 1, target, emoji, emoji.into(), true);
        left.stage(&BASE, &wire, 0).unwrap().install();
        right.stage(&BASE, &wire, 0).unwrap().install();
    }
    // Both branches have room for one key. Updating an existing key
    // advances only the right branch's depth without charging it again.
    let (early, wire) = select_id(&mut left, true, |room, n| {
        reaction(room, 5, target, &format!("early-{n}"), KEYS[3].into(), true)
    });
    let update = reaction(&right, 4, target, "update", KEYS[0].into(), false);
    right.stage(&BASE, &update, 0).unwrap().install();
    let (late, _) = select_id(&mut right, false, |room, n| {
        reaction(room, 4, target, &format!("late-{n}"), KEYS[4].into(), true)
    });
    right.stage(&BASE, &wire, 1).unwrap().install();
    // The partial roster predates 5's invitation. Its unknown actor must
    // not spend the last slot or suppress 4's later, attributable vote.
    assert_eq!(PAIRED.stable_account(&live(&BASE, 5).account), None);
    for (roster, expected) in [(&*PAIRED, late), (&*BASE, early)] {
        let view = right.reactions(roster).unwrap();
        let admitted: Vec<_> = view
            .for_post(&target)
            .filter(|(emoji, _)| KEYS[3..].contains(emoji))
            .flat_map(|(_, states)| states.map(|state| state.event))
            .collect();
        assert_eq!(admitted, [expected]);
    }
}

struct Vote {
    seed: u8,
    account: Id,
    round: usize,
    emoji: &'static str,
    event: Id,
    want: bool,
}

fn check_fold<'a>(room: &General, roster: &Roster, eligible: impl Iterator<Item = &'a Vote>) {
    let mut expected = BTreeMap::new();
    for vote in eligible {
        let state = (vote.round, vote.event, vote.want);
        let winner = expected.entry((vote.emoji, vote.account)).or_insert(state);
        *winner = (*winner).max(state);
    }
    let view = room.reactions(roster).unwrap();
    assert_eq!(view.for_post(&PREFIX.0).count(), 64 + 4);
    assert!(
        !view
            .for_post(&PREFIX.0)
            .any(|(emoji, _)| PREMATURE.contains(&emoji))
    );
    let mut actual = BTreeMap::new();
    for (emoji, states) in view
        .for_post(&PREFIX.0)
        .filter(|(emoji, _)| KEYS.contains(emoji))
    {
        for state in states {
            let prior = actual.insert((emoji, state.account), (state.event, state.want));
            assert!(prior.is_none(), "duplicate account for {emoji}");
        }
    }
    let winners: BTreeMap<_, _> = expected
        .into_iter()
        .map(|(key, (_, event, want))| (key, (event, want)))
        .collect();
    assert_eq!(actual, winners);
}

// All four writers fork at the same post history and see only their own
// subsequent events. Round therefore gives relative signed depth, even
// though the founder's device sequence is much higher than the others'.
#[hegel::test(
    test_cases = if cfg!(debug_assertions) { 8 } else { 100 },
    suppress_health_check = [hegel::HealthCheck::TooSlow]
)]
fn concurrent_keys_converge_across_a_witnessed_cut(tc: TestCase) {
    let target = PREFIX.0;
    let witnessed = tc.draw(gs::integers::<usize>().min_value(2).max_value(5));
    let mut votes = Vec::new();
    let mut wires = Vec::new();
    let mut cuts = BTreeMap::new();
    for (seed, pair) in [
        (3, Some((KEYS[1], KEYS[3]))),
        (4, Some((KEYS[2], KEYS[4]))),
        (1, None),
        (5, None),
    ] {
        let grant = live(&BASE, seed);
        let account = BASE.stable_account(&grant.account).unwrap();
        let mut writer = precharged();
        if seed == 3 {
            for wire in &*PREMATURE_WIRES {
                writer.stage(&BASE, wire, 0).unwrap().install();
                wires.push(wire.clone());
            }
        }
        let switch = if pair.is_some() {
            tc.draw(gs::integers::<usize>().min_value(2).max_value(witnessed))
        } else {
            2
        };
        let bid_round = witnessed + tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
        let extra = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
        for round in 1..=bid_round + extra {
            // The paired writers race on a shared key, then each leaves
            // a distinct witnessed state before competing for the last
            // slot. Even the losing bid has a valid signed successor.
            let emoji = match pair {
                _ if round < switch => KEYS[0],
                None => tc.draw(gs::sampled_from(&KEYS[..3])),
                Some((_, bid)) if round == bid_round => bid,
                Some((own, _)) => own,
            };
            let want = tc.draw(gs::booleans());
            let wire = reaction(
                &writer,
                seed,
                target,
                &format!("vote-{round}"),
                emoji.into(),
                want,
            );
            let staged = writer.stage(&BASE, &wire, 0).unwrap();
            let event = staged.id();
            staged.install();
            votes.push(Vote {
                seed,
                account,
                round,
                emoji,
                event,
                want,
            });
            wires.push(wire);
            if pair.is_some() && round == witnessed {
                let (heads, skipped) = BASE
                    .revocation_heads(grant.account, grant.device, &[writer.history()])
                    .unwrap();
                assert!(skipped.is_empty());
                assert_eq!(heads.len(), 1);
                assert_eq!(heads[0].event, event);
                cuts.insert(seed, heads);
            }
        }
    }

    // Admission goes to the earliest bid; state for an admitted key
    // goes to the latest set per stable account, including negative sets.
    let mut bids: Vec<_> = votes
        .iter()
        .filter(|v| KEYS[3..].contains(&v.emoji))
        .collect();
    bids.sort_by_key(|v| (v.round, v.event));
    let retired = bids[0].seed;
    let cut = revoke(&BASE, retired, 13, &[2, bids[1].seed], &cuts[&retired]);
    let mut delivery: Vec<_> = PREFIX.1.iter().chain(&wires).collect();
    delivery.push(&wires[tc.draw(gs::integers::<usize>().max_value(wires.len() - 1))]);
    for end in (1..delivery.len()).rev() {
        delivery.swap(end, tc.draw(gs::integers::<usize>().max_value(end)));
    }
    for restore in [false, true] {
        let mut room = General::open(&BASE).unwrap();
        for (received, wire) in (1..).zip(&delivery) {
            if restore {
                room.restore(wire, received).unwrap().install();
            } else {
                room.stage(&BASE, wire, received).unwrap().install();
            }
        }
        // Keep 5's verified positions visible to the fold even when the
        // directory used for attribution predates that account.
        room.recheck(&BASE).unwrap();
        let admitted = votes.iter().filter(|v| v.emoji != bids[1].emoji);
        check_fold(&room, &PAIRED, admitted.clone().filter(|v| v.seed != 5));
        check_fold(&room, &BASE, admitted);

        room.recheck(&cut).unwrap();
        check_fold(
            &room,
            &cut,
            votes.iter().filter(|v| {
                v.emoji != bids[0].emoji && (v.seed != retired || v.round <= witnessed)
            }),
        );
        delivery.reverse();
    }
}
