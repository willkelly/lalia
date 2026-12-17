//! Track claims by provenance, independently of the reader's interpretation.
use super::*;
use pairing::{
    pair,
    revocation::{certified, revoke},
};

fn same_authority(before: &Roster, after: &Roster) {
    assert_eq!(before.pin, after.pin);
    assert_eq!(before.general, after.general);
    assert_eq!(before.updates.0, after.updates.0);
    assert_eq!(before.disputed, after.disputed);
    let mut members = after.members.clone();
    for (id, member) in &mut members {
        member
            .display_name
            .clone_from(&before.members[id].display_name);
    }
    // Include every key, device certificate, recovery path, trust and cut.
    assert_eq!(before.members, members);
    assert_eq!(before.grants(), after.grants());
    assert_eq!(before.historical_grants(), after.historical_grants());
    assert!(before.witnessed_tips().eq(after.witnessed_tips()));
    assert!(before.removal_notices().eq(after.removal_notices()));
    for (endpoint, _) in before.removal_notices() {
        let proof = |r: &Roster| {
            r.removal_notice(&endpoint)
                .unwrap()
                .into_iter()
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(proof(before), proof(after));
    }
    // The new frontier moves. The view bound into each previous grant
    // must expand to precisely the same set, even across concurrent cuts.
    assert_ne!(before.tip(), after.tip());
    let current = before.history_frontier();
    for frontier in
        std::iter::once(&current).chain(before.directory.changes.iter().map(|c| &c.parents))
    {
        assert_eq!(
            before.ancestry.snapshot(frontier).unwrap(),
            after.ancestry.snapshot(frontier).unwrap()
        );
    }
}

fn check(views: &[&Roster], claims: &BTreeSet<Id>) {
    let sets: Vec<BTreeSet<_>> = views
        .iter()
        .map(|r| r.controls().iter().copied().collect())
        .collect();
    for (before, old) in views.iter().zip(&sets) {
        for (after, new) in views.iter().zip(&sets) {
            if old != new && old.is_subset(new) && new.difference(old).all(|id| claims.contains(id))
            {
                same_authority(before, after);
            }
        }
    }
}

fn rename(base: &Roster, seed: u8, name: &str, claims: &mut BTreeSet<Id>) -> Roster {
    let next = base
        .set_display_name(live(base, seed).account, &key(seed), name)
        .unwrap();
    claims.insert(added(base, &next));
    next
}

// Exercise a new signature *after* a cut, not just a concurrent claim.
// The guest's second device can be revoked, but its first survives until
// removal or a freeze. Its only possible successor root in this model is 75.
fn after_change(base: &Roster, name: &str, claims: &mut BTreeSet<Id>) -> Option<Roster> {
    let guest = live(&ADMITTED, 2).account;
    let member = &base.members[&guest];
    let blocked = member.removal.is_some() || base.account_requires_update(&guest);
    let signer = if member.successors.is_empty() { 2 } else { 75 };
    for seed in [2, 75] {
        if blocked || base.requires_update() || seed != signer {
            assert_eq!(
                base.set_display_name(guest, &key(seed), name).unwrap_err(),
                Error::Unauthorized
            );
        }
    }
    if base.requires_update() {
        return None;
    }
    if blocked {
        return Some(rename(base, 1, name, claims));
    }
    let next = base.set_display_name(guest, &key(signer), name).unwrap();
    claims.insert(added(base, &next));
    Some(next)
}

// Siblings are signed once, then delivered at different points in the
// generated histories. Include changes with *no* visible effect today.
static START: LazyLock<Roster> = LazyLock::new(text_only_general);
static ADMITTED: LazyLock<Roster> = LazyLock::new(|| START.invite(&key(41), certified(2)).unwrap());
static BRANCHES: LazyLock<Vec<Roster>> = LazyLock::new(|| {
    let r = &*ADMITTED;
    let guest = live(r, 2);
    let id = guest.account;
    let paired = pair(r, 2, 3);
    let append = |change| {
        r.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
            .unwrap()
    };
    let mut branches = vec![
        r.invite(&key(42), account(4)).unwrap(),
        r.remove(&key(1), id, &[head(&guest, 2, 3)]).unwrap(),
        revoke(&paired, 3, 13, &[2], &[head(&live(&paired, 3), 3, 2)]),
        paired,
        r.rotate_root(id, &key(2), &key(75)).unwrap(),
        r.trust(&key(1), id).unwrap(),
        r.enable_general_files(&key(1)).unwrap(),
        r.enable_general_channels(&key(1)).unwrap(),
        r.revoke_discord(&key(1), public(&key(5))).unwrap(),
        append(controls::future(r)),
        append(controls::causal(r, true)),
    ];
    for (feature, critical, effect, payload) in [
        ("future", false, "add", b"Name".as_slice()),
        ("displayName", true, "add", b"Name"),
        ("displayName", false, "replace", b"Name"),
        ("displayName", false, "add", b"x\ny"),
        ("displayName", false, "add", b"\xff"),
    ] {
        branches.push(
            r.extend(
                &[&key(2)],
                vec![id],
                r.history_frontier(),
                &r.members[&id],
                Action::Account {
                    effect: effect.into(),
                    critical,
                    feature: feature.into(),
                    payload: payload.into(),
                },
            )
            .unwrap(),
        );
    }
    branches
});

#[test]
fn legacy_claims_preserve_authority_alongside_other_controls() {
    let mut claims = BTreeSet::new();
    let named = rename(&ADMITTED, 2, "Other", &mut claims);
    for branch in BRANCHES.iter() {
        let merged = named.merge(branch.directory()).unwrap();
        let later = after_change(&merged, "After", &mut claims);
        let mut views = vec![&*ADMITTED, &named, branch, &merged];
        views.extend(later.iter());
        check(&views, &claims);
    }
}

#[hegel::test(test_cases = 96, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn legacy_claims_preserve_authority_across_forks(tc: TestCase) {
    let mut claims = BTreeSet::new();
    let first = rename(&START, 1, "First", &mut claims);
    let left = rename(
        &ADMITTED,
        tc.draw(gs::sampled_from(&[1, 2])),
        "Left",
        &mut claims,
    );
    let right = rename(
        &ADMITTED,
        tc.draw(gs::sampled_from(&[1, 2])),
        "Right",
        &mut claims,
    );
    let later = rename(&right, 2, "Later", &mut claims);
    let names = left.merge(later.directory()).unwrap();
    let mut views = vec![ADMITTED.clone(), left, right, later, names.clone()];
    let mut combined = names;
    for branch in tc.draw(
        gs::vecs(gs::integers::<usize>().max_value(BRANCHES.len() - 1))
            .min_size(1)
            .max_size(3),
    ) {
        let parent = tc.draw(gs::integers::<usize>().max_value(views.len() - 1));
        let sibling = views[parent].merge(BRANCHES[branch].directory()).unwrap();
        combined = combined.merge(sibling.directory()).unwrap();
        views.push(sibling);
        if tc.draw(gs::booleans())
            && let Some(next) = after_change(
                views.last().unwrap(),
                &format!("After {}", views.len()),
                &mut claims,
            )
        {
            combined = combined.merge(next.directory()).unwrap();
            views.push(next);
        }
    }
    views.extend([combined, START.clone(), first]);
    check(&views.iter().collect::<Vec<_>>(), &claims);
}
