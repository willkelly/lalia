//! Dice 1. Validate the whole request before asking for any randomness.
use std::fmt::Write;

const USAGE: &str = "Try /roll 4d6kh3 + 2, 2d20kl1 or d6 + d4 fire.";
const COUNT: &str = "Roll 1 to 200 dice in all, counting discarded dice.";
const OVERFLOW: &str = "Use smaller numbers. The roll must fit in a signed 64-bit integer.";
const TOO_LONG: &str =
    "The full roll might exceed 1,024 bytes. Shorten the label or roll fewer dice.";
const ARROW: &str = " → ";
const PREFIX: &str = "Dice 1: ";
const SEPARATOR: &str = "; ";

#[derive(Debug, PartialEq, Eq)]
struct Pool {
    count: usize,
    sides: u32,
    keep: usize,
    lowest: bool,
    subtract: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Roll {
    request: String,
    pools: Vec<Pool>,
    modifier: i64,
    maximum: usize,
}

fn digits<'a>(input: &mut &'a str) -> &'a str {
    let n = input.bytes().take_while(u8::is_ascii_digit).count();
    let (number, rest) = input.split_at(n);
    *input = rest;
    number
}

impl Pool {
    fn parse(
        number: &str,
        rest: &mut &str,
        subtract: bool,
        request: &mut String,
    ) -> Result<Self, &'static str> {
        let count = if number.is_empty() {
            1
        } else {
            number.parse::<usize>().map_err(|_| COUNT)?
        };
        if !(1..=200).contains(&count) {
            return Err(COUNT);
        }
        let sides = digits(rest).parse::<u32>().unwrap_or(0);
        if !(2..=1000).contains(&sides) {
            return Err("Use dice with 2 to 1,000 sides.");
        }
        write!(request, "{count}d{sides}").unwrap();
        let kind = rest.get(..2).unwrap_or_default();
        let lowest = kind.eq_ignore_ascii_case("kl");
        let keep = if lowest || kind.eq_ignore_ascii_case("kh") {
            *rest = &rest[2..];
            let k = digits(rest).parse::<usize>().unwrap_or(0);
            if !(1..=count).contains(&k) {
                return Err("Keep at least one die and at most the number rolled in that term.");
            }
            write!(request, "{}{k}", if lowest { "kl" } else { "kh" }).unwrap();
            k
        } else {
            count
        };
        Ok(Self {
            count,
            sides,
            keep,
            lowest,
            subtract,
        })
    }

    fn face_bytes(&self) -> usize {
        // Widest possible dice, intervening spaces and parentheses around discards.
        self.count * self.sides.to_string().len() + self.count - 1 + 2 * (self.count - self.keep)
    }
}

impl Roll {
    pub fn parse(input: &str) -> Result<Self, &'static str> {
        let mut rest = input.trim_matches([' ', '\t']);
        let mut request = String::new();
        let mut pools = Vec::new();
        let mut count = 0;
        let mut modifier = 0i64;
        let (mut min, mut max) = (0i64, 0i64);
        loop {
            let subtract = rest.starts_with('-');
            if subtract || rest.starts_with('+') {
                rest = rest[1..].trim_start_matches([' ', '\t']);
            }
            if !request.is_empty() {
                request.push_str(if subtract { " - " } else { " + " });
            } else if subtract {
                request.push('-');
            }
            let number = digits(&mut rest);
            let (low, high) = if let Some(after_d) = rest.strip_prefix(['d', 'D']) {
                rest = after_d;
                let pool = Pool::parse(number, &mut rest, subtract, &mut request)?;
                count += pool.count;
                if count > 200 {
                    return Err(COUNT);
                }
                let low = i64::try_from(pool.keep).unwrap();
                let high = low * i64::from(pool.sides);
                pools.push(pool);
                (low, high)
            } else {
                if number.is_empty() {
                    return Err(USAGE);
                }
                let value = number.parse::<i64>().map_err(|_| OVERFLOW)?;
                write!(request, "{value}").unwrap();
                modifier = modifier
                    .checked_add(if subtract { -value } else { value })
                    .ok_or(OVERFLOW)?;
                (value, value)
            };
            min = min
                .checked_add(if subtract { -high } else { low })
                .ok_or(OVERFLOW)?;
            max = max
                .checked_add(if subtract { -low } else { high })
                .ok_or(OVERFLOW)?;
            let next = rest.trim_start_matches([' ', '\t']);
            if next.starts_with(['+', '-']) {
                rest = next;
                continue;
            }
            if !next.is_empty() {
                if rest == next || !next.chars().all(char::is_alphabetic) {
                    return Err(USAGE);
                }
                request.push(' ');
                request.push_str(next);
            }
            break;
        }
        if pools.is_empty() {
            return Err(USAGE);
        }
        let faces =
            pools.iter().map(Pool::face_bytes).sum::<usize>() + (pools.len() - 1) * SEPARATOR.len();
        let maximum = PREFIX.len()
            + request.len()
            + 2 * ARROW.len()
            + faces
            + min.to_string().len().max(max.to_string().len());
        if maximum > 1024 {
            return Err(TOO_LONG);
        }
        Ok(Self {
            request,
            pools,
            modifier,
            maximum,
        })
    }

    pub fn maximum(&self) -> usize {
        self.maximum
    }

    pub fn draw(&self, block: &[u8]) -> Option<String> {
        let mut words = block
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes);
        let mut line = format!("{PREFIX}{}{ARROW}", self.request);
        let mut dice = 0i64;
        for (i, pool) in self.pools.iter().enumerate() {
            if i != 0 {
                line.push_str(SEPARATOR);
            }
            let mut values = Vec::with_capacity(pool.count);
            for _ in 0..pool.count {
                values.push(words.find_map(|word| face(word, pool.sides))?);
            }
            // Stable sort breaks ties in draw order. Keep that order for display.
            let mut order: Vec<_> = (0..pool.count).collect();
            order.sort_by_key(|&j| {
                if pool.lowest {
                    values[j]
                } else {
                    pool.sides - values[j]
                }
            });
            let mut kept = vec![false; pool.count];
            for &j in &order[..pool.keep] {
                kept[j] = true;
            }
            for (j, value) in values.into_iter().enumerate() {
                if j > 0 {
                    line.push(' ');
                }
                if kept[j] {
                    write!(line, "{value}").unwrap();
                    let value = i64::from(value);
                    dice += if pool.subtract { -value } else { value };
                } else {
                    write!(line, "({value})").unwrap();
                }
            }
        }
        write!(line, "{ARROW}{}", dice + self.modifier).unwrap();
        Some(line)
    }
}

// Drop the incomplete last group so every face has the same number of words.
pub(super) fn face(word: u16, sides: u32) -> Option<u32> {
    let n = u32::from(word);
    (n < 65536 / sides * sides).then_some(n % sides + 1)
}
