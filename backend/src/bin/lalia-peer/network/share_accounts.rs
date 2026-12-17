//! Mixed feature support must not change the authenticated positions of
//! other readers or turn an opaque slot into a certified recipient.
use super::super::super::{configure_fixture as configure, existing_identity};
use super::super::tests::{message, reopen};
use super::*;
use lalia_core::roster::{Account, Device};

#[path = "../../../../tests/network_peers/controls/account.rs"]
mod account;

fn invite(
    directory: &mut Directory,
    signer: &SigningKey,
    seed: u8,
) -> (Id, iroh::EndpointId, Secret) {
    let roster = &directory.roster;
    let endpoint = SigningKey::from_bytes(&[seed + 1; 32]);
    let recipient = Secret::generate().unwrap();
    let guest = Account::certify_recipients(
        roster.network(),
        &SigningKey::from_bytes(&[seed; 32]),
        &[Device {
            incarnation: [seed; 32],
            signing_key: &SigningKey::from_bytes(&[seed + 2; 32]),
            endpoint: &endpoint,
        }],
        None,
        &[Secret::generate().unwrap().public()],
        recipient.public(),
    )
    .unwrap();
    let id = guest.verify(roster.network()).unwrap();
    directory.roster = roster.invite(signer, guest).unwrap();
    (
        id,
        iroh::EndpointId::from_bytes(endpoint.verifying_key().as_bytes()).unwrap(),
        recipient,
    )
}

fn rotate(roster: &Roster, account: Id, root: &SigningKey) -> Roster {
    roster
        .rotate_root(account, root, &SigningKey::from_bytes(&[9; 32]))
        .unwrap()
}

// Rebuild the view in general-seal.py from keys, without importing its IDs.
fn decision_roster() -> (Roster, Id, Id) {
    let network = [40; 32];
    let key = |seed| SigningKey::from_bytes(&[seed; 32]);
    let public = |seed| Secret::from_bytes([seed; 32]).public();
    let account = |seed| {
        Account::certify_recipients(
            network,
            &key(seed),
            &[Device {
                incarnation: [seed; 32],
                signing_key: &key(seed + 2),
                endpoint: &key(seed + 1),
            }],
            None,
            &[public(seed + 3)],
            public(seed + 4),
        )
        .unwrap()
    };
    let (pin, directory) =
        lalia_core::roster::Directory::genesis(network, [41; 32], &key(1), account(1)).unwrap();
    let mut roster = directory.verify(&pin, pin.genesis).unwrap();
    let writer = roster.grants()[0].account;
    let opaque = account(31).verify(network).unwrap();
    for seed in [11, 21, 31] {
        let guest = account(seed);
        let id = guest.verify(network).unwrap();
        roster = roster.invite(&key(3), guest).unwrap();
        roster = roster
            .append(&account::change(&roster, id, &key(seed)))
            .unwrap();
        if seed == 21 {
            roster = roster.remove(&key(1), id, &[]).unwrap();
        }
    }
    let roster = roster.rotate_root(writer, &key(1), &key(6)).unwrap();
    (roster, writer, opaque)
}

#[test]
fn independent_share_decisions_preserve_opaque_wrap_positions() {
    let (roster, writer, opaque) = decision_roster();
    let genesis = roster.pin().genesis;
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../doc/vectors/general-seal.json")).unwrap();
    let v = &fixture["share_decisions"];
    let bytes = |value: &serde_json::Value| hex::decode(value.as_str().unwrap()).unwrap();
    assert_eq!(hex::encode(genesis), v["genesis"]);
    assert_eq!(hex::encode(roster.tip()), v["tip"]);
    let blob = bytes(&v["blob"]);
    let (grant, _) = verify(KIND, &roster, &blob).unwrap();
    assert_eq!(grant.wraps.len(), 2);
    assert_eq!(hex::encode(grant.audience.root), v["audience"]);

    // The first wrap is real but opaque here. Only the issuer can use a
    // slot locally, and its wrap must stay in second position.
    let secret = Secret::from_bytes([35; 32]);
    let info = bytes(&v["accounts"][0]["info"]);
    assert_eq!(
        *secret.unwrap(&info, &grant.wraps[0]).unwrap(),
        bytes(&v["index_key"]).as_slice()
    );
    assert!(grant.key(opaque, &secret).is_err());
    let own = grant.key(writer, &Secret::from_bytes([5; 32])).unwrap();
    assert_eq!(
        *own.open_index(genesis, grant.payload).unwrap(),
        bytes(&v["index"])
    );

    // Stop before a tag or inside a key, rather than letting the parser
    // consume a byte from the following wrap.
    let start = blob.len() - parse(&blob).unwrap().rest.len();
    let decisions = bytes(&v["decisions"]);
    assert_eq!(&blob[start..start + decisions.len()], decisions);
    for size in [0, 32, decisions.len() - 1] {
        let mut truncated = parse(&blob[..start + size]).unwrap();
        assert!(truncated.audience(&roster, writer).is_err());
    }

    // At the writer's claimed boundary even the invalid grants authenticate.
    // Only enforcing the issuer rule and exact decision count rejects them.
    let len = decisions.len();
    let signer = SigningKey::from_bytes(&[3; 32]).verifying_key().to_bytes();
    for (case, size) in [
        ("held_issuer", len - 32),
        ("missing", len - 1),
        ("trailing", len + 1),
    ] {
        let bad = bytes(&v["reject"][case]);
        let mut manifest = parse(&bad).unwrap();
        manifest.rest = &manifest.rest[size..];
        let mut keys = readers(&roster);
        keys.insert(opaque, Some(secret.public()));
        if case == "held_issuer" {
            keys.remove(&writer);
        }
        let audience = Audience::from_readers(keys, roster.accounts_requiring_update());
        authenticate(KIND, View::of(&roster), signer, audience, manifest).unwrap();
        assert!(verify(KIND, &roster, &bad).is_err(), "{case}");
    }
}

#[test]
fn a_live_hold_excludes_only_the_frozen_reader_from_wraps_and_service() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
    let local = existing_identity(path).unwrap().public();
    let (mut directory, signer) = Directory::load(path, local).unwrap();
    let (active, remote, secret) = invite(&mut directory, &signer, 3);
    let (held, frozen, retired) = invite(&mut directory, &signer, 6);
    directory.roster = rotate(&directory.roster, active, &SigningKey::from_bytes(&[3; 32]));
    let (mut history, mut chat) = reopen(path, &directory, &signer);
    let change = account::change(&directory.roster, held, &SigningKey::from_bytes(&[6; 32]));
    directory.roster = directory.roster.append(&change).unwrap();
    chat.adopt(path, &directory, &history);
    assert!(chat.can_receive_epochs());
    chat.submit(&mut history, &directory, &signer, message("live"))
        .unwrap();
    let event = stored(history.extensions.last().unwrap()).unwrap().id;
    let link = Key::fresh().unwrap();
    for hpke in [false, true] {
        assert!(
            chat.release(&history, &directory, frozen, event, &link, hpke)
                .unwrap()
                .is_none()
        );
    }
    let packet = chat
        .release(&history, &directory, remote, event, &link, true)
        .unwrap()
        .unwrap();
    let (copy, _) = Sealed::receive(
        chat.genesis,
        event,
        &link,
        Some(&secret),
        &packet.packet,
        packet.archive.as_deref(),
    )
    .unwrap();
    assert!(copy.archived());
    let bytes = packet.epoch.unwrap();
    let (grant, _) = verify(EPOCH, &directory.roster, &bytes).unwrap();
    assert_eq!(grant.wraps.len(), 2);
    assert!(grant.key(held, &retired).is_err());
    let key = grant.key(active, &secret).unwrap();
    let (handle, number) = grant.payload.split_first_chunk::<32>().unwrap();
    assert_eq!(key.open_number(chat.genesis, handle, number).unwrap(), 1);
}

#[test]
fn only_opaque_slots_can_differ_from_the_certified_audience() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
    let local = existing_identity(path).unwrap().public();
    let (mut directory, signer) = Directory::load(path, local).unwrap();
    let writer = directory.local_grant(local).unwrap();
    let (guest, _, secret) = invite(&mut directory, &signer, 3);
    let root = SigningKey::from_bytes(&[3; 32]);
    let roster = &directory.roster;
    let frozen = roster
        .append(&account::change(roster, guest, &root))
        .unwrap();
    let rotated = rotate(roster, guest, &root);
    let own = rekey::load(
        path,
        roster,
        &writer,
        roster.history_key(&writer.account).unwrap(),
    )
    .unwrap();

    // Independently sign even the wrong audience and its corresponding
    // wraps. A signature alone must not excuse omissions or substitutions.
    let sign = |view: &Roster, flag: u32, decisions: &[u8], keys: Readers| {
        let audience = Audience::from_readers(keys, std::iter::empty());
        let key = Key::fresh().unwrap();
        let payload = key.seal_index(directory.genesis(), b"index").unwrap();
        let hash = digest(&SHA256, &payload);
        let mut bytes = writer.device.to_vec();
        let frontier = view.history_frontier();
        bytes.extend((flag | u32::try_from(frontier.len()).unwrap()).to_be_bytes());
        bytes.extend(frontier.into_iter().flatten());
        bytes.extend(decisions);
        for (&revision, (_, public)) in &audience.accounts {
            let info = audience.info(KIND, View::of(view), writer.device, revision, hash.as_ref());
            bytes.extend(key.wrap_for(public, &info).unwrap());
        }
        let signature = signed::sign(
            KIND,
            &[
                Bytes(directory.genesis().to_vec()),
                Bytes(view.tip().to_vec()),
                Bytes(audience.root.to_vec()),
                Bytes(digest(&SHA256, &bytes).as_ref().to_vec()),
                Bytes(hash.as_ref().to_vec()),
                Array(vec![]),
                Map(vec![]),
            ],
            &[&signer],
        )
        .unwrap();
        bytes.extend(u16::try_from(signature.len()).unwrap().to_be_bytes());
        bytes.extend(signature);
        bytes.extend(payload);
        bytes
    };
    let include = |key: Id| [&[INCLUDED][..], &key].concat();
    let decisions = include(secret.public());
    let bytes = sign(&frozen, DECISIONS, &decisions, readers(roster));
    let (grant, _) = verify(KIND, &frozen, &bytes).unwrap();
    assert_eq!(grant.wraps.len(), 2);
    assert!(grant.key(guest, &secret).is_err());
    let key = grant.key(writer.account, &own).unwrap();
    assert_eq!(
        *key.open_index(directory.genesis(), grant.payload).unwrap(),
        b"index"
    );
    let start = 36 + frozen.history_frontier().len() * 32;
    for offset in [
        start + 1,
        start + decisions.len(),
        start + decisions.len() + 80,
    ] {
        let mut bad = bytes.clone();
        bad[offset] ^= 1;
        assert!(verify(KIND, &frozen, &bad).is_err());
    }
    let mut wrong = readers(roster);
    wrong.insert(writer.account, Some(secret.public()));
    assert!(verify(KIND, &frozen, &sign(&frozen, DECISIONS, &decisions, wrong)).is_err());
    let mut wrong = readers(roster);
    wrong.insert(guest, Some(own.public()));
    assert!(
        verify(
            KIND,
            &rotated,
            &sign(&rotated, DECISIONS, &include(own.public()), wrong)
        )
        .is_err()
    );
    let mut holds = 1u32.to_be_bytes().to_vec();
    holds.extend(guest);
    for view in [&frozen, &rotated] {
        for (flag, omission) in [(HOLDS, holds.as_slice()), (DECISIONS, &[HELD][..])] {
            let bytes = sign(view, flag, omission, readers(&frozen));
            let (grant, _) = verify(KIND, view, &bytes).unwrap();
            assert!(grant.key(writer.account, &own).is_ok());
            assert!(grant.key(guest, &secret).is_err());
        }
        assert!(verify(KIND, view, &sign(view, 0, &[], readers(&frozen))).is_err());
        assert!(
            verify(
                KIND,
                view,
                &sign(view, HOLDS | DECISIONS, &holds, readers(&frozen))
            )
            .is_err()
        );
    }
    assert!(
        verify(
            KIND,
            &rotated,
            &sign(&rotated, DECISIONS, &[INELIGIBLE], readers(&frozen))
        )
        .is_err()
    );
}
