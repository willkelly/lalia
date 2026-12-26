//! The bytes of note entries are signed for ever, so they are written out.
use lalia_proto::chat::MessageRef;
use lalia_proto::ids::{DeviceId, EventId};
use lalia_proto::notes::{
    Change, Character, Create, Delete, NotePayload, Out, Place, Put, Read, Restore, read, run_check,
};
use lalia_proto::wire::{decode, encode};

#[path = "../../test_common/test_payload.rs"]
mod test_payload;

fn entry(n: u8) -> MessageRef {
    MessageRef {
        device: DeviceId::from_bytes([n; 32]),
        event_id: EventId::from_bytes([n; 16]),
    }
}

/// {0: device, 1: event}
fn name(n: &str) -> String {
    format!("a2005820{}0150{}", n.repeat(32), n.repeat(16))
}

fn bytes(hex: &str) -> Vec<u8> {
    let digits = hex.as_bytes().chunks(2);
    let digits = digits.map(|b| u8::from_str_radix(str::from_utf8(b).unwrap(), 16));
    digits.map(Result::unwrap).collect()
}

fn known(payload: NotePayload, hex: &str) {
    let sent = encode(&payload).unwrap();
    assert_eq!(sent, bytes(hex));
    assert_eq!(test_payload::written::<NotePayload>(&sent), payload);
    assert_eq!(read(&bytes(hex)).unwrap(), Read::Known(payload));
}

fn newer(hex: &str, stamp_ms: Option<i64>, note: Option<MessageRef>) {
    let payload = bytes(hex);
    assert_eq!(read(&payload).unwrap(), Read::Newer { stamp_ms, note });
}

// The first 8 bytes of the key that BLAKE3 derives from "aé" in this context.
// A second implementation, written from the paper, gives the same.
const CHECK: &str = "b1c7c4d291008bdf";

#[test]
fn every_kind_has_its_bytes() {
    let check = run_check("aé");
    assert_eq!(check.as_slice(), bytes(CHECK), "{:02x?}", check.as_slice());
    let (stamp_ms, sent_ms, note) = (1000, 24, entry(1));
    let beside = Character {
        entry: entry(2),
        check,
        number: 1,
    };
    let change = |place, out| {
        NotePayload::Change(Change {
            stamp_ms,
            note,
            sent_ms,
            put: Some(Put {
                place,
                text: "𝄞".into(),
            }),
            out,
        })
    };
    let (n1, n2) = (name("01"), name("02"));
    let c2 = format!("a300{n2}0148{CHECK}0201");
    let text = "0264f09d849e";
    let create = NotePayload::Create(Create {
        stamp_ms,
        sent_ms,
        text: "aé".into(),
    });
    known(
        create,
        "8200a3001903e80218180363 61c3a9".replace(' ', "").as_str(),
    );
    let head = format!("001903e801{n1}021818");
    let start = change(Place::Start, None);
    known(start, &format!("8201a4{head}03a1{text}"));
    let before = change(Place::Before(beside), None);
    known(before, &format!("8201a4{head}03a300{c2}0100{text}"));
    let out = Out {
        entry: entry(2),
        check,
        ranges: vec![(0, 1), (1, u32::MAX)],
    };
    let ranges = "0282820001 8201 1affffffff".replace(' ', "");
    let take = NotePayload::Change(Change {
        stamp_ms,
        note,
        sent_ms,
        put: None,
        out: Some(vec![out.clone()]),
    });
    known(
        take,
        &format!("8201a4{head}0481a300{n2}0148{CHECK}{ranges}"),
    );
    let after = change(Place::After(beside), Some(vec![out]));
    known(
        after,
        &format!("8201a5{head}03a300{c2}0101{text}0481a300{n2}0148{CHECK}{ranges}"),
    );
    let delete = NotePayload::Delete(Delete {
        stamp_ms,
        note,
        sent_ms,
    });
    known(delete, &format!("8202a3{head}"));
    let restore = NotePayload::Restore(Restore {
        stamp_ms,
        note,
        sent_ms,
        deletes: vec![entry(2)],
    });
    known(restore, &format!("8203a4{head}0381{n2}"));
}

#[test]
fn what_a_version_does_not_know_and_what_is_damaged() {
    let (n1, n2) = (name("01"), name("02"));
    let head = format!("001903e801{n1}021818");
    let text = "026161";
    let (stamp, note) = (Some(1000), Some(entry(1)));
    let ignores = |hex: String| {
        let entry = read(&bytes(&hex)).unwrap();
        assert!(matches!(entry, Read::Known(_)), "{entry:?}");
    };
    // Key 31 must be understood and key 32 need not, in every map.
    newer(&format!("8202a4{head}181ff5"), stamp, note);
    ignores(format!("8202a4{head}1820f5"));
    newer(&format!("8201a4{head}03a2{text}181ff5"), stamp, note);
    ignores(format!("8201a4{head}03a2{text}1820f5"));
    newer(&format!("8201a4{head}03a2{text}181ff6"), stamp, note);
    ignores(format!("8201a4{head}03a2{text}1820f6"));
    let beside = |fields: &str, more: &str| {
        let c = format!("{fields}00{n2}0148{CHECK}0200{more}");
        format!("8201a4{head}03a300{c}0101{text}")
    };
    newer(&beside("a4", "181ff5"), stamp, note);
    ignores(beside("a4", "1820f5"));
    let out = |fields: &str, more: &str| {
        format!("8201a4{head}0481{fields}00{n2}0148{CHECK}0281820001{more}")
    };
    ignores(out("a3", ""));
    newer(&out("a4", "181ff5"), stamp, note);
    ignores(out("a4", "1820f5"));
    // A change that this version cannot see at all is not damaged.
    newer(&format!("8201a4{head}05f5"), stamp, note);
    // Later kinds: key 1 names the note that they change.
    newer(&format!("8204a3{head}"), stamp, note);
    newer("8204a10007", Some(7), None);
    newer("820480", None, None);
    // A new note with an unknown key is a new note, not a change of one.
    newer("8200a4001903e8021818036161181ff5", stamp, None);

    let damaged = |hex: String| assert!(read(&bytes(&hex)).is_err(), "{hex}");
    damaged(format!("8201a3{head}"));
    damaged(format!("8201a4{head}03a10260"));
    damaged(format!("8201a4{head}03a20101{text}"));
    damaged(beside("a3", "").replace(&format!("0101{text}"), &format!("0102{text}")));
    // A number of more than 32 bits.
    let long = format!("8201a4{head}0481a300{n2}0148{CHECK}028182001b0000000100000000");
    damaged(long);
    damaged("ff".into());
    // An empty text beside a range, and a range of nothing, are allowed.
    ignores(format!(
        "8201a5{head}03a102600481a300{n2}0148{CHECK}0281820000"
    ));
}

#[test]
fn an_unknown_kind_is_kept_as_it_is() {
    let sent = bytes("8204a200011820f5");
    let payload: NotePayload = decode(&sent).unwrap();
    assert_eq!(encode(&payload).unwrap(), sent);
}
