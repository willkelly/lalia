use super::*;
use lalia_pane::directory::Entry;

#[test]
fn sorts_each_group_and_keeps_people_with_matching_names_distinct() {
    let channel = |name, archived, unread| Entry {
        name,
        source: Source::Channel { archived, unread },
    };
    let person = |name, online| Entry {
        name,
        source: Source::Person { online },
    };
    let page = Page {
        width: 320,
        height: 240,
        scale: 1000,
        dark: false,
        entries: vec![
            channel("Archive", true, Access::Known(3)),
            person("Mira", Access::Withheld),
            channel("Books", false, Access::Known(0)),
            person("Jo", Access::Known(true)),
            channel("Walks", false, Access::Known(1)),
            person("Mira", Access::Unknown),
            person("ada", Access::Known(false)),
            channel("Art", false, Access::Unknown),
        ],
    };
    assert_eq!(arrange(&page), [3, 6, 1, 5, 4, 7, 2, 0]);
}
