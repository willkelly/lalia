use super::*;
use dice::Roll;

fn submit(argument: &str, random: Option<&[u8]>) -> Drawing {
    draw(&View {
        place: Place::Answer { argument, random },
        ..View::default()
    })
}

#[test]
fn normalized_requests_round_trip_and_bound_the_complete_answer() {
    for die in ["d", "D"] {
        for kind in ["kh", "kH", "Kh", "KH", "kl", "kL", "Kl", "KL"] {
            let input = format!("{die}20 + 2{die}20{kind}1 FiRe");
            let normalized = format!("1d20 + 2d20{}1 FiRe", kind.to_ascii_lowercase());
            let roll = Roll::parse(&input).unwrap();
            assert_eq!(roll, Roll::parse(&normalized).unwrap());
            assert!(
                roll.draw(&[0; 6])
                    .unwrap()
                    .starts_with(&format!("Dice 1: {normalized} → "))
            );
        }
    }
    for n in 1..=20 {
        for sides in [2, 9, 10, 99, 100, 993, 1000] {
            for sign in ["+", "-"] {
                let input = format!("  d20{sign}0{n}d{sides}kl1\t-009 火  ");
                let roll = Roll::parse(&input).unwrap();
                let Some(Effect::Random(1024, bound)) = submit(&input, None).effect else {
                    panic!("{input}")
                };
                for word in [0u16, sides - 1] {
                    let block = word.to_le_bytes().repeat(512);
                    let line = roll.draw(&block).unwrap();
                    let normalized = line
                        .strip_prefix("Dice 1: ")
                        .unwrap()
                        .split_once(" → ")
                        .unwrap()
                        .0;
                    assert_eq!(normalized, format!("1d20 {sign} {n}d{sides}kl1 - 9 火"));
                    assert_eq!(Roll::parse(normalized).unwrap(), roll);
                    let first = i32::from(word % 20) + 1;
                    let second = i32::from(word) + 1;
                    let total = first - 9 + if sign == "-" { -second } else { second };
                    assert!(line.ends_with(&format!(" → {total}")));
                    assert!(line.len() <= bound && bound <= 1024);
                    assert_eq!(submit(&input, Some(&block)), answer(line));
                }
            }
        }
    }
}

#[test]
fn invalid_or_unprintable_rolls_never_request_randomness() {
    let refuse = |input: &str| {
        let card = submit(input, None);
        assert!(card.effect.is_none(), "{input}");
        assert!(matches!(&card.columns[..], [rows] if rows.len() == 2));
    };
    for input in [
        "",
        "1",
        "d",
        "0d6",
        "d1",
        "d1001",
        "2d6kh0",
        "2d6kl3",
        "2d6kh",
        "d6+",
        "d6--2",
        "d6 3",
        "d6d6",
        "d6 x y",
        "d6 \u{202e}",
        "d6\n",
        "d6 + 9223372036854775802",
        "-d6 - 9223372036854775803",
        "200d1000kh1",
    ] {
        refuse(input);
    }
    for n in 1..=200 {
        refuse(&format!("{n}d6kh1 + {}d4", 201 - n));
    }
    for n in 1..=1020 {
        let input = format!("d6 {}", "a".repeat(n));
        let len = "Dice 1: 1d6  → 6 → 6".len() + n;
        if len <= 1024 {
            assert_eq!(Roll::parse(&input).unwrap().maximum(), len);
        } else {
            refuse(&input);
        }
    }
}

#[test]
fn every_face_has_exactly_the_same_number_of_words() {
    for sides in 2..=1000 {
        let mut counts = vec![0u32; usize::try_from(sides).unwrap() + 1];
        for word in 0..=u16::MAX {
            let value = dice::face(word, sides).unwrap_or(0);
            counts[usize::try_from(value).unwrap()] += 1;
        }
        assert_eq!(counts[0], 65536 % sides);
        assert!(counts[1..].iter().all(|&n| n == 65536 / sides));
    }
}

#[test]
fn kept_dice_follow_rank_then_position_and_keep_their_sign() {
    // Every four-die sequence over three faces contains a tie.
    for pattern in 0..81u16 {
        let words: Vec<_> = (0..4).map(|i| pattern / 3u16.pow(i) % 3).collect();
        let block: Vec<_> = [65535, 256]
            .into_iter()
            .chain(words.iter().copied())
            .flat_map(u16::to_le_bytes)
            .collect();
        for kind in ["kh", "kl"] {
            for k in 1..=4 {
                let request = format!("1d993 - 4d3{kind}{k} + 2");
                let mut total = 259;
                let mut displayed = Vec::new();
                for (i, &word) in words.iter().enumerate() {
                    let better = words
                        .iter()
                        .enumerate()
                        .filter(|&(j, &other)| {
                            if word == other {
                                j < i
                            } else if kind == "kl" {
                                other < word
                            } else {
                                other > word
                            }
                        })
                        .count();
                    let value = i32::from(word) + 1;
                    if better < k {
                        total -= value;
                        displayed.push(value.to_string());
                    } else {
                        displayed.push(format!("({value})"));
                    }
                }
                let expected =
                    format!("Dice 1: {request} → 257; {} → {total}", displayed.join(" "));
                assert_eq!(Roll::parse(&request).unwrap().draw(&block), Some(expected));
            }
        }
    }
}

#[test]
fn exhaustion_never_returns_a_partial_answer_or_a_second_request() {
    let roll = Roll::parse("200d993").unwrap();
    for rejected in 0..=512 {
        let mut block = [0; 1024];
        block[..2 * rejected].fill(255);
        assert_eq!(roll.draw(&block).is_some(), rejected <= 312);
    }
    assert!(std::panic::catch_unwind(|| submit("200d993", Some(&[255; 1024]))).is_err());
}
