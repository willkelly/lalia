use super::*;
use crate::{history::channel::Channel, safe::Wire};
use hegel::{TestCase, generators as gs};
use std::sync::LazyLock;

mod causal;
mod conversations;
mod frontier;
mod holders;
mod names;
mod replay;
mod witnessed_names;

static BASE: LazyLock<Roster> = LazyLock::new(|| {
    let (_, mut roster) = genesis();
    for n in 2..=6 {
        roster = roster.invite(&key(41), account(n)).unwrap();
        if n <= 4 {
            roster = roster.trust(&key(1), live(&roster, n).account).unwrap();
        }
    }
    roster
});

fn request(roster: &Roster, decision: Decision) -> Proposal {
    let trustees = [2, 3, 4].map(|n| live(roster, n).account);
    roster.propose(trustees, decision).unwrap()
}

fn votes(roster: &Roster, proposal: &Proposal) -> [Contribution; 3] {
    votes_with(roster, proposal, [2, 3, 4].map(|n| (n, vec![])))
}

fn votes_with(
    roster: &Roster,
    proposal: &Proposal,
    witnesses: [(u8, Vec<Head>); 3],
) -> [Contribution; 3] {
    let approved = roster.review(proposal).unwrap();
    witnesses.map(|(n, mut heads)| {
        heads.sort_unstable_by_key(Head::position);
        roster
            .contribute(&key(n), proposal, approved, heads)
            .unwrap()
    })
}

fn added(before: &Roster, after: &Roster) -> Id {
    let mut new = after.controls().iter().filter(|id| !before.has_control(id));
    let id = *new.next().unwrap();
    assert!(new.next().is_none());
    id
}

#[test]
fn replayed_decisions_can_authorize_the_next_round() {
    let proposal = request(&BASE, Decision::Trust(live(&BASE, 5).account));
    let mut approvals = votes(&BASE, &proposal);
    assert_eq!(
        BASE.check_contribution(&proposal, &approvals[0]),
        Ok(live(&BASE, 2).account)
    );
    let decided = BASE.combine(&proposal, &approvals).unwrap();
    approvals.rotate_right(1);
    let reordered = BASE.combine(&proposal, &approvals).unwrap();
    assert_same(&decided, &reordered);
    let next = request(&decided, Decision::WithdrawTrust(live(&BASE, 5).account));
    let offline = BASE
        .append(&decided.control(&added(&BASE, &decided)).unwrap())
        .unwrap();
    let withdrawn = offline.combine(&next, &votes(&offline, &next)).unwrap();
    let peer = reordered
        .append(&withdrawn.control(&added(&offline, &withdrawn)).unwrap())
        .unwrap();
    assert_same(
        &peer,
        &withdrawn
            .directory()
            .verify(&BASE.pin(), withdrawn.tip())
            .unwrap(),
    );
}

#[test]
fn only_a_well_formed_envelope_for_the_right_decision_can_be_unsupported() {
    let target = live(&BASE, 5).account;
    let proposal = request(&BASE, Decision::Trust(target));
    let id = BASE.review(&proposal).unwrap();
    let decided = BASE.combine(&proposal, &votes(&BASE, &proposal)).unwrap();
    let mut change = decided.change(&id).unwrap().clone();
    let Array(mut proof) = signed::decode(&change.wire).unwrap() else {
        panic!()
    };
    let replay = |change: &Change, proof| {
        let mut candidate = change.clone();
        candidate.wire = signed::encode(&Array(proof)).unwrap();
        BASE.append(&serde_json::to_vec(&Proof::Change(candidate)).unwrap())
            .unwrap_err()
    };
    assert_eq!(
        replay(&change, vec![proof[0].clone(), Null]),
        Error::InvalidProof
    );
    proof.push(Null);
    assert_eq!(replay(&change, proof.clone()), Error::InvalidProof);
    proof[0] = Text("future".into());
    assert_eq!(replay(&change, proof.clone()), Error::InvalidProof);
    proof.pop();
    assert_eq!(replay(&change, proof.clone()), Error::Unsupported);
    change.id = numbered(123);
    assert_eq!(replay(&change, proof), Error::InvalidProof);
}

#[test]
fn a_quorum_requires_three_ordered_approvals_of_this_decision_on_this_network() {
    use ed25519_dalek::Signer;

    let target = live(&BASE, 5).account;
    let proposal = request(&BASE, Decision::Trust(target));
    let id = BASE.review(&proposal).unwrap();
    let decided = BASE.combine(&proposal, &votes(&BASE, &proposal)).unwrap();
    let mut forged = decided.change(&id).unwrap().clone();
    let replay = |change| {
        BASE.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
            .unwrap_err()
    };
    let mut roots = [key(2), key(3), key(4)];
    roots.sort_unstable_by_key(public);
    assert_eq!(forged.wire, quorum_proof(id, &roots.each_ref()));
    let Array(mut proof) = signed::decode(&forged.wire).unwrap() else {
        panic!()
    };
    let Array(signatures) = &mut proof[1] else {
        panic!()
    };
    let mut extra = signatures.clone();
    extra.push(extra[2].clone());
    forged.wire = signed::encode(&Array(vec![
        Text("lalia/history/trustee-quorum".into()),
        Array(extra),
    ]))
    .unwrap();
    assert_eq!(replay(forged.clone()), Error::InvalidProof);
    signatures.swap(0, 1);
    forged.wire = signed::encode(&Array(proof)).unwrap();
    assert_eq!(
        replay(forged.clone()),
        Error::Record(signed::Error::InvalidSignature)
    );

    // Even correctly signed legacy dated pairs are not a quorum.
    let date = Unsigned(1_700_000_000_000);
    let dated = signed::encode(&Array(vec![
        Text("lalia/history/trustee-approval".into()),
        bytes(id),
        date.clone(),
    ]))
    .unwrap();
    let pairs = roots
        .iter()
        .map(|key| {
            Array(vec![
                date.clone(),
                Bytes(key.sign(&dated).to_bytes().to_vec()),
            ])
        })
        .collect();
    forged.wire = signed::encode(&Array(vec![
        Text("lalia/history/trustee-quorum".into()),
        Array(pairs),
    ]))
    .unwrap();
    assert_eq!(replay(forged.clone()), Error::InvalidProof);
    // The proof has three valid signatures from the right trustees.
    // Neither a different decision nor a different signing purpose works.
    let other = request(&BASE, Decision::Trust(live(&BASE, 6).account));
    let other_id = BASE.review(&other).unwrap();
    let other_roster = BASE.combine(&other, &votes(&BASE, &other)).unwrap();
    let mut mixed = votes(&BASE, &proposal).to_vec();
    mixed.push(mixed[0].clone());
    assert_eq!(
        BASE.combine(&proposal, &mixed).unwrap_err(),
        Error::Unauthorized
    );
    let Array(mut other_proof) =
        signed::decode(&other_roster.change(&other_id).unwrap().wire).unwrap()
    else {
        panic!()
    };
    let Array(sigs) = &mut other_proof[1] else {
        panic!()
    };
    let Array(original) = signed::decode(&decided.change(&id).unwrap().wire).unwrap() else {
        panic!()
    };
    let Array(original) = &original[1] else {
        panic!()
    };
    sigs[..2].clone_from_slice(&original[..2]);
    forged.wire = signed::encode(&Array(other_proof)).unwrap();
    assert_eq!(
        replay(forged.clone()),
        Error::Record(signed::Error::InvalidSignature)
    );
    forged.wire = other_roster.change(&other_id).unwrap().wire.clone();
    assert_eq!(
        replay(forged.clone()),
        Error::Record(signed::Error::InvalidSignature)
    );
    forged.wire = quorum_for("lalia/history/other", id, &roots.each_ref());
    assert_eq!(
        replay(forged.clone()),
        Error::Record(signed::Error::InvalidSignature)
    );
    let statement = Statement::control(
        [99; 32],
        &forged.parents,
        &forged.issuers,
        &BASE.members[&target],
        &forged.action,
    )
    .unwrap();
    let alternate = statement.sign(&roots.each_ref()).unwrap();
    let other_network = statement
        .verify(&alternate, &roots.each_ref().map(public))
        .unwrap();
    forged.wire = quorum_proof(other_network, &roots.each_ref());
    assert_eq!(
        replay(forged),
        Error::Record(signed::Error::InvalidSignature)
    );
}

#[test]
fn the_same_trustee_cannot_be_made_to_attest_to_a_different_head() {
    let target = live(&BASE, 5);
    let trust = request(&BASE, Decision::Trust(target.account));
    let approved = BASE.review(&trust).unwrap();
    assert!(
        BASE.contribute(&key(2), &trust, approved, vec![head(&target, 5, 1)])
            .is_err()
    );

    let removal = request(&BASE, Decision::Remove(target.account));
    let approved = BASE.review(&removal).unwrap();
    let mut forged = head(&target, 5, 1);
    forged.sequence += 1;
    assert!(
        BASE.contribute(&key(2), &removal, approved, vec![forged])
            .is_err()
    );
    let mut approvals = votes(&BASE, &removal);
    let empty = serde_json::to_value(&approvals[0]).unwrap();
    let mut signed = BASE
        .contribute(&key(2), &removal, approved, vec![head(&target, 5, 1)])
        .unwrap();
    let full = serde_json::to_value(&signed).unwrap();
    // Another authentic sibling proves the same device and sequence,
    // but substituting it must invalidate this trustee's signature.
    signed.heads[0] = head_with_extensions(&target, 5, 1, vec![("other".into(), Null)]);
    assert_eq!(
        BASE.check_contribution(&removal, &signed),
        Err(Error::Record(signed::Error::InvalidSignature))
    );
    for (mut vote, other) in [(empty.clone(), &full), (full.clone(), &empty)] {
        vote["signature"] = other["signature"].clone();
        approvals[0] = serde_json::from_value(vote).unwrap();
        assert!(BASE.check_contribution(&removal, &approvals[0]).is_err());
        assert!(BASE.combine(&removal, &approvals).is_err());
    }
}

fn witnessed_safe_run() -> (Roster, Channel, Vec<Wire>, Vec<Wire>) {
    use crate::{Envelope, SAFE_CHAT};
    let author = live(&BASE, 5);
    let mut source = Channel::from_roster(&BASE).unwrap();
    let compose = |channel: &Channel, name: &str| {
        channel
            .compose(
                &author,
                &key(45),
                &Envelope {
                    id: name.into(),
                    text: name.into(),
                    chat: SAFE_CHAT.into(),
                    ts: Some(1),
                    reply: None,
                    extensions: Default::default(),
                },
            )
            .unwrap()
    };
    let mut posts = Vec::new();
    let mut siblings = Vec::new();
    for n in 1..=4 {
        siblings.push(compose(&source, &format!("unseen-{n}")));
        let wire = compose(&source, &format!("post-{n}"));
        source
            .stage_roster(&BASE, &wire, 1, false)
            .unwrap()
            .unwrap()
            .install();
        posts.push(wire);
    }
    let tips = BASE.heads(author.account, &source).unwrap();
    assert_eq!(tips.len(), 1);
    let cut = BASE.remove(&key(1), author.account, &tips).unwrap();
    (cut, source, posts, siblings)
}

#[test]
fn a_witnessed_run_reopens_only_through_its_exact_signed_predecessors() {
    let (cut, mut source, posts, siblings) = witnessed_safe_run();
    let mut peer = Channel::from_roster(&cut).unwrap();
    let ids: BTreeMap<_, _> = source.held_positions().map(|(_, n, id)| (n, id)).collect();
    assert_eq!(
        peer.missing_witnesses_at(&cut, 1).collect::<Vec<_>>(),
        [ids[&4], ids[&3]]
    );
    for sibling in &siblings {
        assert!(peer.stage_roster(&cut, sibling, 1, false).is_err());
    }
    assert!(peer.stage_roster(&cut, &posts[0], 1, false).is_err());
    for i in [2, 1, 0, 3] {
        let sequence = u64::try_from(i).unwrap() + 1;
        assert!(
            peer.missing_witnesses_at(&cut, 1)
                .any(|id| id == ids[&sequence])
        );
        peer.stage_roster(&cut, &posts[i], 1, false)
            .unwrap()
            .unwrap()
            .install();
        assert!(peer.stage_roster(&cut, &siblings[i], 1, false).is_err());
    }
    assert_eq!(peer.rows().unwrap().len(), 4);
    assert!(peer.missing_witnesses_at(&cut, 1).next().is_none());
    // A late body can be newer locally than every header proving it.
    // The detached tip in the control proves #3, which proves #2, then #1.
    let mut late = Channel::from_roster(&cut).unwrap();
    let week = 7 * 24 * 60 * 60 * 1000;
    for seq in [3, 2] {
        let header = source.header(&ids[&seq]).unwrap();
        late.stage_roster(&cut, &header, 0, false)
            .unwrap()
            .unwrap()
            .install();
    }
    late.stage_roster(&cut, &posts[0], 8 * week, false)
        .unwrap()
        .unwrap()
        .install();
    late.expire(8 * week);
    for seq in [3, 2, 1] {
        assert!(late.relay_at(&ids[&seq], 8 * week).is_some());
    }
    assert!(late.update_roster(&cut).unwrap().is_empty());
    late.expire(9 * week);
    assert!(late.packet(&ids[&2]).is_none());
    assert!(late.missing_witnesses_at(&cut, 9 * week).next().is_none());
    for sibling in &siblings {
        source
            .stage_roster(&BASE, sibling, 1, false)
            .unwrap()
            .unwrap()
            .install();
    }
    assert_eq!(source.update_roster(&cut).unwrap().len(), 4);
    assert_eq!(
        source.ids().collect::<Vec<_>>(),
        peer.ids().collect::<Vec<_>>()
    );

    let end = 1 + 8 * week;
    peer.expire(end);
    assert_eq!(peer.ids().collect::<Vec<_>>(), [ids[&4]]);
    assert!(peer.missing_witnesses_at(&cut, end).next().is_none());
    // The lookup deadline is not an admission cutoff.
    peer.stage_roster(&cut, &posts[2], end, false)
        .unwrap()
        .unwrap()
        .install();
    assert!(peer.has_body(&ids[&3]));
}

#[test]
fn a_late_safe_tip_does_not_renew_an_anchored_lookup() {
    let (cut, source, posts, _) = witnessed_safe_run();
    let ids: BTreeMap<_, _> = source.held_positions().map(|(_, n, id)| (n, id)).collect();
    let week = 7 * 24 * 60 * 60 * 1000;
    let end = 1 + 8 * week;
    let mut peer = Channel::from_roster(&cut).unwrap();
    // The control already proves #4's link. Receiving #3 starts the
    // lookup for #2, even though the tip packet arrives much later.
    let third = source.header(&ids[&3]).unwrap();
    for (wire, time) in [(&third, 1), (&posts[3], end - 1)] {
        peer.stage_roster(&cut, wire, time, false)
            .unwrap()
            .unwrap()
            .install();
    }
    assert_eq!(
        peer.missing_witnesses_at(&cut, end - 1).next(),
        Some(ids[&2])
    );
    assert!(peer.missing_witnesses_at(&cut, end).next().is_none());
    peer.expire(end);
    assert!(peer.has_body(&ids[&4]));
    assert_eq!(peer.received_ms(&ids[&4]), Some(end - 1));

    // Once the tip body expires, #3 is no longer a direct citation
    // needed for relay. Compaction and restart must not renew the seek.
    let now = end + week;
    peer.expire(now);
    assert!(peer.relay_at(&ids[&3], now).is_none());
    let mut replay = Channel::from_roster(&cut).unwrap();
    for id in peer.ids() {
        let wire = peer.packet(&id).unwrap().clone();
        replay
            .stage(wire, peer.received_ms(&id).unwrap(), |_, _, _| true)
            .unwrap()
            .install();
    }
    assert!(replay.update_roster(&cut).unwrap().is_empty());
    replay.expire(now);
    assert!(replay.missing_witnesses_at(&cut, now).next().is_none());
    // A held local send still needs the bridge despite its age.
    assert!(replay.restore_withdrawn(&posts[0], 1, |_, _| true).unwrap());
    replay.expire(now);
    assert_eq!(
        replay.missing_witnesses_at(&cut, now).collect::<Vec<_>>(),
        [ids[&2]]
    );
}

#[test]
fn a_witnessed_run_seeks_a_bridge_to_live_withdrawals_after_its_guard() {
    let (cut, source, posts, _) = witnessed_safe_run();
    let ids: BTreeMap<_, _> = source.held_positions().map(|(_, n, id)| (n, id)).collect();
    let week = 7 * 24 * 60 * 60 * 1000;
    // Replay the continuation without the tip packet. Only the control
    // has #4. Its #3 can bridge a live withdrawal of #1 via the missing #2.
    let mut waiting = Channel::from_roster(&BASE).unwrap();
    let received = 30 * week;
    let deadline = received + 8 * week;
    let third = source.header(&ids[&3]).unwrap();
    for (wire, time) in [(&third, received), (&posts[0], deadline)] {
        waiting
            .stage_roster(&BASE, wire, time, false)
            .unwrap()
            .unwrap()
            .install();
    }
    let withdrawn = waiting.update_roster(&cut).unwrap();
    assert_eq!(withdrawn.len(), 1);
    let missing =
        |channel: &Channel, now| channel.missing_witnesses_at(&cut, now).collect::<Vec<_>>();
    assert_eq!(missing(&waiting, deadline - 1), [ids[&4], ids[&2]]);
    waiting.expire(deadline);
    assert!(waiting.has_withdrawn_body(&ids[&1]));
    assert_eq!(missing(&waiting, deadline), [ids[&2]]);
    assert!(missing(&waiting, deadline + week).is_empty());
    waiting
        .stage_roster(&cut, &posts[1], deadline, false)
        .unwrap()
        .unwrap()
        .install();
    waiting
        .stage_roster(&cut, &withdrawn[0].wire, deadline, true)
        .unwrap()
        .unwrap()
        .install();
    assert!(waiting.has_body(&ids[&1]));
}

#[test]
fn a_signer_can_witness_both_siblings_and_a_disconnected_run() {
    let grant = live(&BASE, 6);
    let mut channel = crate::history::channel::Channel::from_roster(&BASE).unwrap();
    // Compose both before installing either so their signed positions
    // agree, even though the event IDs and bodies differ.
    let siblings = ["left", "right"].map(|id| {
        let message = crate::Envelope {
            chat: crate::SAFE_CHAT.into(),
            id: id.into(),
            text: id.into(),
            ts: Some(0),
            reply: None,
            extensions: BTreeMap::new(),
        };
        channel.compose(&grant, &key(46), &message).unwrap()
    });
    let ids = siblings.map(|wire| {
        let post = channel.stage(wire, 0, |_, _, _| true).unwrap();
        assert_eq!(post.sequence(), 1);
        let id = post.id();
        post.install();
        id
    });
    assert_ne!(ids[0], ids[1]);
    let mut tips = ids.map(|event| Head {
        device: grant.device,
        sequence: 1,
        event,
        header: channel.header(&event).unwrap(),
    });
    tips.sort_unstable_by_key(Head::position);
    let [left, right] = tips;
    let later = head(&grant, 6, 7);
    let cut = [left.clone(), right.clone(), later.clone()];
    let remove = |tips: &[Head]| BASE.remove(&key(1), grant.account, tips);
    let removed = remove(&cut).unwrap();
    let other = remove(&[right.clone(), later.clone()]).unwrap();
    assert_ne!(added(&BASE, &removed), added(&BASE, &other));
    let mut forged = removed.change(&added(&BASE, &removed)).unwrap().clone();
    let Action::Remove { heads, .. } = &mut forged.action else {
        panic!()
    };
    heads[0][0].header = right.header.clone();
    assert_eq!(
        BASE.append(&serde_json::to_vec(&Proof::Change(forged)).unwrap())
            .unwrap_err(),
        Error::InvalidProof
    );
    assert_eq!(
        remove(&[right, left.clone()]).unwrap_err(),
        Error::InvalidProof
    );
    assert_eq!(
        remove(&[later.clone(), left.clone()]).unwrap_err(),
        Error::InvalidProof
    );
    let duplicate = Head {
        event: left.event,
        ..later
    };
    assert_eq!(
        records::positions(&[left, duplicate]),
        Err(Error::InvalidProof)
    );
    let proposal = request(&BASE, Decision::Remove(grant.account));
    let approvals = votes_with(&BASE, &proposal, [2, 3, 4].map(|seed| (seed, cut.to_vec())));
    let quorum = BASE.combine(&proposal, &approvals).unwrap();
    let proof = quorum.control(&added(&BASE, &quorum)).unwrap();
    assert_eq!(BASE.append(&proof).unwrap().tip(), quorum.tip());
    assert!(channel.update_roster(&removed).unwrap().is_empty());
    for id in ids {
        assert!(channel.packet(&id).is_some());
    }
}

#[test]
fn removal_proof_limits_apply_before_assembling_the_signers_lists() {
    let target = live(&BASE, 5);
    let proposal = request(&BASE, Decision::Remove(target.account));
    let limit = Error::Record(signed::Error::Limit);
    // Check count before ordering or inspecting any detached header.
    let mut empty = head(&target, 5, 1);
    empty.header = crate::safe::Wire::wrap(&[]).unwrap();
    let huge = vec![empty; signed::MAX_BYTES / 72 + 1];
    assert_eq!(records::positions(&huge), Err(limit));
    assert_eq!(
        BASE.remove(&key(1), target.account, &huge).unwrap_err(),
        limit
    );

    // A vote with 24 large, authentic headers fits by itself. Three
    // disjoint sets exceed the transfer limit, but shared tips fit.
    let tips: Vec<_> = (1..=24)
        .map(|n| {
            head_with_extensions(
                &target,
                5,
                n,
                vec![("payload".into(), Bytes(vec![7; 30 * 1024]))],
            )
        })
        .collect();
    let mut disjoint = tips.clone();
    for tip in &mut disjoint {
        tip.event[0] ^= 1;
    }
    let mut third = tips.clone();
    for tip in &mut third {
        tip.event[0] ^= 2;
    }
    assert_eq!(
        heads::wire_limit(1, [&tips[..], &disjoint, &third].into_iter(), false),
        Err(limit)
    );
    let approved = BASE.review(&proposal).unwrap();
    assert_eq!(
        BASE.contribute(&key(2), &proposal, approved, tips.clone())
            .unwrap_err(),
        limit
    );
    let mut oversized = BASE
        .contribute(&key(2), &proposal, approved, vec![])
        .unwrap();
    oversized.heads = tips.clone();
    assert_eq!(BASE.check_contribution(&proposal, &oversized), Err(limit));
    oversized.heads = huge[..signed::MAX_BYTES / (3 * 72) + 1].to_vec();
    assert_eq!(BASE.check_contribution(&proposal, &oversized), Err(limit));
    // The local selector reserves independent shares so that even three
    // fully loaded trustees can always combine without a second review.
    let mut held = crate::history::channel::Channel::from_roster(&BASE).unwrap();
    for tip in tips.iter().rev() {
        held.stage_roster(&BASE, &tip.header, 0, false)
            .unwrap()
            .unwrap()
            .install();
    }
    let (selected, skipped) = BASE
        .removal_heads(target.account, &[&held], Some(&proposal))
        .unwrap();
    assert_eq!(selected.len() + skipped[&(SAFE, target.device)], tips.len());
    assert!(!skipped.is_empty() && !selected.is_empty());
    let mut ranked = tips.clone();
    ranked.sort_unstable_by_key(|h| h.event);
    ranked.truncate(selected.len());
    ranked.sort_unstable_by_key(Head::position);
    assert_eq!(ranked, selected);
    let bounded = votes_with(
        &BASE,
        &proposal,
        [2, 3, 4].map(|seed| (seed, selected.clone())),
    );
    let result = BASE.combine(&proposal, &bounded).unwrap();
    let proof = result.control(&added(&BASE, &result)).unwrap();
    assert_eq!(BASE.append(&proof).unwrap().tip(), result.tip());
    assert_eq!(BASE.heads(target.account, &held).unwrap().len(), tips.len());
    // All three votes commit to every tip but the headers travel once.
    assert!(proof.len() < 2 * 1024 * 1024);
    let mut proof: serde_json::Value = serde_json::from_slice(&proof).unwrap();
    let lists = &mut proof["Change"]["action"]["Remove"]["heads"];
    assert_eq!(lists[1][0], lists[0][0]["event"]);
    assert_eq!(lists[2][0], lists[1][0]);
    let reference = lists[1][0].clone();
    let full = lists[0][0].clone();
    for (voter, index, invalid) in [
        (0, 0, reference.clone()), // no prior list
        (0, 1, reference.clone()), // within the same list
        (1, 0, full),              // redundant copy bypasses the shared-header charge
        (1, 1, reference),         // duplicate in a later list
        (2, 0, serde_json::to_value([0; 32]).unwrap()),
    ] {
        let mut malformed = proof.clone();
        malformed["Change"]["action"]["Remove"]["heads"][voter][index] = invalid;
        assert_eq!(
            BASE.append(&serde_json::to_vec(&malformed).unwrap())
                .unwrap_err(),
            Error::InvalidProof
        );
    }
}

#[test]
fn device_disputes_preserve_trust_but_root_disputes_disable_future_votes() {
    let (_, founder) = genesis();
    let [b, c, d, e, f] = [2, 3, 4, 5, 6].map(|n| live(&BASE, n).account);
    let trustees = [key(2), key(3), key(4)];
    let decided = BASE
        .invite(&key(42), account(7))
        .unwrap()
        .trust_together(trustees.each_ref(), e)
        .unwrap()
        .remove_together(
            [&key(2), &key(3), &key(5)],
            f,
            &[head(&live(&BASE, 6), 6, 1)],
        )
        .unwrap();
    let child = live(&decided, 7);
    let pending = request(&decided, Decision::Trust(child.account));
    let approvals = votes(&decided, &pending);
    // A competing certificate, a second initial revision of B, and B's
    // root reused as another account's device key, respectively.
    for (rival, signer, root_dispute) in [
        (devices(8, &[2]), 42, false),
        (devices(2, &[8]), 48, true),
        (
            Account::certify(
                NET,
                &key(8),
                &[Device {
                    incarnation: [8; 32],
                    endpoint: &key(28),
                    signing_key: &key(2),
                }],
            )
            .unwrap(),
            2,
            true,
        ),
    ] {
        let other = founder.invite(&key(41), rival).unwrap();
        let union = converge(&decided, &other);
        assert_eq!(union.active(&endpoint(2)), None);
        assert_eq!(union.active(&endpoint(8)), None);
        assert_eq!(
            union.historical_account(&endpoint(2)),
            root_dispute.then_some(b)
        );
        assert_eq!(union.historical_endpoints(&b), [endpoint(2)]);
        assert!(!union.grants().contains(&live(&BASE, 2)));
        assert!(!union.permits(&live(&BASE, 2), 1));
        for key_id in [42, signer] {
            assert!(union.invite(&key(key_id), account(9)).is_err());
        }
        assert_eq!(live(&union, 7), child);
        assert_eq!(union.active(&endpoint(6)), None);
        assert!(union.permits(&live(&BASE, 6), 1));
        assert!(!union.permits(&live(&BASE, 6), 2));
        assert!(union.withdraw_trust(&key(1), e).is_ok());
        let proposal = union.propose([b, c, d], Decision::Trust(child.account));
        if root_dispute {
            assert_eq!(proposal, Err(Error::Unauthorized));
            assert_eq!(union.review(&pending), Err(Error::Stale));
            assert_eq!(
                union.combine(&pending, &approvals).unwrap_err(),
                Error::Stale
            );
            assert!(union.remove(&key(1), b, &[]).is_err());
            let withdrawn = union.withdraw_trust(&key(1), b).unwrap();
            assert!(withdrawn.trust(&key(1), b).is_err());
            let removed = withdrawn.remove(&key(1), b, &[]).unwrap();
            assert!(removed.remove(&key(1), b, &[]).is_err());
            assert_eq!(live(&removed, 7), child);
            assert!(removed.permits(&live(&BASE, 6), 1));
            assert_same(
                &removed,
                &removed
                    .directory()
                    .verify(&removed.pin(), removed.tip())
                    .unwrap(),
            );
            assert_eq!(
                receive_trust(&union, [b, c, d], &trustees, child.account).unwrap_err(),
                Error::Unauthorized
            );
        } else {
            // The trustee has no usable device but retains its root.
            let proposal = proposal.unwrap();
            let next = union.combine(&proposal, &votes(&union, &proposal)).unwrap();
            assert!(next.withdraw_trust(&key(1), child.account).is_ok());
            assert_same(
                &next,
                &next.directory().verify(&next.pin(), next.tip()).unwrap(),
            );
        }
    }
}

#[test]
fn an_independent_root_fork_cannot_veto_pending_removal() {
    let (_, founder) = genesis();
    let target = live(&BASE, 5).account;
    let proposal = request(&BASE, Decision::Remove(target));
    let approvals = votes(&BASE, &proposal);
    let prior = BASE.combine(&proposal, &approvals).unwrap();
    let fork = founder.invite(&key(41), devices(5, &[8])).unwrap();
    let rival = live(&fork, 8).account;
    let changed = fork
        .trust(&key(1), rival)
        .unwrap()
        .withdraw_trust(&key(1), rival)
        .unwrap();
    assert_eq!(
        converge(&BASE, &changed).review(&proposal),
        Err(Error::Stale)
    );
    let fork = fork.invite(&key(48), account(9)).unwrap();
    let current = converge(&BASE, &fork);
    let removed = current.combine(&proposal, &approvals).unwrap();
    assert_same(&removed, &converge(&prior, &fork));
    assert_eq!(removed.active(&endpoint(9)), None);
    assert!(removed.remove(&key(1), rival, &[]).is_err());
}

#[test]
fn separate_trust_terms_must_end_before_one_removal_cuts_the_whole_root() {
    let (pin, founder) = genesis();
    let target = live(&BASE, 5).account;
    let left = BASE.trust(&key(1), target).unwrap();
    let right = founder.invite(&key(41), devices(5, &[8])).unwrap();
    let rival = live(&right, 8).account;
    let right = right.trust(&key(1), rival).unwrap();
    let both = converge(&left, &right);
    let trustees = [2, 3, 4].map(|n| live(&BASE, n).account);
    for id in [target, rival] {
        assert_eq!(
            both.propose(trustees, Decision::Remove(id)),
            Err(Error::Unauthorized)
        );
    }

    // A fork arriving during a withdrawal cannot invalidate consent to
    // end the original revision's exact term.
    let proposal = request(&left, Decision::WithdrawTrust(target));
    let signatures = votes(&left, &proposal);
    let first = both.combine(&proposal, &signatures).unwrap();
    assert!(first.withdraw_trust(&key(1), target).is_err());
    assert!(first.remove(&key(1), target, &[]).is_err());
    let (parked, _) = receive_removal(&first, target);
    let withdrawal = request(&parked, Decision::WithdrawTrust(rival));
    assert!(parked.combine(&withdrawal, &signatures).is_err());
    let withdrawn = parked
        .combine(&withdrawal, &votes(&parked, &withdrawal))
        .unwrap();
    assert!(withdrawn.trust(&key(1), rival).is_err());
    assert_eq!(
        receive_trust(&withdrawn, trustees, &[key(2), key(3), key(4)], target).unwrap_err(),
        Error::Unauthorized
    );

    // The selected revision is signed too. Votes cannot be transferred
    // between proposals, even though each removes the whole account.
    let proposal = request(&withdrawn, Decision::Remove(target));
    let signatures = votes(&withdrawn, &proposal);
    let removed = withdrawn.combine(&proposal, &signatures).unwrap();
    let other = request(&withdrawn, Decision::Remove(rival));
    assert!(withdrawn.combine(&other, &signatures).is_err());
    let alternate = withdrawn
        .combine(&other, &votes(&withdrawn, &other))
        .unwrap();
    let merged = converge(&removed, &alternate);
    for roster in [&removed, &alternate, &merged] {
        for id in [target, rival] {
            assert!(roster.remove(&key(1), id, &[]).is_err());
        }
    }
    let mut tampered = removed.directory().clone();
    let change = tampered
        .changes
        .iter_mut()
        .find(|c| !withdrawn.has_control(&c.id))
        .unwrap();
    *change.wire.last_mut().unwrap() ^= 1;
    assert_eq!(
        tampered.verify(&pin, removed.tip()).unwrap_err(),
        Error::Record(signed::Error::InvalidSignature)
    );

    // Neither branch can add an unwitnessed child. A concurrent vote
    // by the withdrawn trustee loses effect, too.
    let other = live(&BASE, 6).account;
    let late = left
        .invite(&key(45), account(7))
        .unwrap()
        .trust_together([&key(2), &key(3), &key(5)], other)
        .unwrap();
    let more = right.invite(&key(48), account(9)).unwrap();
    let result = converge(&removed, &converge(&late, &more));
    assert_eq!(result.active(&endpoint(7)), None);
    assert_eq!(result.active(&endpoint(9)), None);
    assert!(result.trust(&key(1), other).is_ok());
}

#[test]
fn approvals_survive_unrelated_growth_without_rebasing_the_signed_cut() {
    let target = live(&BASE, 5);
    let proposal = request(&BASE, Decision::Remove(target.account));
    let approved = BASE.review(&proposal).unwrap();
    let first = BASE
        .contribute(&key(2), &proposal, approved, vec![head(&target, 5, 2)])
        .unwrap();
    let invited = BASE.invite(&key(42), account(7)).unwrap();
    let request = serde_json::to_vec(&proposal).unwrap();
    let proposal: Proposal = serde_json::from_slice(&request).unwrap();
    assert_eq!(invited.review(&proposal), Ok(approved));
    let second = invited
        .contribute(&key(3), &proposal, approved, vec![head(&target, 5, 4)])
        .unwrap();
    let updated = invited.trust(&key(1), live(&invited, 6).account).unwrap();
    assert_eq!(
        updated.check_contribution(&proposal, &first),
        Ok(live(&BASE, 2).account)
    );
    let third = updated
        .contribute(&key(4), &proposal, approved, vec![])
        .unwrap();
    let mut approvals = [third, first, second];
    let combined = updated.combine(&proposal, &approvals).unwrap();
    approvals.rotate_left(1);
    let direct = BASE.combine(&proposal, &approvals).unwrap();
    let id = added(&BASE, &direct);
    assert_eq!(combined.control(&id).unwrap(), direct.control(&id).unwrap());
    assert_same(&combined, &updated.merge(direct.directory()).unwrap());
    assert_eq!(live(&combined, 7), live(&invited, 7));
    assert_eq!(combined.active(&endpoint(5)), None);
    assert!(combined.permits(&target, 4));
    assert!(!combined.permits(&target, 5));

    // The control commits to every signer's evidence in root order,
    // even if changing one head leaves the maximum unchanged.
    let mut expected = [
        (2, vec![head(&target, 5, 2)]),
        (3, vec![head(&target, 5, 4)]),
        (4, vec![]),
    ];
    expected.sort_unstable_by_key(|(n, _)| public(&key(*n)));
    let mut change = direct.change(&id).unwrap().clone();
    let Action::Remove { heads, .. } = &mut change.action else {
        panic!()
    };
    assert_eq!(*heads, expected.map(|(_, heads)| heads));
    heads.swap(0, 1);
    assert!(
        BASE.append(&serde_json::to_vec(&Proof::Change(change)).unwrap())
            .is_err()
    );
    approvals[0] = BASE
        .contribute(&key(2), &proposal, approved, vec![head(&target, 5, 1)])
        .unwrap();
    let changed = BASE.combine(&proposal, &approvals).unwrap();
    assert_ne!(added(&BASE, &changed), id);
    assert!(changed.permits(&target, 4));
    assert!(!changed.permits(&target, 5));
}

// A removal witnesses a closed set, not everything that arrives before
// the last approval. Otherwise either party to an invitation gets a veto.
fn finish_pending_removal(current: &Roster) -> Roster {
    let target = live(&BASE, 5);
    let proposal = request(&BASE, Decision::Remove(target.account));
    let approved = BASE.review(&proposal).unwrap();
    let [first, second, third] = votes_with(
        &BASE,
        &proposal,
        [(2, vec![]), (3, vec![]), (4, vec![head(&target, 5, 3)])],
    );
    let original = BASE
        .combine(&proposal, &[first.clone(), second.clone(), third])
        .unwrap();
    assert_eq!(current.review(&proposal), Ok(approved));
    assert_eq!(
        current.check_contribution(&proposal, &first),
        Ok(live(&BASE, 2).account)
    );
    let last = current
        .contribute(&key(4), &proposal, approved, vec![head(&target, 5, 3)])
        .unwrap();
    let removed = current.combine(&proposal, &[first, second, last]).unwrap();
    let id = added(&BASE, &original);
    assert_eq!(
        removed.control(&id).unwrap(),
        original.control(&id).unwrap()
    );
    assert_eq!(removed.active(&endpoint(5)), None);
    assert!(removed.permits(&target, 3));
    assert!(!removed.permits(&target, 4));
    removed
}

#[test]
fn target_cannot_veto_removal_by_inviting_more_members() {
    let current = BASE
        .invite(&key(45), account(7))
        .unwrap()
        .invite(&key(45), account(8))
        .unwrap();
    let removed = finish_pending_removal(&current);
    for seed in [7, 8] {
        let child = live(&current, seed);
        assert!(removed.has_control(&child.membership));
        assert_eq!(removed.active(&endpoint(seed)), None);
        assert!(!removed.permits(&child, 3));
    }
}

#[test]
fn a_new_admission_cannot_veto_or_raise_a_pending_removal() {
    let target = live(&BASE, 5);
    let proposal = request(&BASE, Decision::Remove(target.account));
    let approved = BASE.review(&proposal).unwrap();
    let (_, founder) = genesis();
    let other = founder
        .invite(&key(41), account(6))
        .unwrap()
        .invite(&key(46), account(5))
        .unwrap();
    let alternate = live(&other, 5);
    let current = BASE.merge(other.directory()).unwrap();
    let mut channel = crate::history::channel::Channel::from_roster(&current).unwrap();
    let mut hold = |post: &Head| {
        channel
            .stage(post.header.clone(), 0, |_, _, _| true)
            .unwrap()
            .install();
        current.proposal_heads(&proposal, &channel).unwrap()
    };
    let first = head(&alternate, 5, 1);
    assert!(hold(&first).is_empty());
    let latest = head(&target, 5, 2);
    assert_eq!(hold(&latest), std::slice::from_ref(&latest));
    let higher = head(&alternate, 5, 3);
    let heads = hold(&higher);
    assert_eq!(heads, std::slice::from_ref(&latest));
    assert_eq!(current.review(&proposal), Ok(approved));
    let approvals = votes_with(&current, &proposal, [(2, heads), (3, vec![]), (4, vec![])]);
    let removed = current.combine(&proposal, &approvals).unwrap();
    assert!(removed.permits(&target, 2));
    assert!(!removed.permits(&target, 3));
    assert!(!removed.retains(&alternate, 1));
    // A real signed header outside the proposal is still invalid evidence.
    assert!(
        current
            .contribute(&key(2), &proposal, approved, vec![higher.clone()])
            .is_err()
    );
    let revised = request(&current, proposal.decision);
    // The independent fixtures each name a missing predecessor. Once both
    // admissions are observed, all three disconnected runs must be signed.
    assert_eq!(
        current.proposal_heads(&revised, &channel).unwrap(),
        [first, latest, higher]
    );
}

#[test]
fn another_inviter_cannot_veto_removal_with_a_second_admission() {
    // A replica that hasn't seen 5's admission can issue another one.
    let (_, founder) = genesis();
    let other = founder
        .invite(&key(41), account(6))
        .unwrap()
        .invite(&key(46), account(5))
        .unwrap();
    let alternate = live(&other, 5);
    assert_ne!(alternate.membership, live(&BASE, 5).membership);
    let current = BASE
        .append(&other.control(&alternate.membership).unwrap())
        .unwrap();
    assert!(current.permits(&alternate, 3));
    let removed = finish_pending_removal(&current);
    assert!(removed.has_control(&alternate.membership));
    assert!(!removed.permits(&alternate, 3));
    assert!(!removed.retains(&alternate, 3));
    assert_eq!(live(&removed, 6), live(&BASE, 6));
}

#[test]
fn pending_withdrawal_wins_over_a_concurrent_vote_and_second_admission() {
    let target = live(&BASE, 5).account;
    let other = live(&BASE, 6).account;
    let granted = BASE.trust(&key(1), target).unwrap();
    let proposal = request(&granted, Decision::WithdrawTrust(target));
    let digest = granted.review(&proposal).unwrap();
    let [first, second, _] = votes(&granted, &proposal);
    let voted = granted
        .trust_together([&key(2), &key(3), &key(5)], other)
        .unwrap();
    let (_, founder) = genesis();
    let alternate = founder
        .invite(&key(41), account(6))
        .unwrap()
        .invite(&key(46), account(5))
        .unwrap();
    let current = voted.merge(alternate.directory()).unwrap();
    assert_eq!(current.members[&target].admissions.len(), 2);
    assert_eq!(current.review(&proposal), Ok(digest));
    let last = current
        .contribute(&key(4), &proposal, digest, vec![])
        .unwrap();
    let withdrawn = current.combine(&proposal, &[first, second, last]).unwrap();
    assert!(withdrawn.members[&target].trust.is_empty());
    assert!(withdrawn.members[&other].trust.is_empty());
    assert_eq!(withdrawn.active(&endpoint(6)), BASE.active(&endpoint(6)));
    let original = granted
        .combine(&proposal, &votes(&granted, &proposal))
        .unwrap();
    assert_same(&withdrawn, &original.merge(current.directory()).unwrap());
}

#[test]
fn old_consent_cannot_cross_role_changes() {
    let target = live(&BASE, 5).account;
    let trustee = live(&BASE, 3).account;
    let revoked = BASE.withdraw_trust(&key(1), trustee).unwrap();
    let restored = revoked.trust(&key(1), trustee).unwrap();
    let grant = request(&BASE, Decision::Trust(target));
    let approvals = votes(&BASE, &grant);
    let granted = BASE.combine(&grant, &approvals).unwrap();
    let withdraw = request(&granted, Decision::WithdrawTrust(target));
    let withdrawal = votes(&granted, &withdraw);
    let withdrawn = granted.combine(&withdraw, &withdrawal).unwrap();
    let again = withdrawn.trust(&key(1), target).unwrap();
    let removal = request(&BASE, Decision::Remove(target));
    let removed = BASE.remove(&key(1), target, &[]).unwrap();
    let removal_votes = votes(&BASE, &removal);
    for (current, proposal, signatures) in [
        (&revoked, &grant, &approvals),
        (&restored, &grant, &approvals),
        (&granted, &grant, &approvals),
        (&removed, &grant, &approvals),
        (&withdrawn, &grant, &approvals),
        (&again, &withdraw, &withdrawal),
        (&revoked, &removal, &removal_votes),
        (&restored, &removal, &removal_votes),
        (&granted, &removal, &removal_votes),
        (&removed, &removal, &removal_votes),
        (&withdrawn, &removal, &removal_votes),
    ] {
        assert_eq!(current.review(proposal), Err(Error::Stale));
        let approved = if proposal == &withdraw {
            granted.review(proposal)
        } else {
            BASE.review(proposal)
        }
        .unwrap();
        assert!(
            current
                .contribute(&key(2), proposal, approved, vec![])
                .is_err()
        );
        assert!(
            current
                .check_contribution(proposal, &signatures[0])
                .is_err()
        );
        assert!(current.combine(proposal, signatures).is_err());
    }
}

#[test]
fn proposal_dependencies_must_be_known_closed_and_originally_authorized() {
    let target = live(&BASE, 5).account;
    let proposal = request(&BASE, Decision::Trust(target));
    let mut altered = proposal.clone();
    altered.parents.swap(0, 1);
    assert_eq!(BASE.review(&altered), Err(Error::InvalidProof));
    let mut altered = proposal.clone();
    altered.parents.push(numbered(0));
    altered.parents.sort_unstable();
    altered.tip = records::set_root("network", &altered.parents).unwrap();
    assert_eq!(BASE.review(&altered), Err(Error::MissingParent));
    // Omitting the final trustee's grant leaves a closed set with no
    // quorum. Omitting its invitation instead leaves a dangling grant.
    for (omit, expected) in [
        (
            *BASE.members[&live(&BASE, 4).account].trust.first().unwrap(),
            Error::Unauthorized,
        ),
        (live(&BASE, 4).membership, Error::MissingParent),
        // Without genesis this would have to be a frontier, but contains
        // both the grant and its invitation.
        (BASE.pin.genesis, Error::InvalidProof),
    ] {
        let mut altered = proposal.clone();
        altered.parents = BASE
            .controls()
            .iter()
            .copied()
            .filter(|id| *id != omit)
            .collect();
        altered.parents.sort_unstable();
        altered.tip = records::set_root("network", &altered.parents).unwrap();
        assert_eq!(BASE.review(&altered), Err(expected));
    }
}

#[hegel::test(test_cases = 16)]
fn forged_partial_cannot_complete_a_quorum(tc: TestCase) {
    let proposal = request(&BASE, Decision::Trust(live(&BASE, 5).account));
    let mut approvals = votes(&BASE, &proposal);
    let index = tc.draw(gs::integers::<usize>().max_value(2));
    let mut forged = serde_json::to_value(&approvals[index]).unwrap();
    let mut signature: Vec<u8> = serde_json::from_value(forged["signature"].take()).unwrap();
    if tc.draw(gs::booleans()) {
        let byte = tc.draw(gs::integers::<usize>().max_value(signature.len() - 1));
        signature[byte] ^= 1 << tc.draw(gs::integers::<u8>().max_value(7));
        forged["signature"] = serde_json::json!(signature);
    } else {
        // A genuine signature mislabeled as another trustee's approval.
        forged["signature"] =
            serde_json::to_value(&approvals[(index + 1) % 3]).unwrap()["signature"].take();
    }
    approvals[index] = serde_json::from_value(forged).unwrap();
    let invalid = Error::Record(signed::Error::InvalidSignature);
    assert_eq!(
        BASE.check_contribution(&proposal, &approvals[index]),
        Err(invalid)
    );
    assert_eq!(BASE.combine(&proposal, &approvals).unwrap_err(), invalid);
}

pub(super) fn assert_same(local: &Roster, verified: &Roster) {
    assert_eq!(local.pin(), verified.pin());
    assert_eq!(local.controls(), verified.controls());
    assert_eq!(local.tip(), verified.tip());
    assert_eq!(local.ancestry.frontier(), verified.ancestry.frontier());
    assert_eq!(local.grants(), verified.grants());
    assert!(
        local
            .accounts_requiring_update()
            .eq(verified.accounts_requiring_update())
    );
    assert_eq!(local.members.len(), verified.members.len());
    for (id, member) in &local.members {
        let other = &verified.members[id];
        assert_eq!(member.display_name, other.display_name);
        assert_eq!(member.trust, other.trust);
        assert_eq!(member.admissions, other.admissions);
        assert_eq!(member.removal, other.removal);
        assert_eq!(member.rotation, other.rotation);
        for device in member.devices.values() {
            assert_eq!(
                local.active(&device.endpoint),
                verified.active(&device.endpoint)
            );
        }
    }
    // Independent siblings need not have the same relay order.
    for roster in [local, verified] {
        let mut seen = BTreeSet::from([roster.pin.genesis]);
        for id in roster.relay_order() {
            let change = roster
                .directory
                .changes
                .iter()
                .find(|c| &c.id == id)
                .unwrap();
            assert!(change.parents.iter().all(|p| seen.contains(p)));
            assert!(seen.insert(*id));
        }
        assert_eq!(seen.len(), roster.controls().len());
    }
}

// Hegel counts the real signature checks on both peers, every batch,
// and the reopened directory against its input-generation time budget.
#[hegel::test(test_cases = 8, suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn local_extensions_match_verified_shuffled_duplicate_partitions(tc: TestCase) {
    let (pin, initial) = genesis();
    let mut local = initial.clone();
    for seed in 2..=tc.draw(gs::integers::<u8>().min_value(3).max_value(5)) {
        let inviter = tc.draw(gs::integers::<u8>().min_value(1).max_value(seed - 1));
        local = local.invite(&key(40 + inviter), account(seed)).unwrap();
    }
    // The peers split after admission. Independently authorize changes
    // that may concern the same member, then exchange evidence.
    let two = live(&local, 2);
    let peer = local
        .remove(&key(1), two.account, &[head(&two, 2, 1)])
        .unwrap();
    let seed = tc.draw(gs::sampled_from(&[2, 3]));
    let grant = live(&local, seed);
    let member = grant.account;
    local = local.trust(&key(1), member).unwrap();
    if tc.draw(gs::booleans()) {
        local = local.withdraw_trust(&key(1), member).unwrap();
        if tc.draw(gs::booleans()) {
            let sequence = tc.draw(gs::integers::<u64>().min_value(1).max_value(4));
            local = local
                .remove(&key(1), member, &[head(&grant, seed, sequence)])
                .unwrap();
        }
    }
    let verified = local.directory().verify(&pin, local.tip()).unwrap();
    assert_same(&local, &verified);
    let union = local.merge(peer.directory()).unwrap();
    assert_same(&union, &peer.merge(local.directory()).unwrap());

    // Partition the topological stream, then shuffle each batch freely,
    // including dependencies and repeated proofs.
    let mut received = initial;
    let mut pending = union.relay_order();
    while !pending.is_empty() {
        let count = tc.draw(
            gs::integers::<usize>()
                .min_value(1)
                .max_value(pending.len()),
        );
        let (ids, rest) = pending.split_at(count);
        pending = rest;
        let mut proofs: Vec<_> = ids.iter().map(|id| union.control(id).unwrap()).collect();
        let duplicate = tc.draw(gs::integers::<usize>().max_value(count - 1));
        proofs.push(proofs[duplicate].clone());
        for end in (1..proofs.len()).rev() {
            proofs.swap(end, tc.draw(gs::integers::<usize>().max_value(end)));
        }
        received = received
            .append_all(proofs.iter().map(Vec::as_slice))
            .unwrap();
    }
    assert_same(&union, &received);
    // Compare the local shortcut after reconciliation, too.
    let extended = received.invite(&key(41), account(6)).unwrap();
    assert_same(
        &extended,
        &extended.directory().verify(&pin, extended.tip()).unwrap(),
    );
}
