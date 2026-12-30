use super::*;
use lalia_pane::dated::{Event, Local};

#[test]
fn spanning_and_all_day_events_precede_both_occurrences_of_a_repeated_hour() {
    let time = |month, day, hour| Local {
        year: 2026,
        month,
        day,
        hour,
        minute: 0,
    };
    let event = |all_day, start, end, local_start, local_end| Event {
        author: 1,
        mine: true,
        all_day,
        start,
        end,
        local_start,
        local_end,
        fields: vec!["Jo", ""],
    };
    let page = Month {
        width: 300,
        height: 480,
        dark: false,
        scale: 1000,
        year: 2026,
        month: 11,
        events: vec![
            event(
                false,
                1_793_512_800_000,
                1_793_516_400_000,
                time(11, 1, 1),
                time(11, 1, 2),
            ),
            event(true, 20_758, 20_759, time(11, 1, 0), time(11, 2, 0)),
            event(
                false,
                1_793_509_200_000,
                1_793_512_800_000,
                time(11, 1, 1),
                time(11, 1, 1),
            ),
            event(true, 20_757, 20_790, time(10, 31, 0), time(12, 3, 0)),
        ],
    };
    assert_eq!(arrange(&page), [3, 1, 2, 0]);
}
