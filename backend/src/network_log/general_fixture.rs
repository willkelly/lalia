//! Signed General forks, late contradictions and unsupported siblings.
//! Shared by the legacy replay oracle and its SQL replacement.
use lalia_core::{
    Envelope, GENERAL_CHAT,
    history::channel::General,
    roster::{Account, Device, Directory, Roster},
    signed::{
        self, SigningKey,
        Value::{self, Array, Bytes, Text, Unsigned},
    },
};

pub(super) fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

pub(super) fn account(n: u8) -> Account {
    Account::certify(
        [91; 32],
        &key(n),
        &[Device {
            incarnation: [n; 32],
            endpoint: &key(n + 20),
            signing_key: &key(n + 40),
        }],
    )
    .unwrap()
}

pub(super) fn founder() -> Roster {
    let (pin, directory) = Directory::genesis([91; 32], [92; 32], &key(1), account(1)).unwrap();
    directory.verify(&pin, pin.genesis).unwrap()
}

pub(super) fn roster() -> Roster {
    founder().invite(&key(41), account(2)).unwrap()
}

pub(super) fn remove(base: &Roster, name: &str, n: usize) -> (Roster, Vec<Vec<u8>>) {
    let mut writer = General::open(base).unwrap();
    let mut posts = vec![];
    for i in 0..n {
        let wire = post(&writer, base, 2, &format!("{name}-{i}"));
        writer.restore(&wire, 10).unwrap().install();
        posts.push(wire);
    }
    let guest = base.active(&key(22).verifying_key().to_bytes()).unwrap();
    let (tips, _) = base
        .removal_heads(guest.account, &[writer.history()], None)
        .unwrap();
    assert_eq!(tips.len(), 1);
    (base.remove(&key(1), guest.account, &tips).unwrap(), posts)
}

// A detached tip claims a parent at sequence two. The real packet
// either has the wrong admission for this cut or is at sequence one.
pub(super) fn disputed_parents() -> impl Iterator<Item = (Roster, [Vec<u8>; 3])> {
    let left = roster();
    let right = founder()
        .invite(&key(41), account(3))
        .unwrap()
        .invite(&key(43), account(2))
        .unwrap();
    let author = left.active(&key(22).verifying_key().to_bytes()).unwrap();
    let other = right.active(&key(22).verifying_key().to_bytes()).unwrap();
    assert_eq!(author.device, other.device);
    assert_ne!(author.membership, other.membership);
    let (_, posts) = remove(&left, "path", 3);
    let foreign = resign(&posts[1], 42, |fields| {
        fields[2] = Bytes(other.membership.to_vec())
    });
    let verifier = General::open(&left.merge(right.directory()).unwrap()).unwrap();
    [foreign, posts[0].clone()].into_iter().map(move |middle| {
        let named = verifier.inspect(&middle).unwrap().event;
        let tip = resign(&posts[2], 42, |fields| {
            fields[6] = Array(vec![Bytes(named.to_vec()), Unsigned(2)]);
        });
        let mut witness = General::open(&left).unwrap();
        witness.restore(&tip, 11).unwrap().install();
        let (heads, _) = left
            .removal_heads(author.account, &[witness.history()], None)
            .unwrap();
        assert_eq!(heads.len(), 1);
        let cut = left
            .remove(&key(1), author.account, &heads)
            .unwrap()
            .merge(right.directory())
            .unwrap();
        (cut, [posts[0].clone(), middle, tip])
    })
}

pub(super) fn post(room: &General, roster: &Roster, n: u8, id: &str) -> Vec<u8> {
    let author = roster
        .active(&key(n + 20).verifying_key().to_bytes())
        .unwrap();
    room.compose(
        roster,
        &author,
        &key(n + 40),
        &Envelope {
            id: id.into(),
            chat: GENERAL_CHAT.into(),
            text: "synthetic general record".into(),
            ts: Some(10),
            reply: None,
            extensions: Default::default(),
        },
    )
    .unwrap()
}

pub(super) fn amend(wire: &[u8], change: impl FnOnce(&mut [Value])) -> Vec<u8> {
    resign(wire, 41, change)
}

pub(crate) fn resign(wire: &[u8], signer: u8, change: impl FnOnce(&mut [Value])) -> Vec<u8> {
    let Array(mut parts) = signed::decode(wire).unwrap() else {
        unreachable!()
    };
    let Bytes(record) = &mut parts[1] else {
        unreachable!()
    };
    let author = key(signer);
    let verified = signed::verify(record, &[author.verifying_key().to_bytes()], &[]).unwrap();
    let mut fields = verified.fields().unwrap().to_vec();
    change(&mut fields);
    *record = signed::sign(verified.kind(), &fields, &[&author]).unwrap();
    signed::encode(&Array(parts)).unwrap()
}

pub(super) fn branch(roster: &Roster) -> Vec<Vec<u8>> {
    let mut room = General::open(roster).unwrap();
    let first = post(&room, roster, 1, "first");
    let parent = room.inspect(&first).unwrap().event;
    room.restore(&first, 10).unwrap().install();
    let second = post(&room, roster, 1, "second");
    let lie = amend(&second, |f| {
        f[6] = Array(vec![Bytes(parent.to_vec()), Unsigned(7)]);
        f[8] = Unsigned(8);
    });
    let guest = roster.active(&key(22).verifying_key().to_bytes()).unwrap();
    let twin = amend(&second, |f| {
        f[7] = Array(vec![Array(vec![
            Bytes(guest.device.to_vec()),
            Unsigned(1),
            Bytes(parent.to_vec()),
            Unsigned(1),
        ])]);
    });
    let opaque = amend(&second, |f| f[11] = Array(vec![Text("future".into())]));
    let mut writer = General::open(roster).unwrap();
    writer.restore(&lie, 10).unwrap().install();
    let observation = post(&writer, roster, 2, "knowledge");
    let child = post(&writer, roster, 1, "child");
    writer.restore(&child, 10).unwrap().install();
    let grandchild = post(&writer, roster, 1, "grandchild");
    vec![
        first,
        second.clone(),
        lie,
        child,
        grandchild,
        observation,
        twin,
        opaque,
        second,
    ]
}
