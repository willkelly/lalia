//! A small acyclic oracle. Track what each replica saw by construction,
//! independently of control IDs, wire parents and roster projection.
//!
//! On the first replica 2,3,4 grant 5 trust. Then 5 and two of them
//! remove 6. Two founder replicas independently withdraw an original
//! trustee and 5 after seeing arbitrary prefixes of those decisions.
//! Another replica can certify a competing account for a device or
//! concurrently remove 6 with different device heads.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Prefix {
    Neither,
    Grant,
    Removal,
}

use Prefix::*;

#[derive(Debug)]
struct FounderRemoval {
    saw_child: bool,
    cutoff: u64,
}

#[derive(Debug, Default)]
struct Model {
    // The end of each signer's first term, in the first replica's time.
    ends: BTreeMap<u8, Prefix>,
    renewed: bool,
    collision: Option<u8>,
    trustee_heads: [u64; 3],
    founder: Option<FounderRemoval>,
}

impl Model {
    fn check(&self, roster: &Roster, quorum: [u8; 3], early_child: bool) {
        let unique = |n| self.collision != Some(n);
        let valid_at = |n, vote| self.ends.get(&n).is_none_or(|end| *end >= vote);
        // Follow the authorization chain backwards: 5 could only have
        // used the grant from 2,3,4, never a grant on a parallel branch.
        let granted = (2..=4).all(|n| valid_at(n, Grant));
        let trustees = granted && quorum.into_iter().all(|n| valid_at(n, Removal));
        let removed = trustees || self.founder.is_some();
        let child = !removed
            || trustees && early_child
            || self.founder.as_ref().is_some_and(|f| f.saw_child);
        // Zero denotes an omitted device. An empty founder cut ends
        // membership but has no priority over the trustees' evidence.
        let founder = self.founder.as_ref().map_or(0, |f| f.cutoff);
        for n in 1..=7 {
            let admitted = unique(n) && (n != 7 || child);
            let active = admitted && !(n == 6 && removed);
            assert_eq!(
                roster.active(&endpoint(n)).is_some(),
                active,
                "{self:?}, {n}"
            );
            // The everyday keys do not participate in root decisions.
            let trusted = match n {
                2..=4 => !self.ends.contains_key(&n),
                5 if self.ends.contains_key(&5) => self.renewed,
                5 => granted,
                _ => false,
            };
            if n <= 6 {
                let grant = live(&BASE, n);
                assert_eq!(
                    !roster.members[&grant.account].trust.is_empty(),
                    trusted,
                    "{self:?}, {n}"
                );
                for sequence in 1..=5 {
                    let within_cut = if founder > 0 {
                        sequence <= founder
                    } else {
                        trustees && self.trustee_heads.iter().any(|&h| sequence <= h)
                    };
                    let kept = n != 6 || !removed || within_cut;
                    assert_eq!(
                        roster.permits(&grant, sequence),
                        unique(n) && kept,
                        "{self:?}, {n}, {sequence}"
                    );
                    assert_eq!(
                        roster.retains(&grant, sequence),
                        kept,
                        "{self:?}, {n}, {sequence}"
                    );
                }
            }
        }
    }
}

fn check_cut(roster: &Roster, grant: &PostGrant, cutoff: u64) {
    // Probe all generated positions even when the device was omitted.
    for sequence in 1..=5 {
        let keep = sequence <= cutoff;
        assert_eq!(
            roster.permits(grant, sequence),
            keep,
            "{grant:?}, {sequence}"
        );
        assert_eq!(
            roster.retains(grant, sequence),
            keep,
            "{grant:?}, {sequence}"
        );
    }
}

// Transfer just the evidence missing on one peer, in reverse dependency
// order. Overlap between senders deliberately produces duplicate proofs.
fn receive(peer: &Roster, sources: &[&Roster]) -> Roster {
    let mut proofs = vec![];
    for source in sources {
        for id in source.relay_order().iter().rev() {
            if !peer.has_control(id) {
                proofs.push(source.control(id).unwrap());
            }
        }
    }
    peer.append_all(proofs.iter().map(Vec::as_slice)).unwrap()
}

#[test]
fn concurrent_removals_choose_posts_by_rank_but_invitations_by_any_effective_witness() {
    let target = live(&BASE, 6);
    let quorum = [key(2), key(3), key(4)];
    let branch = |n| BASE.invite(&key(46), account(n)).unwrap();
    let trustees = |n, sequence| {
        branch(n)
            .remove_together(
                quorum.each_ref(),
                target.account,
                &[head(&target, 6, sequence)],
            )
            .unwrap()
    };
    let left = trustees(7, 2);
    let right = trustees(8, 3);
    let founder = branch(9)
        .remove(&key(1), target.account, &[head(&target, 6, 1)])
        .unwrap();
    let empty = branch(9).remove(&key(1), target.account, &[]).unwrap();
    let both_empty = converge(&empty, &BASE.remove(&key(1), target.account, &[]).unwrap());
    let unseen = branch(10);
    // The withdrawal preserves the left vote and vetoes the right one.
    let revoked = left
        .withdraw_trust(&key(1), live(&BASE, 2).account)
        .unwrap();
    for (a, b, c, cutoff, children) in [
        (&left, &right, &left, 3, vec![7, 8]),
        (&both_empty, &left, &right, 3, vec![7, 8, 9]),
        (&empty, &left, &founder, 1, vec![7, 9]),
        (&empty, &revoked, &right, 2, vec![7, 9]),
        (&left, &right, &founder, 1, vec![7, 8, 9]),
        (&revoked, &right, &founder, 1, vec![7, 9]),
        (&revoked, &right, &left, 2, vec![7]),
    ] {
        let merged = receive(a, &[b, c, &unseen]);
        assert_same(&merged, &receive(&unseen, &[c, b, a]));
        assert_eq!(merged.active(&endpoint(6)), None);
        check_cut(&merged, &target, cutoff);
        for n in 7..=10 {
            assert_eq!(merged.active(&endpoint(n)).is_some(), children.contains(&n));
        }
    }
}

#[test]
fn an_empty_founder_cut_cannot_supply_a_missing_admission_to_a_trustee_cut() {
    let target = live(&BASE, 6);
    let (_, founder) = genesis();
    let other = founder
        .invite(&key(41), account(5))
        .unwrap()
        .invite(&key(45), account(6))
        .unwrap();
    let alternate = live(&other, 6);
    assert_ne!(target.membership, alternate.membership);
    let empty = other.remove(&key(1), target.account, &[]).unwrap();
    let trustees = BASE
        .remove_together(
            [&key(2), &key(3), &key(4)],
            target.account,
            &[head(&target, 6, 2)],
        )
        .unwrap();
    let merged = converge(&empty, &trustees);
    check_cut(&merged, &target, 2);
    check_cut(&merged, &alternate, 0);
}

// Both invitations certify the same three devices. Each trio sees only
// one invitation, and the larger cutoff comes from a different trio for
// each device. Neither the highest head nor the union of admissions alone
// suffices to decide which sequences survive.
#[hegel::test(test_cases = 6, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn each_cut_pairs_its_device_heads_with_its_own_admissions(tc: TestCase) {
    let [left, right] =
        [41, 45].map(|inviter| BASE.invite(&key(inviter), devices(7, &[7, 8, 9])).unwrap());
    let first = live(&left, 7);
    let second = live(&right, 7);
    assert_eq!(first.device, second.device);
    assert_ne!(first.membership, second.membership);
    let low = tc.draw(gs::integers::<u64>().min_value(1).max_value(2));
    let high = tc.draw(gs::integers::<u64>().min_value(3).max_value(4));
    let trio = |branch: &Roster, seven, eight| {
        let proposal = request(branch, Decision::Remove(first.account));
        let a = live(branch, 7);
        let b = live(branch, 8);
        let approvals = votes_with(
            branch,
            &proposal,
            [
                (4, vec![head(&a, 7, seven)]),
                (2, vec![head(&b, 8, eight)]),
                (3, vec![head(&a, 7, 1), head(&b, 8, 1)]),
            ],
        );
        branch.combine(&proposal, &approvals).unwrap()
    };
    let cuts = converge(&trio(&left, high, low), &trio(&right, low, high));
    let both = converge(&left, &right);
    let sees_both = tc.draw(gs::booleans());
    let founder = if sees_both { &both } else { &left };
    for nonempty in [false, true] {
        let heads = if nonempty {
            vec![head(&first, 7, low)]
        } else {
            vec![]
        };
        let removal = founder.remove(&key(1), first.account, &heads).unwrap();
        let merged = converge(&removal, &cuts);
        let expected = if nonempty {
            // Founder rank applies to the account, even for an omitted
            // device or an admission that only the trustees observed.
            [[low, 0, 0], [if sees_both { low } else { 0 }, 0, 0]]
        } else {
            [[high, low, 0], [low, high, 0]]
        };
        for words in [0, 1] {
            let replay = cuts
                .merge_with_cache_words(removal.directory(), words)
                .unwrap();
            assert_same(&merged, &replay);
            for (branch, cutoffs) in [&left, &right].into_iter().zip(expected) {
                for (seed, cutoff) in [7, 8, 9].into_iter().zip(cutoffs) {
                    let grant = live(branch, seed);
                    assert_eq!(replay.active(&endpoint(seed)), None);
                    check_cut(&replay, &grant, cutoff);
                }
            }
        }
    }
}

#[test]
fn a_witnessed_invitation_survives_where_a_witnessed_vote_does_not() {
    let [five, six] = [5, 6].map(|n| live(&BASE, n).account);
    let before = BASE
        .trust(&key(1), five)
        .unwrap()
        .invite(&key(45), account(7))
        .unwrap()
        .trust_together([&key(2), &key(3), &key(5)], six)
        .unwrap();
    let witnessed = before
        .withdraw_trust(&key(1), five)
        .unwrap()
        .remove(&key(1), five, &[head(&live(&BASE, 5), 5, 1)])
        .unwrap();
    assert!(!witnessed.members[&six].trust.is_empty());
    let concurrent = BASE
        .remove_together(
            [&key(2), &key(3), &key(4)],
            five,
            &[head(&live(&BASE, 5), 5, 2)],
        )
        .unwrap();
    let merged = converge(&witnessed, &concurrent);
    assert_eq!(live(&merged, 7), live(&before, 7));
    assert!(merged.members[&six].trust.is_empty());
}

#[test]
fn an_earlier_removal_regaining_authority_cannot_be_loosened_by_a_later_founder() {
    let [two, five, six] = [2, 5, 6].map(|n| live(&BASE, n));
    let base = BASE.trust(&key(1), five.account).unwrap();
    let first = base
        .remove_together(
            [&key(2), &key(3), &key(4)],
            six.account,
            &[head(&six, 6, 1)],
        )
        .unwrap();
    let veto = base
        .withdraw_trust_together([&key(3), &key(4), &key(5)], two.account)
        .unwrap();
    let later = converge(&first, &veto)
        .invite(&key(46), account(7))
        .unwrap()
        .remove(&key(1), six.account, &[head(&six, 6, 2)])
        .unwrap();
    check_cut(&later, &six, 2);
    let counter = base.withdraw_trust(&key(1), five.account).unwrap();
    let merged = converge(&later, &counter);
    assert_eq!(merged.active(&endpoint(6)), None);
    assert_eq!(merged.active(&endpoint(7)), None);
    check_cut(&merged, &six, 1);
}

#[test]
fn a_disputed_witness_cannot_authorize_its_own_veto() {
    let [two, six] = [2, 6].map(|n| live(&BASE, n));
    let child = BASE.invite(&key(46), account(7)).unwrap();
    let seven = live(&child, 7);
    let trusted = child.trust(&key(1), seven.account).unwrap();
    let witness = trusted
        .remove_together(
            [&key(2), &key(3), &key(4)],
            six.account,
            &[head(&six, 6, 2)],
        )
        .unwrap();
    let veto = trusted
        .withdraw_trust_together([&key(3), &key(4), &key(7)], two.account)
        .unwrap();
    let founder = BASE
        .remove(&key(1), six.account, &[head(&six, 6, 1)])
        .unwrap();

    // 7 needs the trustees' removal to survive the founder's cut, but
    // 7's vote would suppress that very removal. Neither vote is proven.
    let merged = receive(&founder, &[&witness, &veto]);
    assert_same(&merged, &receive(&veto, &[&founder, &witness]));
    assert_eq!(merged.active(&endpoint(6)), None);
    assert_eq!(merged.active(&endpoint(7)), None);
    assert!(merged.members[&two.account].trust.is_empty());
    check_cut(&merged, &six, 1);

    let counter = trusted.withdraw_trust(&key(1), seven.account).unwrap();
    let resolved = converge(&merged, &counter);
    assert_eq!(live(&resolved, 7), seven);
    assert!(!resolved.members[&two.account].trust.is_empty());
    assert!(resolved.members[&seven.account].trust.is_empty());
}

// Each example authenticates real controls on several replicas.
#[hegel::test(test_cases = 8, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn trustee_votes_follow_causal_authority_across_partitions(tc: TestCase) {
    let first = tc.draw(gs::sampled_from(&[Neither, Grant, Removal]));
    let second = tc.draw(gs::sampled_from(&[Neither, Grant, Removal]));
    let victim = tc.draw(gs::sampled_from(&[2, 3, 4]));
    let quorum = tc.draw(gs::sampled_from(&[[2, 3, 5], [2, 4, 5], [3, 4, 5]]));
    let renew = tc.draw(gs::booleans());
    let early_child = tc.draw(gs::booleans());
    let collision = tc.draw(gs::sampled_from(&[2, 3, 4, 5, 7]));

    let five = live(&BASE, 5).account;
    let six = live(&BASE, 6);
    let child = BASE.invite(&key(46), account(7)).unwrap();
    let start = if early_child { &child } else { &BASE };
    let grant = request(start, Decision::Trust(five));
    let granted = start.combine(&grant, &votes(start, &grant)).unwrap();
    let removal = granted
        .propose(
            quorum.map(|n| live(&granted, n).account),
            Decision::Remove(six.account),
        )
        .unwrap();
    let trustee_heads = quorum.map(|_| tc.draw(gs::integers::<u64>().max_value(4)));
    let witnesses = std::array::from_fn(|i| {
        let heads = match trustee_heads[i] {
            0 => vec![],
            sequence => vec![head(&six, 6, sequence)],
        };
        (quorum[i], heads)
    });
    let approvals = votes_with(&granted, &removal, witnesses);
    let removed = granted.combine(&removal, &approvals).unwrap();

    let fork = |prefix| match prefix {
        Neither => &*BASE,
        Grant => &granted,
        Removal => &removed,
    };
    let revoked = fork(first)
        .withdraw_trust(&key(1), live(&BASE, victim).account)
        .unwrap();
    // A concurrent founder grant makes withdrawal locally legitimate
    // even on a replica that hasn't seen the trustees' grant.
    let other_grant;
    let source = if second == Neither {
        other_grant = BASE.trust(&key(1), five).unwrap();
        &other_grant
    } else {
        fork(second)
    };
    let mut other = source.withdraw_trust(&key(1), five).unwrap();
    if renew {
        other = other.trust(&key(1), five).unwrap();
    }

    let mut model = Model {
        trustee_heads,
        ..Model::default()
    };
    let mut first_peer = receive(&removed, &[&child, &revoked]);
    model.ends.insert(victim, first);
    model.check(&first_peer, quorum, early_child);
    first_peer = receive(&first_peer, &[&other]);
    model.ends.insert(5, second);
    model.renewed = renew;
    model.check(&first_peer, quorum, early_child);

    let (_, founder) = genesis();
    let rival = founder.invite(&key(41), devices(8, &[collision])).unwrap();
    model.collision = Some(collision);
    let final_peer = receive(&first_peer, &[&rival]);
    let reverse = receive(&other, &[&rival, &revoked, &child, &removed]);
    model.check(&final_peer, quorum, early_child);
    assert_same(&final_peer, &reverse);

    let saw_child = tc.draw(gs::booleans());
    let separate = if saw_child { &child } else { &BASE };
    for cutoff in [0, tc.draw(gs::integers::<u64>().min_value(1).max_value(4))] {
        let heads = if cutoff == 0 {
            vec![]
        } else {
            vec![head(&six, 6, cutoff)]
        };
        let removal = separate.remove(&key(1), six.account, &heads).unwrap();
        model.founder = Some(FounderRemoval { saw_child, cutoff });
        let current = receive(&final_peer, &[&removal]);
        model.check(&current, quorum, early_child);
        assert_same(&current, &receive(&removal, &[&reverse]));
        for words in [0, 1] {
            let merged = removal
                .merge_with_cache_words(final_peer.directory(), words)
                .unwrap();
            assert_same(&current, &merged);
            model.check(&merged, quorum, early_child);
        }
    }
}
