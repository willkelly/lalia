use super::*;
#[cfg(target_os = "linux")]
mod custody;
use crate::{network_seal::direct::Origin, recovery::Code};
use hegel::{TestCase, generators as gs};
use lalia_core::{
    history::PostGrant,
    history::channel::FileObject,
    roster::{
        Account, Device, Directory,
        direct::{Draft, gaps::Position},
    },
};

const NETWORK: Id = [88; 32];
const HANDLE: Id = [89; 32];

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn grant(view: &Roster, n: u8) -> PostGrant {
    view.active(&key(n + 20).verifying_key().to_bytes())
        .unwrap()
}

fn owner(view: &Roster, n: u8) -> Id {
    view.stable_account(&grant(view, n).account).unwrap()
}

fn stream(view: &Roster, n: u8) -> Stream<'_> {
    Stream::new(view, owner(view, n), grant(view, n).device, HANDLE).unwrap()
}

// Throw away the original history and recipient secrets before the test.
fn fixture() -> (Roster, [Code; 3]) {
    let codes = std::array::from_fn(|_| Code::generate().unwrap());
    let account = |n: u8, devices: &[u8]| {
        let keys: Vec<_> = devices
            .iter()
            .map(|&i| (i, key(i + 20), key(i + 40)))
            .collect();
        let devices: Vec<_> = keys
            .iter()
            .map(|(i, endpoint, signing_key)| Device {
                incarnation: [*i; 32],
                endpoint,
                signing_key,
            })
            .collect();
        let recipients: Vec<_> = devices
            .iter()
            .map(|_| hpke::Secret::generate().unwrap().public())
            .collect();
        let history = hpke::Secret::generate().unwrap();
        let account = Account::certify_recipients(
            NETWORK,
            &key(n),
            &devices,
            None,
            &recipients,
            history.public(),
        )
        .unwrap();
        let (salt, scope) = account.recovery_context(NETWORK).unwrap();
        let keys = codes[usize::from(n - 1)].derive(salt, scope).unwrap();
        let wrap = keys.wrap_checked(salt, scope, &history).unwrap();
        account
            .pin_recovery(
                NETWORK,
                &key(n),
                &keys.signing,
                keys.recipient.public(),
                wrap,
            )
            .unwrap()
    };
    let (pin, directory) =
        Directory::genesis(NETWORK, [91; 32], &key(1), account(1, &[1, 4])).unwrap();
    let view = directory
        .verify(&pin, pin.genesis)
        .unwrap()
        .invite(&key(41), account(2, &[2]))
        .unwrap()
        .invite(&key(41), account(3, &[3]))
        .unwrap();
    (view, codes)
}

fn message(view: &Roster, text: &str) -> Text {
    message_body(view, text, None)
}

fn message_body(view: &Roster, text: &str, file: Option<&FileObject>) -> Text {
    let author = grant(view, 1);
    let wire = view
        .sign_direct_body(
            &view.endpoint(&author.device).unwrap(),
            &key(41),
            owner(view, 2),
            Draft {
                client: "row",
                text,
                created: 42,
                position: Some(Position::first([7; 16])),
            },
            file,
        )
        .unwrap();
    Text {
        origin: Origin::Local,
        revision: author.account,
        device: author.device,
        received: 91,
        wire: wire.into(),
    }
}

#[test]
fn a_private_range_follows_exact_predecessors_across_stores_and_roster_changes() -> io::Result<()> {
    let mut views = range::Views::default();
    let (view, [a, b, c]) = fixture();
    let alice = a.open_history(&view, grant(&view, 1).account)?;
    let bob = b.open_history(&view, grant(&view, 2).account)?;
    let store = c.open_history(&view, grant(&view, 3).account)?;
    let later = view.remove(&key(1), grant(&view, 3).account, &[]).unwrap();
    for (n, keys) in [(1, &alice), (2, &bob)] {
        let signer = key(40 + n);
        let make = |word| {
            let mut text = message(&view, word);
            if n == 2 {
                text.origin = Origin::Remote;
                text.received = -1;
            }
            text
        };
        let first = stream(&view, n);
        let (one, start) = first.seal_next(&signer, &make("start"), None)?;
        let (two, middle) = first.seal_next(&signer, &make("middle"), Some(one))?;
        let (fork, rival) = first.seal_next(&signer, &make("rival"), Some(one))?;
        assert_ne!(two.address, fork.address);
        let (three, end) = stream(&later, n).seal_next(&signer, &make("end"), Some(two))?;
        assert!(views.verify(&view, &end).is_err());
        let head = views.verify(&later, &end)?;
        assert!(views.verify(&view, &end).is_err());
        assert_eq!(head.point, three);
        assert_eq!(head.previous, Some(two));
        assert!(views.open(&later, &end, three, &store[0]).is_err());
        for wrong in [&rival, &start, &end] {
            assert!(views.open(&later, wrong, two, &keys[0]).is_err());
        }
        let mut next = Some(three);
        for (word, wire) in [("end", end), ("middle", middle), ("start", start)] {
            let (post, selection, previous) = views.open(&later, &wire, next.unwrap(), &keys[0])?;
            assert!(post.local_wire().is_none());
            assert_eq!(post.text(), word);
            assert_eq!(selection.incoming, n == 2);
            assert_eq!(selection.received, make(word).received);
            for hidden in [post.event, owner(&view, 3 - n)] {
                assert!(!wire.windows(32).any(|w| w == hidden));
            }
            next = previous;
        }
        assert_eq!(next, None);
        for wrong in [
            range::Point {
                number: u64::MAX,
                ..three
            },
            range::Point { number: 0, ..three },
            range::Point {
                source: range::Source {
                    handle: [0; 32],
                    ..three.source
                },
                ..three
            },
        ] {
            assert!(first.seal_next(&signer, &make("no"), Some(wrong)).is_err());
        }
    }
    Ok(())
}

#[test]
fn even_a_signed_manifest_cannot_relabel_a_sealed_selection() -> io::Result<()> {
    let mut views = range::Views::default();
    let (view, [a, ..]) = fixture();
    let keys = a.open_history(&view, grant(&view, 1).account)?;
    let signer = key(41);
    let stream = stream(&view, 1);
    let (_, wire) = stream.seal_next(&signer, &message(&view, "signed original"), None)?;
    let Array(mut packet) = signed::decode(&wire).unwrap() else {
        unreachable!()
    };
    let Bytes(header) = &packet[4] else {
        unreachable!()
    };
    // A bare directHistory reader cannot interpret this as an ordinary copy.
    assert!(
        signed::verify(header, &[stream.signer], &[])
            .unwrap()
            .fields()
            .is_none()
    );
    let record = signed::verify(header, &[stream.signer], &[range::FEATURE]).unwrap();
    let fields = record.fields().unwrap().to_vec();
    let Map(extra) = &fields[5] else {
        unreachable!()
    };
    let Array(position) = &extra[0].1 else {
        unreachable!()
    };
    let mut relabel = |number, previous, required, selection| {
        let mut changed = fields.clone();
        changed[4] = required;
        changed[5] = Map(vec![(
            range::FEATURE.into(),
            Array(vec![Unsigned(number), previous, selection]),
        )]);
        packet[4] = Bytes(signed::sign(KIND, &changed, &[&signer]).unwrap());
        signed::encode(&Array(packet.clone())).unwrap()
    };
    for (number, previous, required, selection) in [
        (0, Value::Null, fields[4].clone(), position[2].clone()),
        (1, bytes(HANDLE), fields[4].clone(), position[2].clone()),
        (2, Value::Null, fields[4].clone(), position[2].clone()),
        (1, Value::Null, Array(vec![]), position[2].clone()),
        (1, Value::Null, fields[4].clone(), Bytes(vec![])),
    ] {
        assert!(
            views
                .verify(&view, &relabel(number, previous, required, selection))
                .is_err()
        );
    }
    let changed = relabel(2, bytes(HANDLE), fields[4].clone(), position[2].clone());
    let point = views.verify(&view, &changed)?.point;
    assert!(views.open(&view, &changed, point, &keys[0]).is_err());
    Ok(())
}

#[test]
fn both_private_ranges_recover_a_file_without_giving_the_store_a_locator() -> io::Result<()> {
    let (view, [a, b, c]) = fixture();
    let mut views = range::Views::default();
    let file = FileObject {
        ciphertext: [72; 32],
        size: 42,
        key: [73; 32],
    };
    let name = "rehearsal.png";
    let mut text = message_body(&view, name, Some(&file));
    let store = c.open_history(&view, grant(&view, 3).account)?;
    for (n, code) in [(1, a), (2, b)] {
        if n == 2 {
            text.origin = Origin::Courier;
        }
        let keys = code.open_history(&view, grant(&view, n).account)?;
        let (point, wire) = stream(&view, n).seal_next(&key(40 + n), &text, None)?;
        assert!(views.open(&view, &wire, point, &store[0]).is_err());
        let (post, selection, _) = views.open(&view, &wire, point, &keys[0])?;
        for hidden in [name.as_bytes(), &file.ciphertext, &file.key, &post.event] {
            assert!(!wire.windows(hidden.len()).any(|w| w == hidden));
        }
        assert_eq!(selection.incoming, n == 2);
        assert_eq!(post.file(), Some(&file));
        assert_eq!(post.text(), name);
        assert!(post.local_wire().is_none());
    }
    Ok(())
}

#[test]
fn only_the_owning_code_opens_each_copy_without_a_live_delivery_packet() -> io::Result<()> {
    let (view, [a, b, c]) = fixture();
    let content = "retained long after courier expiry • 你好";
    let mut text = message(&view, content);
    let (outgoing, sent) = stream(&view, 1).seal(&key(41), &text)?;
    text.origin = Origin::Courier;
    text.received = 104;
    let (incoming, accepted) = stream(&view, 2).seal(&key(42), &text)?;
    assert_ne!(outgoing.body, incoming.body);
    assert_ne!(sent.address, accepted.address);
    assert_eq!(sent.event, accepted.event);
    assert!(!sent.incoming && accepted.incoming);
    assert_eq!((sent.received, accepted.received), (91, 104));

    // The storage peer can reconstruct the view and check both outer
    // statements without learning the original event or the other party.
    let public = view.history_view(&view.history_frontier()).unwrap();
    let alice = a.open_history(&public, grant(&public, 1).account)?;
    let bob = b.open_history(&public, grant(&public, 2).account)?;
    let store = c.open_history(&public, grant(&public, 3).account)?;
    for (n, object, selection, own, other) in [
        (1, outgoing, sent, &alice[0], &bob[0]),
        (2, incoming, accepted, &bob[0], &alice[0]),
    ] {
        let stream = stream(&public, n);
        let verified = stream.verify(&object)?;
        assert_eq!(verified.address(), selection.address);
        for part in [&object.header, &object.body] {
            for hidden in [content.as_bytes(), &selection.event, &owner(&public, 3 - n)] {
                assert!(!part.windows(hidden.len()).any(|w| w == hidden));
            }
        }
        for wrong in [other, &store[0]] {
            assert!(verified.open(wrong, selection).is_err());
        }
        let post = verified.open(own, selection)?;
        assert_eq!(post.text(), content);
        assert_eq!(post.event, sent.event);
        assert_eq!(post.position, Some(Position::first([7; 16])));
        assert!(post.local_wire().is_none());
        for wrong in [
            Selection {
                address: [0; 32],
                ..selection
            },
            Selection {
                event: [0; 32],
                ..selection
            },
            Selection {
                received: 0,
                ..selection
            },
            Selection {
                incoming: !selection.incoming,
                ..selection
            },
        ] {
            assert!(verified.open(own, wrong).is_err());
        }
    }
    Ok(())
}

#[test]
fn issuer_and_author_are_distinct_and_the_frontier_is_exact() -> io::Result<()> {
    let (view, [a, ..]) = fixture();
    let mut text = message(&view, "a mirrored original");
    let sibling = stream(&view, 4);
    assert!(sibling.seal(&key(44), &text).is_err());
    text.origin = Origin::Mirror;
    assert!(sibling.seal(&key(41), &text).is_err());
    assert!(stream(&view, 1).seal(&key(41), &text).is_err());
    assert!(stream(&view, 3).seal(&key(43), &text).is_err());
    let (object, selection) = sibling.seal(&key(44), &text)?;
    assert!(stream(&view, 1).verify(&object).is_err());
    let wrong = Stream::new(&view, sibling.owner, sibling.issuer, [1; 32]).unwrap();
    assert!(wrong.verify(&object).is_err());
    assert!(Stream::new(&view, owner(&view, 2), sibling.issuer, HANDLE).is_none());
    let later = view.remove(&key(1), grant(&view, 3).account, &[]).unwrap();
    assert!(stream(&later, 4).verify(&object).is_err());
    assert!(Stream::new(&later, owner(&view, 3), grant(&view, 3).device, HANDLE).is_none());
    let historical = later.history_view(&view.history_frontier()).unwrap();
    let keys = a.open_history(&later, grant(&later, 4).account)?;
    let post = stream(&historical, 4)
        .verify(&object)?
        .open(&keys[0], selection)?;
    assert_eq!(post.device, grant(&view, 1).device);
    assert_ne!(post.device, sibling.issuer);
    Ok(())
}

#[test]
fn a_valid_outer_signature_cannot_replace_the_inner_proof() -> io::Result<()> {
    let (view, [_, b, _]) = fixture();
    let stream = stream(&view, 2);
    let mut text = message(&view, "check the author");
    text.origin = Origin::Remote;
    let (original, expected) = stream.seal(&key(42), &text)?;
    let history = b.open_history(&view, grant(&view, 2).account)?;
    let verified = stream.verify(&original)?;
    let content_key = Key::unwrap_for(&history[0], &verified.info, &verified.wrap)?;
    let clear = content_key.decrypt(stream.aad()?, &original.body)?;
    assert_eq!(unpad(&clear[PREFIX - 2..]), Some(&*text.wire));
    let reseal = |changed: &[u8]| -> io::Result<Object> {
        let body = content_key.encrypt(stream.aad()?, changed)?;
        let ([scope, length, digest], info) = stream.commitment(&body)?;
        let wrap = content_key.wrap_for(&stream.generation, &info)?;
        let fields = [
            scope,
            length,
            digest,
            Bytes(wrap.to_vec()),
            Array(vec![]),
            Map(vec![]),
        ];
        let header = signed::sign(KIND, &fields, &[&key(42)]).unwrap();
        Ok(Object { header, body })
    };
    // Only the issuer attests to `received`. Even if its private manifest
    // agrees, it cannot change the signed role, event, author or text.
    // A storage peer cannot make this distinction.
    for index in [
        0,
        1,
        33,
        65,
        PREFIX - 1,
        PREFIX + text.wire.len() - 1,
        clear.len() - 1,
    ] {
        let mut changed = clear.clone();
        changed[index] ^= 1;
        let mut selection = expected;
        if index == 0 {
            selection.incoming = false;
        } else if index == 65 {
            selection.event[0] ^= 1;
        }
        let object = reseal(&changed)?;
        let checked = stream.verify(&object)?;
        selection.address = checked.address();
        assert!(
            checked.open(&history[0], selection).is_err(),
            "offset {index}"
        );
    }
    let mut direction = clear.clone();
    direction[0] = 2;
    let mut oversized = clear.clone();
    oversized.resize(PREFIX + 4096, 0);
    for changed in [direction, oversized] {
        let object = reseal(&changed)?;
        let checked = stream.verify(&object)?;
        let selection = Selection {
            address: checked.address(),
            ..expected
        };
        assert!(checked.open(&history[0], selection).is_err());
    }
    let mut trailing = clear;
    trailing.push(0);
    let object = reseal(&trailing)?;
    assert!(!valid_lengths(object.header.len(), object.body.len()));
    assert!(stream.verify(&object).is_err());
    Ok(())
}

#[test]
fn signed_extensions_are_preserved_and_required_features_fail_closed() -> io::Result<()> {
    let (view, [a, ..]) = fixture();
    let stream = stream(&view, 1);
    let (mut object, mut selection) = stream.seal(&key(41), &message(&view, "extensions"))?;
    let record = signed::verify(&object.header, &[stream.signer], &[]).unwrap();
    let mut fields = record.fields().unwrap().to_vec();
    fields[5] = Map(vec![("future".into(), Unsigned(8))]);
    object.header = signed::sign(KIND, &fields, &[&key(41)]).unwrap();
    let keys = a.open_history(&view, grant(&view, 1).account)?;
    let verified = stream.verify(&object)?;
    assert!(verified.open(&keys[0], selection).is_err());
    selection.address = verified.address();
    assert_eq!(verified.open(&keys[0], selection)?.text(), "extensions");
    fields[4] = Array(vec![Value::Text("future".into())]);
    object.header = signed::sign(KIND, &fields, &[&key(41)]).unwrap();
    assert!(matches!(stream.verify(&object), Err(e) if e.kind() == io::ErrorKind::Unsupported));
    Ok(())
}

#[hegel::test]
fn either_role_survives_forwarding_but_not_a_changed_byte(tc: TestCase) {
    static FIXTURE: std::sync::OnceLock<(Roster, [hpke::Secret; 2])> = std::sync::OnceLock::new();
    let (view, keys) = FIXTURE.get_or_init(|| {
        let (view, [a, b, _]) = fixture();
        let open = |code: Code, n| {
            code.open_history(&view, grant(&view, n).account)
                .unwrap()
                .pop()
                .unwrap()
        };
        let keys = [open(a, 1), open(b, 2)];
        (view, keys)
    });
    let mut content = format!("x{}", tc.draw(gs::text().max_size(100)));
    let size = tc.draw(gs::integers::<usize>().max_value(16_384));
    content.push_str(&"x".repeat(size.saturating_sub(content.len())));
    let mut text = message(view, &content);
    let incoming = tc.draw(gs::booleans());
    if incoming {
        text.origin = Origin::Remote;
    }
    text.received = tc.draw(gs::integers::<i64>());
    let n = 1 + u8::from(incoming);
    let stream = stream(view, n);
    let (mut object, selection) = stream.seal(&key(n + 40), &text).unwrap();
    let opened = stream
        .verify(&object)
        .unwrap()
        .open(&keys[usize::from(incoming)], selection)
        .unwrap();
    assert_eq!(opened.text(), content);
    assert_eq!(selection.received, text.received);
    let change = |part: &mut [u8]| {
        let i = tc.draw(gs::integers::<usize>().max_value(part.len() - 1));
        part[i] ^= tc.draw(gs::integers::<u8>().min_value(1));
    };
    change(&mut object.header);
    assert!(stream.verify(&object).is_err());
    let (mut object, _) = stream.seal(&key(n + 40), &text).unwrap();
    change(&mut object.body);
    assert!(stream.verify(&object).is_err());
}
