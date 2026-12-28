//! Whom a text names: `@` and the name of a member, in any case, not inside
//! a word. The longest name wins. Members with the same name are all named.
use lalia_node::sync::app::Directory;
use lalia_node::{MENTION_LIMIT, MemberId};

pub(crate) fn recipients(text: &str, names: &Directory) -> Vec<MemberId> {
    let mut members: Vec<_> = (names.devices())
        .filter(|(.., active)| *active)
        .filter_map(|(_, m, _)| Some((m, names.member_name(m)?)))
        .collect();
    members.sort_unstable();
    members.dedup();
    mentions(text, &members)
}

fn mentions(text: &str, members: &[(MemberId, &str)]) -> Vec<MemberId> {
    let mut named = Vec::new();
    let mut before = None;
    for (at, c) in text.char_indices() {
        if c == '@' && !before.is_some_and(char::is_alphanumeric) {
            let rest = &text[at + 1..];
            let found = members
                .iter()
                .filter_map(|&(m, name)| Some((starts(rest, name)?, m)));
            let found: Vec<_> = found.collect();
            let longest = found.iter().map(|(length, _)| *length).max();
            for (length, member) in found {
                if Some(length) == longest && !named.contains(&member) {
                    named.push(member);
                }
            }
        }
        before = Some(c);
    }
    named.truncate(MENTION_LIMIT);
    named
}

/// How many bytes of the text are this name.
fn starts(text: &str, name: &str) -> Option<usize> {
    let mut wanted = name.trim().chars().flat_map(char::to_lowercase).peekable();
    wanted.peek()?;
    for (at, c) in text.char_indices() {
        if wanted.peek().is_none() {
            return (!c.is_alphanumeric()).then_some(at);
        }
        if !c.to_lowercase().all(|c| wanted.next() == Some(c)) {
            return None;
        }
    }
    wanted.peek().is_none().then_some(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_counts_as_a_whole_word_after_an_at_sign() {
        let id = |n| MemberId::from_bytes([n; 32]);
        let members = [
            (id(1), "Will"),
            (id(2), "Will Test"),
            (id(3), "ÉMILE"),
            (id(4), "will"),
            (id(5), " "),
        ];
        for (text, named) in [
            ("@will", vec![1, 4]),
            ("hi @WILL, and @émile!", vec![1, 4, 3]),
            ("@Will test", vec![2]),
            ("@Will testing", vec![1, 4]),
            ("@willow a@will will @ @@", vec![]),
            ("(@will @will)", vec![1, 4]),
            ("@", vec![]),
        ] {
            let named: Vec<_> = named.into_iter().map(id).collect();
            assert_eq!(mentions(text, &members), named, "{text}");
        }
    }
}
