use super::*;

fn compare(roster: &Roster, wires: &[&[u8]]) -> BTreeSet<Id> {
    let mut eager = General::open(roster).unwrap();
    let cold = General::open(roster).unwrap();
    let mut facts = BTreeMap::new();
    for &wire in wires {
        let post = eager.restore(wire, 11).unwrap();
        let id = post.id();
        post.install();
        let record = cold.inspect(wire).unwrap().record;
        facts.insert(id, cold.inspect_position(&record).unwrap());
    }
    eager.recheck(roster).unwrap();
    let mut reached = BTreeMap::<_, Vec<_>>::new();
    for tip in cold.witnesses(roster).unwrap() {
        let mut next = Some(tip);
        while let Some(step) = next {
            let (device, sequence, id) = step.position();
            next = match step.previous(facts.get(&id)).unwrap() {
                WitnessStep::Previous(parent) => Some(parent),
                WitnessStep::Waiting | WitnessStep::End => None,
            };
            if let Some(parent) = &next {
                assert_eq!(parent.decision(), step.decision());
                assert_eq!(
                    (parent.position().0, parent.position().1),
                    (device, sequence - 1)
                );
            }
            reached.entry(id).or_default().push(step);
        }
    }
    let mut visible = BTreeSet::new();
    for (&id, fact) in &facts {
        for local in [true, false] {
            let expected =
                eager
                    .history()
                    .permits_event(roster, fact.grant(), &id, fact.sequence(), local);
            let actual = fact.permitted(roster, local, None)
                || reached
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .any(|step| fact.permitted(roster, local, Some(step)));
            assert_eq!(actual, expected);
            if actual && !local {
                visible.insert(id);
            }
        }
    }
    assert_eq!(
        visible,
        eager
            .discord_positions(roster)
            .unwrap()
            .into_iter()
            .collect()
    );
    visible
}

fn run(roster: &Roster, n: usize) -> (Roster, Vec<Vec<u8>>) {
    let mut room = General::open(roster).unwrap();
    let author = grant(roster, 2);
    let mut posts = vec![];
    for i in 0..n {
        let post = room
            .compose_discord_carrier(
                roster,
                &author,
                &key(42),
                &carrier(&format!("step-{i}")),
                vec![1],
            )
            .unwrap();
        room.stage(roster, &post, 11).unwrap().install();
        posts.push(post);
    }
    let (heads, _) = roster
        .removal_heads(author.account, &[room.history()], None)
        .unwrap();
    assert_eq!(heads.len(), 1);
    (
        roster.remove(&key(1), author.account, &heads).unwrap(),
        posts,
    )
}

#[test]
fn missing_predecessor_waits_and_resumes_on_the_same_decision() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let (cut, posts) = run(&roster, 3);
    let cold = General::open(&cut).unwrap();
    let tip = cold.witnesses(&cut).unwrap().next().unwrap();
    let WitnessStep::Previous(middle) = tip.previous(None).unwrap() else {
        panic!("the detached tip itself supplies the first edge");
    };
    assert!(matches!(
        middle.previous(None).unwrap(),
        WitnessStep::Waiting
    ));
    let fact = |n: usize| {
        cold.inspect_position(&cold.inspect(&posts[n]).unwrap().record)
            .unwrap()
    };
    let WitnessStep::Previous(first) = middle.previous(Some(&fact(1))).unwrap() else {
        panic!("the missing packet should unlock the original path");
    };
    assert_eq!(first.decision(), tip.decision());
    assert!(matches!(
        first.previous(None).unwrap(),
        WitnessStep::Waiting
    ));
    assert!(matches!(
        first.previous(Some(&fact(0))).unwrap(),
        WitnessStep::End
    ));
}

#[test]
fn detached_tip_reaches_its_parent_but_not_across_a_missing_intermediate() {
    let base = founder();
    let roster = base.invite(&key(41), account(2, 2)).unwrap();
    let (cut, posts) = run(&roster, 4);
    let disputed = roster
        .merge(base.invite(&key(41), account(2, 3)).unwrap().directory())
        .unwrap();
    for subset in 0..16 {
        let present: Vec<_> = posts
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(i, p)| (subset & (1 << i) != 0).then_some(p.as_slice()))
            .collect();
        assert_eq!(compare(&roster, &present).len(), present.len());
        assert!(compare(&disputed, &present).is_empty());
        compare(&cut, &present);
    }
    assert!(compare(&cut, &[&posts[0]]).is_empty());
    assert_eq!(compare(&cut, &[&posts[2]]).len(), 1);
    assert_eq!(compare(&cut, &[&posts[2], &posts[1], &posts[0]]).len(), 3);
}

#[test]
fn concurrent_decisions_cannot_share_admissions_or_substitute_an_equal_sequence() {
    let base = founder();
    let left = base.invite(&key(41), account(2, 2)).unwrap();
    let right = base
        .invite(&key(41), account(3, 3))
        .unwrap()
        .invite(&key(43), account(2, 2))
        .unwrap();
    let (a, first) = run(&left, 2);
    let (b, second) = run(&right, 1);
    let (_, extra) = run(&right, 2);
    let both = a.merge(b.directory()).unwrap();
    let all = [&first[0][..], &first[1], &second[0], &extra[1]];
    assert_eq!(compare(&both, &all).len(), 3);
    let cold = General::open(&both).unwrap();
    let position = |wire| {
        cold.inspect_position(&cold.inspect(wire).unwrap().record)
            .unwrap()
    };
    let own = position(&first[1]);
    let other = position(&extra[1]);
    let step = cold
        .witnesses(&both)
        .unwrap()
        .find(|tip| tip.position().2 == own.event())
        .unwrap();
    assert!(own.permitted(&both, false, Some(&step)));
    assert!(!own.permitted(&a, false, Some(&step)));
    assert!(!other.permitted(&both, false, Some(&step)));
    assert!(step.previous(Some(&other)).is_err());
}
