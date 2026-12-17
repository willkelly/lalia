use super::*;

fn last(roster: &Roster) -> Id {
    *roster.relay_order().last().unwrap()
}

// Exercise the parent graph independently of signatures and projection.
fn decision(n: u32, parents: Vec<Id>) -> Change {
    Change {
        id: numbered(n),
        issuers: vec![],
        parents,
        action: Action::Trust(NET),
        wire: vec![],
    }
}

#[hegel::test(test_cases = 32)]
fn cached_and_walked_dags_match_the_union_of_their_parents(tc: TestCase) {
    let mut past = BTreeMap::from([(numbered(0), BTreeSet::<Id>::new())]);
    let mut graphs =
        [0, 1, ancestry::CACHE_WORDS].map(|words| Ancestry::with_cache_words(numbered(0), words));
    for n in 1..=tc.draw(gs::integers::<u32>().min_value(10).max_value(48)) {
        // Start with an uneven join of 0-1 and 0-2-4, skipping sibling 3.
        // Then fork or join anywhere, including behind previous joins.
        let candidates = match n {
            1..=3 => vec![0],
            4 => vec![2],
            5 => vec![1, 4],
            _ => tc.draw(
                gs::vecs(gs::integers::<u32>().max_value(n - 1))
                    .min_size(1)
                    .max_size(4),
            ),
        };
        // Compute closure independently, then cite just the maximal
        // candidates so the compact parent list is an antichain.
        let mut parents: BTreeSet<_> = candidates.into_iter().map(numbered).collect();
        let mut seen = BTreeSet::new();
        for parent in &parents {
            seen.extend(&past[parent]);
        }
        parents.retain(|p| !seen.contains(p));
        seen.extend(&parents);
        let change = decision(n, parents.into_iter().collect());
        past.insert(change.id, seen);
        for graph in &mut graphs {
            assert!(graph.insert(&change).unwrap());
        }
    }
    for graph in graphs {
        for (id, seen) in &past {
            for other in past.keys() {
                assert_eq!(graph.includes(id, other), seen.contains(other));
            }
            assert!(
                graph
                    .observed(id)
                    .map(|i| graph.relay_order()[i])
                    .eq(seen.iter().copied().filter(|p| *p != numbered(0)))
            );
        }
    }
}

#[test]
fn cache_budget_counts_allocated_words_across_rows() {
    let mut graph = Ancestry::with_cache_words(numbered(0), 3);
    for n in 1..=66 {
        graph.insert(&decision(n, vec![numbered(0)])).unwrap();
    }
    // With only genesis in the prefix, parents 66 and 65 need two
    // words each. Refusing the second leaves room for one smaller row.
    for (n, parent, allocated) in [(67, 66, 2), (68, 65, 2), (69, 64, 3), (70, 63, 3)] {
        let change = decision(n, vec![numbered(parent)]);
        assert!(graph.insert(&change).unwrap());
        assert_eq!(graph.cached_words(), allocated);
        assert!(graph.includes(&change.id, &numbered(parent)));
        assert!(!graph.includes(&change.id, &numbered(parent - 1)));
    }
}

#[test]
fn a_cached_suffix_uses_offsets_relative_to_the_long_common_prefix() {
    // Positions 0..=65 form a chain. Then 67 siblings share its tip;
    // skip the first sibling and include offsets on both sides of 64.
    let parents = [67, 129, 130, 132];
    let seen = |n| n <= 65 || parents.contains(&n);
    for words in [0, 1, 2] {
        let mut graph = Ancestry::with_cache_words(numbered(0), words);
        for n in 1..=132 {
            graph
                .insert(&decision(n, vec![numbered((n - 1).min(65))]))
                .unwrap();
        }
        let join = decision(133, parents.map(numbered).to_vec());
        graph.insert(&join).unwrap();
        assert_eq!(graph.cached_words(), if words == 2 { 2 } else { 0 });
        for n in 0..=133 {
            assert_eq!(graph.includes(&join.id, &numbered(n)), seen(n));
        }
        assert!(
            graph
                .observed(&join.id)
                .map(|i| graph.relay_order()[i])
                .eq((1..133).filter(|&n| seen(n)).map(numbered))
        );
    }
}

#[test]
fn interleaved_branches_keep_exact_ancestry_even_when_the_cache_fills() {
    // Isolate the parent graph. Odd and even controls form separate chains
    // across two word boundaries, then a single vote joins both tips.
    const JOIN: u32 = 135;
    for words in [ancestry::CACHE_WORDS, 4] {
        let mut graph = Ancestry::with_cache_words(numbered(0), words);
        for n in 1..=JOIN {
            let parents = if n == JOIN {
                graph.frontier()
            } else {
                vec![numbered(n.saturating_sub(2))]
            };
            assert!(graph.insert(&decision(n, parents)).unwrap());
        }
        for n in 1..=JOIN {
            let seen = |m| m < n && (m == 0 || n == JOIN || m % 2 == n % 2);
            for m in 0..=JOIN {
                assert_eq!(graph.includes(&numbered(n), &numbered(m)), seen(m));
            }
            assert!(
                graph
                    .observed(&numbered(n))
                    .map(|i| graph.relay_order()[i])
                    .eq((1..n).filter(|&m| seen(m)).map(numbered))
            );
        }
    }
}

#[test]
fn a_root_cut_sees_other_revisions_only_through_its_own_frontier() {
    let (_, founder) = genesis();
    let branch = |seeds: &[u8]| founder.invite(&key(41), devices(2, seeds)).unwrap();
    let left = branch(&[2]);
    let right = branch(&[2, 3]);
    let late = branch(&[2, 4]);
    let first = live(&left, 2);
    let shared = live(&right, 2);
    let rival = live(&right, 3);
    let unseen = live(&late, 2);
    assert_eq!(first.device, shared.device);
    assert_eq!(first.device, unseen.device);
    // The joined cut sees both revisions. Only the separate cut has
    // a higher head for their shared device, and it sees only the first.
    let mut heads = [head(&first, 2, 1), head(&rival, 3, 2)];
    heads.sort_unstable_by_key(|head| head.device);
    let joined = converge(&left, &right)
        .remove(&key(1), first.account, &heads)
        .unwrap();
    let separate = left
        .remove(&key(1), first.account, &[head(&first, 2, 3)])
        .unwrap();
    let both = converge(&joined, &separate);
    // Replaying the unseen admission first forces a gap in both cuts.
    // One word caches just one of them, regardless of their ID order.
    let union = converge(&late, &both);
    assert_eq!(union.ancestry.cached_words(), 2);
    let replay = union.directory().verify(&union.pin(), union.tip()).unwrap();
    let check = |roster: &Roster, has_separate| {
        for (grant, sequence, allowed) in [
            (&first, 1, true),
            (&first, 3, has_separate),
            (&first, 4, false),
            (&shared, 1, true),
            (&shared, 2, false),
            (&rival, 2, true),
            (&rival, 3, false),
            (&unseen, 1, false),
        ] {
            assert_eq!(roster.permits(grant, sequence), allowed);
            assert_eq!(roster.retains(grant, sequence), allowed);
        }
    };
    check(&joined, false);
    check(&union, true);
    check(&replay, true);
    for words in [0, 1] {
        let merged = late
            .merge_with_cache_words(both.directory(), words)
            .unwrap();
        assert_eq!(merged.ancestry.cached_words(), words);
        let reverse = both
            .merge_with_cache_words(late.directory(), words)
            .unwrap();
        for roster in [&merged, &reverse] {
            assert_same(&union, roster);
            check(roster, true);
        }
    }
}

#[test]
fn every_branch_order_signs_the_same_maximal_tips_and_replays_the_same_cut() {
    let target = live(&BASE, 5);
    let grant = BASE.trust(&key(1), target.account).unwrap();
    let withdrawn = grant.withdraw_trust(&key(1), target.account).unwrap();
    let sibling = BASE.trust(&key(1), live(&BASE, 6).account).unwrap();
    let child = BASE.invite(&key(45), account(7)).unwrap();
    let path = child.invite(&key(47), account(8)).unwrap();
    let branches = [&withdrawn, &sibling, &path];
    let mut tips = branches.map(last);
    tips.sort_unstable();
    let expected: BTreeSet<_> = branches
        .iter()
        .flat_map(|r| r.controls())
        .copied()
        .collect();
    let mut first = None;
    for [a, b, c] in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut current = branches[a].clone();
        for i in [b, c] {
            let branch = branches[i];
            let proofs: Vec<_> = branch
                .relay_order()
                .iter()
                .rev()
                .filter(|id| !BASE.has_control(id))
                .map(|id| branch.control(id).unwrap())
                .collect();
            current = current
                .append_all(proofs.iter().map(Vec::as_slice))
                .unwrap();
        }
        let proposal = request(&current, Decision::Remove(target.account));
        assert_eq!(proposal.parents, tips);
        assert_eq!(current.proposal_controls(&proposal).unwrap(), expected);
        let approvals = votes_with(
            &current,
            &proposal,
            [
                (2, vec![head(&target, 5, 1)]),
                (3, vec![]),
                (4, vec![head(&target, 5, 2)]),
            ],
        );
        let removed = current.combine(&proposal, &approvals).unwrap();
        assert!(removed.permits(&target, 1));
        assert!(removed.permits(&target, 2));
        assert!(!removed.permits(&target, 3));
        assert_eq!(live(&removed, 7), live(&child, 7));
        if let Some(previous) = &first {
            assert_same(&removed, previous);
        } else {
            first = Some(removed);
        }
    }
    let removed = first.unwrap();
    // Forward everything needed for the chosen notice, even behind
    // multiple joins. Never include a later invitation.
    let later = removed.invite(&key(41), account(9)).unwrap();
    let mut peer = BASE.clone();
    for id in later.removal_notice(&endpoint(5)).unwrap() {
        peer = peer.append(&later.control(&id).unwrap()).unwrap();
    }
    assert_same(&removed, &peer);
    for missing in [
        last(&child),
        last(&grant),
        last(&withdrawn),
        last(&sibling),
        last(&path),
    ] {
        let mut partial = removed.directory().clone();
        partial.changes.retain(|c| c.id != missing);
        assert_eq!(
            partial
                .verify(&removed.pin(), removed.pin().genesis)
                .unwrap_err(),
            Error::MissingParent
        );
    }
}

#[test]
fn signatures_bind_the_representation_and_snapshot_across_old_and_new_controls() {
    let target = live(&BASE, 5).account;
    let compact = request(&BASE, Decision::Trust(target));
    let mut old = compact.clone();
    old.parents = BASE.controls().to_vec();
    old.parents.sort_unstable();
    let old_votes = votes(&BASE, &old);
    let approved = BASE.review(&old).unwrap();
    assert_ne!(BASE.review(&compact).unwrap(), approved);
    assert!(BASE.combine(&compact, &old_votes).is_err());
    assert!(BASE.combine(&old, &votes(&BASE, &compact)).is_err());
    let later = BASE.invite(&key(41), account(7)).unwrap();
    assert_eq!(later.review(&old), Ok(approved));
    assert_eq!(
        later.proposal_controls(&old),
        later.proposal_controls(&compact)
    );
    assert!(
        !later
            .proposal_controls(&old)
            .unwrap()
            .contains(&live(&later, 7).membership)
    );
    let original = BASE.combine(&old, &old_votes).unwrap();
    let id = added(&BASE, &original);
    let combined = later.combine(&old, &old_votes).unwrap();
    assert_same(&combined, &original.merge(later.directory()).unwrap());
    let next = request(&original, Decision::WithdrawTrust(target));
    assert_eq!(next.parents, [id]);
    let result = original.combine(&next, &votes(&original, &next)).unwrap();
    assert_same(
        &result,
        &result
            .directory()
            .verify(&BASE.pin(), result.tip())
            .unwrap(),
    );

    // Both representations name the same snapshot. Swapping just the
    // detached parents on a signed control must nevertheless fail.
    let mut forged = original.directory().clone();
    forged
        .changes
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .parents = compact.parents;
    assert_eq!(
        forged.verify(&BASE.pin(), BASE.pin().genesis).unwrap_err(),
        Error::InvalidProof
    );
}

#[test]
fn a_frontier_cannot_hide_a_withdrawal_or_pad_the_signed_observation() {
    let target = live(&BASE, 5).account;
    let proposal = request(&BASE, Decision::Trust(target));
    let mut altered = proposal.clone();
    altered.parents.pop();
    assert_eq!(BASE.review(&altered), Err(Error::InvalidProof));
    for extra in [proposal.parents[0], live(&BASE, 2).membership] {
        let mut altered = proposal.clone();
        altered.parents.push(extra);
        altered.parents.sort_unstable();
        assert_eq!(BASE.review(&altered), Err(Error::InvalidProof));
    }
    let revoked = BASE
        .withdraw_trust(&key(1), live(&BASE, 2).account)
        .unwrap();
    let cover = revoked.trust(&key(1), live(&BASE, 6).account).unwrap();
    let restored = cover.trust(&key(1), live(&BASE, 2).account).unwrap();
    // The sole tip reaches an intervening withdrawal, and not the new
    // grant available to the reviewer.
    let mut hidden = proposal;
    hidden.parents = vec![last(&cover)];
    hidden.tip = cover.tip();
    assert_eq!(restored.review(&hidden), Err(Error::Unauthorized));
    hidden.tip = restored.tip();
    assert_eq!(restored.review(&hidden), Err(Error::InvalidProof));

    // A real quorum signature does not repair the missing authority.
    // Nor can a full-list signer leave the withdrawal out of the middle.
    let signed = |parents| {
        receive_trust_at(
            &restored,
            hidden.trustees,
            &[key(2), key(3), key(4)],
            target,
            parents,
        )
        .unwrap_err()
    };
    assert_eq!(signed(vec![last(&cover)]), Error::Unauthorized);
    let mut partial = cover.controls().to_vec();
    partial.retain(|id| *id != last(&revoked));
    partial.sort_unstable();
    assert_eq!(signed(partial), Error::MissingParent);
    let mut redundant = vec![last(&cover), last(&revoked)];
    redundant.sort_unstable();
    assert_eq!(signed(redundant), Error::InvalidProof);
}
