use super::*;
use lalia_pane::{Destination, Leaf};

#[test]
fn sorts_each_group_and_keeps_people_with_matching_names_distinct() {
    let channel = |id, name, archived, unread| Destination {
        reference: [id; 16],
        name,
        source: Source::Channel { archived, unread },
    };
    let person = |id, name, online| Destination {
        reference: [id; 16],
        name,
        source: Source::Person { online },
    };
    let view = View {
        directory: vec![
            channel(0, "Archive", true, Access::Known(3)),
            person(1, "Mira", Access::Withheld),
            channel(2, "Books", false, Access::Known(0)),
            person(3, "Jo", Access::Known(true)),
            channel(4, "Walks", false, Access::Known(1)),
            person(5, "Mira", Access::Unknown),
            person(6, "ada", Access::Known(false)),
            channel(7, "Art", false, Access::Unknown),
        ],
        ..View::default()
    };
    let rows = [
        (0, 3),
        (0, 6),
        (0, 1),
        (0, 5),
        (1, 4),
        (1, 7),
        (1, 2),
        (1, 0),
    ]
    .map(|(source, id)| vec![Leaf::Destination(source, [id; 16])]);
    assert_eq!(draw(&view), Drawing::rows(rows.into()));
    assert_eq!(draw(&View::default()), Drawing::default());
}
