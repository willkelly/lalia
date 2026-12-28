//! What the histories over several devices never ask of a note: commands that
//! the feature refuses, and entries of a later version.
use lalia_contract::{
    CommandActor, CommandContext, DecideResult, EventKey, FeatureDef, ItemAim, ItemEntry,
    ItemStatus, WriteWho,
};
use lalia_features::notes::NoteState;
use lalia_features::{NoteCommand, NoteItemData, NoteRefuse, NotesFeature};
use lalia_proto::chat::{AuthorId, MessageRef};
use lalia_proto::ids::{DeviceId, EventId, MemberId};
use lalia_proto::wire::decode;

fn key(n: u8) -> MessageRef {
    MessageRef {
        device: DeviceId::from_bytes([1; 32]),
        event_id: EventId::from_bytes([n; 16]),
    }
}

fn author(n: u8) -> AuthorId {
    AuthorId::Member(MemberId::from_bytes([n; 32]))
}

fn fold(entries: &[(u8, &[u8])]) -> NoteState {
    let mut state = None;
    for (n, payload) in entries {
        let (aim, stamp_ms, decoded) = NotesFeature::aim(payload);
        let entry = ItemEntry {
            device: key(*n).device,
            event_id: key(*n).event_id,
            author: author(*n),
            stamp_ms,
            nr: i64::from(*n),
            payload,
            decoded,
        };
        assert_eq!(NotesFeature::who(&entry), WriteWho::Anyone);
        if aim == ItemAim::Create {
            state = NotesFeature::start(Some(&entry));
        } else {
            let mut now = state.or_else(|| NotesFeature::start(None)).unwrap();
            NotesFeature::add(&mut now, &entry);
            state = Some(now);
        }
    }
    state.unwrap()
}

fn decide(
    now: &NoteState,
    base: Option<&NoteState>,
    command: &NoteCommand,
) -> Result<Vec<u8>, NoteRefuse> {
    let actor = CommandActor {
        author: author(1),
        device: key(1).device,
        event_key: EventKey::of(&[9; 32]),
        action_id: "action".into(),
    };
    let context = CommandContext {
        originals: vec![],
        actor: &actor,
        stamp_ms: 50,
        sent_ms: 40,
        count: None,
    };
    match NotesFeature::decide(Some(now), base, &context, command) {
        DecideResult::Write(payload) => Ok(payload),
        DecideResult::Refuse(why) => Err(why),
    }
}

fn edit(entries: Vec<MessageRef>, at: u32, out: u32, text: &str) -> NoteCommand {
    let text = text.to_owned();
    NoteCommand::Edit {
        note: key(1),
        entries,
        at,
        out,
        text,
    }
}

fn data(state: &NoteState) -> (ItemStatus, NoteItemData, String) {
    let row = NotesFeature::show(state, None);
    (row.status, decode(&row.data).unwrap(), row.text.unwrap())
}

#[test]
fn an_edit_that_does_not_fit_is_refused_and_writes_nothing() {
    let new = NoteCommand::New {
        text: "ab\ncd".into(),
    };
    let nothing = NoteState::default();
    let create = decide(&nothing, None, &new).unwrap();
    let base = fold(&[(1, &create)]);
    let mine = decide(&base, Some(&base), &edit(vec![], 5, 0, "e")).unwrap();
    let now = fold(&[(1, &create), (2, &mine)]);
    assert_eq!(data(&now).2, "ab\ncde");

    let refused = |base, command| decide(&now, base, &command).unwrap_err();
    // Six characters only with the entry that the person wrote after the base.
    let six = |entries| edit(entries, 6, 0, "f");
    assert!(decide(&now, Some(&base), &six(vec![key(2)])).is_ok());
    assert_eq!(
        refused(Some(&base), six(vec![])),
        NoteRefuse::Outside,
        "behind the text"
    );
    for (at, out) in [(0, 7), (u32::MAX, u32::MAX), (0, 0)] {
        let command = edit(vec![key(2)], at, out, "");
        assert_eq!(refused(Some(&base), command), NoteRefuse::Outside);
    }
    let unknown = six(vec![key(2), key(3)]);
    assert_eq!(refused(Some(&base), unknown), NoteRefuse::BaseGone);
    assert_eq!(refused(None, six(vec![key(2)])), NoteRefuse::BaseGone);

    let part = fold(&[(2, &mine)]);
    let write = edit(vec![], 0, 0, "x");
    assert_eq!(
        decide(&part, Some(&part), &write),
        Err(NoteRefuse::NoBeginning)
    );
    // It can still be deleted and come back.
    let delete = decide(&part, None, &NoteCommand::Delete { note: key(1) }).unwrap();
    let gone = fold(&[(2, &mine), (3, &delete)]);
    assert_eq!(data(&gone).0, ItemStatus::Deleted);
    let restore = decide(&gone, None, &NoteCommand::Restore { note: key(1) }).unwrap();
    let back = fold(&[(2, &mine), (3, &delete), (4, &restore)]);
    assert_eq!(data(&back).0, ItemStatus::Shown);
}

#[test]
fn a_later_version_changes_nothing_but_the_line() {
    let new = NoteCommand::New { text: "ab".into() };
    let create = decide(&NoteState::default(), None, &new).unwrap();
    let delete = decide(
        &fold(&[(1, &create)]),
        None,
        &NoteCommand::Delete { note: key(1) },
    )
    .unwrap();
    // [2, {0: time, 1: note, 2: sent}] as a later kind, and with a key 31.
    let mut kind = delete.clone();
    kind[1] = 4;
    let mut field = delete.clone();
    field[2] += 1;
    field.extend([0x18, 31, 0xf5]);
    let plain = data(&fold(&[(1, &create)]));
    assert!(!plain.1.newer);
    for later in [&kind, &field] {
        assert!(matches!(
            NotesFeature::aim(later).0,
            ItemAim::Newer { on: Some(_), .. }
        ));
        let (status, mut found, text) = data(&fold(&[(1, &create), (2, later)]));
        assert!(std::mem::replace(&mut found.newer, false));
        assert_eq!((status, found, text), plain);
    }
}
