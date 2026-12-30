use super::*;

const PICNIC: Change<'static> = Change {
    author: 9,
    mine: true,
    kind: CREATE,
    data: b"\x66Picnic",
};
const FRIDAY: Change<'static> = Change {
    kind: RENAME,
    data: b"\x66Friday",
    ..PICNIC
};
const MILK: Change<'static> = Change {
    author: 9,
    mine: true,
    kind: ADD,
    data: b"\x64milk",
};
const OAT: Change<'static> = Change {
    author: 4,
    mine: false,
    kind: EDIT,
    data: b"\x68oat milk",
};
const CHECK: Change<'static> = Change {
    author: 4,
    mine: false,
    kind: SET,
    data: &[0xf5],
};
const DELETE: Change<'static> = Change {
    author: 9,
    mine: true,
    kind: REMOVE,
    data: &[0xf6],
};

fn entry(id: u32, target: u32, change: Change<'_>) -> Entry<'_> {
    Entry {
        id,
        target,
        change,
        format: FORMAT,
        links: vec![],
        local: None,
    }
}

fn list(pin: u32, mut items: Vec<Entry<'_>>) -> View<'_> {
    for item in &mut items {
        if item.change.kind == ADD {
            item.links.push(Some(pin));
        }
    }
    items.insert(0, entry(pin, 0, PICNIC));
    View {
        selection: Some(Selection::Linked(pin)),
        entries: items,
        ..View::default()
    }
}

#[test]
fn probe_selects_lists_and_empty_index_offers_creation() {
    let ask = b"\x8b\x64home\x01\x02\x03\xf4\x82\x03\x0b\x80\x00\x40\x80\xf6";
    assert_eq!(lalia_pane::draw(ask, draw), [0x83, 0x80, 0x40, 0x82, 2, 0]);
    let view = View {
        selection: Some(Selection::Kind(0)),
        ..View::default()
    };
    assert_eq!(
        draw(&view),
        Drawing::rows(vec![vec![Leaf::Field(
            Control::new(1, "New list", CREATE, 0),
            vec![],
        )]])
    );
}

#[test]
fn renamed_lists_open_by_original_with_native_captions_even_when_titles_match() {
    let view = View {
        selection: Some(INDEX),
        entries: vec![
            entry(42, 0, PICNIC),
            entry(8, 42, FRIDAY),
            entry(
                9,
                0,
                Change {
                    kind: CREATE,
                    ..FRIDAY
                },
            ),
        ],
        ..View::default()
    };
    let rows = &draw(&view).columns[0];
    assert_eq!(rows.len(), 3);
    for (row, id) in rows[1..].iter().zip([42, 9]) {
        let [
            Leaf::Text(name),
            Leaf::Author(author),
            Leaf::Time(time),
            Leaf::Page(_, label, true, state, selection),
        ] = row.as_slice()
        else {
            panic!("missing list")
        };
        assert_eq!(name, "Friday");
        assert_eq!((*author, *time), (id, id));
        assert_eq!(label, "Open");
        assert!(state.is_empty());
        assert_eq!(*selection, Selection::Linked(id));
    }
}

#[test]
fn empty_list_links_new_items_to_the_pin_and_scopes_drafts_by_list() {
    let fields = |pin| {
        let mut view = list(pin, vec![]);
        let before = draw(&view);
        view.entries.push(entry(7, pin, FRIDAY));
        let after = draw(&view);
        assert_eq!(before.columns[0][1..], after.columns[0][1..]);
        let rows = &after.columns[0];
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], [Leaf::Text("Friday".into())]);
        let [Leaf::Field(rename, links)] = rows[1].as_slice() else {
            panic!("missing Rename")
        };
        assert_eq!(*rename, Control::new(rename.key, "Rename", RENAME, pin));
        assert!(links.is_empty());
        let [Leaf::Field(add, links)] = rows[2].as_slice() else {
            panic!("missing Add")
        };
        assert_eq!(*add, Control::new(add.key, "Add item", ADD, 0));
        assert_eq!(links, &[pin]);
        assert!(matches!(
            rows[3].as_slice(),
            [Leaf::Page(_, _, true, state, INDEX)] if state.is_empty()
        ));
        [rename.key, add.key]
    };
    let a = fields(65_535);
    let b = fields(65_536);
    assert_ne!(a[0], a[1]);
    assert!(a.iter().all(|key| !b.contains(key)));
}

#[test]
fn short_items_keep_all_controls_on_one_page() {
    for count in [40, 48] {
        let items = (1..=count).map(|id| entry(id, 0, MILK)).collect();
        let view = list(count + 1, items);
        let rows = &draw(&view).columns[0];
        assert_eq!(rows.len(), usize::try_from(count).unwrap() + 4);
        for (id, row) in (1..=count).zip(&rows[3..]) {
            let [
                Leaf::Checkbox(item, false),
                Leaf::Field(edit, _),
                Leaf::Button(remove, ..),
            ] = row.as_slice()
            else {
                panic!("missing controls for item {id}")
            };
            assert_eq!(item.label, "milk");
            for control in [item, edit, remove] {
                assert!(control.enabled);
                assert_eq!(control.target, id);
            }
        }
        assert!(matches!(
            rows.last().unwrap().as_slice(),
            [Leaf::Page(_, _, true, _, INDEX)]
        ));
    }
}

#[test]
fn long_unicode_edit_keeps_the_whole_item_and_both_actions() {
    let text = "🍎".repeat(254);
    let data = minicbor::to_vec(&text).unwrap();
    assert_eq!(data.len(), 1019);
    let change = Change { data: &data, ..OAT };
    let view = list(9, vec![entry(1, 0, MILK), entry(2, 1, change)]);
    let rows = &draw(&view).columns[0];
    let [
        Leaf::Checkbox(item, false),
        Leaf::Field(edit, links),
        Leaf::Button(remove, data, remove_links),
    ] = &rows[3][..]
    else {
        panic!("missing long item")
    };
    assert!(links.is_empty() && remove_links.is_empty());
    assert_eq!(data, &[0xf6]);
    assert_eq!(item.label, text);
    for (control, verb) in [(edit, "Edit"), (remove, "Remove")] {
        assert_eq!(control.label, format!("{verb} {text}"));
        assert!(control.label.len() <= 1024);
        assert_eq!(control.target, 1);
    }
}

// Map the package's local indices back to original signed positions.
fn fold(all: &[Change<'_>], mut batch: Vec<usize>) -> Vec<(usize, bool)> {
    batch.sort_unstable();
    batch.dedup();
    let input: Vec<_> = batch.iter().map(|&i| all[i]).collect();
    reduce(FORMAT, &input)
        .keep
        .into_iter()
        .map(|(i, draw, _)| (batch[i], draw))
        .collect()
}

#[test]
fn every_split_including_backdated_edits_has_the_cold_result() {
    let changed = Change {
        data: b"\x63tea",
        ..OAT
    };
    let unchecked = Change {
        data: &[0xf4],
        ..CHECK
    };
    let wrong = Change {
        data: &[0xf5],
        ..DELETE
    };
    let all = [
        MILK, CHECK, changed, wrong, OAT, unchecked, DELETE, CHECK, OAT, DELETE,
    ];
    for (n, expected) in [
        (6, vec![(0, true), (4, true), (5, true)]),
        (9, vec![(0, false), (6, false)]),
        (10, vec![(0, false), (9, false)]),
    ] {
        let free = reduce(FORMAT, &all[..n]).free;
        if n == 6 {
            assert!(free.is_empty());
        } else {
            assert_eq!(free, [0, 1, 2, 4, 5, 7, 8]);
        }
        assert_eq!(fold(&all, (0..n).collect()), expected);
        for mask in 0..(1 << n) {
            let (a, b): (Vec<_>, Vec<_>) = (1..n).partition(|i| mask & (1 << i) != 0);
            let first = fold(&all, [vec![0], a].concat());
            let retained = first.into_iter().map(|(i, _)| i).chain([0]);
            let later = retained.chain(b.iter().copied()).chain(b.iter().copied());
            assert_eq!(fold(&all, later.collect()), expected, "cut {mask}");
        }
    }
}

#[test]
fn unrelated_formats_or_invalid_creations_cannot_offer_cleanup() {
    assert_eq!(reduce(1, &[MILK, DELETE]), Reduction::default());
    let invalid = Change {
        data: b"\x61\n",
        ..PICNIC
    };
    assert_eq!(reduce(FORMAT, &[invalid, FRIDAY]), Reduction::default());
    assert_eq!(
        reduce(FORMAT, &[PICNIC, DELETE, OAT]),
        Reduction {
            keep: vec![(0, true, None)],
            free: vec![],
        }
    );
}

#[test]
fn only_older_valid_renames_are_disposable() {
    let rename = |data| Change {
        kind: RENAME,
        data,
        ..OAT
    };
    let winner = rename(b"\x63Tea");
    let all = [
        PICNIC,
        rename(b"\x63Old"),
        rename(b"\x61\r"),
        rename(b"\x63New"),
        winner,
        rename(b"\x62X\n"),
        rename(b"\x61X\xf6"),
        OAT,
    ];
    let result = reduce(FORMAT, &all);
    assert_eq!(result.keep, [(0, true, None), (4, true, None)]);
    assert_eq!(result.free, [1, 3]);
    assert_eq!(
        reduce(FORMAT, &[PICNIC, winner]).keep,
        [(0, true, None), (1, true, None)]
    );
    assert_eq!(title(all[result.keep[1].0].data), Some("Tea"));
}

#[test]
fn a_submitted_title_can_always_be_opened_and_renamed() {
    let long = "🍎".repeat(254);
    for (name, expected) in [(" ", "Untitled list"), (long.as_str(), long.as_str())] {
        let data = minicbor::to_vec(name).unwrap();
        let create = Change {
            data: &data,
            ..PICNIC
        };
        assert_eq!(reduce(FORMAT, &[create]).keep, [(0, true, None)]);
        let mut view = list(1, vec![]);
        view.entries[0].change = create;
        assert_eq!(list_title(&view.entries), Some(expected));
        view.entries.push(entry(2, 1, FRIDAY));
        assert_eq!(list_title(&view.entries), Some("Friday"));
    }
}

#[test]
fn unavailable_links_are_visible_and_never_become_targets() {
    let mut view = list(2, vec![entry(1, 0, MILK)]);
    let original = draw(&view);
    view.entries[1].links.push(Some(9));
    assert_eq!(draw(&view), original);
    view.entries[1].links.push(None);
    let mut changed = draw(&view);
    assert_eq!(
        changed.columns[0][3].pop(),
        Some(Leaf::Text("Missing".into()))
    );
    assert_eq!(changed, original);
}

#[test]
fn editing_one_item_changes_its_remove_button_but_moving_it_does_not() {
    let id = 65_536;
    let mut view = list(1, vec![entry(id, 0, MILK)]);
    let first = &draw(&view).columns[0];
    view.entries.insert(1, entry(2, 0, MILK));
    assert_eq!(draw(&view).columns[0][4], first[3]);
    view.entries.push(entry(3, id, OAT));
    view.entries.push(entry(4, id, CHECK));
    let last = &draw(&view).columns[0];
    let [
        Leaf::Checkbox(tick, true),
        Leaf::Field(edit, _),
        Leaf::Button(remove, _, _),
    ] = &last[4][..]
    else {
        panic!("missing controls")
    };
    assert_eq!(tick.label, "oat milk");
    assert_eq!(edit.label, "Edit oat milk");
    assert_eq!(remove.label, "Remove oat milk");
    let Leaf::Button(old, ..) = &first[3][2] else {
        panic!("missing Remove")
    };
    assert_eq!(old.label, "Remove milk");
    assert_eq!(remove.key, old.key);
    for c in [tick, edit, remove] {
        assert!(c.enabled);
        assert_eq!(c.target, id);
    }

    // A placeholder can also be the literal name of an item.
    let mut previous = remove.key;
    for (edit_id, data) in [
        (5, &b"\x60"[..]),
        (6, b"\x6aEmpty item"),
        (7, b"\x61 "),
        (8, b"\x61\t"),
    ] {
        view.entries[3] = entry(edit_id, id, Change { data, ..OAT });
        let current = &draw(&view).columns[0];
        let Leaf::Button(button, ..) = &current[4][2] else {
            panic!("missing Remove")
        };
        assert_eq!(button.target, id);
        assert_eq!(button.label, "Remove Empty item");
        assert_ne!(button.key, previous);
        previous = button.key;
    }
}
