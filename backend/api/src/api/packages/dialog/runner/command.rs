//! Only explicit submissions cross this boundary. No Chat or pane context.
use crate::api::extensions::drawing::wire;
use minicbor::bytes::ByteVec;
use std::io;

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    bytes: Vec<u8>,
    allow_random: bool,
}

pub enum Reply {
    Card(Answer),
    Size(Size),
}

pub struct Size {
    random: usize,
    maximum: usize,
}

const SUPPORTED: &[u8] = &[0];

impl Size {
    /// The encoded question owns the whole block. Only these same bytes
    /// can be given to another worker on a pure-question retry.
    pub fn draw(
        &self,
        argument: &str,
        fill: impl FnOnce(&mut [u8]) -> io::Result<()>,
    ) -> io::Result<Request> {
        let mut block = vec![0; self.random];
        fill(&mut block)?;
        Request::encode(argument, Some(block.into()), false)
    }

    pub fn accepts(&self, answer: &Answer) -> bool {
        let bytes = answer.lines.iter().map(String::len).sum::<usize>() + answer.lines.len() - 1;
        bytes <= self.maximum && answer.lines.iter().any(|line| !line.trim().is_empty())
    }
}

pub struct Answer {
    pub title: String,
    pub lines: Vec<String>,
}

impl Request {
    pub fn new(argument: &str, allow_random: bool) -> io::Result<Self> {
        if argument.len() > 1024
            || argument.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}', '\x0b', '\x0c'])
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Self::encode(argument, None, allow_random)
    }

    fn encode(argument: &str, block: Option<ByteVec>, allow_random: bool) -> io::Result<Self> {
        let mut e = wire::begin("", (0, 0, 0, false), SUPPORTED);
        e.array(0).unwrap();
        wire::sources(&mut e, 2, &[], 0);
        e.encode((argument, block)).unwrap();
        Ok(Self {
            bytes: wire::finish(e)?,
            allow_random,
        })
    }

    pub fn ask(self, draw: impl FnOnce(Vec<u8>) -> io::Result<Vec<u8>>) -> io::Result<Reply> {
        let raw = draw(self.bytes)?;
        reply(&raw, self.allow_random).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }
}

fn plain(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    })
}

fn reply(raw: &[u8], allow_random: bool) -> Option<Reply> {
    let tree = wire::tree(raw, SUPPORTED).ok()?;
    // The signed right permits sizing. The caller checks consent before
    // filling the block, so it can explain a declined draw privately.
    if let Some(wire::Effect::Random(random, maximum)) = tree.effect {
        return allow_random.then_some(Reply::Size(Size { random, maximum }));
    }
    let rows = tree
        .single_rows(|leaf| {
            let wire::Leaf::Text(text) = leaf else {
                return None;
            };
            plain(text).then_some(*text)
        })
        .ok()?;
    let (&title, lines) = rows.split_first()?;
    if title.len() > 128
        || !(1..=8).contains(&lines.len())
        || lines.iter().map(|s| s.len()).sum::<usize>() > 1024
    {
        return None;
    }
    Some(Reply::Card(Answer {
        title: title.to_owned(),
        lines: lines.iter().map(|s| (*s).to_owned()).collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: &[u8] = b"\x8b\x60\0\0\0\xf4\x81\0\x80\x02\x40\x80";

    fn card(title: &str, lines: &[&str]) -> Vec<u8> {
        let rows: Vec<_> = std::iter::once(title)
            .chain(lines.iter().copied())
            .map(|line| [(0, line)])
            .collect();
        minicbor::to_vec(([rows], ByteVec::from(vec![]), None::<()>)).unwrap()
    }

    fn size(random: u16, maximum: u16) -> Vec<u8> {
        minicbor::to_vec((
            Vec::<()>::new(),
            ByteVec::from(vec![]),
            (1, random, maximum),
        ))
        .unwrap()
    }

    #[test]
    fn the_guest_gets_only_the_literal_argument_and_null() {
        let request = Request::new(" /msg", false).unwrap();
        let Reply::Card(card) = request
            .ask(|bytes| {
                assert_eq!(bytes, [PRIVATE, b"\x82\x65 /msg\xf6"].concat());
                Ok(card("Result", &["/msg", "next"]))
            })
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(card.title, "Result");
        assert_eq!(card.lines, ["/msg", "next"]);
        for random in [false, true] {
            for n in 1023..=1025 {
                let text = "é".repeat(n / 2) + &"x".repeat(n % 2);
                assert_eq!(Request::new(&text, random).is_ok(), n <= 1024);
            }
            assert!(Request::new("a\u{2028}b", random).is_err());
        }
    }

    #[test]
    fn draw_one_whole_block_only_after_bounded_sizing() {
        for argument in ["4d6kh3+2", "200d6", "draw a card"] {
            let first = Request::new(argument, true).unwrap();
            assert!(matches!(
                first.ask(|bytes| {
                    let event = minicbor::to_vec((argument, None::<()>)).unwrap();
                    assert_eq!(bytes, [PRIVATE, &event].concat());
                    Ok(card("Help", &["Try again"]))
                }),
                Ok(Reply::Card(_))
            ));
        }
        let request = Request::new("private", false).unwrap();
        assert!(request.ask(|_| Ok(size(1, 1))).is_err());
        let ask = |n, max| {
            Request::new("4d6", true).unwrap().ask(|bytes| {
                assert_eq!(bytes, [PRIVATE, b"\x82\x634d6\xf6"].concat());
                Ok(size(n, max))
            })
        };
        for n in [0, 1023, 1024, 1025] {
            for max in [0, 1030, 1031, 1032] {
                assert_eq!(
                    matches!(ask(n, max), Ok(Reply::Size(_))),
                    (1..=1024).contains(&n) && (1..=1031).contains(&max)
                );
            }
        }
        let Reply::Size(bound) = ask(32, 8).unwrap() else {
            panic!()
        };
        let mut draws = 0;
        let request = bound
            .draw("4d6", |block| {
                draws += 1;
                assert_eq!(block.len(), 32);
                block.fill(7);
                Ok(())
            })
            .unwrap();
        assert!(request.clone().ask(|_| Ok(size(1, 1))).is_err());
        for (question, last) in [(request.clone(), "10"), (request, "100")] {
            let Reply::Card(card) = question
                .ask(|bytes| {
                    assert_eq!(bytes, [PRIVATE, b"\x82\x634d6\x58\x20", &[7; 32]].concat());
                    Ok(card("roll", &["4d6: ", last]))
                })
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(bound.accepts(&card), last == "10");
        }
        assert_eq!(draws, 1);
    }

    #[test]
    fn accept_exactly_one_bounded_plain_answer() {
        for n in 0..=2 {
            let fits = n <= 1;
            for bytes in [
                card(&"x".repeat(127 + n), &["ok"]),
                card("x", &vec!["ok"; 7 + n]),
                card("x", &[&"a".repeat(1022 + n), "b"]),
            ] {
                assert_eq!(matches!(reply(&bytes, false), Some(Reply::Card(_))), fits);
            }
        }
        let line = "é".repeat(64);
        let mut valid = card(&line, &[line.as_str(); 8]);
        assert!(matches!(reply(&valid, false), Some(Reply::Card(_))));
        valid.push(0);
        for bad in [
            valid,
            card("x", &[]),
            card("x\n", &["ok"]),
            card("x", &["a\u{2066}"]),
            card("x", &["a\0"]),
            minicbor::to_vec((0, "old", ["answer"])).unwrap(),
            b"\x83\x81\x9f\x81\x82\0\x60\x81\x82\0\x60\xff\x40\xf6".to_vec(),
            b"\x83\x81\x82\x81\x82\0\x60\x81\x82\0\x61\xff\x40\xf6".to_vec(),
        ] {
            assert!(reply(&bad, false).is_none());
        }
    }

    #[test]
    fn private_answers_cannot_add_columns_leaves_state_or_effects() {
        let row = [(0, "text")];
        let column = [row, row];
        let empty = ByteVec::from(vec![]);
        let state = ByteVec::from(vec![1]);
        let effect = (1, 32, 8);
        for bad in [
            minicbor::to_vec(([column, column], &empty, None::<()>)).unwrap(),
            minicbor::to_vec(([(row, [row[0]; 2])], &empty, None::<()>)).unwrap(),
            minicbor::to_vec(([(row, [[4]])], &empty, None::<()>)).unwrap(),
            minicbor::to_vec(([column], &state, None::<()>)).unwrap(),
            minicbor::to_vec(([column], &empty, effect)).unwrap(),
            minicbor::to_vec((Vec::<()>::new(), &state, effect)).unwrap(),
        ] {
            assert!(reply(&bad, true).is_none());
        }
    }
}
