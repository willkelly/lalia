use super::*;
use lalia_pane::Entry;

const MILK: Change<'static> = Change {
    author: 9,
    mine: true,
    kind: ADD,
    value: Value::Text("milk"),
};
const RENAME: Change<'static> = Change {
    author: 4,
    mine: false,
    kind: EDIT,
    value: Value::Text("oat milk"),
};
const CHECK: Change<'static> = Change {
    author: 4,
    mine: false,
    kind: SET,
    value: Value::Check(true),
};
const DELETE: Change<'static> = Change {
    author: 9,
    mine: true,
    kind: REMOVE,
    value: Value::Empty,
};

#[test]
fn long_unicode_add_keeps_the_whole_item_and_both_actions() {
    let text = "🍎".repeat(255);
    let change = Change {
        value: Value::Text(&text),
        ..MILK
    };
    let view = View {
        instance: "home",
        width: 320,
        height: 600,
        scale: 1000,
        dark: false,
        supported: vec![0, 1, 2, 3],
        entries: vec![Entry {
            links: vec![],
            id: 1,
            target: 0,
            change,
        }],
    };
    let rows = draw(&view);
    let [
        Leaf::Checkbox(item, false),
        Leaf::Field(edit),
        Leaf::Button(remove),
    ] = &rows[1][..]
    else {
        panic!("missing long item")
    };
    assert_eq!(item.label, text);
    for (control, verb) in [(edit, "Edit 🍎"), (remove, "Remove 🍎")] {
        assert!(control.label.starts_with(verb));
        assert!(control.label.ends_with('…'));
        assert!(control.label.len() <= 1024);
        assert_eq!(control.target, 1);
    }
}

// Map the package's local indices back to original signed positions.
fn fold(all: &[Change<'_>], mut batch: Vec<usize>) -> Kept {
    batch.sort_unstable();
    batch.dedup();
    let input: Vec<_> = batch.iter().map(|&i| all[i]).collect();
    reduce("home", &input)
        .into_iter()
        .map(|(i, draw)| (batch[i], draw))
        .collect()
}

#[test]
fn every_split_including_backdated_edits_has_the_cold_result() {
    let changed = Change {
        value: Value::Text("tea"),
        ..RENAME
    };
    let unchecked = Change {
        value: Value::Check(false),
        ..CHECK
    };
    let wrong = Change {
        value: Value::Check(true),
        ..DELETE
    };
    let all = [
        MILK, CHECK, changed, wrong, RENAME, unchecked, DELETE, CHECK, RENAME, DELETE,
    ];
    for (n, expected) in [
        (6, vec![(0, true), (4, true), (5, true)]),
        (9, vec![(0, false), (6, false)]),
        (10, vec![(0, false), (9, false)]),
    ] {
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
fn editing_one_item_changes_its_remove_button_but_moving_it_does_not() {
    let add = Entry {
        links: vec![],
        id: 65536,
        target: 0,
        change: MILK,
    };
    let mut view = View {
        instance: "home",
        width: 300,
        height: 600,
        scale: 1000,
        dark: false,
        supported: vec![0, 1, 2, 3],
        entries: vec![add.clone()],
    };
    let first = draw(&view);
    view.entries.insert(0, Entry { id: 2, ..add });
    assert_eq!(draw(&view)[2], first[1]);
    view.entries.push(Entry {
        links: vec![],
        id: 3,
        target: add.id,
        change: RENAME,
    });
    view.entries.push(Entry {
        links: vec![],
        id: 4,
        target: add.id,
        change: CHECK,
    });
    let last = draw(&view);
    let [
        Leaf::Checkbox(tick, true),
        Leaf::Field(edit),
        Leaf::Button(remove),
    ] = &last[2][..]
    else {
        panic!("missing controls")
    };
    assert_eq!(tick.label, "oat milk");
    assert_eq!(edit.label, "Edit oat milk");
    assert_eq!(remove.label, "Remove oat milk");
    let Leaf::Button(old) = &first[1][2] else {
        panic!("missing Remove")
    };
    assert_eq!(old.label, "Remove milk");
    assert_eq!(remove.key, old.key);
    for c in [tick, edit, remove] {
        assert!(c.enabled);
        assert_eq!(c.target, add.id);
    }

    // A placeholder can also be the literal name of an item.
    let mut previous = remove.key;
    for (id, name) in [(5, ""), (6, "Empty item"), (7, " "), (8, "\t")] {
        let change = Change {
            value: Value::Text(name),
            ..RENAME
        };
        view.entries[2] = Entry {
            links: vec![],
            id,
            target: add.id,
            change,
        };
        let current = draw(&view);
        let Leaf::Button(button) = &current[2][2] else {
            panic!("missing Remove")
        };
        assert_eq!(button.target, add.id);
        assert_eq!(button.label, "Remove Empty item");
        assert_ne!(button.key, previous);
        previous = button.key;
    }
}
