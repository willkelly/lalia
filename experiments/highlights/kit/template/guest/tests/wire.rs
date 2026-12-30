use lalia_pane::{Change, Control, Leaf, Value, draw, reduce};

#[test]
fn extra_fields_do_not_change_the_question() {
    let op = [
        0x88, 3, 1, 0, 0x62, 0xc3, 0xa9, 9, 0xf5, 0x82, 4, 0xf6, 0xf6,
    ];
    let request = [
        &[0x88, 0x61, b'p', 1, 2, 3, 0xf4, 0x81, 3, 0x81][..],
        &op,
        &[0x81, 0],
    ]
    .concat();
    let data = draw(&request, |view| {
        assert_eq!(view.instance, "p");
        assert_eq!(view.supported, [3]);
        assert_eq!(view.entries.len(), 1);
        let add = &view.entries[0];
        assert_eq!(add.links, [Some(4), None]);
        assert_eq!((add.change.author, add.change.mine), (9, true));
        assert_eq!(add.change.value, Value::Text("é"));
        vec![vec![Leaf::Field(Control::new(1, "x", 4, add.id))]]
    });
    assert_eq!(data, [0x81, 0x81, 0x86, 3, 1, 0x61, b'x', 0xf5, 4, 3]);
    let request = [0x83, 0x61, b'p', 0x81, 0x85, 2, 0xf5, 9, 0xf4, 0xf6, 0x80];
    let data = reduce(&request, |instance, changes| {
        assert_eq!(instance, "p");
        assert_eq!(
            changes,
            [Change {
                author: 9,
                mine: false,
                kind: 2,
                value: Value::Check(true)
            }]
        );
        vec![(0, false)]
    });
    assert_eq!(data, [0x81, 0x82, 0, 0xf4]);
}

#[test]
fn oversized_drawings_never_show_a_prefix() {
    let bytes = draw(&[0x87, 0x60, 1, 1, 1, 0xf5, 0x80, 0x80], |_| {
        (0..65).map(|_| vec![Leaf::Text("secret".into())]).collect()
    });
    assert_eq!(&bytes[..2], &[0x98, 65]);
    assert!(!bytes.windows(6).any(|w| w == b"secret"));
}

#[test]
#[should_panic(expected = "bad pane request")]
fn incomplete_operations_do_not_reach_the_author() {
    reduce(&[0x82, 0x60, 0x81, 0x82, 1], |_, _| panic!("partial input"));
}

#[test]
fn dated_drawings_keep_local_dates_and_return_only_matching_handles() {
    use lalia_pane::dated::{self, Field};
    let rules = [Field {
        label: "A",
        multiline: false,
        required: true,
    }];
    let start = [0x85, 0x19, 0x07, 0xb2, 1, 1, 0, 0];
    let end = [0x85, 0x19, 0x07, 0xb2, 1, 2, 0, 0];
    let input = [
        &[
            0x88, 0x64, b'h', b'o', b'm', b'e', 1, 2, 3, 0xf4, 0x19, 0x07, 0xb2, 1, 0x82,
        ][..],
        &[0x89, 0x50],
        &[0; 16],
        &[0xf5, 0, 1],
        &start,
        &end,
        &[0x80, 2, 0xf4],
        &[0x8a, 0x50],
        &[1; 16],
        &[0xf5, 0, 1],
        &start,
        &end,
        &[0x82, 0x61, b'X', 0x61, b'Y', 2, 0xf4, 0xf6],
    ]
    .concat();
    let answer = dated::draw(&input, &rules, |page| {
        assert_eq!(page.year, 1970);
        assert_eq!(page.events[0].fields, [""]);
        assert_eq!(page.events[1].fields, ["X"]);
        assert_eq!(page.events[1].local_end.day, 2);
        vec![1]
    });
    assert_eq!(
        answer,
        [
            &[0x82, 0x81, 0x83, 0x61, b'A', 0xf4, 0xf5, 0x81, 0x50][..],
            &[1; 16],
        ]
        .concat()
    );
}

#[test]
fn directory_keeps_withheld_unknown_and_zero_distinct() {
    use lalia_pane::directory::{self, Access, Source};
    let input = [
        &[0x86, 0x64, b'h', b'o', b'm', b'e', 1, 2, 3, 0xf4, 0x83][..],
        &[0x83, 0, 0x50],
        &[1; 16],
        &[0x61, b'X'],
        &[0x85, 1, 0x50],
        &[2; 16],
        &[0x61, b'X', 0xf4, 0xf6],
        &[0x85, 1, 0x50],
        &[3; 16],
        &[0x61, b'X', 0xf5, 0],
    ]
    .concat();
    let answer = directory::draw(&input, |page| {
        assert_eq!(page.entries.len(), 3);
        assert!(page.entries.iter().all(|entry| entry.name == "X"));
        assert_eq!(
            page.entries[0].source,
            Source::Person {
                online: Access::Withheld
            }
        );
        assert_eq!(
            page.entries[1].source,
            Source::Channel {
                archived: false,
                unread: Access::Unknown
            }
        );
        assert_eq!(
            page.entries[2].source,
            Source::Channel {
                archived: true,
                unread: Access::Known(0)
            }
        );
        vec![2, 0]
    });
    assert_eq!(
        answer,
        [
            &[0x82, 0x82, 1, 0x50][..],
            &[3; 16],
            &[0x82, 0, 0x50],
            &[1; 16]
        ]
        .concat()
    );
}
