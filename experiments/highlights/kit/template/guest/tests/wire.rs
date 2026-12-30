use lalia_pane::{
    Access, Change, Control, Drawing, Effect, Field, Key, Leaf, Place, Reduction, Selection,
    Source, draw, reduce,
};

#[test]
fn extra_fields_preserve_opaque_bytes_links_native_references_and_state() {
    let request = [
        0x8c, 0x64, b'h', b'o', b'm', b'e', 1, 2, 3, 0xf4, 0x83, 3, 8, 9, 0x81, 0x89, 3, 1, 0,
        0x42, 0xc3, 0xa9, 9, 0xf5, 0x82, 4, 0xf6, 2, 0xf6, 0, 0x41, 7, 0x81, 0x83, 4, 0xf6, 9,
        0xf6, 0x81, 0,
    ];
    let data = draw(&request, |view| {
        assert_eq!(view.name, "home");
        assert_eq!(view.supported, [3, 8, 9]);
        assert_eq!(view.state, [7]);
        assert_eq!(view.selection, Some(Selection::All));
        assert_eq!(view.entries.len(), 1);
        let add = &view.entries[0];
        assert_eq!(add.links, [Some(4), None]);
        assert_eq!(
            (add.format, add.change.author, add.change.mine),
            (2, 9, true)
        );
        assert_eq!(add.change.data, "é".as_bytes());
        Drawing {
            columns: vec![
                vec![vec![Leaf::Field(Control::new(1, "x", 4, add.id), vec![])]],
                vec![vec![Leaf::Author(add.id), Leaf::Time(add.id)]],
            ],
            state: vec![8],
            effect: None,
        }
    });
    assert_eq!(
        data,
        [
            0x83, 0x82, 0x81, 0x81, 0x87, 3, 1, 0x61, b'x', 0xf5, 4, 3, 0x80, 0x81, 0x82, 0x82, 8,
            3, 0x82, 9, 3, 0x41, 8, 0xf6,
        ]
    );
}

#[test]
fn buttons_fields_and_page_carry_their_own_data_links_and_selection() {
    let request = [
        0x8b, 0x64, b'h', b'o', b'm', b'e', 1, 2, 3, 0xf4, 0x85, 1, 2, 3, 10, 11, 0x81, 0x88, 7, 1,
        0, 0x40, 1, 0xf5, 0x80, 1, 0, 0x40, 0x81, 0x82, 4, 1, 0xf6,
    ];
    let data = draw(&request, |view| {
        assert_eq!(view.selection, Some(Selection::Kind(1)));
        Drawing::rows(vec![vec![
            Leaf::Cell("+".into(), 1, "Add".into()),
            Leaf::Page(1, "P".into(), true, vec![9], Selection::Linked(7)),
            Leaf::Button(Control::new(2, "S", 1, 0), vec![0xf5], vec![7]),
            Leaf::Field(Control::new(3, "N", 2, 0), vec![7]),
            Leaf::Button(Control::new(4, "X", 3, 7), vec![0xf6], vec![]),
            Leaf::Checkbox(Control::new(5, "C", 2, 7), true),
        ]])
    });
    assert_eq!(
        data,
        [
            0x83, 0x81, 0x81, 0x86, 0x84, 10, 0x61, b'+', 1, 0x63, b'A', b'd', b'd', 0x86, 11, 1,
            0x61, b'P', 0xf5, 0x41, 9, 0x81, 7, 0x88, 1, 2, 0x61, b'S', 0xf5, 1, 0, 0x41, 0xf5,
            0x81, 7, 0x87, 3, 3, 0x61, b'N', 0xf5, 2, 0, 0x81, 7, 0x88, 1, 4, 0x61, b'X', 0xf5, 3,
            7, 0x41, 0xf6, 0x80, 0x87, 2, 5, 0x61, b'C', 0xf5, 2, 7, 0xf5, 0x40, 0xf6,
        ]
    );
}

#[test]
fn only_the_empty_probe_can_request_an_initial_selection_without_handles() {
    let probe = b"\x8b\x64home\x01\x02\x03\xf4\x81\x0b\x80\x00\x40\x80\xf6";
    let empty = b"\x8b\x64home\x01\x02\x03\xf4\x81\x0b\x80\x00\x40\x81\x82\x04\xf6\xf6";
    let initial = |selection| Drawing {
        effect: Some(Effect::Initial(selection)),
        ..Drawing::default()
    };
    let answer = draw(probe, |view| {
        assert_eq!(view.selection, None);
        initial(Selection::All)
    });
    assert_eq!(answer, [0x83, 0x80, 0x40, 0x82, 2, 0xf6]);
    assert!(std::panic::catch_unwind(|| draw(probe, |_| initial(Selection::Linked(7)))).is_err());
    assert!(std::panic::catch_unwind(|| draw(empty, |_| initial(Selection::Kind(0)))).is_err());
}

#[test]
fn links_and_page_selections_must_reference_visible_originals() {
    let request = [
        0x8b, 0x64, b'h', b'o', b'm', b'e', 1, 2, 3, 0xf4, 0x83, 1, 3, 11, 0x82, 0x88, 7, 0, 0,
        0x40, 1, 0xf5, 0x80, 3, 0x88, 8, 5, 7, 0x40, 1, 0xf5, 0x80, 3, 0, 0x40, 0x81, 0x82, 4,
        0x81, 7, 0xf6,
    ];
    let answer = draw(&request, |view| {
        assert_eq!(view.selection, Some(Selection::Linked(7)));
        Drawing::rows(vec![vec![Leaf::Page(
            1,
            "P".into(),
            true,
            vec![],
            Selection::Kind(0),
        )]])
    });
    assert_eq!(
        answer,
        [
            0x83, 0x81, 0x81, 0x81, 0x86, 11, 1, 0x61, b'P', 0xf5, 0x40, 0, 0x40, 0xf6
        ]
    );
    for leaf in [
        Leaf::Page(1, "P".into(), true, vec![], Selection::Linked(8)),
        Leaf::Page(1, "P".into(), true, vec![], Selection::Linked(9)),
        Leaf::Field(Control::new(1, "N", 1, 0), vec![8]),
        Leaf::Field(Control::new(1, "N", 1, 7), vec![7]),
        Leaf::Field(Control::new(1, "N", 1, 0), vec![7; 9]),
        Leaf::Button(Control::new(1, "S", 1, 0), vec![0; 900], vec![7]),
    ] {
        assert!(
            std::panic::catch_unwind(|| draw(&request, |_| Drawing::rows(vec![vec![leaf]])))
                .is_err()
        );
    }
}

// Each group specifies its visible record count and data bytes per record.
fn accepts_page(groups: &[(u32, usize)], pin: Option<u32>) -> bool {
    let mut e = minicbor::Encoder::new(Vec::new());
    e.array(11).unwrap().str("home").unwrap();
    e.u8(1)
        .unwrap()
        .u8(2)
        .unwrap()
        .u8(3)
        .unwrap()
        .bool(false)
        .unwrap();
    e.encode([11]).unwrap();
    e.array(groups.iter().map(|&(n, _)| u64::from(n)).sum())
        .unwrap();
    let mut id = 1_u32;
    for &(records, bytes) in groups {
        let original = id;
        let data = vec![0; bytes];
        let data: &minicbor::bytes::ByteSlice = data.as_slice().into();
        for i in 0..records {
            let target = if i == 0 { 0 } else { original };
            e.encode((id, 0, target, data, 1, true, [0; 0], 3)).unwrap();
            id += 1;
        }
    }
    e.u8(0).unwrap().bytes(&[]).unwrap();
    e.encode([(4, pin.map(|id| [id]))]).unwrap().null().unwrap();
    let request = e.into_writer();
    std::panic::catch_unwind(|| draw(&request, |_| Drawing::default())).is_ok()
}

#[test]
fn ordinary_pages_count_the_pin_toward_records_but_allow_48_other_groups() {
    assert!(accepts_page(&[(1, 1); 48], None));
    assert!(!accepts_page(&[(1, 1); 49], None));
    assert!(accepts_page(&[(1, 1); 49], Some(1)));
    assert!(!accepts_page(&[(1, 1); 50], Some(1)));
    assert!(!accepts_page(&[(1, 1); 2], Some(2)));
    for pin in [None, Some(1)] {
        assert!(accepts_page(&[(2, 1), (253, 1)], pin));
        assert!(!accepts_page(&[(2, 1), (254, 1)], pin));
    }
}

#[test]
fn ordinary_pages_budget_all_shown_data_after_the_first_unpinned_group() {
    let exact = [(16, 1000), (1, 383), (1, 1)];
    let over = [(16, 1000), (1, 383), (1, 2)];
    for pin in [None, Some(1)] {
        assert!(accepts_page(&exact, pin));
        assert!(!accepts_page(&over, pin));
    }
    assert!(accepts_page(&[(17, 1000)], None));
    assert!(!accepts_page(&[(17, 1000), (1, 0)], None));
    assert!(accepts_page(&[(16, 1000), (2, 200)], Some(1)));
    assert!(accepts_page(&[(17, 1000), (2, 1000)], Some(1)));
    assert!(!accepts_page(&[(17, 1000), (2, 1000), (1, 0)], Some(1)));
}

#[test]
fn reduction_keys_are_optional_and_free_is_independent_of_keep() {
    let request = [
        0x83, 1, 0x84, 0x85, 2, 0x41, 0xf5, 9, 0xf4, 0xf6, 0x84, 3, 0x40, 5, 0xf5, 0x84, 3, 0x40,
        5, 0xf5, 0x84, 4, 0x40, 1, 0xf4, 0x80,
    ];
    let data = reduce(&request, |format, changes| {
        assert_eq!(format, 1);
        assert_eq!(changes.len(), 4);
        assert_eq!(
            changes[0],
            Change {
                author: 9,
                mine: false,
                kind: 2,
                data: &[0xf5]
            }
        );
        Reduction {
            keep: vec![
                (0, true, None),
                (2, true, Some(Key::Sort(-1))),
                (3, true, Some(Key::Interval(-2, 1))),
            ],
            free: vec![1],
        }
    });
    assert_eq!(
        data,
        [
            0x82, 0x83, 0x82, 0, 0xf5, 0x83, 2, 0xf5, 0x20, 0x83, 3, 0xf5, 0x82, 0x21, 1, 0x81, 1,
        ]
    );
}

#[test]
fn oversized_drawings_never_show_a_prefix() {
    let bytes = draw(
        b"\x8b\x64home\x01\x01\x01\xf5\x81\x00\x80\x00\x40\x81\x82\x04\xf6\xf6",
        |_| Drawing::rows((0..65).map(|_| vec![Leaf::Text("secret".into())]).collect()),
    );
    assert_eq!(&bytes[..4], &[0x83, 0x81, 0x98, 65]);
    assert!(!bytes.windows(6).any(|w| w == b"secret"));
}

#[test]
#[should_panic(expected = "bad extension request")]
fn incomplete_operations_do_not_reach_the_author() {
    reduce(&[0x82, 1, 0x81, 0x82, 1], |_, _| panic!("partial input"));
}

#[test]
fn refuse_an_empty_interval_or_an_offer_to_free_visible_data() {
    let request = [0x82, 1, 0x81, 0x84, 1, 0x40, 1, 0xf5];
    for (key, free) in [(Some(Key::Interval(2, 2)), vec![]), (None, vec![0])] {
        assert!(
            std::panic::catch_unwind(|| reduce(&request, |_, _| Reduction {
                keep: vec![(0, true, key)],
                free,
            }))
            .is_err()
        );
    }
}

#[test]
fn local_dates_attach_to_the_winning_handle_only() {
    const RULES: &[Field] = &[Field {
        label: "A",
        multiline: false,
        required: true,
    }];
    let input = [
        &b"\x8b\x64home\x01\x02\x03\xf4\x82\x06\x07\x82"[..],
        &[
            0x88, 5, 0, 0, 0x45, 0x84, 0xf5, 1, 2, 0x80, 2, 0xf4, 0x80, 2,
        ],
        &[
            0x88, 9, 1, 5, 0x45, 0x84, 0xf5, 0, 1, 0x80, 3, 0xf5, 0x80, 2,
        ],
        &[0, 0x40, 0x82, 0x83, 2, 0x19, 0x07, 0xb2, 1, 0x84, 3, 9],
        &[0x85, 0x19, 0x07, 0xb2, 1, 1, 0, 0],
        &[0x85, 0x19, 0x07, 0xb2, 1, 2, 0, 0, 0xf6],
    ]
    .concat();
    let answer = draw(&input, |view| {
        assert_eq!(view.month, Some((1970, 1)));
        assert_eq!(view.entries[0].local, None);
        let edit = &view.entries[1];
        assert_eq!(edit.target, 5);
        assert_eq!(edit.local.unwrap().1.day, 2);
        Drawing::rows(vec![vec![Leaf::Form(RULES)], vec![Leaf::Date(edit.id)]])
    });
    assert_eq!(
        answer,
        [
            0x83, 0x81, 0x82, 0x81, 0x82, 6, 0x81, 0x83, 0x61, b'A', 0xf4, 0xf5, 0x81, 0x82, 7, 9,
            0x40, 0xf6,
        ]
    );
}

#[test]
fn directory_keeps_withheld_unknown_and_zero_distinct() {
    let input = [
        &b"\x8b\x64home\x01\x02\x03\xf4\x81\x05\x80\x00\x40\x83"[..],
        &[0x83, 0, 0x50],
        &[1; 16],
        &[0x61, b'X'],
        &[0x85, 1, 0x50],
        &[2; 16],
        &[0x61, b'X', 0xf4, 0xf6],
        &[0x85, 1, 0x50],
        &[3; 16],
        &[0x61, b'X', 0xf5, 0, 0xf6],
    ]
    .concat();
    let answer = draw(&input, |view| {
        let rows = &view.directory;
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|entry| entry.name == "X"));
        assert_eq!(
            rows[0].source,
            Source::Person {
                online: Access::Withheld
            }
        );
        assert_eq!(
            rows[1].source,
            Source::Channel {
                archived: false,
                unread: Access::Unknown
            }
        );
        assert_eq!(
            rows[2].source,
            Source::Channel {
                archived: true,
                unread: Access::Known(0)
            }
        );
        Drawing::rows(vec![vec![rows[2].leaf()], vec![rows[0].leaf()]])
    });
    assert_eq!(
        answer,
        [
            &[0x83, 0x81, 0x82, 0x81, 0x83, 5, 1, 0x50][..],
            &[3; 16],
            &[0x81, 0x83, 5, 0, 0x50],
            &[1; 16],
            &[0x40, 0xf6],
        ]
        .concat()
    );
}

#[test]
fn beside_and_private_answer_use_the_same_tree() {
    let beside = [
        0x8b, 0x60, 0, 0, 0, 0xf4, 0x81, 4, 0x80, 1, 0x40, 0x80, 0x83, 0x61, b'X', 0xf5, 0xf4,
    ];
    let mark = draw(&beside, |view| {
        assert_eq!(
            view.place,
            Place::Beside {
                text: "X",
                names_me: true,
                answers_me: false
            }
        );
        Drawing::rows(vec![vec![Leaf::Mark]])
    });
    assert_eq!(mark, [0x83, 0x81, 0x81, 0x81, 0x81, 4, 0x40, 0xf6]);
    let command = [
        0x8b, 0x60, 0, 0, 0, 0xf4, 0x81, 0, 0x80, 2, 0x40, 0x80, 0x82, 0x61, b'X',
    ];
    let size = draw(&[&command[..], &[0xf6]].concat(), |view| {
        assert_eq!(
            view.place,
            Place::Answer {
                argument: "X",
                random: None
            }
        );
        Drawing {
            effect: Some(Effect::Random(1, 2)),
            ..Drawing::default()
        }
    });
    assert_eq!(size, [0x83, 0x80, 0x40, 0x83, 1, 1, 2]);
    let answer = draw(&[&command[..], &[0x41, 9]].concat(), |view| {
        assert_eq!(
            view.place,
            Place::Answer {
                argument: "X",
                random: Some(&[9])
            }
        );
        Drawing::rows(vec![
            vec![Leaf::Text("X".into())],
            vec![Leaf::Text("9".into())],
        ])
    });
    assert_eq!(
        answer,
        [
            0x83, 0x81, 0x82, 0x81, 0x82, 0, 0x61, b'X', 0x81, 0x82, 0, 0x61, b'9', 0x40, 0xf6,
        ]
    );
}
