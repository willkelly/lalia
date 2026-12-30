//! Only explicit submissions cross this boundary. No Chat or pane context.
use minicbor::{Decoder, bytes::ByteVec};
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

const MAX_ANSWER: usize = 1024 + 7;

impl Size {
    fn read(raw: &[u8]) -> Option<Self> {
        let mut d = Decoder::new(raw);
        if d.array().ok()? != Some(3) || d.u8().ok()? != 1 {
            return None;
        }
        let random = usize::from(d.u16().ok()?);
        let maximum = usize::from(d.u16().ok()?);
        (d.position() == raw.len()
            && (1..=1024).contains(&random)
            && (1..=MAX_ANSWER).contains(&maximum))
        .then_some(Self { random, maximum })
    }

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
        Ok(Self {
            bytes: minicbor::to_vec((argument, block)).map_err(|_| io::ErrorKind::InvalidInput)?,
            allow_random,
        })
    }

    pub fn ask(self, draw: impl FnOnce(Vec<u8>) -> io::Result<Vec<u8>>) -> io::Result<Reply> {
        let raw = draw(self.bytes)?;
        if self.allow_random
            && let Some(size) = Size::read(&raw)
        {
            return Ok(Reply::Size(size));
        }
        answer(&raw)
            .map(Reply::Card)
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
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

fn answer(raw: &[u8]) -> Option<Answer> {
    let mut d = Decoder::new(raw);
    if d.array().ok()? != Some(3) || d.u8().ok()? != 0 {
        return None;
    }
    let title = d.str().ok()?;
    let count = d.array().ok()??;
    if title.len() > 128 || !plain(title) || !(1..=8).contains(&count) {
        return None;
    }
    let mut left = 1024usize;
    let mut lines = Vec::new();
    for _ in 0..count {
        let line = d.str().ok()?;
        left = left.checked_sub(line.len())?;
        if !plain(line) {
            return None;
        }
        lines.push(line.to_owned());
    }
    (d.position() == raw.len()).then(|| Answer {
        title: title.to_owned(),
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guest_gets_only_the_literal_argument_and_null() {
        let request = Request::new(" /msg", false).unwrap();
        let Reply::Card(card) = request
            .ask(|bytes| {
                assert_eq!(bytes, b"\x82\x65 /msg\xf6");
                Ok(minicbor::to_vec((0, "Result", ["/msg", "next"])).unwrap())
            })
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(card.title, "Result");
        assert_eq!(card.lines, ["/msg", "next"]);
        for random in [false, true] {
            assert!(Request::new(&"é".repeat(512), random).is_ok());
            assert!(Request::new(&"é".repeat(513), random).is_err());
            assert!(Request::new("a\u{2028}b", random).is_err());
        }
    }

    #[test]
    fn draw_one_whole_block_only_after_bounded_sizing() {
        for argument in ["4d6kh3+2", "200d6", "draw a card"] {
            let first = Request::new(argument, true).unwrap();
            assert!(matches!(
                first.ask(|bytes| {
                    assert_eq!(bytes, minicbor::to_vec((argument, None::<()>)).unwrap());
                    Ok(minicbor::to_vec((0, "Help", ["Try again"])).unwrap())
                }),
                Ok(Reply::Card(_))
            ));
        }
        let request = Request::new("private", false).unwrap();
        assert!(request.ask(|_| Ok(vec![0x83, 1, 1, 1])).is_err());
        let size = |n: u16, max: u16| {
            Request::new("4d6", true).unwrap().ask(|bytes| {
                assert_eq!(bytes, b"\x82\x634d6\xf6");
                Ok(minicbor::to_vec((1, n, max)).unwrap())
            })
        };
        for (n, max) in [(0, 8), (1025, 8), (1, 0), (1, 1032)] {
            assert!(size(n, max).is_err());
        }
        let Reply::Size(size) = size(32, 8).unwrap() else {
            panic!()
        };
        let mut draws = 0;
        let request = size
            .draw("4d6", |block| {
                draws += 1;
                assert_eq!(block.len(), 32);
                block.fill(7);
                Ok(())
            })
            .unwrap();
        assert!(request.clone().ask(|_| Ok(vec![0x83, 1, 1, 1])).is_err());
        for (question, last) in [(request.clone(), "10"), (request, "100")] {
            let Reply::Card(card) = question
                .ask(|bytes| {
                    assert_eq!(&bytes[..7], b"\x82\x634d6\x58\x20");
                    assert_eq!(&bytes[7..], &[7; 32]);
                    Ok(minicbor::to_vec((0, "roll", ["4d6: ", last])).unwrap())
                })
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(size.accepts(&card), last == "10");
        }
        assert_eq!(draws, 1);
    }

    #[test]
    fn accept_exactly_one_bounded_plain_answer() {
        let encode = |title: &str, lines: &[&str]| minicbor::to_vec((0, title, lines)).unwrap();
        let line = "é".repeat(64);
        let mut valid = encode(&line, &[line.as_str(); 8]);
        assert!(answer(&valid).is_some());
        valid.push(0);
        for bad in [
            valid,
            encode(&"é".repeat(65), &["ok"]),
            encode("x", &[]),
            encode("x", &[""; 9]),
            encode("x", &[&"a".repeat(1024), "b"]),
            encode("x\n", &["ok"]),
            encode("x", &["a\u{2066}"]),
            encode("x", &["a\0"]),
            vec![0x83, 1, 0, 0],
            vec![0x83, 0, 0x60, 0x9f, 0x60, 0xff],
            vec![0x83, 0, 0x60, 0x81, 0x61, 0xff],
        ] {
            assert!(answer(&bad).is_none());
        }
    }
}
