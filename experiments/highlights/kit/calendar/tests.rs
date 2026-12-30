use super::*;
use lalia_pane::{Entry, Local};

fn change(kind: u32, data: &[u8]) -> Change<'_> {
    Change {
        kind,
        data,
        author: 1,
        mine: true,
    }
}

fn body(all_day: bool, start: i64, end: i64) -> Vec<u8> {
    minicbor::to_vec((all_day, start, end, ["Jo", ""])).unwrap()
}

#[test]
fn last_valid_edit_moves_the_interval_even_across_months() {
    let create = change(CREATE, b"\x84\xf5\x00\x01\x80");
    let february = change(EDIT, b"\x85\xf5\x18\x1f\x18\x20\x83\x61X\x61Y\x61Z\x81\xf6");
    let broken = change(EDIT, b"\x84\xf5\x02\x02\x80");
    assert_eq!(event(create.data).unwrap().fields, ["", ""]);
    assert_eq!(event(february.data).unwrap().fields, ["X", "Y"]);
    assert_eq!(
        reduce(FORMAT, &[create]).keep,
        [(0, true, Some(Key::Interval(0, 1)))]
    );
    let result = reduce(FORMAT, &[create, february, broken, change(REMOVE, &[0xf6])]);
    assert_eq!(
        result.keep,
        [(0, true, None), (1, true, Some(Key::Interval(31, 32)))]
    );
    assert!(result.free.is_empty());
    let back = change(EDIT, create.data);
    let moved = reduce(FORMAT, &[create, february, back]);
    assert_eq!(
        moved.keep,
        [(0, true, None), (2, true, Some(Key::Interval(0, 1)))]
    );
    let removed = reduce(FORMAT, &[create, change(REMOVE, &[]), february, back]);
    assert_eq!(removed.keep, [(0, false, None), (1, false, None)]);
    assert!(removed.free.is_empty());
}

#[test]
fn reject_bad_civil_and_instant_bounds_and_damaged_extensions() {
    for (all_day, unit) in [(true, 1), (false, 86_400_000)] {
        let min = -719_162 * unit;
        let max = 2_932_897 * unit;
        assert!(event(&body(all_day, min, max - 1)).is_some());
        for (start, end) in [(min - 1, 0), (1, 1), (2, 1), (0, max)] {
            assert!(event(&body(all_day, start, end)).is_none());
        }
    }
    for data in [
        &b"\x84\xf5\x00\x01\x80\xf6"[..],
        b"\x84\xf5\x00\x01\x83\x60\x60\xf6",
        b"\x85\xf5\x00\x01\x80\x81\xff",
        b"\x85\xf5\x00\x01\x80\xbf\x01\xff",
    ] {
        assert!(event(data).is_none());
    }
}

#[test]
fn spanning_and_all_day_events_precede_both_occurrences_of_a_repeated_hour() {
    let time = |month, day, hour| Local {
        year: 2026,
        month,
        day,
        hour,
        minute: 0,
    };
    let data = [
        body(false, 1_793_512_800_000, 1_793_516_400_000),
        body(true, 20_758, 20_759),
        body(false, 1_793_509_200_000, 1_793_512_800_000),
        body(true, 20_757, 20_790),
    ];
    let row = |i: usize, id, start, end| Entry {
        id,
        target: 0,
        format: FORMAT,
        links: vec![],
        change: change(CREATE, &data[i]),
        local: Some((start, end)),
    };
    let view = View {
        month: Some((2026, 11)),
        entries: vec![
            row(0, 42, time(11, 1, 1), time(11, 1, 2)),
            row(1, 90, time(11, 1, 0), time(11, 2, 0)),
            row(2, 7, time(11, 1, 1), time(11, 1, 1)),
            row(3, 53, time(10, 31, 0), time(12, 3, 0)),
        ],
        ..View::default()
    };
    assert_eq!(
        draw(&view),
        Drawing::rows(vec![
            vec![Leaf::Form(&FIELDS)],
            vec![
                Leaf::Date(53),
                Leaf::Date(90),
                Leaf::Date(7),
                Leaf::Date(42)
            ],
        ])
    );
}

#[test]
fn full_month_fits_and_only_converted_winners_are_drawn() {
    let day = |day| Local {
        year: 1970,
        month: 1,
        day,
        hour: 0,
        minute: 0,
    };
    let mut view = View {
        month: Some((1970, 1)),
        ..View::default()
    };
    assert_eq!(draw(&view), Drawing::rows(vec![vec![Leaf::Form(&FIELDS)]]));
    let mut row = Entry {
        id: 1,
        target: 0,
        format: FORMAT,
        links: vec![],
        change: change(CREATE, b"\x84\xf5\x00\x01\x80"),
        local: None,
    };
    view.entries.push(row.clone());
    row.local = Some((day(1), day(2)));
    for id in 2..=256 {
        row.id = id;
        view.entries.push(row.clone());
    }
    view.entries[1].target = 1;
    view.entries[1].change.kind = EDIT;
    let rows = draw(&view).columns.pop().unwrap();
    assert_eq!(rows.len(), 33);
    assert!(rows.iter().all(|r| (1..=8).contains(&r.len())));
    assert!(
        rows.into_iter()
            .skip(1)
            .flatten()
            .eq((2..=256).map(Leaf::Date))
    );
}
