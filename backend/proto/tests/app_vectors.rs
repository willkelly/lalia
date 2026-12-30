//! Literal inputs are independent of both the reader and writer.
#![cfg(feature = "keys")]

use hegel::{TestCase, generators as gs};
use lalia_contract::{
    CommandActor, CommandContext, CommandTarget, DecideResult, EventKey, FeatureDef, ItemEntry,
    default_item_key,
};
use lalia_features::AppFeature;
use lalia_features::app::{AppAction, AppCommand, AppRefuse};
use lalia_proto::app::{Body, Cause, Operation, Read, Root, read};
use lalia_proto::chat::{AuthorId, Count};
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash, EventId, MemberId};
use lalia_proto::wire::encode;

// Stamp 1000, publisher 0x11 repeated, package "list", format 1, kind 2.
const HEAD: &str = concat!(
    "001903e8025824",
    "1111111111111111111111111111111111111111111111111111111111111111",
    "6c6973740301040205"
);
const REFERENCE: &str = concat!(
    "0684",
    "58200000000000000000000000000000000000000000000000000000000000000000",
    "58202222222222222222222222222222222222222222222222222222222222222222",
    "5033333333333333333333333333333333",
    "58204444444444444444444444444444444444444444444444444444444444444444"
);

fn bytes(value: &str) -> Vec<u8> {
    hex::decode(value).unwrap()
}

fn reference() -> Root {
    Root {
        audience: AudienceId::from_bytes([0; 32]),
        device: DeviceId::from_bytes([0x22; 32]),
        event: EventId::from_bytes([0x33; 16]),
        hash: EntryHash::from_bytes([0x44; 32]),
    }
}

#[test]
fn older_dated_edit_preserves_the_rest_of_the_signed_event() {
    use lalia_proto::app::dated::{BODY_LIMIT, Entry, Interval, bounds, draft};

    assert_eq!(Body::encode(&[0; BODY_LIMIT], &[]).unwrap().len(), 1024);
    let day = Interval {
        all_day: true,
        start: -1,
        end: 0,
    };
    // Three fields, the third with a longer text header. The event also
    // carries a map and a tag after the fields. Keep their exact bytes.
    let raw = bytes("86f520008361416142780143a10182f4f6c001");
    let old = Entry::read(&raw, 2).unwrap();
    assert_eq!(old.fields, ["A", "B"]);
    assert_eq!(old.interval, day);
    let changed = draft(day, &["D", "E"], Some(&old)).unwrap();
    assert_eq!(changed, bytes("86f520008361446145780143a10182f4f6c001"));
    assert_eq!(
        Entry::read(&changed, 4).unwrap().fields,
        ["D", "E", "C", ""]
    );
    assert!(draft(day, &["D"], Some(&old)).is_none());
    for n in 0..raw.len() {
        assert_eq!(bounds(&raw[..n]), None);
    }
    for bad in [
        "84f520008000",
        "85f5200080ff",
        "84f520008102",
        "84f5000080",
        "84f5010080",
    ] {
        assert_eq!(bounds(&bytes(bad)), None, "{bad}");
    }
    let text = "é".repeat((BODY_LIMIT - 8) / 2) + "x";
    let exact = draft(day, &[&text], None).unwrap();
    assert_eq!(exact.len(), BODY_LIMIT);
    assert_eq!(bounds(&exact), Some(day));
    assert_eq!(
        bounds(&draft(day, &[&format!("{text}a")], None).unwrap()),
        None
    );
}

#[test]
fn dated_bounds_are_half_open_and_never_wrap_at_year_limits() {
    use lalia_proto::app::dated::Interval;

    for (all_day, unit) in [(true, 1), (false, 86_400_000)] {
        let span = |start, end| Interval {
            all_day,
            start,
            end,
        };
        let first = -719_162 * unit;
        let last = 2_932_897 * unit - 1;
        assert!(span(first, last).valid());
        for bad in [
            span(first - 1, last),
            span(first, last + 1),
            span(i64::MIN, i64::MAX),
        ] {
            assert!(!bad.valid());
        }
        let month = span(0, 31 * unit);
        assert!(month.overlaps(span(-unit, month.end + unit)));
        assert!(month.overlaps(span(-unit, 1)));
        assert!(!month.overlaps(span(-unit, 0)));
        assert!(!month.overlaps(span(month.end, month.end + 1)));
        assert!(!month.overlaps(Interval {
            all_day: !all_day,
            ..month
        }));
    }
}

#[test]
fn exact_root_or_no_reference() {
    let package = [[0x11; 32].as_slice(), b"list"].concat();
    let root = reference();
    for (map, tail, reference) in [("a5", "", None), ("a6", REFERENCE, Some(root))] {
        let raw = bytes(&format!("{map}{HEAD}42ff00{tail}"));
        let expected = Operation {
            stamp_ms: 1000,
            package: &package,
            format: 1,
            kind: 2,
            body: &[255, 0],
            root: reference,
            cause: None,
        };
        assert_eq!(read(&raw), Read::Known(expected), "exact reference");
        for end in 0..raw.len() {
            assert!(matches!(read(&raw[..end]), Read::Damaged(_)), "short {end}");
        }
        let mut extra = raw;
        extra.push(0);
        assert_eq!(read(&extra), Read::Damaged(None), "trailing byte");
    }
}

fn command(action: AppAction) -> AppCommand {
    AppCommand {
        package: [[0x11; 32].as_slice(), b"list"].concat(),
        format: 1,
        cause: Cause::Click,
        action,
    }
}

fn original() -> AppCommand {
    command(AppAction::Record {
        root: None,
        kind: 0,
        data: vec![],
        links: vec![],
    })
}

#[test]
fn links_are_inside_the_budget_and_never_replace_the_group() {
    let links: Vec<_> = (1..=8)
        .map(|n| Root {
            event: [n; 16].into(),
            ..reference()
        })
        .collect();
    let data = [0xff, 0, 0x80];
    let literal = bytes(&format!("8243ff008081{}", &REFERENCE[2..]));
    assert_eq!(Body::encode(&data, &[reference()]).unwrap(), literal);
    assert_eq!(Body::read(&literal).unwrap().links, [reference()]);
    for n in 0..=8 {
        let size = Body::data_limit(n);
        assert_eq!(
            Body::encode(&vec![0; size], &links[..n]).unwrap().len(),
            1024
        );
        assert!(Body::encode(&vec![0; size + 1], &links[..n]).is_none());
    }
    let bytes = Body::encode(&data, &links).unwrap();
    assert_eq!(
        Body::read(&bytes),
        Some(Body {
            data: &data,
            links: links.clone()
        })
    );
    assert_eq!(Body::read(&bytes[..bytes.len() - 1]), None);
    assert_eq!(Body::read(&[bytes.as_slice(), &[0]].concat()), None);
    assert_eq!(Body::read(&[0x82, 0x40, 0x81, 0x80]), None);
    assert_eq!(Body::encode(&[], &[reference(); 9]), None);
    assert_eq!(Body::read(&[0x82, 0x40, 0x89]), None);
    assert_eq!(Body::encode(&[0; 1019], &[]).unwrap().len(), 1024);
    assert_eq!(Body::encode(&[0; 1020], &[]), None);
    assert_eq!(Body::encode(&[0; 100], &links), None);
    let record = |links| {
        command(AppAction::Record {
            root: Some(reference()),
            kind: 47,
            data: data.to_vec(),
            links,
        })
    };
    let cmd = record(links.clone());
    assert_eq!(
        AppFeature::command_originals(&cmd),
        [&[reference()][..], &links].concat()
    );
    let mut other = links;
    other[0].hash = [9; 32].into();
    assert_ne!(
        AppFeature::command_fingerprint(&cmd),
        AppFeature::command_fingerprint(&record(other))
    );
}

#[test]
fn one_click_writes_one_quiet_item() {
    let root = reference();
    let actor = CommandActor {
        author: AuthorId::Member(MemberId::from_bytes([8; 32])),
        device: root.device,
        event_key: EventKey::of(&[9; 32]),
        action_id: "one".into(),
    };
    let context = CommandContext {
        originals: vec![],
        actor: &actor,
        stamp_ms: 1000,
        sent_ms: 900,
        count: None,
    };
    let start = original();
    assert!(start.action.starts());
    assert!(AppFeature::command_originals(&start).is_empty());
    assert_eq!(AppFeature::command_op(&start), "app");
    assert!(matches!(
        AppFeature::command_target(&start),
        CommandTarget::New { .. }
    ));
    let start_bytes = bytes(&format!("a6{}43824080182000", HEAD.replace("0402", "0400")));
    let linked = command(AppAction::Record {
        root: None,
        kind: 42,
        data: vec![1],
        links: vec![root],
    });
    assert!(linked.action.starts());
    let decide = |originals| {
        AppFeature::decide(
            None,
            None,
            &CommandContext {
                originals,
                ..context.clone()
            },
            &linked,
        )
    };
    assert!(matches!(
        decide(vec![start_bytes.clone()]),
        DecideResult::Write(_)
    ));
    let other_format = bytes(&hex::encode(&start_bytes).replacen("0301", "0307", 1));
    assert!(matches!(decide(vec![other_format]), DecideResult::Write(_)));
    assert_eq!(decide(vec![]), DecideResult::Refuse(AppRefuse::Unavailable));
    let mut foreign = start_bytes.clone();
    foreign[8] ^= 1;
    assert_eq!(
        decide(vec![foreign]),
        DecideResult::Refuse(AppRefuse::Unavailable)
    );
    assert_eq!(
        AppFeature::decide(None, None, &context, &start),
        DecideResult::Write(start_bytes.clone())
    );
    let parent = AppFeature::start(Some(&ItemEntry {
        device: root.device,
        event_id: root.event,
        author: actor.author,
        stamp_ms: 1000,
        nr: 1,
        payload: &start_bytes,
        decoded: (),
    }))
    .unwrap();
    let link = Root {
        event: EventId::from_bytes([0x55; 16]),
        ..root
    };
    let link_bytes = REFERENCE[2..].replace(&"33".repeat(16), &"55".repeat(16));
    let change = bytes(&format!(
        "a6{}468243ff008080{REFERENCE}",
        HEAD.replace("0402", "0401")
    ));
    assert_eq!(
        decide(vec![change.clone()]),
        DecideResult::Refuse(AppRefuse::Unavailable),
        "a change cannot serve as a linked original"
    );
    for (kind, encoded_kind, data, links, body) in [
        (
            1,
            "01",
            vec![0xff, 0, 0x80],
            vec![],
            "468243ff008080".to_owned(),
        ),
        (
            2,
            "02",
            vec![0],
            vec![link],
            format!("587c82410081{link_bytes}"),
        ),
        (
            2,
            "02",
            vec![1],
            vec![link],
            format!("587c82410181{link_bytes}"),
        ),
        (
            u32::MAX,
            "1affffffff",
            vec![],
            vec![link],
            format!("587b824081{link_bytes}"),
        ),
    ] {
        let cmd = command(AppAction::Record {
            root: Some(root),
            kind,
            data,
            links,
        });
        assert!(!cmd.action.starts());
        let head = HEAD.replace("0402", &format!("04{encoded_kind}"));
        let raw = bytes(&format!("a7{head}{body}{REFERENCE}182000"));
        let mut context = context.clone();
        context.originals.push(start_bytes.clone());
        if kind == 1 {
            assert_eq!(AppFeature::command_originals(&cmd), vec![root]);
        } else {
            assert_eq!(AppFeature::command_originals(&cmd), vec![root, link]);
            context.originals.push(start_bytes.clone());
        }
        assert_eq!(AppFeature::command_op(&cmd), "app");
        assert_eq!(
            AppFeature::command_target(&cmd),
            CommandTarget::NewOn(default_item_key(root.device, root.event))
        );
        assert_eq!(
            AppFeature::decide(Some(&parent), None, &context, &cmd),
            DecideResult::Write(raw)
        );
        assert_eq!(
            AppFeature::decide(None, None, &context, &cmd),
            DecideResult::Refuse(AppRefuse::Unavailable)
        );
        for index in 0..context.originals.len() {
            let original = hex::encode(&context.originals[index]);
            for bad in [
                original.replacen("6c697374", "6d697374", 1),
                hex::encode(&change),
                if index == 0 {
                    original.replacen("0301", "0302", 1)
                } else {
                    // A known operation with a malformed link envelope.
                    original.replacen("43824080", "43824081", 1)
                },
            ] {
                let mut changed = context.clone();
                changed.originals[index] = bytes(&bad);
                assert_eq!(
                    AppFeature::decide(Some(&parent), None, &changed, &cmd),
                    DecideResult::Refuse(AppRefuse::Unavailable),
                    "wrong original {index}: {bad}"
                );
            }
        }
    }
    let triggered = AppCommand {
        cause: Cause::Trigger,
        ..start.clone()
    };
    assert_eq!(
        AppFeature::decide(None, None, &context, &triggered),
        DecideResult::Refuse(AppRefuse::Unavailable)
    );
    let counted = CommandContext {
        count: Some(Count { now: 1, prev: 0 }),
        ..context
    };
    assert_eq!(
        AppFeature::decide(None, None, &counted, &start),
        DecideResult::Refuse(AppRefuse::Unavailable)
    );
}

#[test]
fn exact_references_and_cause_belong_to_the_fingerprint() {
    let first = reference();
    let link = Root {
        event: EventId::from_bytes([0x55; 16]),
        ..first
    };
    let replaced = |id: Root| Root {
        hash: EntryHash::from_bytes([0x99; 32]),
        ..id
    };
    let set = |root, link, value| {
        command(AppAction::Record {
            root: Some(root),
            kind: 2,
            data: vec![value],
            links: vec![link],
        })
    };
    let fingerprint = |cmd: &AppCommand| AppFeature::command_fingerprint(cmd).unwrap();
    for cmd in [original(), set(first, link, 1)] {
        let original = fingerprint(&cmd);
        let mut changed = cmd.clone();
        changed.cause = Cause::Trigger;
        assert_ne!(fingerprint(&changed), original, "cause");
        changed = cmd.clone();
        changed.package[0] ^= 1;
        assert_ne!(fingerprint(&changed), original, "publisher");
        changed = cmd.clone();
        changed.format += 1;
        assert_ne!(fingerprint(&changed), original, "format");
    }
    let original = fingerprint(&set(first, link, 1));
    assert_ne!(
        fingerprint(&set(replaced(first), link, 1)),
        original,
        "root hash"
    );
    assert_ne!(
        fingerprint(&set(first, replaced(link), 1)),
        original,
        "link hash"
    );
    assert_ne!(fingerprint(&set(first, link, 0)), original, "data");
}

#[test]
fn the_encoded_body_including_links_must_fit() {
    let record = |links, size| {
        command(AppAction::Record {
            root: None,
            kind: 1,
            data: vec![0xff; size],
            links,
        })
    };
    assert_eq!(record(vec![], 1019).body().unwrap().len(), 1024);
    assert_eq!(record(vec![reference()], 899).body().unwrap().len(), 1024);
    for cmd in [
        record(vec![], 1020),
        record(vec![reference()], 900),
        record(vec![reference(); 9], 0),
    ] {
        assert_eq!(cmd.body(), Err(AppRefuse::TooLarge));
        assert_eq!(
            AppFeature::command_fingerprint(&cmd),
            Err(AppRefuse::TooLarge)
        );
    }
}

#[test]
fn cause_is_an_optional_unsigned_statement_even_on_an_original() {
    let head = HEAD.replace("0402", "0400");
    for (value, cause) in [
        ("00", Some(Cause::Click)),
        ("01", Some(Cause::Trigger)),
        ("02", None),
        ("20", None),
        ("f6", None),
        ("f5", None),
        ("6130", None),
        ("8100", None),
        ("1bffffffffffffffff", None),
    ] {
        let raw = bytes(&format!("a6{head}401820{value}"));
        let Read::Known(op) = read(&raw) else {
            panic!("ignored cause changed the operation: {value}");
        };
        assert_eq!(op.cause, cause, "{value}");
        if cause.is_some() {
            assert_eq!(encode(&op).unwrap(), raw);
        }
    }
}

#[test]
fn ambiguous_or_malformed_fields_never_become_roots() {
    for tail in ["06f6", "0680", "0600", "068400000000"] {
        let raw = bytes(&format!("a6{HEAD}40{tail}"));
        assert_eq!(read(&raw), Read::Damaged(Some(1000)), "bad tuple {tail}");
    }
    for tail in ["0001", "0540", "2000", "616100", "182000182001"] {
        let raw = bytes(&format!("bf{HEAD}40{tail}ff"));
        assert_eq!(read(&raw), Read::Damaged(None), "invalid map {tail}");
    }
    for bad in ["ff", "81ff", "a100ff", "bf00ff", "9fc0ffff", "f81f"] {
        let invalid = bytes(&format!("a6{HEAD}401820{bad}"));
        assert_eq!(read(&invalid), Read::Damaged(None), "bad value {bad}");
    }
    for good in ["f820", "9fbf0102ffff", "bf00c08101ff", "81bf0041ffff"] {
        let raw = bytes(&format!("a6{HEAD}401820{good}"));
        assert!(matches!(read(&raw), Read::Known(_)), "valid value {good}");
    }
    let valid = bytes(&format!("bf{HEAD}40182001ff"));
    assert!(matches!(read(&valid), Read::Known(_)));
    for (old, new) in [
        ("582000", "581f"),
        ("582022", "581f"),
        ("5033", "4f"),
        ("582044", "581f"),
    ] {
        let bad = REFERENCE.replacen(old, new, 1);
        let raw = bytes(&format!("a6{HEAD}40{bad}"));
        assert_eq!(read(&raw), Read::Damaged(Some(1000)), "reference {old}");
    }
    let long = REFERENCE.replacen("0684", "0685", 1);
    let raw = bytes(&format!("a6{HEAD}40{long}f6"));
    assert_eq!(read(&raw), Read::Damaged(Some(1000)), "fifth element");
    for bad in ["List", "1ist", "li/t", "lis.", "lIst"] {
        let name = HEAD.replace("6c697374", &hex::encode(bad));
        let raw = bytes(&format!("a5{name}40"));
        assert_eq!(read(&raw), Read::Damaged(Some(1000)), "package {bad}");
    }
}

#[test]
fn each_field_has_its_own_type_and_limits() {
    for (old, new) in [
        ("1903e8", "1bffffffffffffffff"),
        ("1903e8", "f6"),
        ("0301", "0320"),
        ("0301", "031b0000000100000000"),
        ("0402", "0420"),
        ("0402", "041b0000000100000000"),
        ("0540", "0560"),
    ] {
        let raw = format!("a5{HEAD}40").replacen(old, new, 1);
        assert!(matches!(read(&bytes(&raw)), Read::Damaged(_)), "{old}");
    }
    let fields = ["0001", &HEAD[8..HEAD.len() - 10], "0301", "0402", "0540"];
    for missing in fields {
        let raw = fields.concat().replacen(missing, "", 1);
        let raw = bytes(&format!("a4{raw}"));
        assert!(matches!(read(&raw), Read::Damaged(_)), "missing {missing}");
    }
    for n in [31, 32, 33, 64, 65] {
        let mut raw = bytes("a5000102");
        raw.extend(encode(&minicbor::bytes::ByteVec::from(vec![b'a'; n])).unwrap());
        raw.extend(bytes("030104020540"));
        assert_eq!(matches!(read(&raw), Read::Known(_)), (33..=64).contains(&n));
    }
}

#[hegel::test]
fn opaque_bodies_and_future_fields(tc: TestCase) {
    let n = tc.draw(gs::integers::<usize>().max_value(2048));
    let byte = tc.draw(gs::integers::<u8>());
    let body = vec![byte; n];
    let mut raw = bytes(&format!("a6{HEAD}"));
    raw.extend(encode(&minicbor::bytes::ByteVec::from(body.clone())).unwrap());
    let at = raw.len();
    let other = tc.draw(gs::integers::<u64>().min_value(32));
    for key in [1, 7, 31, 32, other, u64::MAX] {
        raw.truncate(at);
        raw.extend(encode(&key).unwrap());
        raw.extend([0xa1, 0, 0x81, 1]);
        if key < 32 {
            assert_eq!(read(&raw), Read::Newer(Some(1000)), "required {key}");
        } else {
            let Read::Known(value) = read(&raw) else {
                panic!("ignorable field {key}");
            };
            assert_eq!(value.body, body, "opaque bytes");
            assert_eq!(value.root, None);
            assert_eq!(value.cause, None);
        }
    }
}
