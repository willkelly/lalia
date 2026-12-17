use super::*;
use signed::Value::{self, Array, Bytes, Map, Null, Text, Unsigned};

mod accounts;
mod authority;
mod blocks;
mod controls;
mod current_names;
mod pairing;
mod properties;
mod recipients;

const NET: Id = [91; 32];
const SAFE: Id = [92; 32];
const FEATURES: &[&str] = &["channel-roles", "network-trust", "witnessed-runs"];

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn endpoint(seed: u8) -> PublicKey {
    public(&key(seed + 20))
}

fn devices(root: u8, seeds: &[u8]) -> Account {
    let keys: Vec<_> = seeds
        .iter()
        .map(|&seed| (seed, key(seed + 20), key(seed + 40)))
        .collect();
    let devices: Vec<_> = keys
        .iter()
        .map(|(seed, endpoint, signing_key)| Device {
            incarnation: [*seed; 32],
            endpoint,
            signing_key,
        })
        .collect();
    Account::certify(NET, &key(root), &devices).unwrap()
}

fn account(seed: u8) -> Account {
    devices(seed, &[seed])
}

fn genesis() -> (Pin, Roster) {
    let (pin, directory) = Directory::genesis(NET, SAFE, &key(1), account(1)).unwrap();
    (pin, directory.verify(&pin, pin.genesis).unwrap())
}

fn live(roster: &Roster, seed: u8) -> PostGrant {
    roster.active(&endpoint(seed)).unwrap()
}

impl Roster {
    // The causal governance oracle checks which *positions* have a
    // covering decision, independent of which branches are available.
    // Only a Channel can check an actual event against its signed chain.
    fn covers(&self, grant: &PostGrant, sequence: u64, local: bool) -> bool {
        sequence > 0
            && self.allows(grant, local, || {
                self.witnessed_tips().any(|(decision, head)| {
                    head.device == grant.device
                        && sequence <= head.sequence
                        && self.witnessed_grant(&decision, grant)
                })
            })
    }

    fn permits(&self, grant: &PostGrant, sequence: u64) -> bool {
        self.covers(grant, sequence, false)
    }

    fn retains(&self, grant: &PostGrant, sequence: u64) -> bool {
        self.covers(grant, sequence, true)
    }

    fn change(&self, id: &Id) -> Option<&Change> {
        self.directory
            .changes
            .iter()
            .find(|change| change.id == *id)
    }

    fn together(
        &self,
        roots: [&SigningKey; 3],
        decision: Decision,
        heads: &[Head],
    ) -> Result<Self, Error> {
        let [a, b, c] = roots.map(|key| {
            self.members
                .values()
                .find(|m| m.root == public(key) && self.eligible(m))
                .map(|m| m.id)
                .ok_or(Error::Unauthorized)
        });
        let proposal = self.propose([a?, b?, c?], decision)?;
        let id = self.review(&proposal)?;
        let [a, b, c] = roots.map(|key| self.contribute(key, &proposal, id, heads.to_vec()));
        self.combine(&proposal, &[a?, b?, c?])
    }

    fn trust_together(&self, roots: [&SigningKey; 3], id: Id) -> Result<Self, Error> {
        self.together(roots, Decision::Trust(id), &[])
    }

    fn withdraw_trust_together(&self, roots: [&SigningKey; 3], id: Id) -> Result<Self, Error> {
        self.together(roots, Decision::WithdrawTrust(id), &[])
    }

    fn remove_together(
        &self,
        roots: [&SigningKey; 3],
        account: Id,
        heads: &[Head],
    ) -> Result<Self, Error> {
        self.together(roots, Decision::Remove(account), heads)
    }
}

// Sign arbitrary decisions independently of the proposal builder. This
// includes invalid decisions that an honest trustee would never approve.
fn quorum_proof(id: Id, roots: &[&SigningKey]) -> Vec<u8> {
    quorum_for("lalia/history/trustee-approval", id, roots)
}

fn quorum_for(domain: &str, id: Id, roots: &[&SigningKey]) -> Vec<u8> {
    use ed25519_dalek::Signer;
    let message = signed::encode(&Array(vec![Text(domain.into()), bytes(id)])).unwrap();
    let mut roots = roots.to_vec();
    roots.sort_unstable_by_key(|key| public(key));
    let votes = roots
        .iter()
        .map(|key| Bytes(key.sign(&message).to_bytes().to_vec()))
        .collect();
    signed::encode(&Array(vec![
        Text("lalia/history/trustee-quorum".into()),
        Array(votes),
    ]))
    .unwrap()
}

fn bytes(id: Id) -> Value {
    Bytes(id.to_vec())
}

fn numbered(n: u32) -> Id {
    let mut id = [0; 32];
    id[..4].copy_from_slice(&n.to_be_bytes());
    id
}

#[test]
fn large_sets_check_global_order_and_commit_every_page_and_the_domain() {
    let mut ids: Vec<_> = (0..=65536).map(numbered).collect();
    let flat = Array(ids[..256].iter().copied().map(bytes).collect());
    assert_eq!(
        records::set_root("cut", &ids[..256]).unwrap(),
        signed::hash("cut", &flat).unwrap()
    );
    let root = records::set_root("cut", &ids).unwrap();
    assert_ne!(root, records::set_root("parents", &ids).unwrap());
    assert_ne!(root, records::set_root("cut", &ids[..65536]).unwrap());
    ids[65536] = numbered(99999);
    assert_ne!(root, records::set_root("cut", &ids).unwrap());
    ids.swap(255, 256);
    assert_eq!(records::set_root("cut", &ids), Err(Error::InvalidProof));
    ids[255] = ids[256];
    assert_eq!(records::set_root("cut", &ids), Err(Error::InvalidProof));
    assert_eq!(
        records::set_root("cut", &vec![[0; 32]; MAX_SET_IDS + 1]),
        Err(Error::Record(signed::Error::Limit))
    );
}

#[test]
fn a_single_header_covers_a_long_stream_after_the_control_set_spans_pages() {
    let (pin, a) = genesis();
    let mut roster = a.invite(&key(41), account(2)).unwrap();
    let b = live(&roster, 2);
    // Distinct, causally linked controls. No fixture bypass of verification.
    for _ in 0..128 {
        roster = roster.trust(&key(1), b.account).unwrap();
        roster = roster.withdraw_trust(&key(1), b.account).unwrap();
    }
    assert_eq!(roster.controls().len(), 258);
    assert_eq!(roster.controls()[0], pin.genesis);
    assert!(roster.controls()[1..].is_sorted());
    // Each signed decision extends one tip, even after the observed set
    // itself spills onto a second page. Detached evidence grows linearly.
    assert!(
        roster
            .directory()
            .changes
            .iter()
            .all(|c| c.parents.len() == 1)
    );
    let removed = roster
        .remove(&key(1), b.account, &[head(&b, 2, 513)])
        .unwrap();
    let id = removed
        .controls()
        .iter()
        .find(|id| !roster.controls().contains(id))
        .unwrap();
    let proof = removed.control(id).unwrap();
    let reopened = roster.append(&proof).unwrap();
    assert_eq!(reopened.controls(), removed.controls());
    assert_eq!(reopened.tip(), removed.tip());
    assert_eq!(reopened.active(&endpoint(2)), None);
    assert!((1..=513).all(|n| reopened.permits(&b, n)));
    assert!(!reopened.permits(&b, 514));
}

fn resign(wire: &[u8], seed: u8, edit: impl FnOnce(&mut Vec<Value>)) -> Vec<u8> {
    let root = key(seed);
    let record = signed::verify(wire, &[public(&root)], FEATURES).unwrap();
    let mut fields = record.fields().unwrap().to_vec();
    edit(&mut fields);
    signed::sign(record.kind(), &fields, &[&root]).unwrap()
}

#[test]
fn pin_is_independent_and_every_component_is_checked() {
    let (pin, a) = genesis();
    for wrong in [
        Pin {
            network: [99; 32],
            ..pin
        },
        Pin {
            safe_conversation: [99; 32],
            ..pin
        },
        Pin {
            initial_key: public(&key(2)),
            ..pin
        },
        Pin {
            genesis: [99; 32],
            ..pin
        },
    ] {
        assert!(a.directory().verify(&wrong, pin.genesis).is_err());
    }
    assert!(Directory::genesis(NET, NET, &key(1), account(1)).is_err());
    assert!(Directory::genesis(NET, SAFE, &key(2), account(1)).is_err());
    let (_, other) = Directory::genesis(NET, SAFE, &key(2), account(2)).unwrap();
    assert!(other.verify(&pin, pin.genesis).is_err());
}

#[test]
fn each_member_can_invite_and_has_all_prior_author_evidence() {
    let (pin, a) = genesis();
    assert!(a.invite(&key(1), account(2)).is_err());
    assert!(a.invite(&key(21), account(2)).is_err());
    let ab = a.invite(&key(41), account(2)).unwrap();
    let abc = ab.invite(&key(42), account(3)).unwrap();
    let serialized = serde_json::to_vec(abc.directory()).unwrap();
    let directory: Directory = serde_json::from_slice(&serialized).unwrap();
    let reopened = directory.verify_extending(&pin, ab.controls()).unwrap();
    assert_eq!(reopened.network(), NET);
    assert_eq!(reopened.safe_conversation(), SAFE);
    assert_eq!(reopened.controls()[0], pin.genesis);
    assert_eq!(reopened.controls().len(), 3);
    assert_eq!(live(&a, 1).membership, pin.genesis);
    let all = reopened.grants();
    assert_eq!(all.len(), 3);
    for (n, first) in [(1, &a), (2, &ab), (3, &abc)] {
        let grant = live(&reopened, n);
        assert_eq!(grant, live(first, n));
        assert!(reopened.controls().contains(&grant.membership));
        assert_eq!(grant.signing_key, public(&key(n + 40)));
        assert_eq!(grant.account, account(n).verify(NET).unwrap());
        assert_eq!(reopened.endpoint(&grant.device), Some(endpoint(n)));
        assert!(all.contains(&grant));
        assert!(all.contains(&live(first, n)));
        assert!(reopened.permits(&live(first, n), 33));
    }
    assert!(reopened.active(&endpoint(4)).is_none());
    let prior = PostGrant {
        membership: pin.genesis,
        ..live(&abc, 3)
    };
    assert!(!all.contains(&prior));
    assert!(!reopened.permits(&prior, 33));
}

#[test]
fn removal_is_per_identity_and_does_not_cascade() {
    let (_, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    let abc = ab.invite(&key(42), account(3)).unwrap();
    let b = live(&abc, 2).account;
    let c = live(&abc, 3).account;
    assert_eq!(
        abc.remove(&key(2), c, &[]).unwrap_err(),
        Error::Unauthorized
    );
    assert!(abc.trust(&key(2), b).is_err());
    assert!(ab.trust(&key(1), c).is_err());
    let removed = abc.remove(&key(1), b, &[]).unwrap();
    assert!(removed.remove(&key(2), c, &[]).is_err());
    assert!(removed.trust(&key(1), b).is_err());
    assert!(removed.invite(&key(42), account(4)).is_err());
    assert!(removed.invite(&key(41), account(2)).is_err());
    let changed = devices(2, &[5]);
    assert!(removed.invite(&key(41), changed).is_err());
    // The invitation by B precedes removal. C retains its own membership.
    assert_eq!(live(&removed, 3).account, c);
    let fresh = removed.invite(&key(43), account(4)).unwrap();
    assert_ne!(live(&fresh, 4).account, b);
    assert!(!fresh.permits(&live(&ab, 2), 9));
    assert!(fresh.removal_notice(&endpoint(3)).is_none());
    assert!(fresh.removal_notice(&endpoint(9)).is_none());
    // B missed C's invitation, so the notice needs it, but B should
    // never learn D's identity through the proof-only route.
    let notice = fresh.removal_notice(&endpoint(2)).unwrap();
    let mut archived = ab;
    for id in notice {
        archived = archived.append(&fresh.control(&id).unwrap()).unwrap();
    }
    assert_eq!(archived.controls(), removed.controls());
    assert_eq!(
        archived.removal_notice(&endpoint(2)),
        removed.removal_notice(&endpoint(2))
    );
    assert!(archived.active(&endpoint(2)).is_none());
}

#[test]
fn exactly_three_trusted_accounts_can_grant_trust_or_remove_an_ordinary_member() {
    let (pin, mut roster) = genesis();
    for n in 2..=6 {
        roster = roster.invite(&key(41), account(n)).unwrap();
    }
    for n in 2..=4 {
        roster = roster.trust(&key(1), live(&roster, n).account).unwrap();
    }
    let ordinary = live(&roster, 6);
    assert!(roster.remove(&key(2), ordinary.account, &[]).is_err());
    for n in 1..=4 {
        assert!(
            roster
                .remove(&key(1), live(&roster, n).account, &[])
                .is_err()
        );
    }
    for keys in [[2, 2, 3], [2, 3, 5], [1, 2, 3], [42, 43, 44]] {
        assert!(
            roster
                .remove_together(keys.map(key).each_ref(), ordinary.account, &[])
                .is_err()
        );
    }
    let more = roster
        .trust_together([&key(3), &key(2), &key(4)], live(&roster, 5).account)
        .unwrap();
    let quorum = [key(5), key(4), key(2)];
    assert!(
        more.remove_together(quorum.each_ref(), live(&more, 3).account, &[])
            .is_err()
    );
    let removed = more
        .remove_together(
            quorum.each_ref(),
            ordinary.account,
            &[head(&ordinary, 6, 7)],
        )
        .unwrap();
    let checked = removed
        .directory()
        .verify_extending(&pin, roster.controls())
        .unwrap();
    assert_eq!(checked.active(&endpoint(6)), None);
    assert!(checked.permits(&ordinary, 7));
    assert!(!checked.permits(&ordinary, 8));
    // A grant can be withdrawn by the founder or three *other* trusted
    // people. The earlier quorum decision and ordinary membership survive.
    let fifth = live(&checked, 5);
    assert!(
        checked
            .withdraw_trust_together(quorum.each_ref(), fifth.account)
            .is_err()
    );
    let peers = [key(2), key(3), key(4)];
    let withdrawn = checked
        .withdraw_trust_together(peers.each_ref(), fifth.account)
        .unwrap();
    assert_eq!(live(&withdrawn, 5), fifth);
    assert!(withdrawn.permits(&ordinary, 7));
    let third = live(&withdrawn, 3);
    assert!(
        withdrawn
            .withdraw_trust_together(quorum.each_ref(), third.account)
            .is_err()
    );
    let retired = withdrawn.withdraw_trust(&key(1), third.account).unwrap();
    assert!(
        retired
            .remove_together(peers.each_ref(), fifth.account, &[])
            .is_err()
    );
    let excluded = retired.remove(&key(1), fifth.account, &[]).unwrap();
    assert!(excluded.active(&endpoint(5)).is_none());
    assert_eq!(live(&excluded, 3), third);
    let mut forged = removed.directory().clone();
    let removal = forged
        .changes
        .iter_mut()
        .find(|c| matches!(c.action, Action::Remove { .. }))
        .unwrap();
    let Array(mut proof) = signed::decode(&removal.wire).unwrap() else {
        panic!()
    };
    assert_eq!(proof[0], Text("lalia/history/device-quorum".into()));
    let Array(votes) = &mut proof[1] else {
        panic!()
    };
    votes.pop();
    removal.wire = signed::encode(&Array(proof)).unwrap();
    assert_eq!(
        forged.verify(&pin, pin.genesis).unwrap_err(),
        Error::InvalidProof
    );
}

#[test]
fn every_signer_must_supply_a_list_even_if_they_have_no_history() {
    let (pin, founder) = genesis();
    let mut member = founder.invite(&key(41), account(2)).unwrap();
    for n in 3..=5 {
        member = member.invite(&key(41), account(n)).unwrap();
        member = member.trust(&key(1), live(&member, n).account).unwrap();
    }
    let trustees = [key(3), key(4), key(5)];
    let target = live(&member, 2).account;
    for cut in [vec![], vec![head(&live(&member, 2), 2, 1)]] {
        let founder = key(1);
        let trio = trustees.each_ref();
        for (removed, signers) in [
            (
                member.remove(&founder, target, &cut).unwrap(),
                &[&founder][..],
            ),
            (
                member.remove_together(trio, target, &cut).unwrap(),
                &trio[..],
            ),
        ] {
            let keys: Vec<_> = signers.iter().map(|key| public(key)).collect();
            let mut directory = removed.directory().clone();
            let index = directory
                .changes
                .iter()
                .position(|c| matches!(c.action, Action::Remove { .. }))
                .unwrap();
            let change = &directory.changes[index];
            let statement = Statement::control(
                NET,
                &change.parents,
                &change.issuers,
                &member.members[&target],
                &change.action,
            )
            .unwrap();
            let wire = statement.sign(signers).unwrap();
            let record = signed::verify(&wire, &keys, FEATURES).unwrap();
            assert_eq!(change.id, record.id());
            let [.., Array(lists), required, Map(extensions)] = record.fields().unwrap() else {
                panic!()
            };
            assert_eq!(
                *required,
                Array(FEATURES.iter().map(|s| Text((*s).into())).collect())
            );
            assert!(extensions.is_empty());
            let mut expected = vec![];
            for h in &cut {
                expected.extend(h.device);
                expected.extend(h.sequence.to_be_bytes());
                expected.extend(h.event);
            }
            assert_eq!(*lists, vec![Bytes(expected); signers.len()]);
            directory.verify(&pin, pin.genesis).unwrap();
            let Action::Remove { heads, .. } = &mut directory.changes[index].action else {
                panic!()
            };
            heads.pop();
            assert_eq!(
                directory.verify(&pin, pin.genesis).unwrap_err(),
                Error::InvalidProof
            );
        }
    }
}

#[test]
fn independent_consent_is_bound_to_the_exact_quorum_outcome_cut_and_control_set() {
    let (pin, mut roster) = genesis();
    for n in 2..=6 {
        roster = roster.invite(&key(41), account(n)).unwrap();
        if n != 6 {
            roster = roster.trust(&key(1), live(&roster, n).account).unwrap();
        }
    }
    let [b, c, d, e, target] = [2, 3, 4, 5, 6].map(|n| live(&roster, n).account);
    let remove = Decision::Remove(target);
    let proposal = roster.propose([d, b, c], remove.clone()).unwrap();
    let approved = roster.review(&proposal).unwrap();
    assert!(roster.propose([b, b, d], remove.clone()).is_err());
    assert!(
        roster
            .propose([b, c, d], Decision::WithdrawTrust(b))
            .is_err()
    );
    for seed in [1, 42, 5] {
        assert!(
            roster
                .contribute(&key(seed), &proposal, approved, vec![])
                .is_err()
        );
    }

    // Only public proposals and contributions move between these signers.
    let request = serde_json::to_vec(&proposal).unwrap();
    let votes = [4, 2, 3].map(|seed| {
        let local: Proposal = serde_json::from_slice(&request).unwrap();
        let review = roster.review(&local).unwrap();
        assert_eq!(review, approved);
        let heads = match seed {
            2 => vec![],
            n => vec![head(&live(&roster, 6), 6, u64::from(n - 2))],
        };
        let vote = roster
            .contribute(&key(seed), &local, review, heads)
            .unwrap();
        let received: Contribution =
            serde_json::from_slice(&serde_json::to_vec(&vote).unwrap()).unwrap();
        assert_eq!(
            roster.check_contribution(&proposal, &received),
            Ok(live(&roster, seed).account)
        );
        received
    });
    let quorum = [key(2), key(3), key(4)];
    let combined = roster.combine(&proposal, &votes).unwrap();
    let control = *combined.relay_order().last().unwrap();
    assert_ne!(control, approved);
    let proof = combined.control(&control).unwrap();
    // Three genuine signatures on an ordinary control are not trustee approvals.
    let mut old = combined.change(&control).unwrap().clone();
    old.wire = Statement::control(
        NET,
        &old.parents,
        &old.issuers,
        &roster.members[&target],
        &old.action,
    )
    .unwrap()
    .sign(&quorum.each_ref())
    .unwrap();
    let historical = serde_json::to_vec(&Proof::Change(old)).unwrap();
    assert_eq!(roster.append(&historical).unwrap_err(), Error::InvalidProof);
    let reopened = roster.append(&proof).unwrap();
    assert_eq!(reopened.tip(), combined.tip());
    assert_eq!(reopened.active(&endpoint(6)), None);
    assert!(reopened.permits(&live(&roster, 6), 2));
    assert!(!reopened.permits(&live(&roster, 6), 3));

    for other in [
        roster.propose([b, c, d], Decision::Trust(target)).unwrap(),
        roster.propose([b, c, e], remove).unwrap(),
    ] {
        assert!(
            roster
                .contribute(&key(2), &other, approved, vec![])
                .is_err()
        );
        assert!(roster.combine(&other, &votes).is_err());
    }
    assert!(roster.combine(&proposal, &votes[..2]).is_err());
    let mut duplicate = votes.clone();
    duplicate[2] = votes[0].clone();
    assert!(roster.combine(&proposal, &duplicate).is_err());
    let mut broken = serde_json::to_value(&votes[0]).unwrap();
    broken["signature"] = serde_json::json!(vec![0; 64]);
    let invalid: Contribution = serde_json::from_value(broken).unwrap();
    assert!(roster.check_contribution(&proposal, &invalid).is_err());
    let withdrawn = roster.withdraw_trust(&key(1), c).unwrap();
    assert_eq!(withdrawn.review(&proposal), Err(Error::Stale));
    assert!(withdrawn.combine(&proposal, &votes).is_err());
    let mut stale = proposal;
    stale.tip = withdrawn.tip();
    assert_eq!(withdrawn.review(&stale), Err(Error::InvalidProof));
    stale.parents = withdrawn.controls().to_vec();
    stale.parents.sort_unstable();
    assert_eq!(withdrawn.review(&stale), Err(Error::Unauthorized));
    stale.genesis = numbered(7);
    assert_ne!(pin.genesis, stale.genesis);
    assert_eq!(withdrawn.review(&stale), Err(Error::WrongPin));
}

// One independent signed header, with a missing prefix when sequence > 1.
fn head(grant: &PostGrant, seed: u8, sequence: u64) -> Head {
    head_with_extensions(grant, seed, sequence, vec![])
}

fn head_with_extensions(
    grant: &PostGrant,
    seed: u8,
    sequence: u64,
    extensions: Vec<(String, Value)>,
) -> Head {
    let fields = [
        bytes(NET),
        bytes(SAFE),
        bytes(grant.membership),
        bytes(grant.account),
        bytes(grant.device),
        Unsigned(sequence),
        if sequence == 1 {
            Null
        } else {
            Array(vec![bytes([99; 32]), Unsigned(sequence - 1)])
        },
        Array(vec![]),
        Unsigned(sequence),
        Bytes(1i64.to_be_bytes().to_vec()),
        bytes([32; 32]),
        Array(vec![]),
        Map(extensions),
    ];
    let record = signed::sign("safeEvent", &fields, &[&key(seed + 40)]).unwrap();
    let event = signed::verify(&record, &[grant.signing_key], &[])
        .unwrap()
        .id();
    let frame = signed::encode(&Array(vec![
        Text("lalia/safe".into()),
        Bytes(record),
        Array(vec![]),
    ]))
    .unwrap();
    Head {
        device: grant.device,
        sequence,
        event,
        header: crate::safe::Wire::wrap(&frame).unwrap(),
    }
}

#[test]
fn signed_device_limits_exclude_later_posts_and_all_removed_endpoints() {
    let (pin, a) = genesis();
    let pair = devices(3, &[3, 4]);
    let abc = a
        .invite(&key(41), account(2))
        .unwrap()
        .invite(&key(42), pair)
        .unwrap();
    let old = live(&abc, 3);
    let second = live(&abc, 4);
    assert_eq!(old.account, second.account);
    let mut heads = [head(&old, 3, 7), head(&second, 4, 2)];
    heads.sort_by_key(|h| h.device);
    let removed = abc.remove(&key(1), old.account, &heads).unwrap();
    let checked = removed.directory().verify(&pin, removed.tip()).unwrap();
    for (grant, seed, limit) in [(&old, 3, 7), (&second, 4, 2)] {
        let endpoint = endpoint(seed);
        assert_eq!(checked.active(&endpoint), None);
        assert_eq!(checked.endpoint(&grant.device), Some(endpoint));
        assert!(checked.grants().contains(grant));
        assert!(checked.permits(grant, 1));
        assert!(checked.permits(grant, limit));
        assert!(!checked.permits(grant, limit + 1));
        for fake in [
            PostGrant {
                membership: checked.tip(),
                ..grant.clone()
            },
            PostGrant {
                account: live(&checked, 1).account,
                ..grant.clone()
            },
            PostGrant {
                device: [99; 32],
                ..grant.clone()
            },
            PostGrant {
                signing_key: public(&key(41)),
                ..grant.clone()
            },
        ] {
            assert!(!checked.permits(&fake, limit));
        }
    }
    assert!(checked.permits(&live(&a, 1), 55));
    let mut forged = removed.directory().clone();
    let cut = forged
        .changes
        .iter_mut()
        .find_map(|c| match &mut c.action {
            Action::Remove { heads, .. } => Some(heads),
            _ => None,
        })
        .unwrap();
    *cut = vec![vec![head(&old, 3, 8)]];
    assert!(forged.verify(&pin, pin.genesis).is_err());
}

#[test]
fn rollback_and_missing_ancestor_fail_closed_but_siblings_and_replays_commute() {
    let (pin, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    let abc = ab.invite(&key(42), account(3)).unwrap();
    let abd = ab.invite(&key(41), account(4)).unwrap();
    let after = abc.remove(&key(1), live(&abc, 2).account, &[]).unwrap();
    assert_eq!(
        abc.directory().verify(&pin, after.tip()).unwrap_err(),
        Error::Stale
    );
    assert_eq!(
        abd.directory()
            .verify_extending(&pin, abc.controls())
            .unwrap_err(),
        Error::Stale
    );
    let merged = abd.merge(abc.directory()).unwrap();
    let reverse = abc.merge(abd.directory()).unwrap();
    assert_eq!(merged.tip(), reverse.tip());
    assert_eq!(merged.controls(), reverse.controls());
    assert_eq!(merged.grants(), reverse.grants());
    assert_eq!(merged.grants().len(), 4);
    for (n, prior) in [(1, &a), (2, &ab), (3, &abc), (4, &abd)] {
        assert_eq!(live(&merged, n), live(prior, n));
    }
    let c = abc.control(&live(&abc, 3).membership).unwrap();
    assert_eq!(a.append(&c).unwrap_err(), Error::MissingParent);
    let b = ab.control(&live(&ab, 2).membership).unwrap();
    let replay = a.append_all([c.as_slice(), &b, &b]).unwrap();
    assert_eq!(replay.tip(), abc.tip());
    let mut bad = ab.directory().clone();
    *bad.changes[0].wire.last_mut().unwrap() ^= 1;
    assert!(merged.merge(&bad).is_err());
}

#[test]
fn concurrent_child_is_parked_but_an_independent_admission_survives() {
    let (_, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    let abc = ab.invite(&key(42), account(3)).unwrap();
    let removed = ab.remove(&key(1), live(&ab, 2).account, &[]).unwrap();
    let parked = removed.merge(abc.directory()).unwrap();
    let reversed = abc.merge(removed.directory()).unwrap();
    assert_eq!(parked.tip(), reversed.tip());
    for roster in [&parked, &reversed] {
        assert_eq!(roster.active(&endpoint(2)), None);
        assert_eq!(roster.active(&endpoint(3)), None);
        assert!(!roster.permits(&live(&abc, 3), 9));
        assert_eq!(live(roster, 1), live(&a, 1));
    }
    let reissued = parked.invite(&key(41), account(3)).unwrap();
    assert_ne!(live(&reissued, 3).membership, live(&abc, 3).membership);
    assert!(!reissued.permits(&live(&abc, 3), 9));
}

fn converge(left: &Roster, right: &Roster) -> Roster {
    let union = left.merge(right.directory()).unwrap();
    let reverse = right.merge(left.directory()).unwrap();
    properties::assert_same(&union, &reverse);
    union
}

#[test]
fn concurrent_founder_removals_keep_both_sets_of_posts_and_invitees() {
    let (_, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    let b = live(&ab, 2);
    let remove = |child| {
        ab.invite(&key(42), account(child))
            .unwrap()
            .remove(&key(1), b.account, &[head(&b, 2, child.into())])
            .unwrap()
    };
    let left = remove(3);
    let right = remove(4);
    let union = converge(&left, &right);
    assert_eq!(union.active(&endpoint(2)), None);
    assert!(union.permits(&b, 1));
    assert!(left.permits(&b, 3));
    assert!(!left.permits(&b, 4));
    assert!(right.permits(&b, 4));
    for child in [3, 4] {
        assert!(union.active(&endpoint(child)).is_some());
        assert!(union.permits(&b, child.into()));
    }
    assert!(!union.permits(&b, 5));
    let unseen = ab.invite(&key(42), account(5)).unwrap();
    assert_eq!(converge(&union, &unseen).active(&endpoint(5)), None);
    let notice = |r: &Roster| *r.removal_notice(&endpoint(2)).unwrap().last().unwrap();
    assert_eq!(notice(&union), notice(&left).min(notice(&right)));
}

#[test]
fn concurrent_removals_cannot_combine_an_event_with_another_cuts_admission() {
    let (_, a) = genesis();
    let left = a.invite(&key(41), account(2)).unwrap();
    let right = a
        .invite(&key(41), account(3))
        .unwrap()
        .invite(&key(43), account(2))
        .unwrap();
    let b = live(&left, 2);
    let alternate = live(&right, 2);
    assert!(
        left.remove(&key(1), b.account, &[head(&alternate, 2, 2)])
            .is_err()
    );
    let left = left.remove(&key(1), b.account, &[head(&b, 2, 2)]).unwrap();
    let right = right
        .remove(&key(1), b.account, &[head(&alternate, 2, 1)])
        .unwrap();
    let union = converge(&left, &right);
    assert!(union.permits(&b, 2));
    assert!(union.permits(&alternate, 1));
    assert!(!union.permits(&alternate, 2));
}

#[test]
fn a_signed_one_step_trustee_removal_is_permanently_ineffective() {
    let (pin, founder) = genesis();
    let invited = founder.invite(&key(41), account(2)).unwrap();
    let b = live(&invited, 2);
    let roster = invited.trust(&key(1), b.account).unwrap();
    assert!(roster.remove(&key(1), b.account, &[]).is_err());
    let (current, id) = receive_removal(&roster, b.account);
    assert!(current.has_control(&id));
    assert_eq!(live(&current, 2), b);
    assert!(current.removal_notice(&endpoint(2)).is_none());
    let withdrawn = current.withdraw_trust(&key(1), b.account).unwrap();
    let reopened = withdrawn
        .directory()
        .verify_extending(&pin, withdrawn.controls())
        .unwrap();
    assert_eq!(live(&reopened, 2), b);
    assert!(
        reopened
            .remove(&key(1), b.account, &[])
            .unwrap()
            .active(&endpoint(2))
            .is_none()
    );
}

fn receive_removal(roster: &Roster, account: Id) -> (Roster, Id) {
    let mut parents = roster.controls().to_vec();
    parents.sort_unstable();
    let issuers = vec![live(roster, 1).account];
    let action = Action::Remove {
        account,
        heads: vec![vec![]],
        names: vec![],
    };
    let statement =
        Statement::control(NET, &parents, &issuers, &roster.members[&account], &action).unwrap();
    let wire = statement.sign(&[&key(1)]).unwrap();
    let id = statement.verify(&wire, &[public(&key(1))]).unwrap();
    let mut directory = roster.directory().clone();
    directory.changes.push(Change {
        id,
        issuers,
        parents,
        action,
        wire,
    });
    let current = directory
        .verify_extending(&roster.pin(), roster.controls())
        .unwrap();
    (current, id)
}

#[test]
fn removal_survives_loss_of_the_original_admission_path() {
    let (_, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    let abc = ab.invite(&key(42), account(3)).unwrap();
    let remove_c = abc.remove(&key(1), live(&abc, 3).account, &[]).unwrap();
    let separate = ab
        .remove(&key(1), live(&ab, 2).account, &[])
        .unwrap()
        .invite(&key(41), account(3))
        .unwrap();
    let union = converge(&remove_c, &separate);
    assert!(union.active(&endpoint(3)).is_none());
    assert!(union.invite(&key(41), account(3)).is_err());
}

#[test]
fn a_quorum_can_remove_its_own_inviter() {
    let (pin, a) = genesis();
    let mut roster = a.invite(&key(41), account(2)).unwrap();
    for seed in 3..=5 {
        roster = roster.invite(&key(42), account(seed)).unwrap();
        roster = roster.trust(&key(1), live(&roster, seed).account).unwrap();
    }
    let removed = roster
        .remove_together([&key(3), &key(4), &key(5)], live(&roster, 2).account, &[])
        .unwrap();
    let reopened = removed
        .directory()
        .verify_extending(&pin, roster.controls())
        .unwrap();
    assert_eq!(reopened.active(&endpoint(2)), None);
    for seed in 3..=5 {
        assert_eq!(live(&reopened, seed), live(&roster, seed));
    }
}

#[test]
fn conflicting_devices_lose_routes_posts_and_invitations_but_keep_their_children() {
    let (_, a) = genesis();
    let left = a
        .invite(&key(41), devices(2, &[2, 4]))
        .unwrap()
        .invite(&key(42), account(5))
        .unwrap();
    for (route, signing) in [(22, 43), (23, 42), (42, 43), (23, 22), (22, 42)] {
        let rival = Account::certify(
            NET,
            &key(3),
            &[
                Device {
                    incarnation: [3; 32],
                    endpoint: &key(route),
                    signing_key: &key(signing),
                },
                Device {
                    incarnation: [6; 32],
                    endpoint: &key(26),
                    signing_key: &key(46),
                },
            ],
        )
        .unwrap();
        let right = a
            .invite(&key(41), rival)
            .unwrap()
            .invite(&key(signing), account(7))
            .unwrap();
        let union = converge(&left, &right);
        for (branch, endpoint, signer) in [
            (&left, endpoint(2), 42),
            (&right, public(&key(route)), signing),
        ] {
            let grant = branch.active(&endpoint).unwrap();
            assert_eq!(union.active(&endpoint), None);
            assert!(!union.permits(&grant, 1));
            assert!(union.retains(&grant, 1));
            assert!(!union.grants().contains(&grant));
            assert_eq!(
                union.invite(&key(signer), account(8)).unwrap_err(),
                Error::Unauthorized
            );
            let removed = union.remove(&key(1), grant.account, &[]).unwrap();
            assert_eq!(removed.removal_notice(&endpoint), None);
        }
        for (branch, seed) in [(&left, 4), (&left, 5), (&right, 6), (&right, 7)] {
            let grant = live(branch, seed);
            assert_eq!(live(&union, seed), grant);
            assert!(union.permits(&grant, 1));
        }
        let extended = union
            .invite(&key(44), account(8))
            .unwrap()
            .invite(&key(46), account(9))
            .unwrap();
        let reopened = extended
            .directory()
            .verify_extending(&a.pin(), union.controls())
            .unwrap();
        properties::assert_same(&extended, &reopened);
    }
}

#[test]
fn key_reuse_keeps_local_history_but_only_a_witness_can_admit_it_elsewhere() {
    use crate::{Envelope, SAFE_CHAT, history::channel::Channel};
    let (_, founder) = genesis();
    let left = founder.invite(&key(41), devices(2, &[2])).unwrap();
    let grant = live(&left, 2);
    let mut log = Channel::from_roster(&left).unwrap();
    let compose = |channel: &Channel, text: &str| {
        channel
            .compose(
                &grant,
                &key(42),
                &Envelope {
                    id: text.into(),
                    text: text.into(),
                    ts: Some(1),
                    chat: SAFE_CHAT.into(),
                    reply: None,
                    extensions: Default::default(),
                },
            )
            .unwrap()
    };
    let first = compose(&log, "first");
    let accepted = log.stage_roster(&left, &first, 1, false).unwrap().unwrap();
    accepted.install();
    let second = compose(&log, "second");
    // One identical device certificate in competing revisions of a root.
    let right = founder.invite(&key(41), devices(2, &[2, 3])).unwrap();
    let rival = live(&right, 3);
    let both = converge(&left, &right);
    assert!(both.same_account(&grant.account, &rival.account));
    assert!(log.update_roster(&both).unwrap().is_empty());
    assert_eq!(log.rows().unwrap().len(), 1);
    let mut replay = Channel::from_roster(&both).unwrap();
    replay
        .stage_roster(&both, &first, 1, true)
        .unwrap()
        .unwrap()
        .install();
    assert_eq!(replay.rows().unwrap().len(), 1);
    for wire in [&first, &second] {
        assert!(replay.stage_roster(&both, wire, 2, false).is_err());
    }
    let heads = both.heads(rival.account, &log).unwrap();
    let removed = both.remove(&key(1), rival.account, &heads).unwrap();
    let mut joining = Channel::from_roster(&removed).unwrap();
    joining
        .stage_roster(&removed, &first, 3, false)
        .unwrap()
        .unwrap()
        .install();
    assert!(joining.stage_roster(&removed, &second, 3, false).is_err());
    assert_eq!(joining.rows().unwrap().len(), 1);
}

// Supply genuine controls independently of the local invitation checks.
fn receive_invitation(
    base: &Roster,
    issuer: &PostGrant,
    signer: u8,
    proof: Account,
) -> Result<Roster, Error> {
    let target = proof.member(NET).unwrap();
    let action = Action::Invite {
        device: issuer.device,
        proof,
    };
    let parents = vec![issuer.membership];
    let issuers = vec![issuer.account];
    let statement = Statement::control(NET, &parents, &issuers, &target, &action).unwrap();
    let wire = statement.sign(&[&key(signer)]).unwrap();
    let id = statement.verify(&wire, &[issuer.signing_key]).unwrap();
    let mut directory = base.directory().clone();
    directory.changes.push(Change {
        id,
        issuers,
        parents,
        action,
        wire,
    });
    directory.verify_extending(&base.pin(), base.controls())
}

#[test]
fn a_member_cannot_invite_another_revision_of_its_own_or_the_pinned_root() {
    let (_, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let issuer = live(&base, 2);
    for root in [1, 2] {
        let other = devices(root, &[3]);
        assert!(base.invite(&key(42), other.clone()).is_err());
        assert_eq!(
            receive_invitation(&base, &issuer, 42, other).unwrap_err(),
            Error::Unauthorized
        );
    }
}

#[test]
fn an_invitation_citing_competing_revisions_cannot_use_their_root() {
    let (_, founder) = genesis();
    let path = founder
        .invite(&key(41), account(2))
        .unwrap()
        .invite(&key(42), account(3))
        .unwrap();
    let rival = devices(2, &[4]);
    let independent = founder.invite(&key(41), rival.clone()).unwrap();
    let chained = receive_invitation(&path, &live(&path, 3), 43, rival).unwrap();
    let mut disputed = live(&independent, 4);
    disputed.membership = *chained.relay_order().last().unwrap();
    let attempted = receive_invitation(&chained, &disputed, 44, account(5)).unwrap();
    assert_eq!(attempted.active(&endpoint(5)), None);
    let prior = independent.invite(&key(44), account(5)).unwrap();
    let union = converge(&attempted, &prior);
    assert_eq!(live(&union, 5), live(&prior, 5));
    assert_eq!(live(&union, 3), live(&path, 3));
    assert!(union.invite(&key(44), account(6)).is_err());
}

#[test]
fn an_invitation_cannot_use_a_key_already_disputed_on_its_own_path() {
    let (_, founder) = genesis();
    let first = founder.invite(&key(41), account(2)).unwrap();
    let rival = devices(3, &[2, 4]);
    let concurrent = founder.invite(&key(41), rival.clone()).unwrap();
    let chained = receive_invitation(&first, &live(&first, 2), 42, rival).unwrap();
    let mut disputed = live(&concurrent, 2);
    disputed.membership = live(&chained, 4).membership;
    let attempted = receive_invitation(&chained, &disputed, 42, account(5)).unwrap();
    assert_eq!(attempted.active(&endpoint(5)), None);
    let independent = concurrent.invite(&key(42), account(5)).unwrap();
    let union = converge(&attempted, &independent);
    assert_eq!(live(&union, 5), live(&independent, 5));
    assert_eq!(union.active(&endpoint(2)), None);
    let clean = attempted.invite(&key(44), account(6)).unwrap();
    properties::assert_same(
        &clean,
        &clean.directory().verify(&clean.pin(), clean.tip()).unwrap(),
    );
}

#[test]
fn founder_pin_survives_reuse_of_a_genesis_key() {
    let (pin, founder) = genesis();
    let base = founder.invite(&key(41), account(2)).unwrap();
    let issuer = live(&base, 2);
    for reused in [1, 21, 41] {
        // The local builder refuses this invitation. Verify independently
        // signed evidence from another replica against the same pin.
        let proof = Account::certify(
            NET,
            &key(3),
            &[Device {
                incarnation: [3; 32],
                endpoint: &key(23),
                signing_key: &key(reused),
            }],
        )
        .unwrap();
        assert_eq!(
            base.invite(&key(42), proof.clone()).unwrap_err(),
            Error::IdentityConflict
        );
        let checked = receive_invitation(&base, &issuer, 42, proof).unwrap();
        assert_eq!(live(&checked, 2), issuer);
        assert_eq!(checked.active(&endpoint(3)), None);
        assert_eq!(checked.active(&endpoint(1)).is_some(), reused == 1);
        assert_eq!(checked.invite(&key(41), account(4)).is_ok(), reused == 1);
        assert!(checked.invite(&key(reused), account(4)).is_err());
        let trusted = checked.trust(&key(1), issuer.account).unwrap();
        let removed = trusted
            .withdraw_trust(&key(1), issuer.account)
            .unwrap()
            .remove(&key(1), issuer.account, &[])
            .unwrap();
        assert!(
            removed
                .remove(&key(1), live(&founder, 1).account, &[])
                .is_err()
        );
        properties::assert_same(
            &removed,
            &removed.directory().verify(&pin, removed.tip()).unwrap(),
        );
    }
}

#[test]
fn withdrawal_and_removal_cancel_concurrent_signatures_but_not_witnessed_votes() {
    let (pin, mut base) = genesis();
    for seed in 2..=6 {
        base = base.invite(&key(41), account(seed)).unwrap();
        if seed <= 4 {
            base = base.trust(&key(1), live(&base, seed).account).unwrap();
        }
    }
    let [b, c, d, e, f] = [2, 3, 4, 5, 6].map(|n| live(&base, n).account);
    let keys = [key(2), key(3), key(4)];
    let grant = base.trust_together(keys.each_ref(), e).unwrap();
    let decision = grant
        .remove_together([&key(3), &key(4), &key(5)], f, &[])
        .unwrap();
    let revoked = base.withdraw_trust(&key(1), b).unwrap();
    let merged = converge(&decision, &revoked);
    assert_eq!(live(&merged, 6), live(&base, 6));
    assert!(
        merged
            .remove_together([&key(3), &key(4), &key(5)], f, &[])
            .is_err()
    );
    assert!(merged.trust(&key(1), e).is_ok());
    assert!(merged.trust(&key(1), b).is_ok());
    let remove_e = base.remove(&key(1), e, &[]).unwrap();
    let removed = converge(&decision, &remove_e);
    assert_eq!(removed.active(&endpoint(5)), None);
    assert_eq!(live(&removed, 6), live(&base, 6));

    let witnessed = decision.withdraw_trust(&key(1), b).unwrap();
    let checked = witnessed
        .directory()
        .verify_extending(&pin, decision.controls())
        .unwrap();
    assert_eq!(checked.active(&endpoint(6)), None);
    assert!(checked.withdraw_trust(&key(1), e).is_ok());
    let separate = base
        .trust(&key(1), e)
        .unwrap()
        .withdraw_trust(&key(1), e)
        .unwrap();
    let no_trust = converge(&separate, &grant);
    assert!(
        no_trust
            .remove_together([&key(3), &key(4), &key(5)], f, &[])
            .is_err()
    );
    let against_b = grant
        .withdraw_trust_together([&key(3), &key(4), &key(5)], b)
        .unwrap();
    let against_e = grant.withdraw_trust_together(keys.each_ref(), e).unwrap();
    let disputed = converge(&against_b, &against_e);
    assert!(disputed.remove_together(keys.each_ref(), f, &[]).is_err());
    assert!(
        disputed
            .remove_together([&key(3), &key(4), &key(5)], f, &[])
            .is_err()
    );
    assert_eq!(live(&disputed, 2), live(&base, 2));
    assert_eq!(live(&disputed, 5), live(&base, 5));

    // A genuine triple signature explicitly citing its own withdrawal
    // never had authority in the cited state. This is not a race.
    assert_eq!(
        receive_trust(&revoked, [b, c, d], &keys, e).unwrap_err(),
        Error::Unauthorized
    );
}

fn receive_trust(
    base: &Roster,
    issuers: [Id; 3],
    keys: &[SigningKey; 3],
    target: Id,
) -> Result<Roster, Error> {
    let mut parents = base.controls().to_vec();
    parents.sort_unstable();
    receive_trust_at(base, issuers, keys, target, parents)
}

fn receive_trust_at(
    base: &Roster,
    mut issuers: [Id; 3],
    keys: &[SigningKey; 3],
    target: Id,
    parents: Vec<Id>,
) -> Result<Roster, Error> {
    issuers.sort_unstable();
    let action = Action::Trust(target);
    let statement =
        Statement::control(NET, &parents, &issuers, &base.members[&target], &action).unwrap();
    let wire = statement.sign(&keys.each_ref()).unwrap();
    let id = statement
        .verify(&wire, &keys.each_ref().map(public))
        .unwrap();
    let wire = quorum_proof(id, &keys.each_ref());
    let mut forged = base.directory().clone();
    forged.changes.push(Change {
        id,
        issuers: issuers.to_vec(),
        parents,
        action,
        wire,
    });
    forged.verify_extending(&base.pin(), base.controls())
}

#[test]
fn names_are_signed_per_revision_and_never_identify_an_account() {
    let (_, founder) = genesis();
    let named = |seed: u8, name: &str| {
        Account::certify_named(
            NET,
            &key(seed),
            &[Device {
                incarnation: [seed; 32],
                endpoint: &key(seed + 20),
                signing_key: &key(seed + 40),
            }],
            Some(name),
        )
    };
    for invalid in [
        "",
        " \t",
        "a\nb",
        "\u{202e}abc",
        "\u{2066}",
        &"a".repeat(129),
    ] {
        assert!(named(2, invalid).is_err());
    }
    let both = founder
        .invite(&key(41), named(2, "Jun").unwrap())
        .unwrap()
        .invite(&key(41), named(3, "Jun").unwrap())
        .unwrap();
    let restored = both.directory().verify(&both.pin(), both.tip()).unwrap();
    let a = live(&restored, 2).account;
    let b = live(&restored, 3).account;
    assert_eq!(restored.display_name(&a), Some("Jun"));
    assert_eq!(restored.display_name(&b), Some("Jun"));
    assert_ne!(restored.stable_account(&a), restored.stable_account(&b));
    let renamed = founder.invite(&key(41), named(2, "June").unwrap()).unwrap();
    let c = live(&renamed, 2).account;
    assert_ne!(a, c);
    assert_eq!(restored.stable_account(&a), renamed.stable_account(&c));
    assert_eq!(renamed.display_name(&c), Some("June"));
}

#[test]
fn general_posts_cannot_cross_into_safe_mode_or_expire_with_it() {
    use crate::{
        Envelope, GENERAL_CHAT, SAFE_CHAT,
        history::channel::{Channel, General},
        safe::Wire,
    };
    let (_, founder) = genesis();
    let roster = founder.invite(&key(41), account(2)).unwrap();
    let author = live(&roster, 2);
    let mut general = General::open(&roster).unwrap();
    let mut safe = Channel::from_roster(&roster).unwrap();
    let mut message = Envelope {
        chat: GENERAL_CHAT.into(),
        id: "one".into(),
        text: "ordinary".into(),
        reply: None,
        ts: Some(0),
        extensions: Default::default(),
    };
    let packet = general
        .compose(&roster, &author, &key(42), &message)
        .unwrap();
    assert!(safe.compose(&author, &key(42), &message).is_err());
    assert!(
        safe.stage(Wire::wrap(&packet).unwrap(), 0, |_, _, _| true)
            .is_err()
    );
    let staged = general.stage(&roster, &packet, 0).unwrap();
    let id = staged.id();
    staged.install();
    message.ts = Some(100 * 24 * 60 * 60 * 1000);
    assert_eq!(
        general
            .compose(&roster, &author, &key(42), &message)
            .unwrap(),
        packet
    );
    assert!(general.offers(&roster, &id));
    message.chat = SAFE_CHAT.into();
    let other = safe.compose(&author, &key(42), &message).unwrap();
    assert!(
        general
            .compose(&roster, &author, &key(42), &message)
            .is_err()
    );
    assert!(general.stage(&roster, &other.bytes().unwrap(), 1).is_err());
    let mut modified = packet.clone();
    *modified.last_mut().unwrap() ^= 1;
    assert!(general.stage(&roster, &modified, 2).is_err());
    let removed = roster.remove(&key(1), author.account, &[]).unwrap();
    general.recheck(&removed).unwrap();
    assert!(!general.offers(&removed, &id));
    assert!(general.stage(&removed, &packet, 3).is_err());
    let mut restarted = General::open(&removed).unwrap();
    restarted.restore(&packet, 0).unwrap().install();
    assert!(!restarted.offers(&removed, &id));
    // A former reader keeps a local archive. Active peers project the
    // cut after all records (in arbitrary journal order) are restored.
    assert_eq!(restarted.rows().unwrap().len(), 1);
    restarted.recheck(&removed).unwrap();
    assert!(restarted.rows().unwrap().is_empty());
    assert!(general.rows().unwrap().is_empty());
    assert_eq!(general.history().held_positions().count(), 0);
}

#[test]
fn ordinary_and_safe_runs_at_the_same_position_are_independent() {
    use crate::{
        Envelope, GENERAL_CHAT, SAFE_CHAT,
        history::channel::{Channel, General},
    };
    let (_, founder) = genesis();
    let roster = founder.invite(&key(41), account(2)).unwrap();
    let author = live(&roster, 2);
    let mut general = General::open(&roster).unwrap();
    let mut safe = Channel::from_roster(&roster).unwrap();
    let mut message = Envelope {
        chat: GENERAL_CHAT.into(),
        id: "one".into(),
        text: "first message".into(),
        ts: Some(1),
        reply: None,
        extensions: Default::default(),
    };
    let compose = |channel: &General, msg: &Envelope| {
        channel.compose(&roster, &author, &key(42), msg).unwrap()
    };
    let first = compose(&general, &message);
    message.text = "unseen sibling".into();
    let sibling = compose(&general, &message);
    let post = general.stage(&roster, &first, 1).unwrap();
    let first_id = post.id();
    post.install();
    message.id = "two".into();
    message.text = "second message".into();
    let second = compose(&general, &message);
    general.stage(&roster, &second, 2).unwrap().install();
    message.id = "three".into();
    message.text = "third message".into();
    let third = compose(&general, &message);
    general.stage(&roster, &third, 3).unwrap().install();
    message.id = "four".into();
    let fourth = compose(&general, &message);
    general.stage(&roster, &fourth, 4).unwrap().install();
    message.id = "five".into();
    let fifth = compose(&general, &message);
    general.stage(&roster, &fifth, 5).unwrap().install();
    message.chat = SAFE_CHAT.into();
    let safe_post = safe.compose(&author, &key(42), &message).unwrap();
    safe.stage_roster(&roster, &safe_post, 2, false)
        .unwrap()
        .unwrap()
        .install();
    let safe_heads = roster.heads(author.account, &safe).unwrap();
    let mut heads = roster.heads(author.account, general.history()).unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].sequence, 5);
    assert!(
        general
            .stage(&roster, &heads[0].header.bytes().unwrap(), 2)
            .is_err()
    );
    let remove = |heads: &[Head]| roster.remove(&key(1), author.account, heads).unwrap();
    let ordinary_only = remove(&heads);
    assert!(
        Channel::from_roster(&ordinary_only)
            .unwrap()
            .stage_roster(&ordinary_only, &safe_post, 3, false)
            .is_err()
    );
    assert!(!general.offers(&remove(&safe_heads), &first_id));
    heads.extend(safe_heads);
    heads.sort_unstable_by_key(Head::position);
    let removed = remove(&heads);
    let cut = removed
        .directory()
        .verify_extending(&roster.pin(), roster.controls())
        .unwrap();
    let mut peer = General::open(&cut).unwrap();
    assert!(peer.stage(&cut, &sibling, 3).is_err());
    for packet in [&fifth, &fourth, &third, &second, &first] {
        peer.stage(&cut, packet, 3).unwrap().install();
    }
    assert!(peer.offers(&cut, &first_id));
    assert_eq!(peer.rows().unwrap().len(), 5);
    // A replayed sibling and a prefix below a gap are both withheld.
    // Filling just that gap restores the exact prefix without a restart.
    let mut recovered = General::open(&cut).unwrap();
    for packet in [&sibling, &first, &third, &second] {
        recovered.restore(packet, 0).unwrap().install();
    }
    recovered.recheck(&cut).unwrap();
    assert!(recovered.rows().unwrap().is_empty());
    recovered.stage(&cut, &fourth, 4).unwrap().install();
    assert!(recovered.offers(&cut, &first_id));
    assert_eq!(recovered.history().held_positions().count(), 4);
    let rows = recovered.rows().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].message.as_ref().unwrap().1.text, "first message");
    assert!(!rows[0].disputed);
    assert!(safe.update_roster(&cut).unwrap().is_empty());
}

#[test]
fn only_a_signed_invitation_grant_enables_the_default_channel() {
    let (pin, founder) = genesis();
    let general = founder.general_conversation().unwrap();
    assert_ne!(general, pin.safe_conversation);
    assert_eq!(founder.default_channel(), DefaultChannel::General(general));
    let joined = founder.invite(&key(41), account(2)).unwrap();
    assert_eq!(joined.general_conversation(), Some(general));
    let grant = live(&joined, 2);
    assert!(joined.permits_general(&grant));
    let removed = joined.remove(&key(1), grant.account, &[]).unwrap();
    assert!(!removed.permits_general(&grant));
}

fn edit_genesis(edit: impl FnOnce(&mut Vec<(String, Value)>)) -> Roster {
    let (mut pin, founder) = genesis();
    let mut directory = founder.directory().clone();
    directory.genesis = resign(&directory.genesis, 1, |fields| {
        let Map(extensions) = fields.last_mut().unwrap() else {
            unreachable!()
        };
        edit(extensions);
    });
    assert_eq!(
        directory.verify(&pin, pin.genesis).unwrap_err(),
        Error::WrongPin
    );
    pin.genesis = signed::verify(&directory.genesis, &[pin.initial_key], FEATURES)
        .unwrap()
        .id();
    directory.verify(&pin, pin.genesis).unwrap()
}

fn without_grants(names: &[&str]) -> Roster {
    edit_genesis(|extensions| extensions.retain(|(name, _)| !names.contains(&name.as_str())))
}

fn text_only_general() -> Roster {
    without_grants(&[
        "generalFiles",
        "generalNotes",
        "generalCalendar",
        "generalReactions",
        "generalReplies",
        "generalWatch",
        "generalFolders",
        "generalChannels",
    ])
}

fn legacy_upgrade(old: &Roster, action: fn(Id) -> Action) -> Roster {
    let signer = old.founder(&key(1)).unwrap();
    old.extend(
        &[&key(1)],
        vec![signer.id],
        vec![old.pin().genesis],
        signer,
        action(old.general_conversation().unwrap()),
    )
    .unwrap()
}

fn policy(channel: &str, rights: &[&str]) -> Value {
    Array(vec![
        Text(channel.into()),
        Array(rights.iter().map(|s| Text((*s).into())).collect()),
    ])
}

fn check_genesis_grant(current: &Roster, name: &str, rights: &[&str]) {
    let record = signed::verify(
        &current.directory().genesis,
        &[current.pin().initial_key],
        FEATURES,
    )
    .unwrap();
    let Some([.., Map(extensions)]) = record.fields() else {
        panic!()
    };
    assert!(extensions.contains(&(name.into(), policy("#general", rights))));
}

#[test]
fn general_notes_require_the_exact_signed_edit_grant() {
    let (_, current) = genesis();
    assert!(current.general_files());
    assert!(current.general_notes());
    check_genesis_grant(&current, "generalNotes", &["edit"]);
    for value in [
        Null,
        policy("#other", &["edit"]),
        policy("#general", &[]),
        policy("#general", &["post"]),
        policy("#general", &["edit", "invite"]),
    ] {
        let roster = edit_genesis(|extensions| {
            extensions.retain(|(name, _)| name != "generalNotes");
            extensions.push(("generalNotes".into(), value));
        });
        assert!(roster.general_files());
        assert!(!roster.general_notes());
    }
}

#[test]
fn general_notes_upgrade_preserves_legacy_networks_and_independent_file_grants() {
    use data_encoding::HEXLOWER;

    // IDs from before shared notes, including the original file upgrade.
    let files = without_grants(&[
        "generalNotes",
        "generalCalendar",
        "generalReactions",
        "generalReplies",
        "generalWatch",
        "generalFolders",
        "generalChannels",
    ]);
    assert_eq!(
        HEXLOWER.encode(&files.pin().genesis),
        "5d689688bbfe7f120e044a2ef458e65a4cdaddf5ab86d04cd5ead911e32fc752"
    );
    assert!(files.general_files());
    assert!(!files.general_notes());
    let upgraded =
        check_additive_upgrade(&files, Roster::enable_general_notes, Roster::general_notes);
    assert!(upgraded.general_files());

    let text = text_only_general();
    assert!(!text.general_notes());
    let notes = text.enable_general_notes(&key(1)).unwrap();
    assert!(notes.general_notes() && !notes.general_files());
    let files = legacy_upgrade(&text, |conversation| Action::EnableGeneralFiles {
        conversation,
    });
    assert_eq!(
        HEXLOWER.encode(&files.controls()[1]),
        "5d99353418bb5a5a0753eb97633be38d66f8ace78dc0de2eae935a4987e6644b"
    );
    assert!(files.general_files() && !files.general_notes());
    let both = notes.merge(files.directory()).unwrap();
    assert!(both.general_files() && both.general_notes());
    assert!(!both.general_calendar());
    assert_eq!(
        both.tip(),
        files.enable_general_notes(&key(1)).unwrap().tip()
    );
}

const CALENDAR: &[&str] = &["create", "edit", "cancel", "rsvp"];

#[test]
fn general_calendar_requires_the_exact_signed_event_and_rsvp_grant() {
    let (_, current) = genesis();
    assert!(current.general_calendar());
    check_genesis_grant(&current, "generalCalendar", CALENDAR);
    for value in [
        Null,
        policy("#other", CALENDAR),
        policy("#general", &["edit"]),
        policy("#general", &["create", "edit", "cancel"]),
        policy("#general", &["create", "edit", "rsvp", "cancel"]),
        policy("#general", &["create", "edit", "cancel", "rsvp", "invite"]),
    ] {
        let roster = edit_genesis(|extensions| {
            extensions.retain(|(name, _)| name != "generalCalendar");
            extensions.push(("generalCalendar".into(), value));
        });
        assert!(roster.general_files() && roster.general_notes());
        assert!(!roster.general_calendar());
    }
}

#[test]
fn general_calendar_upgrade_preserves_legacy_networks_and_independent_grants() {
    use data_encoding::HEXLOWER;

    // Genesis and notes control IDs from before calendars.
    let old = without_grants(&[
        "generalCalendar",
        "generalReactions",
        "generalReplies",
        "generalWatch",
        "generalFolders",
        "generalChannels",
    ]);
    assert_eq!(
        HEXLOWER.encode(&old.pin().genesis),
        "5936bc11e56fa96c7565075ce61fe2937eb5c142fa97a18edfcc70b6f7298e9a"
    );
    assert!(!old.general_calendar());
    let upgraded = check_additive_upgrade(
        &old,
        Roster::enable_general_calendar,
        Roster::general_calendar,
    );
    assert!(upgraded.general_files() && upgraded.general_notes());

    let text = text_only_general();
    let notes = legacy_upgrade(&text, |conversation| Action::EnableGeneralNotes {
        conversation,
    });
    assert_eq!(
        HEXLOWER.encode(&notes.controls()[1]),
        "ee5c58dacd20dfdaf87fe506396c9c501e089fe66aea9c2dccc99b16601ddaaa"
    );
    let calendar = text.enable_general_calendar(&key(1)).unwrap();
    assert!(calendar.general_calendar() && !calendar.general_notes() && !calendar.general_files());
    let both = notes.merge(calendar.directory()).unwrap();
    assert!(both.general_calendar() && both.general_notes() && !both.general_files());
    assert_eq!(
        both.tip(),
        notes.enable_general_calendar(&key(1)).unwrap().tip()
    );
}

#[test]
fn general_reactions_upgrade_preserves_legacy_networks_and_independent_grants() {
    use data_encoding::HEXLOWER;

    let old = without_grants(&[
        "generalReactions",
        "generalReplies",
        "generalWatch",
        "generalFolders",
        "generalChannels",
    ]);
    assert_eq!(
        HEXLOWER.encode(&old.pin().genesis),
        "395aeb9ba1f780c9323144a7692c072f9d875388b4c29c0c9c9ec53523604103"
    );
    assert!(!old.general_reactions());
    let upgraded = check_additive_upgrade(
        &old,
        Roster::enable_general_reactions,
        Roster::general_reactions,
    );
    assert!(upgraded.general_files() && upgraded.general_notes() && upgraded.general_calendar());

    let text = text_only_general();
    let reactions = text.enable_general_reactions(&key(1)).unwrap();
    assert!(reactions.general_reactions());
    assert!(
        !reactions.general_files() && !reactions.general_notes() && !reactions.general_calendar()
    );
    let calendar = text.enable_general_calendar(&key(1)).unwrap();
    assert!(!calendar.general_reactions());
    let both = calendar.merge(reactions.directory()).unwrap();
    assert!(both.general_reactions() && both.general_calendar());
    assert_eq!(
        both.tip(),
        calendar.enable_general_reactions(&key(1)).unwrap().tip()
    );
}

#[test]
fn general_replies_upgrade_preserves_legacy_networks_and_independent_grants() {
    use data_encoding::HEXLOWER;

    let old = without_grants(&[
        "generalReplies",
        "generalWatch",
        "generalFolders",
        "generalChannels",
    ]);
    assert_eq!(
        HEXLOWER.encode(&old.pin().genesis),
        "8de37f852d5ff3e870f67a5aae15d30bb2ea61fe67647864ec4c06a1dc8964c9"
    );
    assert!(old.general_reactions() && !old.general_replies());
    let upgraded = check_additive_upgrade(
        &old,
        Roster::enable_general_replies,
        Roster::general_replies,
    );
    assert!(upgraded.general_files() && upgraded.general_notes() && upgraded.general_calendar());
    assert!(upgraded.general_reactions());

    let text = text_only_general();
    let replies = text.enable_general_replies(&key(1)).unwrap();
    assert!(replies.general_replies() && !replies.general_reactions());
    assert!(!replies.general_files() && !replies.general_notes() && !replies.general_calendar());
    let reactions = text.enable_general_reactions(&key(1)).unwrap();
    assert!(!reactions.general_replies());
    let both = reactions.merge(replies.directory()).unwrap();
    assert!(both.general_replies() && both.general_reactions());
    assert_eq!(
        both.tip(),
        reactions.enable_general_replies(&key(1)).unwrap().tip()
    );
}

const WATCH: &[&str] = &["host", "join", "control"];

#[test]
fn general_watch_upgrade_preserves_legacy_networks_and_independent_grants() {
    use data_encoding::HEXLOWER;

    let old = without_grants(&["generalWatch", "generalFolders", "generalChannels"]);
    assert_eq!(
        HEXLOWER.encode(&old.pin().genesis),
        "99e5316a3e5ae2dc652dd2b41c38c416b43c79a3f35836dc5c13c0901da4f7b6"
    );
    assert!(old.general_replies() && !old.general_watch());
    let upgraded =
        check_additive_upgrade(&old, Roster::enable_general_watch, Roster::general_watch);
    assert!(upgraded.general_files() && upgraded.general_notes() && upgraded.general_calendar());
    assert!(upgraded.general_reactions() && upgraded.general_replies());

    let text = text_only_general();
    let watch = text.enable_general_watch(&key(1)).unwrap();
    assert!(watch.general_watch());
    assert!(!watch.general_files() && !watch.general_notes() && !watch.general_calendar());
    assert!(!watch.general_reactions() && !watch.general_replies());
    for enable in [
        Roster::enable_general_files,
        Roster::enable_general_notes,
        Roster::enable_general_calendar,
        Roster::enable_general_reactions,
        Roster::enable_general_replies,
    ] {
        let other = enable(&text, &key(1)).unwrap();
        assert!(!other.general_watch());
        let both = other.merge(watch.directory()).unwrap();
        assert!(both.general_watch());
        assert_eq!(
            both.tip(),
            other.enable_general_watch(&key(1)).unwrap().tip()
        );
        assert_eq!(both.tip(), enable(&watch, &key(1)).unwrap().tip());
    }
}

const FOLDERS: &[&str] = &["list", "fetch", "serve", "stop"];

#[test]
fn general_folders_upgrade_preserves_legacy_networks_and_independent_grants() {
    use data_encoding::HEXLOWER;

    let old = without_grants(&["generalFolders", "generalChannels"]);
    assert_eq!(
        HEXLOWER.encode(&old.pin().genesis),
        "22a9879afe7f33fcb5a9de381a7c6f203d145271f08c197939b42f0df084d089"
    );
    assert!(old.general_files() && old.general_watch() && !old.general_folders());
    let upgraded = check_additive_upgrade(
        &old,
        Roster::enable_general_folders,
        Roster::general_folders,
    );
    assert!(upgraded.general_files() && upgraded.general_notes() && upgraded.general_calendar());
    assert!(upgraded.general_reactions() && upgraded.general_replies() && upgraded.general_watch());

    let text = text_only_general();
    let folders = text.enable_general_folders(&key(1)).unwrap();
    assert!(folders.general_folders());
    assert!(!folders.general_files() && !folders.general_notes() && !folders.general_calendar());
    assert!(!folders.general_reactions() && !folders.general_replies() && !folders.general_watch());
    for enable in [
        Roster::enable_general_files,
        Roster::enable_general_notes,
        Roster::enable_general_calendar,
        Roster::enable_general_reactions,
        Roster::enable_general_replies,
        Roster::enable_general_watch,
    ] {
        let other = enable(&text, &key(1)).unwrap();
        assert!(!other.general_folders());
        let both = other.merge(folders.directory()).unwrap();
        assert!(both.general_folders());
        assert_eq!(
            both.tip(),
            other.enable_general_folders(&key(1)).unwrap().tip()
        );
        assert_eq!(both.tip(), enable(&folders, &key(1)).unwrap().tip());
    }
}

const CHANNELS: &[&str] = &["create", "post"];

#[test]
fn general_channels_upgrade_preserves_legacy_networks_and_independent_grants() {
    use data_encoding::HEXLOWER;

    let old = without_grants(&["generalChannels"]);
    assert_eq!(
        HEXLOWER.encode(&old.pin().genesis),
        "c019c350ae35ba77b1c85ef5456645bbd30977674f0f19bacdef8abdd22bff73"
    );
    assert!(old.general_folders() && !old.general_channels());
    let upgraded = check_additive_upgrade(
        &old,
        Roster::enable_general_channels,
        Roster::general_channels,
    );
    assert!(upgraded.general_files() && upgraded.general_notes() && upgraded.general_calendar());
    assert!(upgraded.general_reactions() && upgraded.general_replies());
    assert!(upgraded.general_watch() && upgraded.general_folders());

    let text = text_only_general();
    let channels = text.enable_general_channels(&key(1)).unwrap();
    assert!(channels.general_channels());
    assert!(!channels.general_files() && !channels.general_notes() && !channels.general_calendar());
    assert!(!channels.general_reactions() && !channels.general_replies());
    assert!(!channels.general_watch() && !channels.general_folders());
    for enable in [
        Roster::enable_general_files,
        Roster::enable_general_notes,
        Roster::enable_general_calendar,
        Roster::enable_general_reactions,
        Roster::enable_general_replies,
        Roster::enable_general_watch,
        Roster::enable_general_folders,
    ] {
        let other = enable(&text, &key(1)).unwrap();
        assert!(!other.general_channels());
        let both = other.merge(channels.directory()).unwrap();
        assert!(both.general_channels());
        assert_eq!(
            both.tip(),
            other.enable_general_channels(&key(1)).unwrap().tip()
        );
        assert_eq!(both.tip(), enable(&channels, &key(1)).unwrap().tip());
    }
}

#[test]
fn general_grants_preserve_unrelated_extensions_without_conferring_other_rights() {
    let old = text_only_general();
    let files = old.enable_general_files(&key(1)).unwrap();
    let mut grant = files.directory().changes[0].clone();
    grant.wire = resign(&grant.wire, 1, |fields| {
        let Map(extensions) = fields.last_mut().unwrap() else {
            panic!()
        };
        extensions.push(("future".into(), Unsigned(42)));
        extensions.push(("generalNotes".into(), policy("#general", &["edit"])));
        extensions.push(("generalCalendar".into(), policy("#general", CALENDAR)));
        extensions.push(("generalReactions".into(), policy("#general", &["react"])));
        extensions.push(("generalReplies".into(), policy("#general", &["reply"])));
        extensions.push(("generalWatch".into(), policy("#general", WATCH)));
        extensions.push(("generalFolders".into(), policy("#general", FOLDERS)));
        extensions.push(("generalChannels".into(), policy("#general", CHANNELS)));
    });
    let id = signed::verify(&grant.wire, &[old.pin().initial_key], FEATURES)
        .unwrap()
        .id();
    grant.id = id;
    let proof = serde_json::to_vec(&Proof::Change(grant.clone())).unwrap();
    let peer = old.append(&proof).unwrap();
    assert!(peer.general_files() && !peer.general_notes());
    assert!(!peer.general_calendar() && !peer.general_reactions() && !peer.general_replies());
    assert!(!peer.general_watch() && !peer.general_folders() && !peer.general_channels());
    let upgraded = peer.enable_general_notes(&key(1)).unwrap();
    assert_eq!(upgraded.control(&id).unwrap(), proof);
    grant.action = Action::EnableGeneralNotes {
        conversation: old.general_conversation().unwrap(),
    };
    assert_eq!(
        old.append(&serde_json::to_vec(&Proof::Change(grant)).unwrap())
            .unwrap_err(),
        Error::InvalidProof
    );
}

#[test]
fn general_files_upgrade_is_additive_and_converges_across_snapshots() {
    let upgraded = check_additive_upgrade(
        &text_only_general(),
        Roster::enable_general_files,
        Roster::general_files,
    );
    assert!(!upgraded.general_notes());
}

fn check_additive_upgrade(
    old: &Roster,
    enable: fn(&Roster, &SigningKey) -> Result<Roster, Error>,
    enabled: fn(&Roster) -> bool,
) -> Roster {
    let joined = old.invite(&key(41), account(2)).unwrap();
    let member = live(&joined, 2);
    let trusted = joined.trust(&key(1), member.account).unwrap();
    let upgraded = enable(&trusted, &key(1)).unwrap();
    assert!(enabled(&upgraded));
    assert_eq!(upgraded.pin(), old.pin());
    assert_eq!(upgraded.default_channel(), old.default_channel());
    assert_eq!(upgraded.grants(), trusted.grants());
    assert_eq!(upgraded.controls().len(), trusted.controls().len() + 1);
    for id in trusted.controls() {
        assert_eq!(upgraded.control(id), trusted.control(id));
    }
    let concurrent = enable(old, &key(1)).unwrap();
    let proof = concurrent.control(&concurrent.controls()[1]).unwrap();
    let peer = trusted.append(&proof).unwrap();
    assert!(enabled(&peer));
    assert_eq!(peer.tip(), upgraded.tip());
    assert_eq!(
        peer.merge(concurrent.directory()).unwrap().tip(),
        peer.tip()
    );
    assert!(!enabled(
        &peer.history_view(&trusted.history_frontier()).unwrap()
    ));
    assert_eq!(
        trusted
            .directory()
            .verify_extending(&old.pin(), peer.controls())
            .unwrap_err(),
        Error::Stale
    );
    let after = peer.withdraw_trust(&key(1), member.account).unwrap();
    assert!(enabled(
        &after.directory().verify(&old.pin(), after.tip()).unwrap()
    ));
    let (_, current) = genesis();
    for roster in [&current, &peer] {
        assert_eq!(enable(roster, &key(1)).unwrap().tip(), roster.tip());
        assert_eq!(enable(roster, &key(2)).unwrap_err(), Error::Unauthorized);
    }
    peer
}

#[test]
fn general_files_upgrade_requires_the_pinned_founder_and_exact_signed_grant() {
    check_general_upgrade(
        "generalFiles",
        Roster::enable_general_files,
        |conversation| Action::EnableGeneralFiles { conversation },
    );
}

#[test]
fn general_notes_upgrade_requires_the_pinned_founder_and_exact_signed_grant() {
    check_general_upgrade(
        "generalNotes",
        Roster::enable_general_notes,
        |conversation| Action::EnableGeneralNotes { conversation },
    );
}

#[test]
fn general_calendar_upgrade_requires_the_pinned_founder_and_exact_signed_grant() {
    check_general_upgrade(
        "generalCalendar",
        Roster::enable_general_calendar,
        |conversation| Action::EnableGeneralCalendar { conversation },
    );
}

fn check_general_upgrade(
    name: &str,
    enable: fn(&Roster, &SigningKey) -> Result<Roster, Error>,
    action: fn(Id) -> Action,
) {
    let old = text_only_general();
    let joined = old.invite(&key(41), account(2)).unwrap();
    for signer in [2, 41] {
        assert_eq!(
            enable(&joined, &key(signer)).unwrap_err(),
            Error::Unauthorized
        );
    }
    let upgraded = legacy_upgrade(&old, action);
    assert_eq!(enable(&upgraded, &key(1)).unwrap().tip(), upgraded.tip());
    let grant = &upgraded.directory().changes[0];
    let reject = |change| {
        let proof = serde_json::to_vec(&Proof::Change(change)).unwrap();
        assert!(joined.append(&proof).is_err());
    };
    // Even a real founder signature cannot expand another channel or
    // substitute an invited revision for the genesis issuer.
    let genesis = old.pin().genesis;
    let general = old.general_conversation().unwrap();
    for (issuer, parent, conversation, signer) in [
        (1, genesis, SAFE, 1),
        (2, genesis, general, 1),
        (1, live(&joined, 2).membership, general, 1),
        (1, genesis, general, 2),
    ] {
        let issuer = live(&joined, issuer).account;
        let action = action(conversation);
        let statement =
            Statement::control(NET, &[parent], &[issuer], &joined.members[&issuer], &action)
                .unwrap();
        let wire = statement.sign(&[&key(signer)]).unwrap();
        reject(Change {
            id: statement.verify(&wire, &[public(&key(signer))]).unwrap(),
            issuers: vec![issuer],
            parents: vec![parent],
            action,
            wire,
        });
    }
    for (index, value) in [
        (0, bytes(SAFE)),
        (1, bytes(NET)),
        (3, bytes(SAFE)),
        (4, Array(vec![Text("future".into())])),
        (5, Map(vec![])),
        (5, Map(vec![(name.into(), Null)])),
        (
            5,
            Map(vec![(name.into(), policy("#general", &["edit", "invite"]))]),
        ),
    ] {
        let mut change = grant.clone();
        change.wire = resign(&change.wire, 1, |fields| fields[index] = value);
        change.id = signed::verify(&change.wire, &[old.pin().initial_key], FEATURES)
            .unwrap()
            .id();
        reject(change);
    }
}

#[test]
fn files_require_an_explicit_signed_grant_in_addition_to_general() {
    let old = text_only_general();
    assert!(old.permits_general(&live(&old, 1)));
    assert!(!old.general_files());
    let mut room = crate::history::channel::General::open(&old).unwrap();
    let post = crate::Envelope {
        chat: crate::GENERAL_CHAT.into(),
        id: "same".into(),
        text: "photo.jpg".into(),
        ts: Some(1),
        reply: None,
        extensions: BTreeMap::new(),
    };
    let author = live(&old, 1);
    let file = crate::history::channel::FileObject {
        ciphertext: [3; 32],
        size: 8,
        key: [4; 32],
    };
    assert!(room.compose(&old, &author, &key(41), &post).is_ok());
    assert!(matches!(
        room.compose_file(&old, &author, &key(41), &post, file.clone()),
        Err(crate::history::Error::Unauthorized)
    ));
    let enabled = old.enable_general_files(&key(1)).unwrap();
    room.recheck(&enabled).unwrap();
    let wire = room
        .compose_file(&enabled, &author, &key(41), &post, file)
        .unwrap();
    // The event can reach another reader before the independent control.
    for (unknown_header, malformed_body) in [(false, false), (true, false), (false, true)] {
        let Array(mut parts) = signed::decode(&wire).unwrap() else {
            panic!()
        };
        let [_, Bytes(record), Array(objects)] = parts.as_mut_slice() else {
            panic!()
        };
        if malformed_body {
            let Bytes(data) = &mut objects[0] else {
                panic!()
            };
            let Array(mut body) = signed::decode(data).unwrap() else {
                panic!()
            };
            body[2] = Array(vec![]);
            *data = signed::encode(&Array(body)).unwrap();
        }
        *record = resign(record, 41, |fields| {
            fields[10] = bytes(signed::hash("body", &objects[0]).unwrap());
            if unknown_header {
                fields[11] = Array(vec![Text("future".into())]);
            }
        });
        let packet = signed::encode(&Array(parts)).unwrap();
        let mut reader = crate::history::channel::General::open(&old).unwrap();
        let admission = reader.stage(&old, &packet, 1).unwrap();
        let event = admission.id();
        admission.install();
        assert!(reader.file(&event).is_none());
        assert!(reader.rows().unwrap()[0].message.is_none());
        reader.recheck(&enabled).unwrap();
        let recognized = !unknown_header && !malformed_body;
        assert_eq!(reader.file(&event).is_some(), recognized);
        assert_eq!(reader.rows().unwrap()[0].message.is_some(), recognized);
        reader.recheck(&old).unwrap();
        assert!(reader.file(&event).is_none());
    }
}

#[test]
fn absent_and_unsupported_default_channels_are_distinct_and_safe_only() {
    use crate::history::channel::{Channel, General};

    for value in [
        None,
        Some(Null),
        Some(policy("#general", &["post"])),
        Some(policy("#general", &["read"])),
        Some(policy("#general", &["post", "read"])),
        Some(policy("#general", &["read", "post", "invite"])),
        Some(policy("#other", &["read", "post"])),
    ] {
        let expected = if value.is_some() {
            DefaultChannel::Unsupported
        } else {
            DefaultChannel::Absent
        };
        let roster = edit_genesis(|extensions| {
            extensions.retain(|(name, _)| name != "defaultChannel");
            if let Some(value) = value {
                extensions.push(("defaultChannel".into(), value));
            }
        });
        let pin = roster.pin();
        assert_eq!(roster.default_channel(), expected);
        assert!(!roster.general_files());
        assert!(!roster.general_notes());
        assert!(!roster.general_calendar());
        assert!(!roster.general_reactions());
        assert!(!roster.general_replies());
        assert!(!roster.general_watch());
        assert!(!roster.general_folders());
        assert!(!roster.general_channels());
        assert_eq!(
            roster.enable_general_channels(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            roster.enable_general_folders(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            roster.enable_general_watch(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            roster.enable_general_replies(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            roster.enable_general_reactions(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            roster.enable_general_calendar(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            roster.enable_general_notes(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            roster.enable_general_files(&key(1)).unwrap_err(),
            Error::Unauthorized
        );
        assert!(!roster.permits_general(&live(&roster, 1)));

        let joined = roster.invite(&key(41), account(2)).unwrap();
        let reopened = joined.directory().verify(&pin, joined.tip()).unwrap();
        assert_eq!(reopened.default_channel(), expected);
        assert_eq!(reopened.directory().genesis, roster.directory().genesis);
        assert_eq!(reopened.general_conversation(), None);
        assert!(General::open(&reopened).is_err());
        let grant = live(&reopened, 2);
        assert!(!reopened.permits_general(&grant));
        assert!(reopened.permits(&grant, 1));
        Channel::from_roster(&reopened).unwrap();
    }
}

#[test]
fn roles_and_requirements_are_signed_and_closed_to_unknown_authority() {
    let (mut pin, a) = genesis();
    for policy in [
        "memberCapabilities",
        "safeCapabilities",
        "trustedCapabilities",
        "trustedThreshold",
        "founderCapabilities",
    ] {
        let mut directory = a.directory().clone();
        directory.genesis = resign(&directory.genesis, 1, |fields| {
            let Map(extensions) = fields.last_mut().unwrap() else {
                unreachable!()
            };
            extensions.retain(|(name, _)| name != policy);
        });
        pin.genesis = signed::verify(&directory.genesis, &[pin.initial_key], FEATURES)
            .unwrap()
            .id();
        assert_eq!(
            directory.verify(&pin, pin.genesis).unwrap_err(),
            Error::Unsupported
        );
    }
    let (pin, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    for (index, field) in [
        (0, bytes([12; 32])),
        (1, bytes([99; 32])),
        (2, bytes([1; 32])),
        (3, bytes([2; 32])),
        (4, Array(vec![])),
        (4, Array(vec![Text("unknown".into())])),
    ] {
        let mut directory = ab.directory().clone();
        let wire = &mut directory.changes[0].wire;
        *wire = resign(wire, 41, |fields| fields[index] = field);
        directory.changes[0].id = signed::verify(wire, &[public(&key(41))], FEATURES)
            .unwrap()
            .id();
        assert!(directory.verify(&pin, pin.genesis).is_err());
    }
    let mut directory = ab.directory().clone();
    let wire = &mut directory.changes[0].wire;
    *wire = resign(wire, 41, |fields| {
        fields[5] = Map(vec![("hint".into(), Null)])
    });
    directory.changes[0].id = signed::verify(wire, &[public(&key(41))], FEATURES)
        .unwrap()
        .id();
    let reopened = directory.verify(&pin, pin.genesis).unwrap();
    assert_eq!(
        reopened.directory().changes[0].wire,
        directory.changes[0].wire
    );
    assert_eq!(
        reopened.active(&endpoint(2)).unwrap().account,
        live(&ab, 2).account
    );
}

#[test]
fn endpoint_root_and_posting_keys_are_distinct_across_the_entire_chain() {
    let certify = |root, endpoint, signing| {
        Account::certify(
            NET,
            &key(root),
            &[Device {
                incarnation: [77; 32],
                endpoint: &key(endpoint),
                signing_key: &key(signing),
            }],
        )
    };
    for (endpoint, signing) in [(22, 22), (22, 2), (2, 42)] {
        assert!(certify(2, endpoint, signing).is_err());
    }
    assert!(Account::certify(NET, &key(2), &[]).is_err());
    let (_, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    let removed = ab.remove(&key(1), live(&ab, 2).account, &[]).unwrap();
    for (endpoint, signing) in [(22, 43), (23, 42), (2, 43), (23, 22)] {
        let account = certify(3, endpoint, signing).unwrap();
        for roster in [&ab, &removed] {
            assert_eq!(
                roster.invite(&key(41), account.clone()).unwrap_err(),
                Error::IdentityConflict
            );
        }
    }
}

#[test]
fn recheck_account_and_device_records_even_when_their_ids_are_unchanged() {
    let (pin, a) = genesis();
    let ab = a.invite(&key(41), account(2)).unwrap();
    let mut directory = ab.directory().clone();
    let Action::Invite { proof, .. } = &mut directory.changes[0].action else {
        unreachable!()
    };
    let mut json = serde_json::to_value(&proof).unwrap();
    for field in ["/devices/0/wire", "/record"] {
        let value = json.pointer_mut(field).unwrap();
        let mut wire: Vec<u8> = serde_json::from_value(value.clone()).unwrap();
        *wire.last_mut().unwrap() ^= 1;
        let good = value.take();
        *value = serde_json::json!(wire);
        let invalid: Account = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(
            invalid.verify(NET),
            Err(Error::Record(signed::Error::InvalidSignature))
        );
        *json.pointer_mut(field).unwrap() = good;
    }
    let wire: Vec<u8> = serde_json::from_value(json["devices"][0]["wire"].take()).unwrap();
    let keys = [key(2), key(22), key(42)];
    let fields = signed::verify(&wire, &keys.each_ref().map(public), &[])
        .unwrap()
        .fields()
        .unwrap()
        .to_vec();
    for signers in [
        vec![&keys[0]],
        vec![&keys[0], &keys[1]],
        vec![&keys[0], &keys[2]],
    ] {
        json["devices"][0]["wire"] =
            serde_json::json!(signed::sign("device", &fields, &signers).unwrap());
        let forged: Account = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(
            forged.verify(NET),
            Err(Error::Record(signed::Error::InvalidSigners))
        );
    }
    let mut wrong = fields;
    wrong[6] = Array(vec![Text("reply".into())]);
    json["devices"][0]["wire"] =
        serde_json::json!(signed::sign("device", &wrong, &keys.each_ref()).unwrap());
    *proof = serde_json::from_value(json).unwrap();
    assert!(directory.verify(&pin, pin.genesis).is_err());
    assert!(account(2).verify([33; 32]).is_err());
}

#[test]
fn an_invitation_binds_one_complete_account_revision_and_one_exact_signer() {
    let (pin, a) = genesis();
    let pair = devices(2, &[2, 3]);
    let mut subset = serde_json::to_value(&pair).unwrap();
    subset["devices"].as_array_mut().unwrap().pop();
    let subset: Account = serde_json::from_value(subset).unwrap();
    assert!(subset.verify(NET).is_err());
    let ab = a.invite(&key(41), pair).unwrap();
    let mut directory = ab.directory().clone();
    directory.changes[0].action = Action::Invite {
        device: live(&a, 1).device,
        proof: account(2),
    };
    assert!(directory.verify(&pin, pin.genesis).is_err());
    let wire = &ab.directory().changes[0].wire;
    let record = signed::verify(wire, &[public(&key(41))], FEATURES).unwrap();
    for keys in [vec![key(42)], vec![key(1), key(41)], vec![key(1)]] {
        let mut forged = ab.directory().clone();
        forged.changes[0].wire = signed::sign(
            "netInvite",
            record.fields().unwrap(),
            &keys.iter().collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            forged.verify(&pin, pin.genesis).unwrap_err(),
            Error::Record(signed::Error::InvalidSigners)
        );
    }
}

#[test]
fn direct_retries_share_the_verified_body_field_only_on_the_original_device() {
    let (_, base) = genesis();
    let roster = base.invite(&key(41), devices(2, &[2])).unwrap();
    let grant = live(&roster, 2);
    let recipient = roster.stable_account(&live(&roster, 1).account).unwrap();
    let signer = key(42);
    for text in ["é".repeat(12), "🗨".repeat(64), "🗨".repeat(4096)] {
        let client = &text[..text.len().min(256)];
        let bytes = roster
            .sign_direct(&endpoint(2), &signer, recipient, client, &text, 1)
            .unwrap();
        let verified = signed::verify(&bytes, &[grant.signing_key], &[]).unwrap();
        let mut fields = verified.fields().unwrap().to_vec();
        fields[11] = Map(vec![("future".into(), Text(client.into()))]);
        let bytes = signed::sign("directText", &fields, &[&signer]).unwrap();
        let original = bytes.as_ptr();
        let wire = direct::Wire::from(bytes);
        let local = roster
            .restore_local_direct(grant.account, grant.device, &wire)
            .unwrap();
        let remote = roster
            .receive_direct(&endpoint(1), &endpoint(2), &wire)
            .unwrap();
        assert!(remote.local_wire().is_none());
        assert_eq!(remote.text(), text);
        assert_eq!(local.text(), text);
        let retry = local.local_wire().unwrap().clone();
        assert_eq!(retry.as_ptr(), original);
        // Client, body and extension all start with the same text.
        let start = wire
            .windows(client.len())
            .enumerate()
            .filter(|(_, bytes)| *bytes == client.as_bytes())
            .nth(1)
            .unwrap()
            .0;
        assert_eq!(local.text().as_ptr(), wire[start..].as_ptr());
        drop(wire);
        drop(local);
        assert_eq!(
            signed::verify(&retry, &[grant.signing_key], &[])
                .unwrap()
                .id(),
            remote.event
        );
    }
}

#[test]
fn direct_file_access_needs_the_signed_requirement_and_both_participants() {
    use crate::history::channel::FileObject;
    use direct::{Draft, gaps::Position};

    let (_, base) = genesis();
    let roster = base
        .invite(&key(41), devices(2, &[2, 4]))
        .unwrap()
        .invite(&key(41), devices(3, &[3, 5]))
        .unwrap();
    let author = live(&roster, 2);
    let target = roster.stable_account(&live(&roster, 3).account).unwrap();
    let signer = key(42);
    let file = FileObject {
        ciphertext: [72; 32],
        size: 42,
        key: [73; 32],
    };
    let position = Some(Position::first([3; 16]));
    let sign = |text, file| {
        roster.sign_direct_body(
            &endpoint(2),
            &signer,
            target,
            Draft {
                client: "score",
                text,
                created: 1,
                position,
            },
            Some(file),
        )
    };
    assert!(sign("../score", &file).is_none());
    let wire = direct::Wire::from(sign("score.png", &file).unwrap());
    let verify =
        |features: &[&str]| signed::verify(&wire, &[author.signing_key], features).unwrap();
    assert!(verify(&[]).fields().is_none());
    let local = roster
        .restore_local_direct(author.account, author.device, &wire)
        .unwrap();
    assert_eq!(local.file(), Some(&file));
    assert_eq!(local.local_wire().unwrap().as_ptr(), wire.as_ptr());
    for reader in [3, 4, 5] {
        let remote = roster
            .receive_direct(&endpoint(reader), &endpoint(2), &wire)
            .unwrap();
        assert_eq!(remote.event, local.event);
        assert_eq!(remote.text(), "score.png");
        assert_eq!(remote.file(), Some(&file));
        assert_eq!(remote.position, position);
        assert!(remote.local_wire().is_none());
    }
    assert!(
        roster
            .receive_direct(&endpoint(1), &endpoint(2), &wire)
            .is_none()
    );
    let record = verify(&["directFile"]);
    let fields = record.fields().unwrap();
    let receive = |index: usize, value| {
        let mut changed = fields.to_vec();
        changed[index] = value;
        let packet = signed::sign("directText", &changed, &[&signer]).unwrap();
        roster.receive_direct(&endpoint(3), &endpoint(2), &packet)
    };
    assert!(receive(10, Array(vec![])).unwrap().file().is_none());
    assert!(receive(9, Text("../score".into())).is_none());
    assert!(receive(11, Map(vec![])).is_none());
    for parts in [
        vec![Bytes(vec![0; 31]), Unsigned(42), Bytes(vec![1; 32])],
        vec![
            Bytes(vec![0; 32]),
            Unsigned(crate::files::MAX_BYTES + 1),
            Bytes(vec![1; 32]),
        ],
        vec![Bytes(vec![0; 32]), Unsigned(42), Bytes(vec![1; 31])],
        vec![Bytes(vec![0; 32]), Unsigned(42), Bytes(vec![1; 32]), Null],
    ] {
        assert!(receive(11, Map(vec![("directFile".into(), Array(parts))])).is_none());
    }
}

#[test]
fn direct_positions_are_optional_signed_and_separate_across_runs() {
    use direct::{
        Draft,
        gaps::{Gaps, Notice, Position},
    };
    let (_, base) = genesis();
    let roster = base
        .invite(&key(41), devices(2, &[2, 4]))
        .unwrap()
        .invite(&key(41), devices(3, &[3, 5]))
        .unwrap();
    let recipient = roster.stable_account(&live(&roster, 3).account).unwrap();
    let signer = key(42);
    let sign = |position| {
        roster
            .sign_direct_draft(
                &endpoint(2),
                &signer,
                recipient,
                Draft {
                    client: "id",
                    text: "text",
                    created: 1,
                    position,
                },
            )
            .unwrap()
    };
    let receive = |wire: &[u8]| {
        roster
            .receive_direct(&endpoint(3), &endpoint(2), wire)
            .unwrap()
    };
    let first = Position::first([8; 16]);
    let start = receive(&sign(Some(first)));
    let next = first.next(start.event).unwrap();
    let wire = sign(Some(next));
    let post = receive(&wire);
    assert_eq!(post.position, Some(next));
    let mut gaps = Gaps::default();
    gaps.record(&post);
    gaps.record(&receive(&sign(None)));
    gaps.record(&receive(&sign(Some(Position::first([9; 16])))));
    assert_eq!(gaps.notices()[&post.event], Notice::Missing(1));
    gaps.record(&start);
    assert!(gaps.notices().is_empty());

    let verified = signed::verify(&wire, &[live(&roster, 2).signing_key], &[]).unwrap();
    let mut fields = verified.fields().unwrap().to_vec();
    for (name, invalid) in [
        ("run", Bytes(vec![8; 15])),
        ("seq", Unsigned(0)),
        ("prev", Null),
    ] {
        for replacement in [None, Some(invalid)] {
            let mut changed = fields.clone();
            let Map(extensions) = &mut changed[11] else {
                unreachable!()
            };
            extensions.retain(|(key, _)| key != name);
            if let Some(value) = replacement {
                extensions.push((name.into(), value));
            }
            let malformed = signed::sign("directText", &changed, &[&signer]).unwrap();
            assert_eq!(receive(&malformed).position, None);
        }
    }
    let Map(extensions) = &mut fields[11] else {
        unreachable!()
    };
    extensions.push(("future".into(), Bytes(vec![7])));
    let extended = signed::sign("directText", &fields, &[&signer]).unwrap();
    assert_eq!(receive(&extended).position, Some(next));
    let mut altered = wire;
    let offset = altered
        .windows(16)
        .position(|bytes| bytes == [8; 16])
        .unwrap();
    altered[offset] ^= 1;
    assert!(
        roster
            .receive_direct(&endpoint(3), &endpoint(2), &altered)
            .is_none()
    );
}

#[test]
fn direct_text_requires_both_participants_and_the_exact_author_grant() {
    let (_, base) = genesis();
    let roster = base
        .invite(&key(41), devices(2, &[2, 4]))
        .unwrap()
        .invite(&key(41), devices(3, &[3, 5]))
        .unwrap();
    let alice = live(&roster, 2);
    let bob = live(&roster, 3);
    let recipient = roster.stable_account(&bob.account).unwrap();
    let signer = key(42);
    let wire = roster
        .sign_direct(&endpoint(2), &signer, recipient, "draft", "text", 1)
        .unwrap();
    let original = roster
        .receive_direct(&endpoint(3), &endpoint(2), &wire)
        .unwrap();
    for reader in [4, 5] {
        assert_eq!(
            roster
                .receive_direct(&endpoint(reader), &endpoint(2), &wire)
                .unwrap()
                .event,
            original.event
        );
    }
    for (reader, author) in [(1, 2), (2, 2), (3, 1), (3, 4), (3, 5)] {
        assert!(
            roster
                .receive_direct(&endpoint(reader), &endpoint(author), &wire)
                .is_none()
        );
    }
    let verified = signed::verify(&wire, &[alice.signing_key], &[]).unwrap();
    let fields = verified.fields().unwrap();
    // Even valid signatures cannot substitute a different genesis,
    // account, admission, device, operation or critical extension.
    for i in 0..7 {
        let mut forged = fields.to_vec();
        forged[i] = Bytes([0; 32].to_vec());
        let wire = signed::sign("directText", &forged, &[&signer]).unwrap();
        assert!(
            roster
                .receive_direct(&endpoint(3), &endpoint(2), &wire)
                .is_none()
        );
    }
    let other = signed::sign("safeEvent", fields, &[&signer]).unwrap();
    assert!(
        roster
            .receive_direct(&endpoint(3), &endpoint(2), &other)
            .is_none()
    );
    let mut unknown = fields.to_vec();
    unknown[10] = Array(vec![Text("privateReply".into())]);
    let required = signed::sign("directText", &unknown, &[&signer]).unwrap();
    assert!(
        roster
            .receive_direct(&endpoint(3), &endpoint(2), &required)
            .is_none()
    );
    let mut modified = wire.clone();
    *modified.last_mut().unwrap() ^= 1;
    assert!(
        roster
            .receive_direct(&endpoint(3), &endpoint(2), &modified)
            .is_none()
    );
    for removed in [alice.account, bob.account] {
        let cut = roster.remove(&key(1), removed, &[]).unwrap();
        assert!(
            cut.receive_direct(&endpoint(3), &endpoint(2), &wire)
                .is_none()
        );
        assert!(
            cut.receive_direct(&endpoint(4), &endpoint(2), &wire)
                .is_none()
        );
        assert!(
            cut.sign_direct(&endpoint(2), &signer, recipient, "next", "later", 2)
                .is_none()
        );
        assert_eq!(
            cut.restore_direct(alice.account, alice.device, &wire)
                .unwrap()
                .event,
            original.event
        );
    }
}
